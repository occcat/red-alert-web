//! Pure-Rust Westwood `.PAL` (6-bit VGA 256-color palette) parser & GPU shading LUT generator.
//!
//! Each `.PAL` file is 768 bytes (`256 * 3`), storing 6-bit RGB channels in `0..=63`.
//! Expanding via `(c << 2) | (c >> 4)` maps `0 -> 0` and `63 -> 255`.

use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PalError {
    InvalidLength(usize),
}

impl fmt::Display for PalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength(n) => write!(f, "invalid PAL length {n} (expected >= 768 bytes)"),
        }
    }
}

impl std::error::Error for PalError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    /// 256 RGBA8 entries (index 0 is transparent `[0, 0, 0, 0]`).
    pub rgba: [[u8; 4]; 256],
}

impl Palette {
    pub const BYTE_LEN: usize = 768;
    pub const HOUSE_REMAP_START: usize = 16;
    pub const HOUSE_REMAP_END: usize = 31;

    /// Parses a standard 768-byte Westwood 6-bit VGA `.PAL` file.
    pub fn parse(data: &[u8]) -> Result<Self, PalError> {
        if data.len() < Self::BYTE_LEN {
            return Err(PalError::InvalidLength(data.len()));
        }
        let mut rgba = [[0u8; 4]; 256];
        for (i, slot) in rgba.iter_mut().enumerate() {
            let r6 = data[i * 3] & 0x3f;
            let g6 = data[i * 3 + 1] & 0x3f;
            let b6 = data[i * 3 + 2] & 0x3f;
            *slot = [
                (r6 << 2) | (r6 >> 4),
                (g6 << 2) | (g6 >> 4),
                (b6 << 2) | (b6 >> 4),
                if i == 0 { 0 } else { 255 },
            ];
        }
        Ok(Self { rgba })
    }

    /// Generates a synthetic RA2-like 6-bit `.PAL` buffer for testing.
    pub fn synthetic_bytes() -> [u8; 768] {
        let mut raw = [0u8; 768];
        for i in 1..256 {
            if (Self::HOUSE_REMAP_START..=Self::HOUSE_REMAP_END).contains(&i) {
                let ramp = (63 - (i - Self::HOUSE_REMAP_START) * 4) as u8;
                raw[i * 3] = ramp;
                raw[i * 3 + 1] = ramp / 8;
                raw[i * 3 + 2] = ramp / 8;
            } else {
                raw[i * 3] = ((i * 7) & 0x3f) as u8;
                raw[i * 3 + 1] = ((i * 13) & 0x3f) as u8;
                raw[i * 3 + 2] = ((i * 19) & 0x3f) as u8;
            }
        }
        raw
    }

    /// Applies a Westwood house color remap to indices `16..=31` using the base ramp brightness.
    pub fn with_house_color(&self, house_rgb: [u8; 3]) -> Self {
        let mut out = self.clone();
        for i in Self::HOUSE_REMAP_START..=Self::HOUSE_REMAP_END {
            let lum = u32::from(self.rgba[i][0]);
            out.rgba[i] = [
                ((u32::from(house_rgb[0]) * lum) / 255) as u8,
                ((u32::from(house_rgb[1]) * lum) / 255) as u8,
                ((u32::from(house_rgb[2]) * lum) / 255) as u8,
                255,
            ];
        }
        out
    }

    /// Builds a 256 x 32 RGBA8 GPU LUT texture encoding 32 ambient/tint lighting shade rows
    /// (`256 * 32 * 4 = 32 KiB` per palette).
    pub fn build_shading_lut_32(&self, tint_rgb: [f32; 3]) -> Vec<u8> {
        let mut lut = vec![0u8; 256 * 32 * 4];
        for shade in 0..32 {
            let intensity = 0.25 + (shade as f32 / 31.0) * 1.50;
            for (idx, c) in self.rgba.iter().enumerate() {
                let off = (shade * 256 + idx) * 4;
                lut[off] = (f32::from(c[0]) * intensity * tint_rgb[0]).clamp(0.0, 255.0) as u8;
                lut[off + 1] = (f32::from(c[1]) * intensity * tint_rgb[1]).clamp(0.0, 255.0) as u8;
                lut[off + 2] = (f32::from(c[2]) * intensity * tint_rgb[2]).clamp(0.0, 255.0) as u8;
                lut[off + 3] = c[3];
            }
        }
        lut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pal_6bit_expansion_and_lut() {
        let mut raw = Palette::synthetic_bytes();
        raw[3] = 63;
        raw[4] = 32;
        raw[5] = 0;
        let pal = Palette::parse(&raw).unwrap();
        assert_eq!(pal.rgba[0], [0, 0, 0, 0]);
        assert_eq!(pal.rgba[1], [255, 130, 0, 255]);

        let soviet = pal.with_house_color([220, 24, 24]);
        assert_eq!(soviet.rgba[16], [220, 24, 24, 255]);

        let lut = soviet.build_shading_lut_32([1.0, 1.0, 1.0]);
        assert_eq!(lut.len(), 256 * 32 * 4);
    }
}
