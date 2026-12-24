//! Four-layer untrusted asset & remote pack security pipeline:
//!
//! 1. **Layer 1 (VFS Path Guard)**: POSIX-only relative paths via `ra_core::sanitize_vfs_path`.
//! 2. **Layer 2 (Cryptographic Integrity)**: Ed25519 signature + pre-decompression SHA-256/BLAKE3 check.
//! 3. **Layer 3 (Anti-Bomb Capped Decompression)**: `Read::take(raw_bytes_cap + 1)` for Zstd & Zlib.
//! 4. **Layer 4 (Lua Pre-Flight Hook)**: Pluggable validator rejecting binary bytecode & sandbox escapes.

use std::io::{Cursor, Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use ra_core::sanitize_vfs_path;
use ra_formats::audio::decode_wav_delta_pcm;
use ruzstd::decoding::StreamingDecoder;

use crate::error::{CasError, CasResult};
use crate::manifest::{AssetCodec, PackAssetEntry};
use crate::store::{blake3_hex, sha256_hex};

/// Layer 1: Sanitizes and validates a logical VFS path before any lookup or mounting.
pub fn validate_vfs_path(raw: &str) -> CasResult<String> {
    sanitize_vfs_path(raw).map_err(|e| CasError::PathViolation {
        path: raw.to_owned(),
        reason: e.to_string(),
    })
}

/// Layer 2: Verifies pre-decompression SHA-256 (mandatory) and BLAKE3 (when declared)
/// before any decompression or codec parser touches the untrusted bytes.
pub fn verify_blob_hashes(
    logical_path: &str,
    blob: &[u8],
    expected_sha256: &str,
    expected_blake3: Option<&str>,
) -> CasResult<()> {
    let actual_sha = sha256_hex(blob);
    let expected_sha = expected_sha256.to_ascii_lowercase();
    if actual_sha != expected_sha {
        return Err(CasError::BlobSha256Mismatch {
            path: logical_path.to_owned(),
            expected: expected_sha,
            actual: actual_sha,
        });
    }

    if let Some(exp_b3) = expected_blake3 {
        let actual_b3 = blake3_hex(blob);
        let expected_b3 = exp_b3.to_ascii_lowercase();
        if actual_b3 != expected_b3 {
            return Err(CasError::BlobBlake3Mismatch {
                path: logical_path.to_owned(),
                expected: expected_b3,
                actual: actual_b3,
            });
        }
    }
    Ok(())
}

/// Layer 3: Decompresses a Zstd stream with a strict `Read::take(raw_bytes_cap + 1)` bound.
///
/// Rejects decompression bombs immediately upon observing byte `raw_bytes_cap + 1` without
/// allocating unbounded memory.
pub fn decompress_zstd_capped(
    logical_path: &str,
    compressed: &[u8],
    raw_bytes_cap: u64,
) -> CasResult<Vec<u8>> {
    let mut decoder =
        StreamingDecoder::new(Cursor::new(compressed)).map_err(|e| {
            CasError::DecompressionFailed {
                path: logical_path.to_owned(),
                reason: e.to_string(),
            }
        })?;
    read_capped(logical_path, &mut decoder, raw_bytes_cap)
}

/// Layer 3: Decompresses a Zlib/Deflate stream with a strict `Read::take(raw_bytes_cap + 1)` bound.
pub fn decompress_zlib_capped(
    logical_path: &str,
    compressed: &[u8],
    raw_bytes_cap: u64,
) -> CasResult<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(Cursor::new(compressed));
    read_capped(logical_path, &mut decoder, raw_bytes_cap)
}

fn read_capped<R: Read>(logical_path: &str, reader: &mut R, raw_bytes_cap: u64) -> CasResult<Vec<u8>> {
    let limit = raw_bytes_cap.saturating_add(1);
    let initial_cap = usize::try_from(raw_bytes_cap.min(1024 * 1024)).unwrap_or(1024 * 1024);
    let mut out = Vec::with_capacity(initial_cap);
    let mut limited = reader.take(limit);
    limited
        .read_to_end(&mut out)
        .map_err(|e| CasError::DecompressionFailed {
            path: logical_path.to_owned(),
            reason: e.to_string(),
        })?;

    if (out.len() as u64) > raw_bytes_cap {
        return Err(CasError::DecompressionBomb {
            path: logical_path.to_owned(),
            cap_bytes: raw_bytes_cap,
        });
    }
    Ok(out)
}

/// Pure-Rust Zstd frame encoder using RFC 8878 RLE & Raw blocks (zero C `libzstd` dependency).
///
/// Repeated byte runs (`>= 4` identical bytes) are emitted as compact 4-byte RLE blocks
/// (up to 128 KiB per block); non-repeating spans are emitted as Raw blocks.
pub fn compress_zstd_pure(raw: &[u8]) -> Vec<u8> {
    const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
    const MAX_BLOCK: usize = 128 * 1024;

    let mut out = Vec::with_capacity(raw.len().min(4096) + 32);
    out.extend_from_slice(&ZSTD_MAGIC);
    // Frame_Header_Descriptor: Single_Segment_Flag=1 (bit 5), FCS_Field_Size=0 (1-byte FCS when single segment?
    // Wait: RFC 8878 §3.1.1.1.1: if Single_Segment_Flag=1 and FCS_Field_Size=2 (bits 7..6 = 0b10), FCS is 4 bytes!
    // Using FHD = 0xA0 (FCS_Field_Size=2 -> 4-byte u32 FCS, Single_Segment=1, no Window_Descriptor, no checksum).
    let fcs_u32 = u32::try_from(raw.len()).ok();
    if let Some(len32) = fcs_u32 {
        out.push(0xA0);
        out.extend_from_slice(&len32.to_le_bytes());
    } else {
        // 8-byte FCS (FCS_Field_Size=3 -> 0xE0)
        out.push(0xE0);
        out.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    }

    if raw.is_empty() {
        // Single last raw block of size 0: Last_Block=1, Block_Type=0 (Raw), Block_Size=0 -> 0x01, 0x00, 0x00
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
        return out;
    }

    let mut pos = 0usize;
    while pos < raw.len() {
        // Check if current position starts an RLE run of >= 4 identical bytes.
        let byte = raw[pos];
        let mut run_len = 1usize;
        while pos + run_len < raw.len() && run_len < MAX_BLOCK && raw[pos + run_len] == byte {
            run_len += 1;
        }

        if run_len >= 4 {
            let is_last = pos + run_len >= raw.len();
            let header = (u32::from(is_last)) | (1u32 << 1) | ((run_len as u32) << 3);
            let hbytes = header.to_le_bytes();
            out.extend_from_slice(&hbytes[0..3]);
            out.push(byte);
            pos += run_len;
        } else {
            // Collect non-RLE literal span up to MAX_BLOCK or until a run of >= 8 identical bytes.
            let start = pos;
            pos += 1;
            while pos < raw.len() && (pos - start) < MAX_BLOCK {
                if pos + 7 < raw.len()
                    && raw[pos] == raw[pos + 1]
                    && raw[pos] == raw[pos + 2]
                    && raw[pos] == raw[pos + 3]
                    && raw[pos] == raw[pos + 4]
                    && raw[pos] == raw[pos + 5]
                    && raw[pos] == raw[pos + 6]
                    && raw[pos] == raw[pos + 7]
                {
                    break;
                }
                pos += 1;
            }
            let block = &raw[start..pos];
            let is_last = pos >= raw.len();
            let header = (u32::from(is_last)) | ((block.len() as u32) << 3);
            let hbytes = header.to_le_bytes();
            out.extend_from_slice(&hbytes[0..3]);
            out.extend_from_slice(block);
        }
    }

    out
}

/// Compresses `raw` bytes using standard Zlib deflate (for tests and tooling parity).
pub fn compress_zlib(raw: &[u8]) -> CasResult<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw)
        .map_err(|e| CasError::CodecError {
            path: "<zlib>".to_owned(),
            reason: e.to_string(),
        })?;
    enc.finish().map_err(|e| CasError::CodecError {
        path: "<zlib>".to_owned(),
        reason: e.to_string(),
    })
}

/// Runs Layer 2 (pre-decompression hash verification) and Layer 3 (capped decompression & codec
/// decoding) for one [`PackAssetEntry`].
pub fn decode_asset_blob(
    entry: &PackAssetEntry,
    wire_blob: &[u8],
    max_asset_raw_bytes: u64,
) -> CasResult<Vec<u8>> {
    let clean_path = validate_vfs_path(&entry.logical_path)?;
    if entry.raw_bytes > max_asset_raw_bytes {
        return Err(CasError::DecompressionBomb {
            path: clean_path,
            cap_bytes: max_asset_raw_bytes,
        });
    }

    // Layer 2: Verify wire blob digest BEFORE decompression touches untrusted bytes.
    verify_blob_hashes(
        &clean_path,
        wire_blob,
        &entry.sha256,
        entry.blake3.as_deref(),
    )?;

    // Layer 3: Strict capped decompression using the minimum of declared raw_bytes and policy cap.
    let cap = entry.raw_bytes.min(max_asset_raw_bytes);
    let decoded = match entry.codec {
        AssetCodec::Raw | AssetCodec::Lua => {
            if (wire_blob.len() as u64) > cap {
                return Err(CasError::DecompressionBomb {
                    path: clean_path,
                    cap_bytes: cap,
                });
            }
            wire_blob.to_vec()
        }
        AssetCodec::Zstd | AssetCodec::ZstdShp | AssetCodec::ZstdVxl => {
            decompress_zstd_capped(&clean_path, wire_blob, cap)?
        }
        AssetCodec::Zlib => decompress_zlib_capped(&clean_path, wire_blob, cap)?,
        AssetCodec::DpcmZstdWav => {
            let dpcm_wav = decompress_zstd_capped(&clean_path, wire_blob, cap)?;
            decode_wav_delta_pcm(&dpcm_wav).map_err(|e| CasError::CodecError {
                path: clean_path.clone(),
                reason: e.to_string(),
            })?
        }
    };

    if (decoded.len() as u64) > max_asset_raw_bytes {
        return Err(CasError::DecompressionBomb {
            path: clean_path,
            cap_bytes: max_asset_raw_bytes,
        });
    }

    if let Some(ref exp_raw_sha) = entry.raw_sha256 {
        let actual_raw_sha = sha256_hex(&decoded);
        let expected_lower = exp_raw_sha.to_ascii_lowercase();
        if actual_raw_sha != expected_lower {
            return Err(CasError::BlobSha256Mismatch {
                path: clean_path,
                expected: expected_lower,
                actual: actual_raw_sha,
            });
        }
    }

    Ok(decoded)
}

/// Layer 4: Pluggable pre-flight validator for Lua scripts inside untrusted remote packs.
///
/// `ra-lua` can implement this trait to perform full AST/bytecode/instruction-budget checks
/// before a remote pack is committed to the live `ArcSwap<MountedAssetDb>`.
pub trait LuaPreflightValidator {
    fn validate_lua(&self, logical_path: &str, source: &[u8]) -> CasResult<()>;
}

/// Built-in zero-dependency Layer-4 Lua pre-flight validator.
///
/// Rejects binary Lua bytecode chunks (`\x1bLua`), non-UTF-8 payloads, NUL bytes, and
/// common host-escape standard library / dynamic-load tokens.
#[derive(Debug, Clone, Copy, Default)]
pub struct BasicLuaPreflight;

const FORBIDDEN_LUA_TOKENS: [&str; 14] = [
    "os.",
    "io.",
    "package.",
    "debug.",
    "dofile",
    "loadfile",
    "loadstring",
    "require",
    "setfenv",
    "getfenv",
    "collectgarbage",
    "rawset(_G",
    "rawget(_G",
    "_G[",
];

impl LuaPreflightValidator for BasicLuaPreflight {
    fn validate_lua(&self, logical_path: &str, source: &[u8]) -> CasResult<()> {
        if source.starts_with(b"\x1bLua") {
            return Err(CasError::LuaPreflightRejected {
                path: logical_path.to_owned(),
                reason: "precompiled Lua bytecode is forbidden".to_owned(),
            });
        }
        if source.contains(&0) {
            return Err(CasError::LuaPreflightRejected {
                path: logical_path.to_owned(),
                reason: "NUL byte is forbidden in Lua source".to_owned(),
            });
        }
        let text = std::str::from_utf8(source).map_err(|e| CasError::LuaPreflightRejected {
            path: logical_path.to_owned(),
            reason: format!("invalid UTF-8 Lua source: {e}"),
        })?;
        for token in FORBIDDEN_LUA_TOKENS {
            if text.contains(token) {
                return Err(CasError::LuaPreflightRejected {
                    path: logical_path.to_owned(),
                    reason: format!("forbidden sandbox escape token '{token}'"),
                });
            }
        }
        Ok(())
    }
}
