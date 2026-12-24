//! Pure-Rust Westwood TS/RA2 `.SHP` sprite decoder, tight bounding-box trimmer,
//! and R8 Texture2DArray atlas shelf packer.

use core::fmt;

use crate::compression::{decode_rle_zero, encode_rle_zero};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShpError {
    TooShort,
    InvalidMagic(u16),
    FrameOutOfBounds(usize),
}

impl fmt::Display for ShpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "SHP buffer too short"),
            Self::InvalidMagic(m) => write!(f, "invalid TS/RA2 SHP magic 0x{m:04x} (expected 0)"),
            Self::FrameOutOfBounds(i) => write!(f, "SHP frame {i} payload out of bounds"),
        }
    }
}

impl std::error::Error for ShpError {}

#[derive(Debug, Clone)]
pub struct ShpFrame {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub flags: u8,
    pub radar_color: [u8; 4],
    pub offset: u32,
    pub is_shadow: bool,
    /// Decoded 8-bit palette-indexed pixels (`width * height` bytes; empty if null frame).
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimmedFrame {
    pub trim_x: u16,
    pub trim_y: u16,
    pub trim_w: u16,
    pub trim_h: u16,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ShpFile {
    pub canvas_width: u16,
    pub canvas_height: u16,
    pub frames: Vec<ShpFrame>,
}

impl ShpFrame {
    /// Trims all surrounding transparent (`0x00`) rows/columns to eliminate wasted VRAM.
    pub fn trim(&self) -> TrimmedFrame {
        let w = self.width as usize;
        let h = self.height as usize;
        if w == 0 || h == 0 || self.pixels.len() < w.saturating_mul(h) {
            return TrimmedFrame {
                trim_x: self.x,
                trim_y: self.y,
                trim_w: 0,
                trim_h: 0,
                pixels: Vec::new(),
            };
        }

        let mut min_x = w;
        let mut min_y = h;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        let mut any = false;

        for row in 0..h {
            let row_slice = &self.pixels[row * w..(row + 1) * w];
            for (col, &px) in row_slice.iter().enumerate() {
                if px != 0 {
                    any = true;
                    min_x = min_x.min(col);
                    max_x = max_x.max(col);
                    min_y = min_y.min(row);
                    max_y = max_y.max(row);
                }
            }
        }

        if !any {
            return TrimmedFrame {
                trim_x: self.x,
                trim_y: self.y,
                trim_w: 0,
                trim_h: 0,
                pixels: Vec::new(),
            };
        }

        let tw = max_x - min_x + 1;
        let th = max_y - min_y + 1;
        let mut out = Vec::with_capacity(tw * th);
        for row in min_y..=max_y {
            out.extend_from_slice(&self.pixels[row * w + min_x..row * w + max_x + 1]);
        }

        TrimmedFrame {
            trim_x: self.x.saturating_add(min_x as u16),
            trim_y: self.y.saturating_add(min_y as u16),
            trim_w: tw as u16,
            trim_h: th as u16,
            pixels: out,
        }
    }
}

impl ShpFile {
    /// Parses a TS/RA2 `.SHP` file from a byte slice.
    pub fn parse(data: &[u8]) -> Result<Self, ShpError> {
        if data.len() < 8 {
            return Err(ShpError::TooShort);
        }
        let magic = u16::from_le_bytes([data[0], data[1]]);
        if magic != 0 {
            return Err(ShpError::InvalidMagic(magic));
        }
        let canvas_width = u16::from_le_bytes([data[2], data[3]]);
        let canvas_height = u16::from_le_bytes([data[4], data[5]]);
        let frame_count = u16::from_le_bytes([data[6], data[7]]) as usize;

        let header_end = 8usize
            .checked_add(frame_count.saturating_mul(24))
            .ok_or(ShpError::TooShort)?;
        if header_end > data.len() {
            return Err(ShpError::TooShort);
        }

        let mut frames = Vec::with_capacity(frame_count);
        for i in 0..frame_count {
            let h = 8 + i * 24;
            let x = u16::from_le_bytes([data[h], data[h + 1]]);
            let y = u16::from_le_bytes([data[h + 2], data[h + 3]]);
            let width = u16::from_le_bytes([data[h + 4], data[h + 5]]);
            let height = u16::from_le_bytes([data[h + 6], data[h + 7]]);
            let flags = data[h + 8];
            let radar_color = [data[h + 12], data[h + 13], data[h + 14], data[h + 15]];
            let offset =
                u32::from_le_bytes([data[h + 20], data[h + 21], data[h + 22], data[h + 23]]);

            let mut pixels = Vec::new();
            if offset != 0 && width > 0 && height > 0 {
                let mut pos = offset as usize;
                let w = width as usize;
                let hh = height as usize;
                if pos > data.len() {
                    return Err(ShpError::FrameOutOfBounds(i));
                }
                let needed = w.checked_mul(hh).ok_or(ShpError::FrameOutOfBounds(i))?;
                pixels.resize(needed, 0);

                let comp = flags & 0x03;
                if comp == 3 {
                    for row in 0..hh {
                        if pos + 2 > data.len() {
                            return Err(ShpError::FrameOutOfBounds(i));
                        }
                        let row_len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                        if row_len < 2 || pos + row_len > data.len() {
                            return Err(ShpError::FrameOutOfBounds(i));
                        }
                        let payload = &data[pos + 2..pos + row_len];
                        decode_rle_zero(payload, &mut pixels[row * w..(row + 1) * w]);
                        pos += row_len;
                    }
                } else if comp == 2 {
                    for row in 0..hh {
                        if pos + 2 > data.len() {
                            return Err(ShpError::FrameOutOfBounds(i));
                        }
                        let row_len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                        if row_len < 2 || pos + row_len > data.len() {
                            return Err(ShpError::FrameOutOfBounds(i));
                        }
                        let copy_len = (row_len - 2).min(w);
                        pixels[row * w..row * w + copy_len]
                            .copy_from_slice(&data[pos + 2..pos + 2 + copy_len]);
                        pos += row_len;
                    }
                } else {
                    if pos + needed > data.len() {
                        return Err(ShpError::FrameOutOfBounds(i));
                    }
                    pixels.copy_from_slice(&data[pos..pos + needed]);
                }
            }

            frames.push(ShpFrame {
                x,
                y,
                width,
                height,
                flags,
                radar_color,
                offset,
                is_shadow: false,
                pixels,
            });
        }

        if frame_count >= 2 && (frame_count & 1) == 0 {
            let half = frame_count / 2;
            let second_half_is_shadow = frames[half..].iter().any(|f| !f.pixels.is_empty())
                && frames[half..]
                    .iter()
                    .all(|f| f.pixels.iter().all(|&p| p <= 1));
            if second_half_is_shadow {
                for f in &mut frames[half..] {
                    f.is_shadow = true;
                }
            }
        }

        Ok(Self {
            canvas_width,
            canvas_height,
            frames,
        })
    }

    /// Computes total raw canvas pixels vs stored bbox pixels vs tight trimmed pixels.
    pub fn trim_stats(&self) -> (usize, usize, usize) {
        let canvas_px =
            (self.canvas_width as usize) * (self.canvas_height as usize) * self.frames.len();
        let stored_bbox_px: usize = self
            .frames
            .iter()
            .map(|f| (f.width as usize) * (f.height as usize))
            .sum();
        let trimmed_px: usize = self
            .frames
            .iter()
            .map(|f| {
                let t = f.trim();
                (t.trim_w as usize) * (t.trim_h as usize)
            })
            .sum();
        (canvas_px, stored_bbox_px, trimmed_px)
    }

    /// Builds a valid synthetic TS/RA2 `.SHP` (format 3 RLE-Zero + shadow half) for tests.
    pub fn build_synthetic(canvas_w: u16, canvas_h: u16, body_frames: u16) -> Vec<u8> {
        let total_frames = body_frames * 2;
        let mut frame_blobs: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::new();

        for i in 0..total_frames {
            let is_shadow = i >= body_frames;
            let w = (canvas_w / 3).max(8);
            let h = (canvas_h / 3).max(8);
            let x = (canvas_w - w) / 2;
            let y = (canvas_h - h) / 2;

            let mut encoded = Vec::new();
            for row in 0..h {
                let mut scanline = vec![0u8; w as usize];
                for col in 0..w {
                    let dx = i32::from(col) - (i32::from(w) / 2);
                    let dy = i32::from(row) - (i32::from(h) / 2);
                    let rx = (i32::from(w) / 3).max(2);
                    let ry = (i32::from(h) / 3).max(2);
                    if dx * dx * ry * ry + dy * dy * rx * rx <= rx * rx * ry * ry {
                        scanline[col as usize] = if is_shadow {
                            1
                        } else {
                            16 + (((col + row + i) % 16) as u8)
                        };
                    }
                }
                let rle = encode_rle_zero(&scanline);
                let len_with_hdr = (rle.len() + 2) as u16;
                encoded.extend_from_slice(&len_with_hdr.to_le_bytes());
                encoded.extend_from_slice(&rle);
            }
            frame_blobs.push((x, y, w, h, encoded));
        }

        let header_size = 8 + (total_frames as usize) * 24;
        let mut out = Vec::with_capacity(header_size + 4096);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&canvas_w.to_le_bytes());
        out.extend_from_slice(&canvas_h.to_le_bytes());
        out.extend_from_slice(&total_frames.to_le_bytes());

        let mut cur_offset = header_size as u32;
        for (x, y, w, h, blob) in &frame_blobs {
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.extend_from_slice(&w.to_le_bytes());
            out.extend_from_slice(&h.to_le_bytes());
            out.push(3);
            out.extend_from_slice(&[0u8; 11]);
            out.extend_from_slice(&cur_offset.to_le_bytes());
            cur_offset += blob.len() as u32;
        }
        for (_, _, _, _, blob) in frame_blobs {
            out.extend_from_slice(&blob);
        }
        out
    }
}

/// Packed placement inside a 2D Texture2DArray R8 atlas page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasPlacement {
    pub layer: u16,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

/// Fast shelf-packing R8 Texture2DArray atlas builder for GPU-driven instanced sprite rendering.
pub struct R8AtlasPacker {
    pub page_size: u16,
    pub pages: Vec<Vec<u8>>,
    cur_x: u16,
    cur_y: u16,
    shelf_h: u16,
    used_pixels: usize,
}

impl R8AtlasPacker {
    pub fn new(page_size: u16) -> Self {
        let cap = usize::from(page_size) * usize::from(page_size);
        Self {
            page_size,
            pages: vec![vec![0u8; cap]],
            cur_x: 0,
            cur_y: 0,
            shelf_h: 0,
            used_pixels: 0,
        }
    }

    pub fn pack(&mut self, w: u16, h: u16, pixels: &[u8]) -> Option<AtlasPlacement> {
        let wu = usize::from(w);
        let hu = usize::from(h);
        if w == 0 || h == 0 || w > self.page_size || h > self.page_size || pixels.len() < wu * hu {
            return None;
        }
        let pad_w = w.saturating_add(1).min(self.page_size);
        let pad_h = h.saturating_add(1).min(self.page_size);

        if self.cur_x.saturating_add(pad_w) > self.page_size {
            self.cur_x = 0;
            self.cur_y = self.cur_y.saturating_add(self.shelf_h);
            self.shelf_h = 0;
        }
        if self.cur_y.saturating_add(pad_h) > self.page_size {
            let cap = usize::from(self.page_size) * usize::from(self.page_size);
            self.pages.push(vec![0u8; cap]);
            self.cur_x = 0;
            self.cur_y = 0;
            self.shelf_h = 0;
        }

        let layer = self.pages.len().checked_sub(1)? as u16;
        let x = self.cur_x;
        let y = self.cur_y;
        let page = self.pages.last_mut()?;
        let stride = usize::from(self.page_size);

        for row in 0..hu {
            let dst_off = (usize::from(y) + row) * stride + usize::from(x);
            let src_off = row * wu;
            page[dst_off..dst_off + wu].copy_from_slice(&pixels[src_off..src_off + wu]);
        }

        self.cur_x = self.cur_x.saturating_add(pad_w);
        self.shelf_h = self.shelf_h.max(pad_h);
        self.used_pixels += wu * hu;

        Some(AtlasPlacement { layer, x, y, w, h })
    }

    pub fn total_vram_bytes(&self) -> usize {
        self.pages.len() * usize::from(self.page_size) * usize::from(self.page_size)
    }

    pub fn occupancy(&self) -> f64 {
        let cap = self.total_vram_bytes();
        if cap == 0 {
            0.0
        } else {
            self.used_pixels as f64 / cap as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shp_ts_parse_trim_and_atlas() {
        let raw = ShpFile::build_synthetic(128, 128, 16);
        let shp = ShpFile::parse(&raw).unwrap();
        assert_eq!(shp.canvas_width, 128);
        assert_eq!(shp.frames.len(), 32);
        assert!(!shp.frames[0].is_shadow);
        assert!(shp.frames[16].is_shadow);

        let (canvas_px, bbox_px, trimmed_px) = shp.trim_stats();
        assert!(trimmed_px < bbox_px);
        assert!(trimmed_px * 10 < canvas_px);

        let mut packer = R8AtlasPacker::new(512);
        for f in &shp.frames {
            let t = f.trim();
            if t.trim_w > 0 && t.trim_h > 0 {
                assert!(packer.pack(t.trim_w, t.trim_h, &t.pixels).is_some());
            }
        }
        assert_eq!(packer.pages.len(), 1);
    }
}
