//! Pure-Rust ZSoft `.PCX` image decoder used by RA2/YR/MO loadscreens and cameos.
//!
//! Supports both 8-bit palette-indexed PCX (with 769-byte `0x0C` VGA palette trailer)
//! and 24-bit planar RGB PCX (`3` color planes × `8` bpp), with RLE decoding.

use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PcxError {
    TooShort,
    InvalidMagic(u8),
    UnsupportedFormat { bpp: u8, planes: u8, encoding: u8 },
    InvalidDimensions,
    MissingPalette,
    TruncatedPayload,
}

impl fmt::Display for PcxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "PCX buffer shorter than 128-byte header"),
            Self::InvalidMagic(m) => write!(f, "invalid PCX manufacturer byte 0x{m:02x}"),
            Self::UnsupportedFormat {
                bpp,
                planes,
                encoding,
            } => write!(
                f,
                "unsupported PCX format (bpp={bpp}, planes={planes}, encoding={encoding})"
            ),
            Self::InvalidDimensions => write!(f, "invalid PCX width or height"),
            Self::MissingPalette => write!(f, "8-bit PCX missing 0x0C 256-color palette trailer"),
            Self::TruncatedPayload => write!(f, "PCX RLE payload truncated before image end"),
        }
    }
}

impl std::error::Error for PcxError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcxImage {
    pub width: u32,
    pub height: u32,
    /// Decoded RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Preserved 8-bit palette indices when decoded from an 8-bit indexed PCX.
    pub indexed: Option<Vec<u8>>,
}

impl PcxImage {
    /// Parses a ZSoft `.PCX` byte slice into RGBA8 pixels.
    pub fn parse(data: &[u8]) -> Result<Self, PcxError> {
        if data.len() < 128 {
            return Err(PcxError::TooShort);
        }
        if data[0] != 0x0A {
            return Err(PcxError::InvalidMagic(data[0]));
        }
        let encoding = data[2];
        let bpp = data[3];
        let x_min = u16::from_le_bytes([data[4], data[5]]);
        let y_min = u16::from_le_bytes([data[6], data[7]]);
        let x_max = u16::from_le_bytes([data[8], data[9]]);
        let y_max = u16::from_le_bytes([data[10], data[11]]);
        let planes = data[65];
        let bytes_per_line = u16::from_le_bytes([data[66], data[67]]) as usize;

        if x_max < x_min || y_max < y_min || bytes_per_line == 0 {
            return Err(PcxError::InvalidDimensions);
        }
        let width = u32::from(x_max - x_min) + 1;
        let height = u32::from(y_max - y_min) + 1;
        if width > 8192 || height > 8192 || bytes_per_line < width as usize {
            return Err(PcxError::InvalidDimensions);
        }
        if (encoding != 0 && encoding != 1) || bpp != 8 || (planes != 1 && planes != 3) {
            return Err(PcxError::UnsupportedFormat {
                bpp,
                planes,
                encoding,
            });
        }

        let scanline_stride = bytes_per_line
            .checked_mul(usize::from(planes))
            .ok_or(PcxError::InvalidDimensions)?;
        let pixel_end = if planes == 1 {
            if data.len() < 128 + 769 || data[data.len() - 769] != 0x0C {
                return Err(PcxError::MissingPalette);
            }
            data.len() - 769
        } else {
            data.len()
        };

        let payload = &data[128..pixel_end];
        let total_decoded = scanline_stride
            .checked_mul(height as usize)
            .ok_or(PcxError::InvalidDimensions)?;
        let mut decoded = Vec::with_capacity(total_decoded);

        if encoding == 0 {
            if payload.len() < total_decoded {
                return Err(PcxError::TruncatedPayload);
            }
            decoded.extend_from_slice(&payload[..total_decoded]);
        } else {
            let mut sp = 0usize;
            while decoded.len() < total_decoded {
                let b = *payload.get(sp).ok_or(PcxError::TruncatedPayload)?;
                sp += 1;
                if (b & 0xC0) == 0xC0 {
                    let count = usize::from(b & 0x3F);
                    let val = *payload.get(sp).ok_or(PcxError::TruncatedPayload)?;
                    sp += 1;
                    let take = count.min(total_decoded - decoded.len());
                    decoded.resize(decoded.len() + take, val);
                } else {
                    decoded.push(b);
                }
            }
        }

        let w = width as usize;
        let h = height as usize;
        let mut rgba = Vec::with_capacity(w * h * 4);
        let indexed = if planes == 1 {
            let pal = &data[data.len() - 768..];
            let mut idx_buf = Vec::with_capacity(w * h);
            for row in 0..h {
                let row_slice = &decoded[row * scanline_stride..row * scanline_stride + w];
                for &idx in row_slice {
                    idx_buf.push(idx);
                    let p = usize::from(idx) * 3;
                    rgba.push(pal[p]);
                    rgba.push(pal[p + 1]);
                    rgba.push(pal[p + 2]);
                    rgba.push(255);
                }
            }
            Some(idx_buf)
        } else {
            for row in 0..h {
                let base = row * scanline_stride;
                let r_plane = &decoded[base..base + w];
                let g_plane = &decoded[base + bytes_per_line..base + bytes_per_line + w];
                let b_plane = &decoded[base + bytes_per_line * 2..base + bytes_per_line * 2 + w];
                for x in 0..w {
                    rgba.push(r_plane[x]);
                    rgba.push(g_plane[x]);
                    rgba.push(b_plane[x]);
                    rgba.push(255);
                }
            }
            None
        };

        Ok(Self {
            width,
            height,
            rgba,
            indexed,
        })
    }

    /// Builds a valid synthetic 8-bit RLE-encoded `.PCX` file for tests.
    pub fn build_synthetic_8bit(width: u16, height: u16) -> Vec<u8> {
        let mut hdr = [0u8; 128];
        hdr[0] = 0x0A;
        hdr[1] = 5;
        hdr[2] = 1; // RLE
        hdr[3] = 8; // 8 bpp
        hdr[8..10].copy_from_slice(&(width.saturating_sub(1)).to_le_bytes());
        hdr[10..12].copy_from_slice(&(height.saturating_sub(1)).to_le_bytes());
        hdr[65] = 1; // 1 plane
        let bpl = (width + (width & 1)).max(2);
        hdr[66..68].copy_from_slice(&bpl.to_le_bytes());

        let mut out = Vec::with_capacity(128 + usize::from(bpl) * usize::from(height) + 769);
        out.extend_from_slice(&hdr);

        for y in 0..height {
            let mut row = vec![0u8; usize::from(bpl)];
            for (x, slot) in row.iter_mut().enumerate().take(usize::from(width)) {
                *slot = ((x / 4 + usize::from(y)) & 0xFF) as u8;
            }
            let mut i = 0usize;
            while i < row.len() {
                let v = row[i];
                let mut run = 1usize;
                while i + run < row.len() && row[i + run] == v && run < 63 {
                    run += 1;
                }
                if run > 1 || (v & 0xC0) == 0xC0 {
                    out.push(0xC0 | (run as u8));
                    out.push(v);
                } else {
                    out.push(v);
                }
                i += run;
            }
        }

        out.push(0x0C);
        for i in 0..256usize {
            out.push((i & 0xFF) as u8);
            out.push(((i * 3) & 0xFF) as u8);
            out.push(((255 - i) & 0xFF) as u8);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pcx_8bit_rle_roundtrip() {
        let raw = PcxImage::build_synthetic_8bit(60, 48);
        let img = PcxImage::parse(&raw).unwrap();
        assert_eq!(img.width, 60);
        assert_eq!(img.height, 48);
        assert_eq!(img.rgba.len(), 60 * 48 * 4);
        let idx = img.indexed.as_ref().unwrap();
        assert_eq!(idx[0], 0);
        assert_eq!(idx[4], 1);
        assert_eq!(&img.rgba[0..4], &[0, 0, 255, 255]);
    }
}
