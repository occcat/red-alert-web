//! Pure-Rust Westwood TS/RA2 `.TMP` isometric terrain tile decoder.
//!
//! Decodes 60x30 (RA2/YR/MO) or 48x24 (TS) diamond tiles, optional Z-depth buffers,
//! optional cliff/overhang extra image & extra Z-depth rectangles, height/ramp/terrain
//! metadata, and radar left/right RGB colors.

use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmpError {
    TooShort,
    InvalidDimensions,
    TileOutOfBounds(usize),
}

impl fmt::Display for TmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "TMP buffer too short"),
            Self::InvalidDimensions => write!(f, "invalid TMP template or tile dimensions"),
            Self::TileOutOfBounds(i) => write!(f, "TMP sub-tile {i} out of bounds"),
        }
    }
}

impl std::error::Error for TmpError {}

#[derive(Debug, Clone)]
pub struct TmpTile {
    pub x: i32,
    pub y: i32,
    pub extra_x: i32,
    pub extra_y: i32,
    pub extra_width: u32,
    pub extra_height: u32,
    pub flags: u32,
    pub height: u8,
    pub terrain_type: u8,
    pub ramp_type: u8,
    pub radar_left: [u8; 3],
    pub radar_right: [u8; 3],
    /// Unpacked rectangular (`tile_width * tile_height`) isometric diamond palette indices.
    pub diamond_pixels: Vec<u8>,
    /// Optional unpacked Z-depth buffer (`tile_width * tile_height`).
    pub z_data: Option<Vec<u8>>,
    /// Optional extra cliff/overhang pixels (`extra_width * extra_height`).
    pub extra_pixels: Option<Vec<u8>>,
    /// Optional extra Z-depth (`extra_width * extra_height`).
    pub extra_z_data: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct TmpFile {
    pub template_width: u32,
    pub template_height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tiles: Vec<Option<TmpTile>>,
}

impl TmpFile {
    /// Returns exact byte count of a packed isometric diamond (`tile_w * tile_h / 2`, e.g. 900B for 60x30).
    pub const fn diamond_byte_len(tile_w: u32, tile_h: u32) -> usize {
        ((tile_w as usize) * (tile_h as usize)) / 2
    }

    pub fn parse(data: &[u8]) -> Result<Self, TmpError> {
        if data.len() < 16 {
            return Err(TmpError::TooShort);
        }
        let template_width = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let template_height = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        let tile_width = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
        let tile_height = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);

        if template_width == 0
            || template_height == 0
            || template_width > 64
            || template_height > 64
            || tile_width == 0
            || tile_height == 0
            || (tile_width & 3) != 0
            || (tile_height & 1) != 0
        {
            return Err(TmpError::InvalidDimensions);
        }

        let count = (template_width * template_height) as usize;
        let idx_end = 16 + count * 4;
        if idx_end > data.len() {
            return Err(TmpError::TooShort);
        }

        let diamond_bytes = Self::diamond_byte_len(tile_width, tile_height);
        let mut tiles = Vec::with_capacity(count);

        for i in 0..count {
            let off_pos = 16 + i * 4;
            let offset = u32::from_le_bytes([
                data[off_pos],
                data[off_pos + 1],
                data[off_pos + 2],
                data[off_pos + 3],
            ]) as usize;

            if offset == 0 {
                tiles.push(None);
                continue;
            }
            if offset.saturating_add(52).saturating_add(diamond_bytes) > data.len() {
                return Err(TmpError::TileOutOfBounds(i));
            }

            let h = &data[offset..offset + 52];
            let x = i32::from_le_bytes([h[0], h[1], h[2], h[3]]);
            let y = i32::from_le_bytes([h[4], h[5], h[6], h[7]]);
            let extra_x = i32::from_le_bytes([h[20], h[21], h[22], h[23]]);
            let extra_y = i32::from_le_bytes([h[24], h[25], h[26], h[27]]);
            let extra_width = u32::from_le_bytes([h[28], h[29], h[30], h[31]]);
            let extra_height = u32::from_le_bytes([h[32], h[33], h[34], h[35]]);
            let flags = u32::from_le_bytes([h[36], h[37], h[38], h[39]]);
            let height = h[40];
            let terrain_type = h[41];
            let ramp_type = h[42];
            let radar_left = [h[43], h[44], h[45]];
            let radar_right = [h[46], h[47], h[48]];

            let mut cursor = offset + 52;
            let diamond_pixels = unpack_diamond(
                &data[cursor..cursor + diamond_bytes],
                tile_width as usize,
                tile_height as usize,
            );
            cursor += diamond_bytes;

            let has_z = (flags & 0x02) != 0;
            let z_data = if has_z && cursor.saturating_add(diamond_bytes) <= data.len() {
                let z = unpack_diamond(
                    &data[cursor..cursor + diamond_bytes],
                    tile_width as usize,
                    tile_height as usize,
                );
                cursor += diamond_bytes;
                Some(z)
            } else {
                None
            };

            let has_extra = (flags & 0x01) != 0 && extra_width > 0 && extra_height > 0;
            let extra_len = (extra_width as usize).saturating_mul(extra_height as usize);
            let extra_pixels = if has_extra && cursor.saturating_add(extra_len) <= data.len() {
                let ep = data[cursor..cursor + extra_len].to_vec();
                cursor += extra_len;
                Some(ep)
            } else {
                None
            };

            let extra_z_data =
                if has_extra && has_z && cursor.saturating_add(extra_len) <= data.len() {
                    Some(data[cursor..cursor + extra_len].to_vec())
                } else {
                    None
                };

            tiles.push(Some(TmpTile {
                x,
                y,
                extra_x,
                extra_y,
                extra_width,
                extra_height,
                flags,
                height,
                terrain_type,
                ramp_type,
                radar_left,
                radar_right,
                diamond_pixels,
                z_data,
                extra_pixels,
                extra_z_data,
            }));
        }

        Ok(Self {
            template_width,
            template_height,
            tile_width,
            tile_height,
            tiles,
        })
    }

    /// Builds a valid synthetic RA2 60x30 isometric `.TMP` (with cliff extra data + Z-buffer).
    pub fn build_synthetic(template_w: u32, template_h: u32) -> Vec<u8> {
        let tile_w = 60u32;
        let tile_h = 30u32;
        let diamond_len = Self::diamond_byte_len(tile_w, tile_h);
        let count = (template_w * template_h) as usize;
        let extra_w = 24u32;
        let extra_h = 16u32;
        let extra_len = (extra_w * extra_h) as usize;

        let tile_block_size = 52 + diamond_len * 2 + extra_len * 2;
        let first_offset = (16 + count * 4) as u32;

        let mut out = Vec::with_capacity(first_offset as usize + count * tile_block_size);
        out.extend_from_slice(&template_w.to_le_bytes());
        out.extend_from_slice(&template_h.to_le_bytes());
        out.extend_from_slice(&tile_w.to_le_bytes());
        out.extend_from_slice(&tile_h.to_le_bytes());

        for i in 0..count {
            let off = first_offset + (i * tile_block_size) as u32;
            out.extend_from_slice(&off.to_le_bytes());
        }

        for i in 0..count {
            let mut hdr = [0u8; 52];
            let z_off = (52 + diamond_len) as u32;
            let extra_off = (52 + diamond_len * 2) as u32;
            let extra_z_off = (52 + diamond_len * 2 + extra_len) as u32;
            hdr[8..12].copy_from_slice(&extra_off.to_le_bytes());
            hdr[12..16].copy_from_slice(&z_off.to_le_bytes());
            hdr[16..20].copy_from_slice(&extra_z_off.to_le_bytes());
            hdr[20..24].copy_from_slice(&18i32.to_le_bytes());
            hdr[24..28].copy_from_slice(&(-8i32).to_le_bytes());
            hdr[28..32].copy_from_slice(&extra_w.to_le_bytes());
            hdr[32..36].copy_from_slice(&extra_h.to_le_bytes());
            hdr[36..40].copy_from_slice(&0x03u32.to_le_bytes());
            hdr[40] = (i & 3) as u8;
            hdr[41] = 1;
            hdr[42] = 0;
            hdr[43..46].copy_from_slice(&[64, 148, 48]);
            hdr[46..49].copy_from_slice(&[58, 136, 42]);
            out.extend_from_slice(&hdr);

            for b in 0..diamond_len {
                out.push(((b + i * 7) % 240 + 1) as u8);
            }
            for b in 0..diamond_len {
                out.push((b % 31) as u8);
            }
            for b in 0..extra_len {
                out.push(((b % 64) + 32) as u8);
            }
            for b in 0..extra_len {
                out.push((b % 24) as u8);
            }
        }
        out
    }
}

fn unpack_diamond(packed: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    let mut sp = 0usize;
    let mut row_w = 4usize;
    let half_h = h / 2;
    for row in 0..h {
        let cur_w = row_w.min(w);
        let start_x = (w - cur_w) / 2;
        if sp + cur_w <= packed.len() {
            out[row * w + start_x..row * w + start_x + cur_w]
                .copy_from_slice(&packed[sp..sp + cur_w]);
        }
        sp += cur_w;
        if row + 1 < half_h {
            row_w += 4;
        } else if row + 1 > half_h {
            row_w = row_w.saturating_sub(4).max(4);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tmp_ra2_60x30_parse() {
        let raw = TmpFile::build_synthetic(2, 2);
        let tmp = TmpFile::parse(&raw).unwrap();
        assert_eq!(tmp.tile_width, 60);
        assert_eq!(tmp.tile_height, 30);
        assert_eq!(tmp.tiles.len(), 4);
        let t0 = tmp.tiles[0].as_ref().unwrap();
        assert_eq!(t0.diamond_pixels.len(), 60 * 30);
        assert!(t0.z_data.is_some());
        assert_eq!(t0.extra_pixels.as_ref().unwrap().len(), 24 * 16);
        assert!(t0.extra_z_data.is_some());
        assert_eq!(t0.radar_left, [64, 148, 48]);
        assert_eq!(t0.radar_right, [58, 136, 42]);
    }
}
