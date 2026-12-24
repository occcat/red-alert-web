//! Shelf-based `2048 × 2048 × N` `R8Uint` `Texture2DArray` atlas packer with tight bounding-box
//! trimming, offset preservation, and LRU page eviction.

use crate::error::RenderError;
use crate::instance::{MAX_ATLAS_LAYER, MAX_INSTANCE_DIM};

/// Default GPU `R8Uint` texture array page side length (`2048 × 2048` = `4 MiB`/page).
pub const DEFAULT_ATLAS_PAGE_SIZE: u16 = 2048;
/// Default maximum resident pages (`16` × `4 MiB` = `64 MiB` VRAM cap).
pub const DEFAULT_MAX_ATLAS_PAGES: u16 = 16;

/// Decoupled R8 palette-indexed sprite input accepted by `ra-render` without depending on
/// concrete `ra-formats` parser types.
#[derive(Clone, Copy, Debug)]
pub struct R8SpriteInput<'a> {
    /// Original full frame canvas width in pixels.
    pub canvas_width: u16,
    /// Original full frame canvas height in pixels.
    pub canvas_height: u16,
    /// Top-left X offset of this pixel rect inside the full canvas (or anchor space).
    pub offset_x: i16,
    /// Top-left Y offset of this pixel rect inside the full canvas (or anchor space).
    pub offset_y: i16,
    /// Width of `pixels` in texels.
    pub width: u16,
    /// Height of `pixels` in texels.
    pub height: u16,
    /// Row-major `width * height` 8-bit palette indices (`0` = transparent).
    pub pixels: &'a [u8],
}

/// Tightly trimmed R8 sprite with transparent `0x00` borders stripped and anchor offsets preserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrimmedR8Sprite {
    pub offset_x: i16,
    pub offset_y: i16,
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

/// Computes the minimal non-zero (`pixel != 0`) bounding box of an R8 sprite while preserving
/// its exact screen-space offset relative to the original canvas/anchor.
pub fn trim_r8_sprite(input: &R8SpriteInput<'_>) -> Result<TrimmedR8Sprite, RenderError> {
    let w = input.width as usize;
    let h = input.height as usize;
    let expected = w.saturating_mul(h);
    if input.pixels.len() != expected {
        return Err(RenderError::SpriteBufferMismatch {
            width: input.width,
            height: input.height,
            actual_len: input.pixels.len(),
        });
    }
    if w == 0 || h == 0 {
        return Ok(TrimmedR8Sprite {
            offset_x: input.offset_x,
            offset_y: input.offset_y,
            width: 0,
            height: 0,
            pixels: Vec::new(),
        });
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut found = false;

    for row in 0..h {
        let row_slice = &input.pixels[row * w..(row + 1) * w];
        for (col, &px) in row_slice.iter().enumerate() {
            if px != 0 {
                found = true;
                min_x = min_x.min(col);
                max_x = max_x.max(col);
                min_y = min_y.min(row);
                max_y = max_y.max(row);
            }
        }
    }

    if !found {
        return Ok(TrimmedR8Sprite {
            offset_x: input.offset_x,
            offset_y: input.offset_y,
            width: 0,
            height: 0,
            pixels: Vec::new(),
        });
    }

    let trim_w = max_x - min_x + 1;
    let trim_h = max_y - min_y + 1;
    let mut out = Vec::with_capacity(trim_w * trim_h);
    for row in min_y..=max_y {
        let start = row * w + min_x;
        out.extend_from_slice(&input.pixels[start..start + trim_w]);
    }

    Ok(TrimmedR8Sprite {
        offset_x: input.offset_x.saturating_add(min_x as i16),
        offset_y: input.offset_y.saturating_add(min_y as i16),
        width: trim_w as u16,
        height: trim_h as u16,
        pixels: out,
    })
}

/// Allocated rectangle inside an `R8AtlasPacker` page.
///
/// Carries `generation` so callers can detect whether the backing page was LRU-evicted
/// and safely re-pack on demand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AtlasRegion {
    pub layer: u16,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    /// Tight-bbox draw offset relative to the sprite's canvas origin.
    pub offset_x: i16,
    /// Tight-bbox draw offset relative to the sprite's canvas origin.
    pub offset_y: i16,
    /// Page generation counter captured at allocation time.
    pub generation: u32,
}

impl AtlasRegion {
    /// Empty region used for fully transparent frames.
    pub const EMPTY: Self = Self {
        layer: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        offset_x: 0,
        offset_y: 0,
        generation: 0,
    };

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[derive(Clone, Debug)]
struct Shelf {
    y: u16,
    height: u16,
    cursor_x: u16,
}

#[derive(Clone, Debug)]
struct AtlasPage {
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    next_shelf_y: u16,
    used_pixels: usize,
    last_used_frame: u64,
    generation: u32,
    pinned: bool,
    dirty: bool,
}

impl AtlasPage {
    fn new(page_size: u16, frame_index: u64, generation: u32) -> Self {
        let len = (page_size as usize) * (page_size as usize);
        Self {
            pixels: vec![0u8; len],
            shelves: Vec::new(),
            next_shelf_y: 0,
            used_pixels: 0,
            last_used_frame: frame_index,
            generation,
            pinned: false,
            dirty: true,
        }
    }

    fn reset_for_eviction(&mut self, frame_index: u64) {
        self.pixels.fill(0);
        self.shelves.clear();
        self.next_shelf_y = 0;
        self.used_pixels = 0;
        self.last_used_frame = frame_index;
        self.generation = self.generation.wrapping_add(1).max(1);
        self.dirty = true;
    }

    /// Best-fit shelf allocator with a 1-texel gutter to eliminate edge bleed.
    fn try_allocate(&mut self, page_size: u16, w: u16, h: u16) -> Option<(u16, u16)> {
        let pad_w = w.saturating_add(1).min(page_size);
        let pad_h = h.saturating_add(1).min(page_size);

        // Prefer an existing shelf whose height closely matches `pad_h` (at most 2x taller).
        let mut best_idx: Option<usize> = None;
        let mut best_waste = u16::MAX;
        for (i, shelf) in self.shelves.iter().enumerate() {
            if shelf.height >= pad_h
                && shelf.height <= pad_h.saturating_mul(2).max(pad_h.saturating_add(8))
                && shelf.cursor_x.saturating_add(pad_w) <= page_size
            {
                let waste = shelf.height - pad_h;
                if waste < best_waste {
                    best_waste = waste;
                    best_idx = Some(i);
                }
            }
        }

        if let Some(idx) = best_idx {
            let shelf = &mut self.shelves[idx];
            let x = shelf.cursor_x;
            let y = shelf.y;
            shelf.cursor_x = shelf.cursor_x.saturating_add(pad_w);
            return Some((x, y));
        }

        // Otherwise open a new shelf if vertical space remains.
        if self.next_shelf_y.saturating_add(pad_h) <= page_size && pad_w <= page_size {
            let y = self.next_shelf_y;
            self.shelves.push(Shelf {
                y,
                height: pad_h,
                cursor_x: pad_w,
            });
            self.next_shelf_y = self.next_shelf_y.saturating_add(pad_h);
            return Some((0, y));
        }

        None
    }

    fn blit_rect(&mut self, page_size: u16, x: u16, y: u16, w: u16, h: u16, pixels: &[u8]) {
        let stride = page_size as usize;
        let w_us = w as usize;
        let x_us = x as usize;
        let y_us = y as usize;
        for row in 0..(h as usize) {
            let dst_off = (y_us + row) * stride + x_us;
            let src_off = row * w_us;
            self.pixels[dst_off..dst_off + w_us].copy_from_slice(&pixels[src_off..src_off + w_us]);
        }
        self.used_pixels = self.used_pixels.saturating_add(w_us * (h as usize));
        self.dirty = true;
    }
}

/// Shelf-based `R8Uint` `Texture2DArray` atlas allocator (`page_size × page_size × N`)
/// supporting LRU page eviction, page pinning, dirty-page upload tracking, and tight-bbox offsets.
#[derive(Clone, Debug)]
pub struct R8AtlasPacker {
    page_size: u16,
    max_pages: u16,
    pages: Vec<AtlasPage>,
    eviction_count: u64,
}

impl Default for R8AtlasPacker {
    fn default() -> Self {
        Self::new_unchecked(DEFAULT_ATLAS_PAGE_SIZE, DEFAULT_MAX_ATLAS_PAGES)
    }
}

impl R8AtlasPacker {
    fn new_unchecked(page_size: u16, max_pages: u16) -> Self {
        Self {
            page_size,
            max_pages,
            pages: vec![AtlasPage::new(page_size, 0, 1)],
            eviction_count: 0,
        }
    }

    /// Creates an `R8AtlasPacker` with explicit page dimension (typically `2048`) and page cap.
    pub fn new(page_size: u16, max_pages: u16) -> Result<Self, RenderError> {
        if page_size < 16 || max_pages == 0 || max_pages > MAX_ATLAS_LAYER {
            return Err(RenderError::InvalidAtlasConfig {
                page_size,
                max_pages,
            });
        }
        Ok(Self::new_unchecked(page_size, max_pages))
    }

    #[inline]
    pub fn page_size(&self) -> u16 {
        self.page_size
    }

    #[inline]
    pub fn max_pages(&self) -> u16 {
        self.max_pages
    }

    #[inline]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[inline]
    pub fn eviction_count(&self) -> u64 {
        self.eviction_count
    }

    /// Pins or unpins a page so LRU eviction will never recycle critical HUD/shared layers.
    pub fn set_page_pinned(&mut self, layer: u16, pinned: bool) {
        if let Some(page) = self.pages.get_mut(layer as usize) {
            page.pinned = pinned;
        }
    }

    /// Marks `layer` as referenced during `frame_index` to keep it hot in the LRU policy.
    #[inline]
    pub fn touch_page(&mut self, layer: u16, frame_index: u64) {
        if let Some(page) = self.pages.get_mut(layer as usize) {
            page.last_used_frame = page.last_used_frame.max(frame_index);
        }
    }

    /// Returns `true` if `region` still points to a live, non-evicted atlas page generation.
    #[inline]
    pub fn is_region_valid(&self, region: AtlasRegion) -> bool {
        if region.is_empty() {
            return true;
        }
        self.pages
            .get(region.layer as usize)
            .is_some_and(|p| p.generation == region.generation)
    }

    /// Trims transparent borders from `input` and packs the tight bounding box while preserving
    /// its exact `(offset_x, offset_y)` relative to the original canvas.
    pub fn pack_trimmed(
        &mut self,
        input: &R8SpriteInput<'_>,
        frame_index: u64,
    ) -> Result<AtlasRegion, RenderError> {
        let trimmed = trim_r8_sprite(input)?;
        if trimmed.width == 0 || trimmed.height == 0 {
            return Ok(AtlasRegion {
                offset_x: trimmed.offset_x,
                offset_y: trimmed.offset_y,
                ..AtlasRegion::EMPTY
            });
        }
        self.pack_raw(
            trimmed.width,
            trimmed.height,
            trimmed.offset_x,
            trimmed.offset_y,
            &trimmed.pixels,
            frame_index,
        )
    }

    /// Packs a pre-trimmed or raw `width × height` R8 buffer into the texture array,
    /// allocating a new page or evicting the least-recently-used unpinned page when full.
    pub fn pack_raw(
        &mut self,
        width: u16,
        height: u16,
        offset_x: i16,
        offset_y: i16,
        pixels: &[u8],
        frame_index: u64,
    ) -> Result<AtlasRegion, RenderError> {
        let expected = (width as usize).saturating_mul(height as usize);
        if pixels.len() != expected {
            return Err(RenderError::SpriteBufferMismatch {
                width,
                height,
                actual_len: pixels.len(),
            });
        }
        if width == 0 || height == 0 {
            return Ok(AtlasRegion {
                offset_x,
                offset_y,
                ..AtlasRegion::EMPTY
            });
        }
        if width > self.page_size
            || height > self.page_size
            || width > MAX_INSTANCE_DIM
            || height > MAX_INSTANCE_DIM
        {
            return Err(RenderError::AtlasAllocationFailed { width, height });
        }

        // 1. Try existing pages (prefer newest page first for shelf locality).
        for layer in (0..self.pages.len()).rev() {
            if let Some((x, y)) = self.pages[layer].try_allocate(self.page_size, width, height) {
                let page = &mut self.pages[layer];
                page.blit_rect(self.page_size, x, y, width, height, pixels);
                page.last_used_frame = page.last_used_frame.max(frame_index);
                return Ok(AtlasRegion {
                    layer: layer as u16,
                    x,
                    y,
                    width,
                    height,
                    offset_x,
                    offset_y,
                    generation: page.generation,
                });
            }
        }

        // 2. Allocate a fresh page if below `max_pages`.
        if self.pages.len() < self.max_pages as usize {
            let mut page = AtlasPage::new(self.page_size, frame_index, 1);
            let Some((x, y)) = page.try_allocate(self.page_size, width, height) else {
                return Err(RenderError::AtlasAllocationFailed { width, height });
            };
            page.blit_rect(self.page_size, x, y, width, height, pixels);
            let generation = page.generation;
            let layer = self.pages.len() as u16;
            self.pages.push(page);
            return Ok(AtlasRegion {
                layer,
                x,
                y,
                width,
                height,
                offset_x,
                offset_y,
                generation,
            });
        }

        // 3. Evict the least-recently-used unpinned page.
        let victim = self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.pinned)
            .min_by_key(|(idx, p)| (p.last_used_frame, *idx))
            .map(|(idx, _)| idx);

        let Some(victim_layer) = victim else {
            return Err(RenderError::AtlasAllocationFailed { width, height });
        };

        let page = &mut self.pages[victim_layer];
        page.reset_for_eviction(frame_index);
        self.eviction_count = self.eviction_count.saturating_add(1);

        let Some((x, y)) = page.try_allocate(self.page_size, width, height) else {
            return Err(RenderError::AtlasAllocationFailed { width, height });
        };
        page.blit_rect(self.page_size, x, y, width, height, pixels);
        Ok(AtlasRegion {
            layer: victim_layer as u16,
            x,
            y,
            width,
            height,
            offset_x,
            offset_y,
            generation: page.generation,
        })
    }

    /// Returns the raw `page_size × page_size` `R8Uint` texel slice for `layer`.
    #[inline]
    pub fn page_pixels(&self, layer: u16) -> Option<&[u8]> {
        self.pages.get(layer as usize).map(|p| p.pixels.as_slice())
    }

    /// Samples a single `R8` palette index from `(layer, x, y)`; returns `0` if out of bounds.
    #[inline]
    pub fn sample(&self, layer: u16, x: u16, y: u16) -> u8 {
        let Some(page) = self.pages.get(layer as usize) else {
            return 0;
        };
        if x >= self.page_size || y >= self.page_size {
            return 0;
        }
        page.pixels[(y as usize) * (self.page_size as usize) + (x as usize)]
    }

    /// Returns `true` if any resident atlas page has been modified since the last upload drain.
    #[inline]
    pub fn has_dirty_pages(&self) -> bool {
        self.pages.iter().any(|p| p.dirty)
    }

    /// Drains the list of dirty page layer indices needing GPU texture upload and clears flags.
    pub fn take_dirty_pages(&mut self) -> Vec<u16> {
        let mut dirty = Vec::new();
        for (idx, page) in self.pages.iter_mut().enumerate() {
            if page.dirty {
                dirty.push(idx as u16);
                page.dirty = false;
            }
        }
        dirty
    }

    /// Total GPU VRAM consumed by resident `R8Uint` pages in bytes.
    #[inline]
    pub fn total_vram_bytes(&self) -> usize {
        self.pages.len() * (self.page_size as usize) * (self.page_size as usize)
    }

    /// Aggregate active texel fill ratio in `[0.0, 1.0]`.
    pub fn occupancy(&self) -> f32 {
        let cap = self.total_vram_bytes();
        if cap == 0 {
            return 0.0;
        }
        let used: usize = self.pages.iter().map(|p| p.used_pixels).sum();
        used as f32 / cap as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_preserves_tight_bbox_offsets() {
        let mut pixels = vec![0u8; 16 * 12];
        // Non-zero 3x2 patch at (5, 4)..=(7, 5)
        for y in 4..=5 {
            for x in 5..=7 {
                pixels[y * 16 + x] = 20;
            }
        }
        let input = R8SpriteInput {
            canvas_width: 64,
            canvas_height: 64,
            offset_x: 10,
            offset_y: 8,
            width: 16,
            height: 12,
            pixels: &pixels,
        };
        let Ok(trimmed) = trim_r8_sprite(&input) else {
            panic!("trim_r8_sprite failed unexpectedly");
        };
        assert_eq!(trimmed.offset_x, 15);
        assert_eq!(trimmed.offset_y, 12);
        assert_eq!(trimmed.width, 3);
        assert_eq!(trimmed.height, 2);
        assert_eq!(trimmed.pixels, vec![20; 6]);
    }

    #[test]
    fn shelf_packer_allocates_and_lru_evicts_oldest_unpinned_page() {
        let Ok(mut packer) = R8AtlasPacker::new(64, 2) else {
            panic!("packer creation failed");
        };
        let sprite = vec![42u8; 40 * 40];
        let Ok(r0) = packer.pack_raw(40, 40, 2, 3, &sprite, 10) else {
            panic!("pack r0 failed");
        };
        assert_eq!(r0.layer, 0);
        assert_eq!(r0.offset_x, 2);
        assert_eq!(r0.offset_y, 3);
        assert_eq!(packer.sample(0, r0.x, r0.y), 42);

        // Second 40x40 sprite spills to page 1.
        let Ok(r1) = packer.pack_raw(40, 40, 0, 0, &sprite, 20) else {
            panic!("pack r1 failed");
        };
        assert_eq!(r1.layer, 1);
        assert_eq!(packer.page_count(), 2);

        // Touch page 0 so page 1 becomes LRU victim.
        packer.touch_page(0, 30);
        let sprite2 = vec![99u8; 40 * 40];
        let Ok(r2) = packer.pack_raw(40, 40, -4, 5, &sprite2, 35) else {
            panic!("pack r2 should evict page 1");
        };
        assert_eq!(r2.layer, 1);
        assert_eq!(packer.eviction_count(), 1);
        assert!(packer.is_region_valid(r0));
        assert!(!packer.is_region_valid(r1));
        assert!(packer.is_region_valid(r2));
        assert_eq!(packer.sample(1, r2.x, r2.y), 99);

        let dirty = packer.take_dirty_pages();
        assert_eq!(dirty, vec![0, 1]);
        assert!(packer.take_dirty_pages().is_empty());
    }

    #[test]
    fn pinned_pages_are_protected_from_eviction() {
        let Ok(mut packer) = R8AtlasPacker::new(32, 1) else {
            panic!("packer creation failed");
        };
        packer.set_page_pinned(0, true);
        let block = vec![7u8; 24 * 24];
        assert!(packer.pack_raw(24, 24, 0, 0, &block, 1).is_ok());
        let err = packer.pack_raw(24, 24, 0, 0, &block, 2);
        assert!(matches!(
            err,
            Err(RenderError::AtlasAllocationFailed {
                width: 24,
                height: 24
            })
        ));
    }
}
