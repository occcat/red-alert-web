//! Pure-Rust Westwood audio decoders & codecs:
//! - `.AUD` (Westwood ADPCM format 1 + IMA ADPCM format 99, `0x0000DEAF` chunk framing)
//! - `audio.idx` (`"GABA"` v2) + `audio.bag` (mono/stereo MS/IMA ADPCM & raw PCM)
//! - Tolerant RIFF/WAVE PCM decoder (8/16-bit mono/stereo, 16/18/40-byte `fmt `)
//! - Lossless Delta-PCM codecs (`encode_delta_pcm_bytes` / `encode_wav_delta_pcm`)

use core::fmt;

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    TooShort,
    InvalidMagic,
    UnsupportedFormat(u16),
    MissingChunk(&'static str),
    OutOfBounds,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "audio buffer too short"),
            Self::InvalidMagic => write!(f, "invalid AUD/IDX/WAV header or chunk magic"),
            Self::UnsupportedFormat(t) => write!(f, "unsupported audio format tag {t}"),
            Self::MissingChunk(c) => write!(f, "missing WAV chunk '{c}'"),
            Self::OutOfBounds => write!(f, "audio entry out of bounds"),
        }
    }
}

impl std::error::Error for AudioError {}

const IMA_INDEX_TABLE: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[inline]
pub fn decode_ima_nibble(nibble: u8, step_index: &mut i32, predictor: &mut i32) -> i16 {
    let sign = (nibble & 8) != 0;
    let mag = i32::from(nibble & 7);
    let step = IMA_STEP_TABLE[(*step_index).clamp(0, 88) as usize];
    let mut delta = (step * mag) / 4 + step / 8;
    if sign {
        delta = -delta;
    }
    *predictor = (*predictor + delta).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    *step_index = (*step_index + IMA_INDEX_TABLE[mag as usize]).clamp(0, 88);
    *predictor as i16
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPcm {
    pub sample_rate: u32,
    pub channels: u8,
    pub samples: Vec<i16>,
}

/// Decodes a Westwood `.AUD` file (IMA ADPCM format 99 or WW-ADPCM format 1).
pub fn decode_aud(data: &[u8]) -> Result<DecodedPcm, AudioError> {
    if data.len() < 12 {
        return Err(AudioError::TooShort);
    }
    let sample_rate = u32::from(u16::from_le_bytes([data[0], data[1]]));
    let compressed_size = u32::from_le_bytes([data[2], data[3], data[4], data[5]]) as usize;
    let output_size = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;
    let flags = data[10];
    let format = data[11];
    let channels = if (flags & 0x01) != 0 { 2 } else { 1 };
    let is_16bit = (flags & 0x02) != 0;

    if format != 99 && format != 1 {
        return Err(AudioError::UnsupportedFormat(u16::from(format)));
    }

    let mut pos = 12usize;
    let end = 12usize.saturating_add(compressed_size).min(data.len());
    let mut samples = Vec::with_capacity(output_size / if is_16bit { 2 } else { 1 });

    let mut step_index = 0i32;
    let mut predictor = 0i32;

    while pos + 8 <= end {
        let chunk_comp = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        let magic =
            u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]);
        pos += 8;
        if magic != 0x0000_deaf {
            return Err(AudioError::InvalidMagic);
        }
        if pos.saturating_add(chunk_comp) > data.len() {
            return Err(AudioError::OutOfBounds);
        }
        let payload = &data[pos..pos + chunk_comp];
        pos += chunk_comp;

        if format == 99 {
            for &b in payload {
                samples.push(decode_ima_nibble(b & 0x0f, &mut step_index, &mut predictor));
                samples.push(decode_ima_nibble(
                    (b >> 4) & 0x0f,
                    &mut step_index,
                    &mut predictor,
                ));
            }
        } else {
            for &b in payload {
                let s8 = i16::from(b as i8);
                samples.push(s8 << 8);
            }
        }
    }

    Ok(DecodedPcm {
        sample_rate,
        channels,
        samples,
    })
}

/// Builds a synthetic IMA ADPCM `.AUD` file with valid `0x0000DEAF` chunk headers for tests.
pub fn build_synthetic_aud(sample_rate: u16, num_chunks: usize, chunk_bytes: usize) -> Vec<u8> {
    let total_comp = num_chunks * (8 + chunk_bytes);
    let total_out = num_chunks * chunk_bytes * 4;
    let mut out = Vec::with_capacity(12 + total_comp);
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(total_comp as u32).to_le_bytes());
    out.extend_from_slice(&(total_out as u32).to_le_bytes());
    out.push(0x02);
    out.push(99);

    for c in 0..num_chunks {
        out.extend_from_slice(&(chunk_bytes as u16).to_le_bytes());
        out.extend_from_slice(&((chunk_bytes * 4) as u16).to_le_bytes());
        out.extend_from_slice(&0x0000_deafu32.to_le_bytes());
        for i in 0..chunk_bytes {
            let lo = ((i + c) & 0x03) as u8;
            let hi = ((((i + c) & 0x03) | 0x08) as u8) << 4;
            out.push(lo | hi);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioIdxEntry {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub sample_rate: u32,
    pub flags: u32,
    pub chunk_size: u32,
}

#[derive(Debug, Clone)]
pub struct AudioIdx {
    pub entries: Vec<AudioIdxEntry>,
}

impl AudioIdx {
    /// Parses a RA2/YR `audio.idx` (`"GABA"`, version 2, 36-byte entries).
    pub fn parse(data: &[u8]) -> Result<Self, AudioError> {
        if data.len() < 12 {
            return Err(AudioError::TooShort);
        }
        if &data[..4] != b"GABA" {
            return Err(AudioError::InvalidMagic);
        }
        let ver = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        if ver != 2 {
            return Err(AudioError::InvalidMagic);
        }
        let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        if 12usize.saturating_add(count.saturating_mul(36)) > data.len() {
            return Err(AudioError::OutOfBounds);
        }

        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let e = &data[12 + i * 36..12 + (i + 1) * 36];
            let z = e[..16].iter().position(|&b| b == 0).unwrap_or(16);
            let name = String::from_utf8_lossy(&e[..z]).into_owned();
            let offset = u32::from_le_bytes([e[16], e[17], e[18], e[19]]);
            let size = u32::from_le_bytes([e[20], e[21], e[22], e[23]]);
            let sample_rate = u32::from_le_bytes([e[24], e[25], e[26], e[27]]);
            let flags = u32::from_le_bytes([e[28], e[29], e[30], e[31]]);
            let chunk_size = u32::from_le_bytes([e[32], e[33], e[34], e[35]]);
            entries.push(AudioIdxEntry {
                name,
                offset,
                size,
                sample_rate,
                flags,
                chunk_size,
            });
        }

        Ok(Self { entries })
    }

    /// Finds an entry by case-insensitive clip name.
    pub fn find(&self, name: &str) -> Option<&AudioIdxEntry> {
        self.entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// Decodes a single entry from the companion `audio.bag` slice into 16-bit PCM.
    pub fn decode_bag_entry(entry: &AudioIdxEntry, bag: &[u8]) -> Result<DecodedPcm, AudioError> {
        let start = entry.offset as usize;
        let end = start
            .checked_add(entry.size as usize)
            .ok_or(AudioError::OutOfBounds)?;
        if end > bag.len() {
            return Err(AudioError::OutOfBounds);
        }
        let raw = &bag[start..end];
        let channels: u8 = if (entry.flags & 0x01) != 0 { 2 } else { 1 };
        let is_adpcm = (entry.flags & 0x08) != 0;

        if !is_adpcm {
            let is_16bit = (entry.flags & 0x02) != 0;
            let samples = if is_16bit {
                raw.chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]))
                    .collect()
            } else {
                raw.iter().map(|&b| (i16::from(b) - 128) << 8).collect()
            };
            return Ok(DecodedPcm {
                sample_rate: entry.sample_rate,
                channels,
                samples,
            });
        }

        let block_align = if entry.chunk_size > 4 {
            entry.chunk_size as usize
        } else {
            512
        };
        let mut samples = Vec::with_capacity(raw.len() * 2);

        if channels == 1 {
            for block in raw.chunks(block_align) {
                if block.len() < 4 {
                    break;
                }
                let mut predictor = i32::from(i16::from_le_bytes([block[0], block[1]]));
                let mut step_index = i32::from(block[2]).clamp(0, 88);
                samples.push(predictor as i16);
                for &b in &block[4..] {
                    samples.push(decode_ima_nibble(b & 0x0f, &mut step_index, &mut predictor));
                    samples.push(decode_ima_nibble(
                        (b >> 4) & 0x0f,
                        &mut step_index,
                        &mut predictor,
                    ));
                }
            }
        } else {
            for block in raw.chunks(block_align) {
                if block.len() < 8 {
                    break;
                }
                let mut pred_l = i32::from(i16::from_le_bytes([block[0], block[1]]));
                let mut idx_l = i32::from(block[2]).clamp(0, 88);
                let mut pred_r = i32::from(i16::from_le_bytes([block[4], block[5]]));
                let mut idx_r = i32::from(block[6]).clamp(0, 88);
                samples.push(pred_l as i16);
                samples.push(pred_r as i16);

                for pair in block[8..].chunks_exact(8) {
                    let mut l8 = [0i16; 8];
                    let mut r8 = [0i16; 8];
                    for i in 0..4 {
                        l8[i * 2] = decode_ima_nibble(pair[i] & 0x0f, &mut idx_l, &mut pred_l);
                        l8[i * 2 + 1] = decode_ima_nibble(pair[i] >> 4, &mut idx_l, &mut pred_l);
                        r8[i * 2] = decode_ima_nibble(pair[4 + i] & 0x0f, &mut idx_r, &mut pred_r);
                        r8[i * 2 + 1] =
                            decode_ima_nibble(pair[4 + i] >> 4, &mut idx_r, &mut pred_r);
                    }
                    for i in 0..8 {
                        samples.push(l8[i]);
                        samples.push(r8[i]);
                    }
                }
            }
        }

        Ok(DecodedPcm {
            sample_rate: entry.sample_rate,
            channels,
            samples,
        })
    }

    /// Builds a synthetic `(audio.idx, audio.bag)` pair for tests.
    pub fn build_synthetic_pair(num_sounds: usize) -> (Vec<u8>, Vec<u8>) {
        let mut idx = Vec::new();
        let mut bag = Vec::new();
        idx.extend_from_slice(b"GABA");
        idx.extend_from_slice(&2u32.to_le_bytes());
        idx.extend_from_slice(&(num_sounds as u32).to_le_bytes());

        for i in 0..num_sounds {
            let offset = bag.len() as u32;
            let block_size = 512usize;
            let blocks = 4usize;
            for b in 0..blocks {
                bag.extend_from_slice(&0i16.to_le_bytes());
                bag.push(10);
                bag.push(0);
                for k in 0..(block_size - 4) {
                    bag.push((((i + b + k) & 0x03) | ((((k + 1) & 0x03) | 8) << 4)) as u8);
                }
            }
            let size = (blocks * block_size) as u32;
            let mut name = [0u8; 16];
            let label = format!("vunit_{i:03}");
            name[..label.len()].copy_from_slice(label.as_bytes());
            idx.extend_from_slice(&name);
            idx.extend_from_slice(&offset.to_le_bytes());
            idx.extend_from_slice(&size.to_le_bytes());
            idx.extend_from_slice(&22050u32.to_le_bytes());
            idx.extend_from_slice(&0x0au32.to_le_bytes());
            idx.extend_from_slice(&(block_size as u32).to_le_bytes());
        }
        (idx, bag)
    }
}

/// Tolerant pure-Rust RIFF/WAVE PCM decoder supporting 8/16-bit mono/stereo and 16/18/40-byte `fmt `.
pub fn decode_wav_pcm(data: &[u8]) -> Result<DecodedPcm, AudioError> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(AudioError::InvalidMagic);
    }

    let mut pos = 12usize;
    let mut fmt_info: Option<(u8, u32, u16)> = None;
    let mut pcm_bytes: Option<&[u8]> = None;

    while pos + 8 <= data.len() {
        let cid = &data[pos..pos + 4];
        let csz = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(csz).min(data.len());

        if cid == b"fmt " {
            if body_end - body_start < 16 {
                return Err(AudioError::TooShort);
            }
            let mut tag = u16::from_le_bytes([data[body_start], data[body_start + 1]]);
            let ch = u16::from_le_bytes([data[body_start + 2], data[body_start + 3]]);
            let sr = u32::from_le_bytes([
                data[body_start + 4],
                data[body_start + 5],
                data[body_start + 6],
                data[body_start + 7],
            ]);
            let bps = u16::from_le_bytes([data[body_start + 14], data[body_start + 15]]);
            if tag == 0xFFFE
                && body_end - body_start >= 40
                && data[body_start + 24..body_start + 40] == KSDATAFORMAT_SUBTYPE_PCM
            {
                tag = 1;
            }
            if tag != 1 || (ch != 1 && ch != 2) || (bps != 8 && bps != 16) || sr == 0 {
                return Err(AudioError::UnsupportedFormat(tag));
            }
            fmt_info = Some((ch as u8, sr, bps));
        } else if cid == b"data" {
            pcm_bytes = Some(&data[body_start..body_end]);
        }

        if fmt_info.is_some() && pcm_bytes.is_some() {
            break;
        }
        if cid == [0, 0, 0, 0] && csz == 0 {
            break;
        }
        let next = body_start.saturating_add(csz).saturating_add(csz & 1);
        if next <= pos {
            break;
        }
        pos = next;
    }

    let (channels, sample_rate, bps) = fmt_info.ok_or(AudioError::MissingChunk("fmt "))?;
    let raw = pcm_bytes.ok_or(AudioError::MissingChunk("data"))?;
    let samples = if bps == 16 {
        raw.chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect()
    } else {
        raw.iter().map(|&b| (i16::from(b) - 128) << 8).collect()
    };

    Ok(DecodedPcm {
        sample_rate,
        channels,
        samples,
    })
}

/// Lossless Delta-PCM residual encoder (zigzag + high/low byte split) for high Zstd compression.
pub fn encode_delta_pcm_bytes(samples: &[i16]) -> Vec<u8> {
    let mut hi = Vec::with_capacity(samples.len());
    let mut lo = Vec::with_capacity(samples.len());
    let mut prev = 0i32;
    for &s in samples {
        let diff = (i32::from(s) - prev) as i16;
        prev = i32::from(s);
        let zigzag = ((diff << 1) ^ (diff >> 15)) as u16;
        let b = zigzag.to_le_bytes();
        lo.push(b[0]);
        hi.push(b[1]);
    }
    let mut out = Vec::with_capacity(samples.len() * 2);
    out.extend_from_slice(&hi);
    out.extend_from_slice(&lo);
    out
}

/// Reconstructs exact `i16` PCM samples from [`encode_delta_pcm_bytes`].
pub fn decode_delta_pcm_bytes(bytes: &[u8]) -> Vec<i16> {
    let n = bytes.len() / 2;
    let hi = &bytes[..n];
    let lo = &bytes[n..2 * n];
    let mut out = Vec::with_capacity(n);
    let mut acc = 0i32;
    for i in 0..n {
        let zigzag = u16::from_le_bytes([lo[i], hi[i]]);
        let diff = ((zigzag >> 1) as i16) ^ (-((zigzag & 1) as i16));
        acc += i32::from(diff);
        out.push(acc as i16);
    }
    out
}

/// Lossless 1st-order Delta-PCM forward transform for RIFF/WAVE containers (`dpcm-zstd-wav`).
pub fn encode_wav_delta_pcm(wav: &[u8]) -> Vec<u8> {
    let mut buf = wav.to_vec();
    transform_wav_delta(&mut buf, true);
    buf
}

/// Reconstructs bit-exact RIFF/WAVE bytes from [`encode_wav_delta_pcm`].
pub fn decode_wav_delta_pcm(mut buf: Vec<u8>) -> Vec<u8> {
    transform_wav_delta(&mut buf, false);
    buf
}

fn transform_wav_delta(buf: &mut [u8], encode: bool) {
    if buf.len() < 44 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return;
    }
    let mut off = 12usize;
    let mut bits = 16u16;
    while off + 8 <= buf.len() {
        let id = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
        let size =
            u32::from_le_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]) as usize;
        off += 8;
        let end = off.saturating_add(size).min(buf.len());
        if &id == b"fmt " && end - off >= 16 {
            bits = u16::from_le_bytes([buf[off + 14], buf[off + 15]]);
        } else if &id == b"data" {
            if bits == 16 {
                let mut prev = 0i16;
                let mut p = off;
                while p + 1 < end {
                    let v = i16::from_le_bytes([buf[p], buf[p + 1]]);
                    let out = if encode {
                        let d = v.wrapping_sub(prev);
                        prev = v;
                        d
                    } else {
                        let cur = prev.wrapping_add(v);
                        prev = cur;
                        cur
                    };
                    let b = out.to_le_bytes();
                    buf[p] = b[0];
                    buf[p + 1] = b[1];
                    p += 2;
                }
            } else if bits == 8 {
                let mut prev = 0u8;
                for slot in &mut buf[off..end] {
                    let v = *slot;
                    if encode {
                        *slot = v.wrapping_sub(prev);
                        prev = v;
                    } else {
                        let cur = prev.wrapping_add(v);
                        *slot = cur;
                        prev = cur;
                    }
                }
            }
            break;
        }
        off = end.saturating_add(size & 1);
    }
}

/// Builds a minimal valid 16-bit mono PCM RIFF/WAVE buffer for tests.
pub fn build_synthetic_wav(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_aud_bag_wav_and_delta_pcm_roundtrip() {
        let aud = build_synthetic_aud(22050, 8, 512);
        let pcm = decode_aud(&aud).unwrap();
        assert_eq!(pcm.sample_rate, 22050);
        assert_eq!(pcm.samples.len(), 8 * 512 * 2);

        let (idx_raw, bag_raw) = AudioIdx::build_synthetic_pair(4);
        let idx = AudioIdx::parse(&idx_raw).unwrap();
        assert_eq!(idx.entries.len(), 4);
        let entry = idx.find("VUNIT_000").unwrap();
        let clip = AudioIdx::decode_bag_entry(entry, &bag_raw).unwrap();
        assert_eq!(clip.sample_rate, 22050);
        assert!(clip.samples.len() > 4000);

        let delta = encode_delta_pcm_bytes(&clip.samples);
        assert_eq!(decode_delta_pcm_bytes(&delta), clip.samples);

        let wav = build_synthetic_wav(22050, &clip.samples[..256]);
        let wav_dpcm = encode_wav_delta_pcm(&wav);
        assert_eq!(decode_wav_delta_pcm(wav_dpcm), wav);
        let decoded_wav = decode_wav_pcm(&wav).unwrap();
        assert_eq!(decoded_wav.samples, clip.samples[..256]);
    }
}
