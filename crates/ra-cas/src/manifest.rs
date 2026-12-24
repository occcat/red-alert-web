//! Signed remote pack manifest (`pack.json`, schema `ra2.pack.v1`) with canonical
//! `root_sha256` computation and Ed25519 signature verification.

use std::collections::BTreeMap;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use ra_core::sanitize_vfs_path;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::edition::validate_hex_64;
use crate::error::{CasError, CasResult};

/// Canonical schema string for remote signed mod/asset packs.
pub const PACK_MANIFEST_SCHEMA: &str = "ra2.pack.v1";

/// Default maximum uncompressed size of any single asset inside a remote pack (`32 MiB`).
pub const DEFAULT_MAX_ASSET_RAW_BYTES: u64 = 32 * 1024 * 1024;

/// Default maximum aggregate uncompressed size of a remote pack (`128 MiB`).
pub const DEFAULT_MAX_PACK_RAW_BYTES: u64 = 128 * 1024 * 1024;

/// Transport & domain codec for an asset inside a [`PackManifest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetCodec {
    Raw,
    Zstd,
    ZstdShp,
    ZstdVxl,
    DpcmZstdWav,
    Zlib,
    Lua,
}

impl AssetCodec {
    /// Canonical lowercase codec tag used in `root_sha256` hashing.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Zstd => "zstd",
            Self::ZstdShp => "zstd_shp",
            Self::ZstdVxl => "zstd_vxl",
            Self::DpcmZstdWav => "dpcm_zstd_wav",
            Self::Zlib => "zlib",
            Self::Lua => "lua",
        }
    }
}

/// Single content-addressed entry in a signed [`PackManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackAssetEntry {
    pub logical_path: String,
    pub codec: AssetCodec,
    /// Lowercase 64-hex SHA-256 of the transmitted (compressed/wire) blob bytes.
    pub sha256: String,
    /// Optional lowercase 64-hex BLAKE3 of the transmitted blob bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
    /// Optional lowercase 64-hex SHA-256 of the final decoded/uncompressed bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_sha256: Option<String>,
    /// Byte length of the transmitted blob.
    pub compressed_bytes: u64,
    /// Exact declared uncompressed byte length (enforced as Layer-3 anti-bomb cap).
    pub raw_bytes: u64,
}

/// Signed remote asset/mod pack manifest (`pack.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackManifest {
    pub schema: String,
    pub pack_id: String,
    pub version: String,
    pub priority: i32,
    pub assets: Vec<PackAssetEntry>,
    pub root_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ed25519_sig: Option<String>,
}

impl PackManifest {
    /// Parses a [`PackManifest`] from JSON bytes without validating its signature yet.
    pub fn from_json_slice(bytes: &[u8]) -> CasResult<Self> {
        serde_json::from_slice(bytes).map_err(|e| CasError::JsonError(e.to_string()))
    }

    /// Serializes the manifest to pretty JSON.
    pub fn to_json_pretty(&self) -> CasResult<String> {
        serde_json::to_string_pretty(self).map_err(|e| CasError::JsonError(e.to_string()))
    }

    /// Computes the deterministic canonical `root_sha256` across header fields and sorted entries.
    ///
    /// Canonical string format (shared with `tools/build_pack.py`):
    /// - Header line: `ra2.pack.v1\n{pack_id}\n{version}\n{priority}\n`
    /// - Each entry sorted by sanitized lowercase POSIX `logical_path`:
    ///   `{sanitized_path}|{codec}|{sha256_lower}|{compressed_bytes}|{raw_bytes}\n`
    pub fn compute_root_sha256(&self) -> CasResult<String> {
        let mut canonical_rows: BTreeMap<String, String> = BTreeMap::new();

        for asset in &self.assets {
            let clean =
                sanitize_vfs_path(&asset.logical_path).map_err(|e| CasError::PathViolation {
                    path: asset.logical_path.clone(),
                    reason: e.to_string(),
                })?;
            if canonical_rows.contains_key(&clean) {
                return Err(CasError::DuplicatePath(clean));
            }
            let sha_lower = asset.sha256.to_ascii_lowercase();
            validate_hex_64("asset.sha256", &sha_lower)?;
            if let Some(ref b3) = asset.blake3 {
                validate_hex_64("asset.blake3", b3)?;
            }
            if let Some(ref raw_sha) = asset.raw_sha256 {
                validate_hex_64("asset.raw_sha256", raw_sha)?;
            }
            let row = format!(
                "{}|{}|{}|{}|{}\n",
                clean,
                asset.codec.as_str(),
                sha_lower,
                asset.compressed_bytes,
                asset.raw_bytes
            );
            canonical_rows.insert(clean, row);
        }

        let mut hasher = Sha256::new();
        hasher.update(format!(
            "{}\n{}\n{}\n{}\n",
            self.schema, self.pack_id, self.version, self.priority
        ));
        for row in canonical_rows.values() {
            hasher.update(row.as_bytes());
        }
        Ok(hex::encode(hasher.finalize()))
    }

    /// Recomputes `root_sha256` and signs its lowercase ASCII bytes with `signing_key`.
    pub fn sign(&mut self, signing_key: &SigningKey) -> CasResult<()> {
        if self.schema != PACK_MANIFEST_SCHEMA {
            return Err(CasError::InvalidSchema(self.schema.clone()));
        }
        if self.pack_id.trim().is_empty() {
            return Err(CasError::EmptyPackId);
        }
        let root = self.compute_root_sha256()?;
        let signature = signing_key.sign(root.as_bytes());
        self.root_sha256 = root;
        self.ed25519_sig = Some(hex::encode(signature.to_bytes()));
        Ok(())
    }

    /// Runs Layer-1 (VFS path sanitization) and Layer-2 (`root_sha256` + Ed25519 signature) checks.
    pub fn validate(&self, trusted_public_key: Option<&VerifyingKey>) -> CasResult<()> {
        if self.schema != PACK_MANIFEST_SCHEMA {
            return Err(CasError::InvalidSchema(self.schema.clone()));
        }
        if self.pack_id.trim().is_empty() {
            return Err(CasError::EmptyPackId);
        }

        let computed = self.compute_root_sha256()?;
        let expected = self.root_sha256.to_ascii_lowercase();
        validate_hex_64("root_sha256", &expected)?;
        if computed != expected {
            return Err(CasError::RootHashMismatch {
                expected,
                actual: computed,
            });
        }

        if let Some(vk) = trusted_public_key {
            let sig_hex = self
                .ed25519_sig
                .as_deref()
                .ok_or(CasError::MissingSignature)?;
            let sig_bytes = hex::decode(sig_hex).map_err(|e| CasError::InvalidHex {
                field: "ed25519_sig".to_owned(),
                reason: e.to_string(),
            })?;
            let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|v: Vec<u8>| {
                CasError::InvalidSignature(format!(
                    "expected 64-byte ed25519 signature, got {} bytes",
                    v.len()
                ))
            })?;
            let signature = Signature::from_bytes(&sig_arr);
            vk.verify_strict(computed.as_bytes(), &signature)
                .map_err(|e| CasError::InvalidSignature(e.to_string()))?;
        }

        Ok(())
    }
}

/// Parses a 32-byte lowercase/uppercase hex Ed25519 public key into a [`VerifyingKey`].
pub fn verifying_key_from_hex(hex_key: &str) -> CasResult<VerifyingKey> {
    let bytes = validate_hex_64("ed25519_public_key", hex_key)?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| CasError::InvalidPublicKey(e.to_string()))
}
