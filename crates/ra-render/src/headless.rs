//! 100% pure-Rust deterministic headless reference rasterizer for CI and `ra-qa` visual regression.
//!
//! Executes the exact GPU pipeline contracts — `FrameDrawBatch` (`SpriteInstance`, `R8AtlasPacker`,
//! and `PaletteLightingLut`), Mode B `VoxelRayInstance` 3D DDA raymarching, Prism/Tesla laser
//! beams, RA2 selection brackets/HP bars, and `RadarMinimapSynthesizer` compositing — into an
//! `RGBA8` framebuffer and computes deterministic `BLAKE3-256` golden frame hashes.

use ra_core::{blake3_256, to_hex_lower};

use crate::atlas::R8AtlasPacker;
use crate::batcher::FrameDrawBatch;
use crate::error::RenderError;
use crate::instance::{SpriteFlags, SpriteInstance, NEUTRAL_SHADE_LEVEL};
use crate::palette::PaletteLightingLut;
use crate::radar::RadarMinimapSynthesizer;
use crate::voxel::{raymarch_voxel_dda, Voxel3dVolumeAtlas, VoxelRayInstance};

/// Laser / Prism / Tesla / Obelisk beam primitive rendered in screen space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaserBeamCmd {
    pub start_px: [i32; 2],
    pub end_px: [i32; 2],
    pub inner_rgba: [u8; 4],
    pub outer_rgba: [u8; 4],
    pub thickness: u8,
    pub additive: bool,
}

/// Classic RA2 selection corner bracket, color-graded health bar, and ammo/transport pips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionBoxCmd {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    /// Normalized HP ratio in `0..=255` (`>128` green, `64..=128` yellow, `<64` red).
    pub hp_ratio_q8: u8,
    pub bracket_rgba: [u8; 4],
    pub show_hp_bar: bool,
    pub pip_count: u8,
    pub pips_filled: u8,
}

/// Pure-Rust deterministic `RGBA8` software reference renderer matching GPU shader contracts.
#[derive(Clone, Debug)]
pub struct HeadlessSoftwareRenderer {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    pixels_drawn: u64,
}

impl HeadlessSoftwareRenderer {
    pub fn new(width: u32, height: u32) -> Result<Self, RenderError> {
        let valid = 1..=8192;
        if !valid.contains(&width) || !valid.contains(&height) {
            return Err(RenderError::InvalidSurfaceDimensions { width, height });
        }
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        let mut rgba = vec![0u8; len];
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(Self {
            width,
            height,
            rgba,
            pixels_drawn: 0,
        })
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[inline]
    pub fn rgba8(&self) -> &[u8] {
        &self.rgba
    }

    #[inline]
    pub fn pixels_drawn(&self) -> u64 {
        self.pixels_drawn
    }

    #[inline]
    pub fn pixel_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some([
            self.rgba[off],
            self.rgba[off + 1],
            self.rgba[off + 2],
            self.rgba[off + 3],
        ])
    }

    /// Clears the entire framebuffer to `rgba` and resets per-frame pixel telemetry.
    pub fn clear(&mut self, rgba: [u8; 4]) {
        for px in self.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&rgba);
        }
        self.pixels_drawn = 0;
    }

    /// Executes all three GPU instanced passes (`Terrain -> Entities -> Shadows/FX/HUD`).
    pub fn render_frame_batch(
        &mut self,
        batch: &FrameDrawBatch,
        atlas: &R8AtlasPacker,
        lut: &PaletteLightingLut,
        time_sec: f32,
    ) {
        self.render_sprite_pass(&batch.pass_terrain, atlas, lut, time_sec);
        self.render_sprite_pass(&batch.pass_entities, atlas, lut, time_sec);
        self.render_sprite_pass(&batch.pass_fx_hud, atlas, lut, time_sec);
    }

    /// Rasterizes a slice of `16 B` `SpriteInstance` records identically to `PALETTED_INSTANCED_WGSL`.
    pub fn render_sprite_pass(
        &mut self,
        instances: &[SpriteInstance],
        atlas: &R8AtlasPacker,
        lut: &PaletteLightingLut,
        time_sec: f32,
    ) {
        let fb_w = self.width as i32;
        let fb_h = self.height as i32;
        let fb_w_us = self.width as usize;

        for inst in instances {
            let w = inst.width() as i32;
            let h = inst.height() as i32;
            if w <= 0 || h <= 0 {
                continue;
            }
            let x0 = inst.screen_x() as i32;
            let y0 = inst.screen_y() as i32;
            let clip_x0 = x0.max(0);
            let clip_y0 = y0.max(0);
            let clip_x1 = (x0 + w).min(fb_w);
            let clip_y1 = (y0 + h).min(fb_h);
            if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
                continue;
            }

            let flags = inst.flags();
            let flip_x = flags.contains(SpriteFlags::FLIP_X);
            let solid_fill = flags.contains(SpriteFlags::SOLID_FILL);
            let shadow = flags.contains(SpriteFlags::SHADOW_50);
            let additive = flags.contains(SpriteFlags::ADDITIVE_FX);
            let pal_id = inst.palette_id();
            let house_id = inst.house_id();
            let shade = if flags.contains(SpriteFlags::SELECTION_HUD) {
                NEUTRAL_SHADE_LEVEL
            } else {
                inst.shade_level()
            };
            let layer = inst.array_layer();
            let au = inst.atlas_u();
            let av = inst.atlas_v();

            // Fast-path 1: 99%+ of pixels (opaque terrain, buildings, units, voxels) use
            // `SpriteFlags::NONE` — hoist LUT row + atlas page once per instance and blit scanlines
            // with pure integer indexing and zero `f32` work.
            if flags == SpriteFlags::NONE {
                let Some(page) = atlas.page_pixels(layer) else {
                    continue;
                };
                let Some(lut_row) = lut.row_rgba8(pal_id, house_id, shade) else {
                    continue;
                };
                let page_stride = atlas.page_size() as usize;
                let src_x0 = usize::from(au) + (clip_x0 - x0) as usize;
                if src_x0 >= page_stride {
                    continue;
                }
                let span_w = ((clip_x1 - clip_x0) as usize).min(page_stride - src_x0);
                let mut drawn: u64 = 0;

                for sy in clip_y0..clip_y1 {
                    let src_y = usize::from(av) + (sy - y0) as usize;
                    if src_y >= page_stride {
                        continue;
                    }
                    let src_off = src_y * page_stride + src_x0;
                    let src_row = &page[src_off..src_off + span_w];
                    let dst_off = ((sy as usize) * fb_w_us + (clip_x0 as usize)) * 4;
                    let dst_row = &mut self.rgba[dst_off..dst_off + span_w * 4];

                    for (&idx, dst_px) in src_row.iter().zip(dst_row.chunks_exact_mut(4)) {
                        if idx == 0 {
                            continue;
                        }
                        let lo = (idx as usize) * 4;
                        let a = lut_row[lo + 3];
                        if a == 255 {
                            dst_px.copy_from_slice(&lut_row[lo..lo + 4]);
                        } else if a > 0 {
                            let a16 = u16::from(a);
                            let inv = 255 - a16;
                            dst_px[0] =
                                ((u16::from(lut_row[lo]) * a16 + u16::from(dst_px[0]) * inv + 127)
                                    / 255) as u8;
                            dst_px[1] = ((u16::from(lut_row[lo + 1]) * a16
                                + u16::from(dst_px[1]) * inv
                                + 127)
                                / 255) as u8;
                            dst_px[2] = ((u16::from(lut_row[lo + 2]) * a16
                                + u16::from(dst_px[2]) * inv
                                + 127)
                                / 255) as u8;
                            dst_px[3] = 255;
                        }
                        drawn += 1;
                    }
                }
                self.pixels_drawn += drawn;
                continue;
            }

            // Fast-path 2: pure ground/entity 50% shadow pass (`SpriteFlags::SHADOW_50`) using
            // branchless scanline integer `>>= 1` darkening with zero `f32` or LUT lookups.
            if flags == SpriteFlags::SHADOW_50 {
                let Some(page) = atlas.page_pixels(layer) else {
                    continue;
                };
                let page_stride = atlas.page_size() as usize;
                let src_x0 = usize::from(au) + (clip_x0 - x0) as usize;
                if src_x0 >= page_stride {
                    continue;
                }
                let span_w = ((clip_x1 - clip_x0) as usize).min(page_stride - src_x0);
                let mut drawn: u64 = 0;

                for sy in clip_y0..clip_y1 {
                    let src_y = usize::from(av) + (sy - y0) as usize;
                    if src_y >= page_stride {
                        continue;
                    }
                    let src_off = src_y * page_stride + src_x0;
                    let src_row = &page[src_off..src_off + span_w];
                    let dst_off = ((sy as usize) * fb_w_us + (clip_x0 as usize)) * 4;
                    let dst_row = &mut self.rgba[dst_off..dst_off + span_w * 4];

                    for (&idx, dst_px) in src_row.iter().zip(dst_row.chunks_exact_mut(4)) {
                        if idx == 0 {
                            continue;
                        }
                        dst_px[0] >>= 1;
                        dst_px[1] >>= 1;
                        dst_px[2] >>= 1;
                        drawn += 1;
                    }
                }
                self.pixels_drawn += drawn;
                continue;
            }

            let solid_idx = (au & 0xFF) as u8;

            for sy in clip_y0..clip_y1 {
                let local_y = sy - y0;
                let uv_y = (local_y as f32 + 0.5) / (h as f32);
                let src_y = av.saturating_add(local_y as u16);

                for sx in clip_x0..clip_x1 {
                    let local_x = sx - x0;
                    let uv_x = (local_x as f32 + 0.5) / (w as f32);
                    let idx = if solid_fill {
                        solid_idx
                    } else {
                        let sample_lx = if flip_x { w - 1 - local_x } else { local_x };
                        let src_x = au.saturating_add(sample_lx as u16);
                        atlas.sample(layer, src_x, src_y)
                    };
                    if idx == 0 {
                        continue;
                    }

                    let off = ((sy as usize) * fb_w_us + (sx as usize)) * 4;
                    if shadow {
                        self.rgba[off] /= 2;
                        self.rgba[off + 1] /= 2;
                        self.rgba[off + 2] /= 2;
                        self.pixels_drawn += 1;
                        continue;
                    }

                    let base_col = lut.sample(pal_id, house_id, shade, idx);
                    let col = apply_effects_rgba(base_col, flags, [uv_x, uv_y], time_sec);
                    self.blend_pixel_at_offset(off, col, additive);
                    self.pixels_drawn += 1;
                }
            }
        }
    }

    /// Rasterizes Mode B `32 B` `VoxelRayInstance` records via pure-Rust 3D Amanatides-Woo DDA.
    pub fn render_voxel_ray_instances(
        &mut self,
        instances: &[VoxelRayInstance],
        volume_atlas: &Voxel3dVolumeAtlas,
        lut: &PaletteLightingLut,
        normal_table: &[[f32; 3]; 256],
        sun_dir: [f32; 3],
        time_sec: f32,
    ) {
        let fb_w = self.width as i32;
        let fb_h = self.height as i32;

        for inst in instances {
            let w = inst.screen_wh[0] as i32;
            let h = inst.screen_wh[1] as i32;
            if w <= 0 || h <= 0 {
                continue;
            }
            let x0 = inst.screen_xy[0] as i32;
            let y0 = inst.screen_xy[1] as i32;
            let clip_x0 = x0.max(0);
            let clip_y0 = y0.max(0);
            let clip_x1 = (x0 + w).min(fb_w);
            let clip_y1 = (y0 + h).min(fb_h);
            if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
                continue;
            }

            let flags = inst.flags();
            let shadow = flags.contains(SpriteFlags::SHADOW_50);
            let additive = flags.contains(SpriteFlags::ADDITIVE_FX);
            let pal_id = inst.palette_id();
            let house_id = inst.house_id();

            for sy in clip_y0..clip_y1 {
                let ly = (sy - y0) as f32;
                let uv_y = (ly + 0.5) / (h as f32);
                for sx in clip_x0..clip_x1 {
                    let lx = (sx - x0) as f32;
                    let Some((color_idx, shade)) =
                        raymarch_voxel_dda(volume_atlas, inst, lx, ly, normal_table, sun_dir)
                    else {
                        continue;
                    };
                    let off = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
                    if shadow {
                        self.rgba[off] /= 2;
                        self.rgba[off + 1] /= 2;
                        self.rgba[off + 2] /= 2;
                        self.pixels_drawn += 1;
                        continue;
                    }
                    let base = lut.sample(pal_id, house_id, shade, color_idx);
                    let uv_x = (lx + 0.5) / (w as f32);
                    let col = apply_effects_rgba(base, flags, [uv_x, uv_y], time_sec);
                    self.blend_pixel_at_offset(off, col, additive);
                    self.pixels_drawn += 1;
                }
            }
        }
    }

    /// Rasterizes Prism/Tesla/Obelisk laser beams with outer glow halo and bright inner core.
    pub fn render_lasers(&mut self, lasers: &[LaserBeamCmd]) {
        for beam in lasers {
            let thick = beam.thickness.max(1) as i32;
            let halo = thick + 1;
            self.draw_thick_line(
                beam.start_px[0],
                beam.start_px[1],
                beam.end_px[0],
                beam.end_px[1],
                halo,
                beam.outer_rgba,
                beam.additive,
            );
            self.draw_thick_line(
                beam.start_px[0],
                beam.start_px[1],
                beam.end_px[0],
                beam.end_px[1],
                (thick - 1).max(1),
                beam.inner_rgba,
                beam.additive,
            );
        }
    }

    /// Rasterizes RA2 corner selection brackets, green/yellow/red health bars, and transport pips.
    pub fn render_selections(&mut self, selections: &[SelectionBoxCmd]) {
        for sel in selections {
            let w = sel.width as i32;
            let h = sel.height as i32;
            if w < 4 || h < 4 {
                continue;
            }
            let x0 = sel.x;
            let y0 = sel.y;
            let x1 = x0 + w - 1;
            let y1 = y0 + h - 1;
            let arm = (w.min(h) / 4).clamp(3, 10);
            let col = sel.bracket_rgba;

            // Four L-shaped selection corners.
            for d in 0..arm {
                self.plot_blend(x0 + d, y0, col, false);
                self.plot_blend(x0, y0 + d, col, false);
                self.plot_blend(x1 - d, y0, col, false);
                self.plot_blend(x1, y0 + d, col, false);
                self.plot_blend(x0 + d, y1, col, false);
                self.plot_blend(x0, y1 - d, col, false);
                self.plot_blend(x1 - d, y1, col, false);
                self.plot_blend(x1, y1 - d, col, false);
            }

            if sel.show_hp_bar {
                let bar_y = y0 - 6;
                let bar_w = w.max(8);
                let fill_w = ((bar_w - 2) * (sel.hp_ratio_q8 as i32) + 127) / 255;
                let hp_color = if sel.hp_ratio_q8 > 128 {
                    [44, 232, 64, 255]
                } else if sel.hp_ratio_q8 >= 64 {
                    [248, 224, 36, 255]
                } else {
                    [240, 44, 36, 255]
                };
                for by in 0..4 {
                    for bx in 0..bar_w {
                        let is_border = by == 0 || by == 3 || bx == 0 || bx == bar_w - 1;
                        let px = if is_border {
                            [16, 16, 16, 255]
                        } else if bx - 1 < fill_w {
                            hp_color
                        } else {
                            [36, 36, 40, 255]
                        };
                        self.plot_blend(x0 + bx, bar_y + by, px, false);
                    }
                }
            }

            if sel.pip_count > 0 {
                let pip_y = y1 + 3;
                for pip in 0..sel.pip_count {
                    let px = x0 + (pip as i32) * 5;
                    let fill = if pip < sel.pips_filled {
                        [244, 232, 64, 255]
                    } else {
                        [48, 52, 58, 255]
                    };
                    for dy in 0..3 {
                        for dx in 0..4 {
                            self.plot_blend(px + dx, pip_y + dy, fill, false);
                        }
                    }
                }
            }
        }
    }

    /// Composites a synthesized `RadarMinimapSynthesizer` onto the framebuffer at `(dst_x, dst_y)`.
    pub fn blit_radar(&mut self, radar: &RadarMinimapSynthesizer, dst_x: i32, dst_y: i32) {
        let rw = radar.width() as i32;
        let rh = radar.height() as i32;
        let src = radar.rgba8();
        for sy in 0..rh {
            let dy = dst_y + sy;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for sx in 0..rw {
                let dx = dst_x + sx;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let src_off = ((sy as usize) * (rw as usize) + (sx as usize)) * 4;
                let dst_off = ((dy as usize) * (self.width as usize) + (dx as usize)) * 4;
                self.rgba[dst_off..dst_off + 4].copy_from_slice(&src[src_off..src_off + 4]);
                self.pixels_drawn += 1;
            }
        }
    }

    /// Computes the deterministic `BLAKE3-256` golden frame digest over the `RGBA8` framebuffer.
    #[inline]
    pub fn frame_hash_blake3(&self) -> [u8; 32] {
        blake3_256(&self.rgba)
    }

    /// Formats the deterministic `BLAKE3-256` golden frame digest as a 64-char lowercase hex string.
    #[inline]
    pub fn frame_hash_hex(&self) -> String {
        to_hex_lower(&self.frame_hash_blake3())
    }

    #[inline]
    fn blend_pixel_at_offset(&mut self, off: usize, src: [u8; 4], additive: bool) {
        if additive {
            let a = src[3] as u16;
            self.rgba[off] = self.rgba[off].saturating_add(((src[0] as u16 * a) / 255) as u8);
            self.rgba[off + 1] =
                self.rgba[off + 1].saturating_add(((src[1] as u16 * a) / 255) as u8);
            self.rgba[off + 2] =
                self.rgba[off + 2].saturating_add(((src[2] as u16 * a) / 255) as u8);
            self.rgba[off + 3] = 255;
            return;
        }
        let a = src[3] as u16;
        if a == 0 {
            return;
        }
        if a == 255 {
            self.rgba[off..off + 4].copy_from_slice(&src);
            return;
        }
        let inv = 255 - a;
        self.rgba[off] = ((src[0] as u16 * a + self.rgba[off] as u16 * inv + 127) / 255) as u8;
        self.rgba[off + 1] =
            ((src[1] as u16 * a + self.rgba[off + 1] as u16 * inv + 127) / 255) as u8;
        self.rgba[off + 2] =
            ((src[2] as u16 * a + self.rgba[off + 2] as u16 * inv + 127) / 255) as u8;
        self.rgba[off + 3] = 255;
    }

    #[inline]
    fn plot_blend(&mut self, x: i32, y: i32, rgba: [u8; 4], additive: bool) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.blend_pixel_at_offset(off, rgba, additive);
        self.pixels_drawn += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_thick_line(
        &mut self,
        mut x0: i32,
        mut y0: i32,
        x1: i32,
        y1: i32,
        thickness: i32,
        rgba: [u8; 4],
        additive: bool,
    ) {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let half = (thickness - 1) / 2;

        loop {
            for oy in -half..=(thickness - 1 - half) {
                for ox in -half..=(thickness - 1 - half) {
                    self.plot_blend(x0 + ox, y0 + oy, rgba, additive);
                }
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = err * 2;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }
}

/// Pure-Rust mirror of `apply_ra_effects` from `PALETTED_INSTANCED_WGSL` and
/// `PALETTED_INSTANCED_GLSL_ES300`.
fn apply_effects_rgba(
    base: [u8; 4],
    flags: SpriteFlags,
    local_uv: [f32; 2],
    time_sec: f32,
) -> [u8; 4] {
    let mut r = base[0] as f32 / 255.0;
    let mut g = base[1] as f32 / 255.0;
    let mut b = base[2] as f32 / 255.0;
    let mut a = base[3] as f32 / 255.0;

    if flags.contains(SpriteFlags::STEALTH_ALPHA) {
        a *= 0.35;
    }
    if flags.contains(SpriteFlags::CHRONOSHIFT) {
        r *= 0.42;
        g *= 0.78;
        b = (b * 1.65 + 0.12).min(1.0);
    }
    if flags.contains(SpriteFlags::IRON_CURTAIN) {
        r = (r * 1.65 + 0.14).min(1.0);
        g *= 0.18;
        b *= 0.18;
    }
    if flags.contains(SpriteFlags::PSYCHIC_PULSE) {
        let pulse = 0.75 + 0.25 * (time_sec * 6.0).sin();
        r = (r * 1.15 + 0.20 * pulse).min(1.0);
        g *= 0.45;
        b = (b * 1.35 + 0.22 * pulse).min(1.0);
    }
    if flags.contains(SpriteFlags::SHIELD_RIM) {
        let edge = (local_uv[0] - 0.5).abs().max((local_uv[1] - 0.5).abs()) * 2.0;
        let t = ((edge - 0.62) / (1.0 - 0.62)).clamp(0.0, 1.0);
        let rim = t * t * (3.0 - 2.0 * t);
        r = r * (1.0 - rim * 0.55) + 0.35 * (rim * 0.55);
        g = g * (1.0 - rim * 0.70) + 0.92 * (rim * 0.70);
        b = b * (1.0 - rim * 0.80) + 1.00 * (rim * 0.80);
    }
    if flags.contains(SpriteFlags::SHROUD_EDGE) {
        r *= 0.45;
        g *= 0.45;
        b *= 0.45;
    }

    [
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8,
        (a * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_core::{CellCoord, CoordStruct, Dir256, LEPTONS_PER_CELL};

    use crate::atlas::R8SpriteInput;
    use crate::batcher::{
        CameraViewport, RenderPass, RenderableItem, SceneBatcher, TerrainChunkGrid,
        TerrainTileSprite,
    };
    use crate::palette::{AmbientLightingTint, HouseColorPreset, PaletteData};
    use crate::radar::{
        RadarBlip, RadarPing, RadarPowerState, RadarSize, RadarTerrainCell, RadarVisibility,
    };
    use crate::voxel::{
        bake_voxel_32_directions, build_westwood_normal_table, VoxelNormalMode, VoxelRayParams,
        VoxelSpanVolume,
    };

    #[test]
    fn headless_end_to_end_golden_frame_is_bit_deterministic() {
        let mut lut = PaletteLightingLut::with_default_factions(AmbientLightingTint::DAYLIGHT);
        let pal_id = lut.add_palette(PaletteData::synthetic_ra2());

        let Ok(mut atlas) = R8AtlasPacker::new(512, 4) else {
            panic!("atlas init failed");
        };

        // Pack a synthetic terrain tile diamond and infantry sprite.
        let terrain_px = vec![48u8; 60 * 30];
        let Ok(terrain_reg) = atlas.pack_raw(60, 30, 0, 0, &terrain_px, 1) else {
            panic!("terrain pack failed");
        };
        let mut inf_px = vec![0u8; 24 * 24];
        for y in 4..20 {
            for x in 6..18 {
                inf_px[y * 24 + x] = 16 + ((x + y) % 12) as u8;
            }
        }
        let Ok(inf_reg) = atlas.pack_trimmed(
            &R8SpriteInput {
                canvas_width: 24,
                canvas_height: 24,
                offset_x: -12,
                offset_y: -12,
                width: 24,
                height: 24,
                pixels: &inf_px,
            },
            1,
        ) else {
            panic!("infantry pack failed");
        };

        // Mode A: bake 32-dir VXL tank hull + ground shadow into R8AtlasPacker.
        let hull = VoxelSpanVolume::synthetic_tank_hull();
        let normals = build_westwood_normal_table(VoxelNormalMode::RedAlert2_244);
        let sun = [0.577, -0.577, 0.577];
        let Ok(baked_hull) = bake_voxel_32_directions(&hull, &normals, sun, 48) else {
            panic!("hull bake failed");
        };
        let Ok(packed_hull) = baked_hull.pack_into_r8_atlas(&mut atlas, 1) else {
            panic!("hull atlas pack failed");
        };
        let (hull_reg, hull_shadow_reg, hull_shade) = packed_hull.for_dir256(Dir256::new(32));

        // Mode B: pack rotating turret into RG8UI 3D atlas.
        let turret = VoxelSpanVolume::synthetic_tank_turret();
        let Ok(mut vol_atlas) = Voxel3dVolumeAtlas::new(64, 64, 32) else {
            panic!("3D atlas init failed");
        };
        let Ok(turret_vol_reg) = vol_atlas.pack_volume(&turret) else {
            panic!("turret volume pack failed");
        };

        // Build 16x16 dirty-chunk terrain grid.
        let mut terrain_grid = TerrainChunkGrid::new(16, 16);
        terrain_grid.rebuild_dirty_chunks(|cell, out| {
            let (wx, wy) = TerrainChunkGrid::cell_diamond_top_left_px(cell, 0);
            out.push(TerrainTileSprite {
                world_screen_x: wx,
                world_screen_y: wy,
                region: terrain_reg,
                palette_id: pal_id,
                house_id: 0,
                shade_level: 14,
                flags: SpriteFlags::NONE,
            });
        });

        let viewport = CameraViewport::new(-160, 40, 320, 240);
        let tank_coord = CoordStruct::new(6 * LEPTONS_PER_CELL, 6 * LEPTONS_PER_CELL, 0);
        let inf_coord = CoordStruct::new(5 * LEPTONS_PER_CELL, 7 * LEPTONS_PER_CELL, 0);
        let chrono_coord = CoordStruct::new(7 * LEPTONS_PER_CELL, 5 * LEPTONS_PER_CELL, 0);

        let items = [
            RenderableItem {
                world_coord: tank_coord,
                z_layer_bias: 0,
                region: hull_shadow_reg,
                anchor_offset_px: [0, 2],
                palette_id: pal_id,
                house_id: HouseColorPreset::Red as u8,
                shade_level: 16,
                flags: SpriteFlags::SHADOW_50,
                pass: RenderPass::TranslucentAndHud,
            },
            RenderableItem {
                world_coord: tank_coord,
                z_layer_bias: 0,
                region: hull_reg,
                anchor_offset_px: [0, 0],
                palette_id: pal_id,
                house_id: HouseColorPreset::Red as u8,
                shade_level: hull_shade,
                flags: SpriteFlags::IRON_CURTAIN,
                pass: RenderPass::OpaqueEntity,
            },
            RenderableItem {
                world_coord: inf_coord,
                z_layer_bias: 0,
                region: inf_reg,
                anchor_offset_px: [0, 0],
                palette_id: pal_id,
                house_id: HouseColorPreset::FoehnTeal as u8,
                shade_level: 16,
                flags: SpriteFlags::SHIELD_RIM,
                pass: RenderPass::OpaqueEntity,
            },
            RenderableItem {
                world_coord: chrono_coord,
                z_layer_bias: 0,
                region: inf_reg,
                anchor_offset_px: [0, 0],
                palette_id: pal_id,
                house_id: HouseColorPreset::Blue as u8,
                shade_level: 16,
                flags: SpriteFlags::CHRONOSHIFT.union(SpriteFlags::FLIP_X),
                pass: RenderPass::OpaqueEntity,
            },
        ];

        let mut batcher = SceneBatcher::with_capacity(16);
        let mut batch = FrameDrawBatch::default();
        batcher.build_frame(viewport, Some(&terrain_grid), &items, &mut batch);

        let turret_inst = VoxelRayInstance::pack(VoxelRayParams {
            screen_xy: [140, 118],
            screen_wh: [40, 40],
            region: turret_vol_reg,
            recoil_q4: -6,
            yaw: Dir256::new(80),
            pitch: 0,
            roll: 0,
            scale_q4: 18,
            pivot_offset: [0, 0, 2],
            palette_id: pal_id,
            house_id: HouseColorPreset::Red as u8,
            shade_level: 16,
            flags: SpriteFlags::NONE,
            depth_bias_z: 100,
        });

        let lasers = [LaserBeamCmd {
            start_px: [160, 136],
            end_px: [220, 96],
            inner_rgba: [255, 255, 255, 255],
            outer_rgba: [64, 180, 255, 192],
            thickness: 2,
            additive: true,
        }];
        let selections = [SelectionBoxCmd {
            x: 136,
            y: 120,
            width: 48,
            height: 36,
            hp_ratio_q8: 210,
            bracket_rgba: [255, 255, 255, 255],
            show_hp_bar: true,
            pip_count: 3,
            pips_filled: 2,
        }];

        // Synthesize 128x128 radar and composite top-right.
        let Ok(mut radar) = RadarMinimapSynthesizer::new(RadarSize::Size128) else {
            panic!("radar creation failed");
        };
        let radar_cells = vec![
            RadarTerrainCell {
                left_rgb: [52, 118, 48],
                right_rgb: [44, 102, 42],
                elevation: 1,
                visibility: RadarVisibility::Visible,
            };
            16 * 16
        ];
        let radar_res = radar.synthesize(
            16,
            16,
            &radar_cells,
            &[RadarBlip {
                cell: CellCoord::new(6, 6),
                house_id: HouseColorPreset::Red as u8,
                footprint: [2, 2],
                is_building: false,
                is_ally: true,
                under_attack: false,
            }],
            &[RadarPing {
                cell: CellCoord::new(6, 6),
                color_rgba: [255, 240, 64, 255],
                age_ticks: 3,
                max_ticks: 12,
            }],
            None,
            RadarPowerState::Online,
            1,
        );
        assert!(radar_res.is_ok());

        // Render twice into separate renderers and verify bit-identical BLAKE3-256 golden hash.
        let Ok(mut r1) = HeadlessSoftwareRenderer::new(320, 240) else {
            panic!("renderer 1 init failed");
        };
        let Ok(mut r2) = HeadlessSoftwareRenderer::new(320, 240) else {
            panic!("renderer 2 init failed");
        };

        for r in [&mut r1, &mut r2] {
            r.clear([12, 16, 20, 255]);
            r.render_frame_batch(&batch, &atlas, &lut, 1.25);
            r.render_voxel_ray_instances(&[turret_inst], &vol_atlas, &lut, &normals, sun, 1.25);
            r.render_lasers(&lasers);
            r.render_selections(&selections);
            r.blit_radar(&radar, 320 - 128, 0);
        }

        assert!(r1.pixels_drawn() > 15_000);
        assert_eq!(r1.frame_hash_blake3(), r2.frame_hash_blake3());
        assert_eq!(r1.frame_hash_hex().len(), 64);

        // Verify laser beam actually brightened its midpoint pixel.
        let Some(beam_px) = r1.pixel_at(190, 116) else {
            panic!("beam pixel out of bounds");
        };
        assert!(beam_px[2] > 200);
    }

    #[test]
    fn large_20k_scene_batching_culls_and_sorts_without_panicking() {
        let viewport = CameraViewport::new(-1000, 0, 1920, 1080);
        let reg = crate::atlas::AtlasRegion {
            layer: 0,
            x: 0,
            y: 0,
            width: 32,
            height: 32,
            offset_x: 0,
            offset_y: 0,
            generation: 1,
        };
        let mut items = Vec::with_capacity(20_000);
        for i in 0..20_000i32 {
            let cx = (i % 128) * LEPTONS_PER_CELL;
            let cy = (i / 128) * LEPTONS_PER_CELL;
            let pass = match i % 20 {
                0..=2 => RenderPass::Terrain,
                3..=15 => RenderPass::OpaqueEntity,
                _ => RenderPass::TranslucentAndHud,
            };
            let flags = if pass == RenderPass::TranslucentAndHud {
                SpriteFlags::SHADOW_50
            } else {
                SpriteFlags::NONE
            };
            items.push(RenderableItem {
                world_coord: CoordStruct::new(cx, cy, 0),
                z_layer_bias: (i % 5) * 16,
                region: reg,
                anchor_offset_px: [0, 0],
                palette_id: 0,
                house_id: (i % 18) as u8,
                shade_level: 16,
                flags,
                pass,
            });
        }
        let mut batcher = SceneBatcher::with_capacity(20_000);
        let mut batch = FrameDrawBatch::with_capacity(4_000, 14_000, 5_000);
        batcher.build_frame(viewport, None, &items, &mut batch);
        assert_eq!(batch.submitted_count, 20_000);
        assert_eq!(batch.visible_count() + batch.culled_count, 20_000);
        assert!(!batch.pass_entities.is_empty());
    }

    #[test]
    fn scanline_fast_paths_match_general_renderer_bit_for_bit() {
        let mut lut = PaletteLightingLut::with_default_factions(AmbientLightingTint::DAYLIGHT);
        let pal_id = lut.add_palette(PaletteData::synthetic_ra2());
        let Ok(mut atlas) = R8AtlasPacker::new(256, 2) else {
            panic!("atlas init failed");
        };
        let mut spr = vec![0u8; 20 * 16];
        for y in 2..14 {
            for x in 3..17 {
                spr[y * 20 + x] = 16 + ((x + y) % 32) as u8;
            }
        }
        let Ok(reg) = atlas.pack_raw(20, 16, 0, 0, &spr, 1) else {
            panic!("pack failed");
        };

        let Ok(mut fast) = HeadlessSoftwareRenderer::new(64, 48) else {
            panic!("fast renderer failed");
        };
        let Ok(mut ref_r) = HeadlessSoftwareRenderer::new(64, 48) else {
            panic!("ref renderer failed");
        };
        fast.clear([40, 80, 120, 255]);
        ref_r.clear([40, 80, 120, 255]);

        let opaque = SpriteInstance::pack(
            10,
            8,
            reg.x,
            reg.y,
            reg.width,
            reg.height,
            reg.layer,
            pal_id,
            HouseColorPreset::Blue as u8,
            NEUTRAL_SHADE_LEVEL,
            SpriteFlags::NONE,
        );
        let shadow = SpriteInstance::pack(
            18,
            14,
            reg.x,
            reg.y,
            reg.width,
            reg.height,
            reg.layer,
            pal_id,
            HouseColorPreset::Blue as u8,
            NEUTRAL_SHADE_LEVEL,
            SpriteFlags::SHADOW_50,
        );
        // `SELECTION_HUD` bypasses the `NONE` fast path while keeping identical shade=16 & no FX.
        let opaque_ref = SpriteInstance::pack(
            10,
            8,
            reg.x,
            reg.y,
            reg.width,
            reg.height,
            reg.layer,
            pal_id,
            HouseColorPreset::Blue as u8,
            NEUTRAL_SHADE_LEVEL,
            SpriteFlags::SELECTION_HUD,
        );
        let shadow_ref = SpriteInstance::pack(
            18,
            14,
            reg.x,
            reg.y,
            reg.width,
            reg.height,
            reg.layer,
            pal_id,
            HouseColorPreset::Blue as u8,
            NEUTRAL_SHADE_LEVEL,
            SpriteFlags::SHADOW_50.union(SpriteFlags::SELECTION_HUD),
        );

        fast.render_sprite_pass(&[opaque, shadow], &atlas, &lut, 0.0);
        ref_r.render_sprite_pass(&[opaque_ref, shadow_ref], &atlas, &lut, 0.0);
        assert_eq!(fast.rgba8(), ref_r.rgba8());
        assert_eq!(fast.pixels_drawn(), ref_r.pixels_drawn());
    }
}
