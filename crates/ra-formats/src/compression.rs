//! Pure-Rust Westwood lossless compression codecs:
//! - `Format80` (LCW / Lempel-Castle-Welch) safe decode, encode & chunked decode
//! - `LZO1X` safe bounds-checked decompressor (zero `unsafe`, `wasm32`-clean), chunked decode & encoder
//! - `RLE-Zero` (Format2) scanline decoder & encoder used by TS/RA2 `.SHP`

use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompressionError {
    UnexpectedEof,
    OutputOverflow,
    InvalidBackReference { pos: usize, dist: usize },
}

impl fmt::Display for CompressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof => write!(f, "unexpected end of compressed input"),
            Self::OutputOverflow => write!(f, "decompressed output exceeded buffer capacity"),
            Self::InvalidBackReference { pos, dist } => {
                write!(f, "invalid back-reference at out[{pos}] with dist {dist}")
            }
        }
    }
}

impl std::error::Error for CompressionError {}

/// Decodes Westwood `Format80` (LCW) into `dest`, returning bytes written.
pub fn decode_lcw(src: &[u8], dest: &mut [u8], relative: bool) -> Result<usize, CompressionError> {
    let mut sp = 0usize;
    let mut dp = 0usize;

    let read_u8 = |sp: &mut usize| -> Result<u8, CompressionError> {
        let b = *src.get(*sp).ok_or(CompressionError::UnexpectedEof)?;
        *sp += 1;
        Ok(b)
    };
    let read_u16 = |sp: &mut usize| -> Result<u16, CompressionError> {
        let lo = *src.get(*sp).ok_or(CompressionError::UnexpectedEof)?;
        let hi = *src.get(*sp + 1).ok_or(CompressionError::UnexpectedEof)?;
        *sp += 2;
        Ok(u16::from_le_bytes([lo, hi]))
    };

    while sp < src.len() {
        let cmd = read_u8(&mut sp)?;
        if (cmd & 0x80) == 0 {
            let b2 = read_u8(&mut sp)?;
            let count = (((cmd & 0x70) >> 4) + 3) as usize;
            let rel = (((cmd & 0x0f) as usize) << 8) | (b2 as usize);
            if rel == 0 || rel > dp {
                return Err(CompressionError::InvalidBackReference { pos: dp, dist: rel });
            }
            if dp + count > dest.len() {
                return Ok(dp);
            }
            let src_start = dp - rel;
            for i in 0..count {
                dest[dp + i] = dest[src_start + i];
            }
            dp += count;
        } else if (cmd & 0x40) == 0 {
            let count = (cmd & 0x3f) as usize;
            if count == 0 {
                return Ok(dp);
            }
            if sp + count > src.len() {
                return Err(CompressionError::UnexpectedEof);
            }
            if dp + count > dest.len() {
                return Err(CompressionError::OutputOverflow);
            }
            dest[dp..dp + count].copy_from_slice(&src[sp..sp + count]);
            sp += count;
            dp += count;
        } else {
            let code = cmd & 0x3f;
            if code == 0x3e {
                let count = read_u16(&mut sp)? as usize;
                let color = read_u8(&mut sp)?;
                if dp + count > dest.len() {
                    return Err(CompressionError::OutputOverflow);
                }
                dest[dp..dp + count].fill(color);
                dp += count;
            } else {
                let count = if code == 0x3f {
                    read_u16(&mut sp)? as usize
                } else {
                    (code as usize) + 3
                };
                let word = read_u16(&mut sp)? as usize;
                let src_idx = if relative {
                    if word > dp {
                        return Err(CompressionError::InvalidBackReference {
                            pos: dp,
                            dist: word,
                        });
                    }
                    dp - word
                } else {
                    word
                };
                if src_idx >= dp {
                    return Err(CompressionError::InvalidBackReference {
                        pos: dp,
                        dist: word,
                    });
                }
                if dp + count > dest.len() {
                    return Err(CompressionError::OutputOverflow);
                }
                for i in 0..count {
                    dest[dp + i] = dest[src_idx + i];
                }
                dp += count;
            }
        }
    }
    Ok(dp)
}

/// Encodes raw bytes into Westwood `Format80` (LCW) using RLE + literal blocks.
pub fn encode_lcw(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + 16);
    let mut i = 0usize;
    let mut lit_start = 0usize;

    let flush_literals = |out: &mut Vec<u8>, src: &[u8], mut start: usize, end: usize| {
        while start < end {
            let chunk = (end - start).min(0x3f);
            out.push(0x80 | (chunk as u8));
            out.extend_from_slice(&src[start..start + chunk]);
            start += chunk;
        }
    };

    while i < src.len() {
        let b = src[i];
        let mut run = 1usize;
        while i + run < src.len() && run < 0xffff && src[i + run] == b {
            run += 1;
        }
        if run >= 4 {
            flush_literals(&mut out, src, lit_start, i);
            out.push(0xfe);
            out.extend_from_slice(&(run as u16).to_le_bytes());
            out.push(b);
            i += run;
            lit_start = i;
        } else {
            i += 1;
        }
    }
    flush_literals(&mut out, src, lit_start, src.len());
    out.push(0x80);
    out
}

/// Decodes a chunked Format80 stream (`[u16 comp_len, u16 uncomp_len, payload...]*`),
/// as used in `[OverlayPack]` and `[OverlayDataPack]`.
pub fn decode_chunked_lcw(
    src: &[u8],
    expected_out_len: usize,
) -> Result<Vec<u8>, CompressionError> {
    let mut out = vec![0u8; expected_out_len];
    let mut sp = 0usize;
    let mut dp = 0usize;
    let mut scratch = Vec::new();

    while dp < expected_out_len && sp + 4 <= src.len() {
        let comp_len = u16::from_le_bytes([src[sp], src[sp + 1]]) as usize;
        let uncomp_len = u16::from_le_bytes([src[sp + 2], src[sp + 3]]) as usize;
        sp += 4;
        if comp_len == 0 || sp + comp_len > src.len() {
            break;
        }
        scratch.resize(uncomp_len, 0);
        let decoded = decode_lcw(&src[sp..sp + comp_len], &mut scratch, false)?;
        let copy_len = decoded.min(uncomp_len).min(expected_out_len - dp);
        out[dp..dp + copy_len].copy_from_slice(&scratch[..copy_len]);
        sp += comp_len;
        dp += uncomp_len.min(expected_out_len - dp);
    }
    out.truncate(dp);
    Ok(out)
}

/// Safe, zero-`unsafe` pure-Rust `LZO1X` decompressor matching `minilzo` 2.x used by
/// Red Alert 2 / Yuri's Revenge `[IsoMapPack5]`.
pub fn decode_lzo1x(src: &[u8], out: &mut [u8]) -> Result<usize, CompressionError> {
    let mut ip = 0usize;
    let mut op = 0usize;

    let read_u8 = |ip: &mut usize| -> Result<u8, CompressionError> {
        let b = *src.get(*ip).ok_or(CompressionError::UnexpectedEof)?;
        *ip += 1;
        Ok(b)
    };
    let read_u16 = |ip: &mut usize| -> Result<u16, CompressionError> {
        let lo = *src.get(*ip).ok_or(CompressionError::UnexpectedEof)?;
        let hi = *src.get(*ip + 1).ok_or(CompressionError::UnexpectedEof)?;
        *ip += 2;
        Ok(u16::from_le_bytes([lo, hi]))
    };

    #[inline]
    fn copy_overlapping(
        out: &mut [u8],
        op: &mut usize,
        dist: usize,
        count: usize,
    ) -> Result<(), CompressionError> {
        if dist == 0 || dist > *op {
            return Err(CompressionError::InvalidBackReference { pos: *op, dist });
        }
        if *op + count > out.len() {
            return Err(CompressionError::OutputOverflow);
        }
        let m_pos = *op - dist;
        for i in 0..count {
            out[*op + i] = out[m_pos + i];
        }
        *op += count;
        Ok(())
    }

    if src.is_empty() {
        return Ok(0);
    }

    let mut t: usize;
    let mut state_first_literal_run = false;
    let mut state_match_done = false;
    let mut state_match_next = false;

    if src[0] > 17 {
        t = (read_u8(&mut ip)? as usize) - 17;
        if t < 4 {
            state_match_next = true;
        } else {
            if ip + t > src.len() {
                return Err(CompressionError::UnexpectedEof);
            }
            if op + t > out.len() {
                return Err(CompressionError::OutputOverflow);
            }
            out[op..op + t].copy_from_slice(&src[ip..ip + t]);
            ip += t;
            op += t;
            state_first_literal_run = true;
        }
    } else {
        t = 0;
    }

    loop {
        if state_match_next {
            state_match_next = false;
            if ip + t > src.len() {
                return Err(CompressionError::UnexpectedEof);
            }
            if op + t > out.len() {
                return Err(CompressionError::OutputOverflow);
            }
            out[op..op + t].copy_from_slice(&src[ip..ip + t]);
            ip += t;
            op += t;
            t = read_u8(&mut ip)? as usize;
        } else if state_first_literal_run {
            state_first_literal_run = false;
            t = read_u8(&mut ip)? as usize;
            if t < 16 {
                let dist = 1 + 0x0800 + (t >> 2) + ((read_u8(&mut ip)? as usize) << 2);
                copy_overlapping(out, &mut op, dist, 3)?;
                state_match_done = true;
            }
        } else {
            t = read_u8(&mut ip)? as usize;
            if t < 16 {
                if t == 0 {
                    while *src.get(ip).ok_or(CompressionError::UnexpectedEof)? == 0 {
                        t += 255;
                        ip += 1;
                    }
                    t += 15 + (read_u8(&mut ip)? as usize);
                }
                let lit_len = t + 3;
                if ip + lit_len > src.len() {
                    return Err(CompressionError::UnexpectedEof);
                }
                if op + lit_len > out.len() {
                    return Err(CompressionError::OutputOverflow);
                }
                out[op..op + lit_len].copy_from_slice(&src[ip..ip + lit_len]);
                ip += lit_len;
                op += lit_len;

                t = read_u8(&mut ip)? as usize;
                if t < 16 {
                    let dist = 1 + 0x0800 + (t >> 2) + ((read_u8(&mut ip)? as usize) << 2);
                    copy_overlapping(out, &mut op, dist, 3)?;
                    state_match_done = true;
                }
            }
        }

        loop {
            if state_match_done {
                state_match_done = false;
            } else if t >= 64 {
                let dist = 1 + ((t >> 2) & 7) + ((read_u8(&mut ip)? as usize) << 3);
                let count = (t >> 5) + 1;
                copy_overlapping(out, &mut op, dist, count)?;
            } else if t >= 32 {
                let mut len = t & 31;
                if len == 0 {
                    while *src.get(ip).ok_or(CompressionError::UnexpectedEof)? == 0 {
                        len += 255;
                        ip += 1;
                    }
                    len += 31 + (read_u8(&mut ip)? as usize);
                }
                let w = read_u16(&mut ip)? as usize;
                let dist = 1 + (w >> 2);
                copy_overlapping(out, &mut op, dist, len + 2)?;
            } else if t >= 16 {
                let mut dist_base = (t & 8) << 11;
                let mut len = t & 7;
                if len == 0 {
                    while *src.get(ip).ok_or(CompressionError::UnexpectedEof)? == 0 {
                        len += 255;
                        ip += 1;
                    }
                    len += 7 + (read_u8(&mut ip)? as usize);
                }
                let w = read_u16(&mut ip)? as usize;
                dist_base += w >> 2;
                if dist_base == 0 {
                    return Ok(op);
                }
                let dist = dist_base + 0x4000;
                copy_overlapping(out, &mut op, dist, len + 2)?;
            } else {
                let dist = 1 + (t >> 2) + ((read_u8(&mut ip)? as usize) << 2);
                copy_overlapping(out, &mut op, dist, 2)?;
            }

            if ip < 2 {
                return Err(CompressionError::UnexpectedEof);
            }
            let tail = (src[ip - 2] & 3) as usize;
            if tail == 0 {
                break;
            }
            if ip + tail > src.len() {
                return Err(CompressionError::UnexpectedEof);
            }
            if op + tail > out.len() {
                return Err(CompressionError::OutputOverflow);
            }
            out[op..op + tail].copy_from_slice(&src[ip..ip + tail]);
            ip += tail;
            op += tail;
            t = read_u8(&mut ip)? as usize;
        }
    }
}

/// Minimal pure-Rust LZO1X encoder (literal + M3 run matches) for synthetic testing & tooling.
pub fn encode_lzo1x_simple(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + 16);
    if src.is_empty() {
        out.extend_from_slice(&[0x11, 0x00, 0x00]);
        return out;
    }

    let emit_lit_len = |out: &mut Vec<u8>, len: usize, first: bool| {
        if first && len <= 238 {
            out.push((len + 17) as u8);
        } else {
            let mut rem = len - 3;
            if rem <= 15 {
                out.push(rem as u8);
            } else {
                out.push(0);
                rem -= 15;
                while rem > 255 {
                    out.push(0);
                    rem -= 255;
                }
                out.push(rem as u8);
            }
        }
    };

    if src.len() < 4 {
        out.push((src.len() + 17) as u8);
        out.extend_from_slice(src);
        out.extend_from_slice(&[0x11, 0x00, 0x00]);
        return out;
    }

    let mut i = 0usize;
    let mut first = true;
    while i < src.len() {
        let mut lit_end = i;
        while lit_end < src.len() {
            if lit_end - i >= 4 && lit_end + 4 <= src.len() {
                let prev = src[lit_end - 1];
                if src[lit_end] == prev
                    && src[lit_end + 1] == prev
                    && src[lit_end + 2] == prev
                    && src[lit_end + 3] == prev
                {
                    break;
                }
            }
            lit_end += 1;
        }
        let lit_len = lit_end - i;
        emit_lit_len(&mut out, lit_len, first);
        out.extend_from_slice(&src[i..lit_end]);
        first = false;
        i = lit_end;

        if i < src.len() && i > 0 {
            let prev = src[i - 1];
            let mut run = 0usize;
            while i + run < src.len() && src[i + run] == prev {
                run += 1;
            }
            if run >= 4 {
                let mut mlen = run - 2;
                if mlen <= 31 {
                    out.push(0x20 | (mlen as u8));
                } else {
                    out.push(0x20);
                    mlen -= 31;
                    while mlen > 255 {
                        out.push(0);
                        mlen -= 255;
                    }
                    out.push(mlen as u8);
                }
                i += run;
                let remaining = src.len() - i;
                let tail = if remaining < 4 { remaining } else { 0 };
                let w = tail as u16;
                out.extend_from_slice(&w.to_le_bytes());
                if tail > 0 {
                    out.extend_from_slice(&src[i..i + tail]);
                    i += tail;
                }
            }
        }
    }

    out.extend_from_slice(&[0x11, 0x00, 0x00]);
    out
}

/// Decodes a chunked LZO1X stream (`[u16 comp_len, u16 uncomp_len, payload...]*`),
/// as used in Red Alert 2 / Yuri's Revenge `[IsoMapPack5]`.
pub fn decode_chunked_lzo1x(src: &[u8]) -> Result<Vec<u8>, CompressionError> {
    let mut out = Vec::new();
    let mut sp = 0usize;

    while sp + 4 <= src.len() {
        let comp_len = u16::from_le_bytes([src[sp], src[sp + 1]]) as usize;
        let uncomp_len = u16::from_le_bytes([src[sp + 2], src[sp + 3]]) as usize;
        sp += 4;
        if comp_len == 0 || uncomp_len == 0 {
            break;
        }
        if sp + comp_len > src.len() {
            return Err(CompressionError::UnexpectedEof);
        }
        let start = out.len();
        out.resize(start + uncomp_len, 0);
        let written = decode_lzo1x(&src[sp..sp + comp_len], &mut out[start..start + uncomp_len])?;
        out.truncate(start + written);
        sp += comp_len;
    }

    Ok(out)
}

/// Decodes Westwood Format2 (RLE-Zero) scanline used by TS/RA2 `.SHP` format 3 frames.
pub fn decode_rle_zero(src: &[u8], dest: &mut [u8]) -> usize {
    let mut sp = 0usize;
    let mut dp = 0usize;
    while sp < src.len() && dp < dest.len() {
        let b = src[sp];
        sp += 1;
        if b == 0 {
            if sp >= src.len() {
                break;
            }
            let run = src[sp] as usize;
            sp += 1;
            let end = (dp + run).min(dest.len());
            dest[dp..end].fill(0);
            dp = end;
        } else {
            dest[dp] = b;
            dp += 1;
        }
    }
    dp
}

/// Encodes a scanline into Westwood Format2 (RLE-Zero).
pub fn encode_rle_zero(row: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(row.len());
    let mut i = 0;
    while i < row.len() {
        if row[i] == 0 {
            let mut run = 0usize;
            while i + run < row.len() && row[i + run] == 0 && run < 255 {
                run += 1;
            }
            out.push(0);
            out.push(run as u8);
            i += run;
        } else {
            out.push(row[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lcw_roundtrip_and_invalid_backref() {
        let mut raw = vec![0u8; 4096];
        for (i, slot) in raw.iter_mut().enumerate() {
            *slot = if i % 64 < 40 { 7 } else { (i % 251) as u8 };
        }
        let encoded = encode_lcw(&raw);
        assert!(encoded.len() < raw.len());
        let mut decoded = vec![0u8; raw.len()];
        let n = decode_lcw(&encoded, &mut decoded, false).unwrap();
        assert_eq!(n, raw.len());
        assert_eq!(decoded, raw);

        // Short relative copy at dp == 0 must fail cleanly rather than panic
        let bad_lcw = [0x00u8, 0x05, 0x80];
        let mut out = [0u8; 16];
        assert!(matches!(
            decode_lcw(&bad_lcw, &mut out, false),
            Err(CompressionError::InvalidBackReference { .. })
        ));
    }

    #[test]
    fn test_lzo1x_roundtrip() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"RED ALERT 2 ISOMETRIC MAP PACK");
        raw.extend(core::iter::repeat_n(0x42u8, 300));
        raw.extend_from_slice(b"YURI REVENGE MENTAL OMEGA!");
        raw.extend(core::iter::repeat_n(0x00u8, 1024));
        raw.extend_from_slice(b"END");

        let encoded = encode_lzo1x_simple(&raw);
        assert!(encoded.len() < raw.len() / 5);
        let mut decoded = vec![0u8; raw.len()];
        let n = decode_lzo1x(&encoded, &mut decoded).unwrap();
        assert_eq!(n, raw.len());
        assert_eq!(decoded, raw);
    }

    #[test]
    fn test_rle_zero_roundtrip() {
        let row = [0, 0, 0, 0, 12, 34, 0, 0, 99, 0, 0, 0];
        let enc = encode_rle_zero(&row);
        let mut dec = [0xffu8; 12];
        let n = decode_rle_zero(&enc, &mut dec);
        assert_eq!(n, 12);
        assert_eq!(dec, row);
    }
}
