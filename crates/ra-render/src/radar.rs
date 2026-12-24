//! Crisp `128×128` / `256×256` isometric diamond radar minimap synthesizer.
//!
//! Composites terrain left/right `.TMP` radar colors, shroud/fog visibility bitmasks, faction
//! building/unit cells, animated radar pings, the camera viewport box, and deterministic Westwood
//! low-power static interference into an `RGBA8` buffer.

use ra_core::{blake3_256, screen_px_to_world, CellCoord, ScreenPx, VisualRng};

use crate::batcher::CameraViewport;
use crate::error::RenderError;
use crate::palette::HouseColorPreset;

/// Preset radar minimap square dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RadarSize {
    /// Classic compact sidebar radar (`128 × 128`).
    Size128,
    /// High-DPI crisp sidebar radar (`256 × 256`).
    Size256,
    /// Custom square dimension (`32..=512`).
    Custom(u16),
}

impl RadarSize {
    #[inline]
    pub const fn pixels(self) -> u16 {
        match self {
            Self::Size128 => 128,
            Self::Size256 => 256,
            Self::Custom(px) => px,
        }
    }
}

/// Fog-of-war / shroud visibility state for a map cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RadarVisibility {
    /// Never explored (solid black shroud; enemy units hidden).
    UnexploredShroud = 0,
    /// Previously explored, currently out of sensor sight (dimmed terrain; enemy units hidden).
    ExploredFog = 1,
    /// Actively visible to friendly units or gap-free sensors.
    #[default]
    Visible = 2,
}

/// Per-cell terrain radar input matching Westwood `.TMP` left/right radar RGB colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RadarTerrainCell {
    pub left_rgb: [u8; 3],
    pub right_rgb: [u8; 3],
    pub elevation: u8,
    pub visibility: RadarVisibility,
}

/// Building or unit radar blip rendered over the isometric terrain diamond.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadarBlip {
    pub cell: CellCoord,
    pub house_id: u8,
    pub footprint: [u8; 2],
    pub is_building: bool,
    pub is_ally: bool,
    pub under_attack: bool,
}

/// Animated expanding radar ping beacon (e.g. "Unit Under Attack", "Superweapon Detected").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadarPing {
    pub cell: CellCoord,
    pub color_rgba: [u8; 4],
    pub age_ticks: u16,
    pub max_ticks: u16,
}

/// Camera viewport rectangle expressed in map cell coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadarViewportBox {
    pub min_cell: CellCoord,
    pub max_cell: CellCoord,
}

impl RadarViewportBox {
    /// Projects the four corners of a `CameraViewport` into an isometric cell bounding box.
    pub fn from_camera_viewport(viewport: CameraViewport) -> Self {
        let corners = [
            ScreenPx::new(viewport.origin_x, viewport.origin_y),
            ScreenPx::new(viewport.origin_x + viewport.width, viewport.origin_y),
            ScreenPx::new(viewport.origin_x, viewport.origin_y + viewport.height),
            ScreenPx::new(
                viewport.origin_x + viewport.width,
                viewport.origin_y + viewport.height,
            ),
        ];
        let mut min_x = i16::MAX;
        let mut min_y = i16::MAX;
        let mut max_x = i16::MIN;
        let mut max_y = i16::MIN;
        for px in corners {
            let cell = screen_px_to_world(px, 0).to_cell();
            min_x = min_x.min(cell.x);
            min_y = min_y.min(cell.y);
            max_x = max_x.max(cell.x);
            max_y = max_y.max(cell.y);
        }
        Self {
            min_cell: CellCoord::new(min_x, min_y),
            max_cell: CellCoord::new(max_x, max_y),
        }
    }
}

/// Radar power / low-power interference state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadarPowerState {
    /// Normal powered operation.
    Online,
    /// Powering down / low-power transition (`progress_q8`: `0` = clear, `255` = full static).
    PoweringDown { progress_q8: u8, frame_seed: u32 },
    /// Radar offline due to insufficient power or destroyed Radar Tower / Airforce Command HQ.
    OfflineStatic { frame_seed: u32 },
}

/// Synthesizes a crisp isometric diamond `RGBA8` radar minimap (`128×128` or `256×256`).
#[derive(Clone, Debug)]
pub struct RadarMinimapSynthesizer {
    size: u16,
    rgba: Vec<u8>,
    house_colors: [[u8; 3]; 32],
}

impl RadarMinimapSynthesizer {
    pub fn new(size: RadarSize) -> Result<Self, RenderError> {
        let px = size.pixels();
        if !(32..=512).contains(&px) {
            return Err(RenderError::InvalidSurfaceDimensions {
                width: px as u32,
                height: px as u32,
            });
        }
        let house_colors: [[u8; 3]; 32] = core::array::from_fn(|slot| {
            HouseColorPreset::ALL[slot % HouseColorPreset::ALL.len()].rgb()
        });
        Ok(Self {
            size: px,
            rgba: vec![0u8; (px as usize) * (px as usize) * 4],
            house_colors,
        })
    }

    pub fn set_house_color(&mut self, house_id: u8, rgb: [u8; 3]) {
        if let Some(slot) = self.house_colors.get_mut(house_id as usize) {
            *slot = rgb;
        }
    }

    #[inline]
    pub fn width(&self) -> u16 {
        self.size
    }

    #[inline]
    pub fn height(&self) -> u16 {
        self.size
    }

    #[inline]
    pub fn rgba8(&self) -> &[u8] {
        &self.rgba
    }

    #[inline]
    pub fn pixel_at(&self, x: u16, y: u16) -> Option<[u8; 4]> {
        if x >= self.size || y >= self.size {
            return None;
        }
        let off = ((y as usize) * (self.size as usize) + (x as usize)) * 4;
        Some([
            self.rgba[off],
            self.rgba[off + 1],
            self.rgba[off + 2],
            self.rgba[off + 3],
        ])
    }

    /// Computes the deterministic `BLAKE3-256` hash of the current radar `RGBA8` buffer.
    #[inline]
    pub fn frame_hash_blake3(&self) -> [u8; 32] {
        blake3_256(&self.rgba)
    }

    /// Synthesizes a complete radar frame from terrain cells (`map_w * map_h`), blips, pings,
    /// camera viewport box, and power state.
    #[allow(clippy::too_many_arguments)]
    pub fn synthesize(
        &mut self,
        map_w: u16,
        map_h: u16,
        terrain: &[RadarTerrainCell],
        blips: &[RadarBlip],
        pings: &[RadarPing],
        viewport_box: Option<RadarViewportBox>,
        power_state: RadarPowerState,
        tick_counter: u32,
    ) -> Result<(), RenderError> {
        let mw = map_w as usize;
        let mh = map_h as usize;
        if mw == 0 || mh == 0 || terrain.len() < mw.saturating_mul(mh) {
            return Err(RenderError::InvalidSurfaceDimensions {
                width: map_w as u32,
                height: map_h as u32,
            });
        }

        // Fill background chassis bezel outside the isometric diamond.
        for px in self.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[8, 10, 14, 255]);
        }

        if let RadarPowerState::OfflineStatic { frame_seed } = power_state {
            self.apply_static_interference(255, frame_seed);
            return Ok(());
        }

        let s = self.size as i32;
        let pad = 4i32;
        let span = (s - pad * 2).max(1);
        let sum_dims = (mw + mh) as i32;

        // 1. Inverse-map every radar pixel inside the isometric diamond for hole-free terrain.
        for ry in pad..(s - pad) {
            let v_q12 = ((ry - pad) * 4096) / span;
            for rx in pad..(s - pad) {
                let u_q12 = ((rx - pad) * 4096) / span;
                // Isometric diamond mapping:
                // u = (cx - cy + mh) / (mw + mh), v = (cx + cy) / (mw + mh)
                // => cx = ((u + v) * (mw + mh) - mh) / 2
                // => cy = ((v - u) * (mw + mh) + mh) / 2
                let cx2 = (u_q12 + v_q12) * sum_dims - (mh as i32) * 4096;
                let cy2 = (v_q12 - u_q12) * sum_dims + (mh as i32) * 4096;
                let cx = cx2 >> 13;
                let cy = cy2 >> 13;
                if cx < 0 || cy < 0 || cx >= mw as i32 || cy >= mh as i32 {
                    continue;
                }
                let cell = terrain[(cy as usize) * mw + (cx as usize)];
                let color = match cell.visibility {
                    RadarVisibility::UnexploredShroud => [4, 6, 8, 255],
                    RadarVisibility::ExploredFog | RadarVisibility::Visible => {
                        let right_half = ((cx2 >> 12) & 1) != 0;
                        let base = if right_half {
                            cell.right_rgb
                        } else {
                            cell.left_rgb
                        };
                        let elev_boost = (cell.elevation as u16).min(16) * 4;
                        let r = (base[0] as u16 + elev_boost).min(255) as u8;
                        let g = (base[1] as u16 + elev_boost).min(255) as u8;
                        let b = (base[2] as u16 + elev_boost).min(255) as u8;
                        if cell.visibility == RadarVisibility::ExploredFog {
                            [r / 2, g / 2, b / 2, 255]
                        } else {
                            [r, g, b, 255]
                        }
                    }
                };
                self.set_pixel(rx, ry, color);
            }
        }

        // 2. Draw faction buildings & units (respecting shroud/fog for enemies).
        for blip in blips {
            let fw = blip.footprint[0].max(1) as i32;
            let fh = blip.footprint[1].max(1) as i32;
            let house_rgb = self.house_colors[(blip.house_id as usize) & 31];
            let blink_white = blip.under_attack && ((tick_counter / 4) & 1) == 0;
            let color = if blink_white {
                [255, 255, 255, 255]
            } else {
                [house_rgb[0], house_rgb[1], house_rgb[2], 255]
            };

            for dy in 0..fh {
                for dx in 0..fw {
                    let cx = blip.cell.x as i32 + dx;
                    let cy = blip.cell.y as i32 + dy;
                    if cx < 0 || cy < 0 || cx >= mw as i32 || cy >= mh as i32 {
                        continue;
                    }
                    let vis = terrain[(cy as usize) * mw + (cx as usize)].visibility;
                    if !blip.is_ally && vis != RadarVisibility::Visible {
                        continue;
                    }
                    let (rx, ry) = self.cell_to_radar_px(cx, cy, map_w, map_h);
                    self.set_pixel(rx, ry, color);
                    if blip.is_building || self.size >= 256 {
                        self.set_pixel(rx + 1, ry, color);
                        self.set_pixel(rx, ry + 1, color);
                        if self.size >= 256 {
                            self.set_pixel(rx + 1, ry + 1, color);
                        }
                    }
                }
            }
        }

        // 3. Draw animated expanding diamond pings.
        for ping in pings {
            if ping.max_ticks == 0 || ping.age_ticks >= ping.max_ticks {
                continue;
            }
            let (cx, cy) =
                self.cell_to_radar_px(ping.cell.x as i32, ping.cell.y as i32, map_w, map_h);
            let max_radius = (self.size as i32 / 8).max(6);
            let radius = 2 + ((ping.age_ticks as i32) * max_radius) / (ping.max_ticks as i32);
            self.draw_diamond_outline(cx, cy, radius, ping.color_rgba);
        }

        // 4. Draw crisp camera viewport box (diamond corners projected to radar space).
        if let Some(vbox) = viewport_box {
            let p0 =
                self.cell_to_radar_px(vbox.min_cell.x as i32, vbox.min_cell.y as i32, map_w, map_h);
            let p1 =
                self.cell_to_radar_px(vbox.max_cell.x as i32, vbox.min_cell.y as i32, map_w, map_h);
            let p2 =
                self.cell_to_radar_px(vbox.max_cell.x as i32, vbox.max_cell.y as i32, map_w, map_h);
            let p3 =
                self.cell_to_radar_px(vbox.min_cell.x as i32, vbox.max_cell.y as i32, map_w, map_h);
            let white = [245, 250, 255, 255];
            self.draw_line(p0.0, p0.1, p1.0, p1.1, white);
            self.draw_line(p1.0, p1.1, p2.0, p2.1, white);
            self.draw_line(p2.0, p2.1, p3.0, p3.1, white);
            self.draw_line(p3.0, p3.1, p0.0, p0.1, white);
        }

        // 5. Optional low-power static interference wipe.
        if let RadarPowerState::PoweringDown {
            progress_q8,
            frame_seed,
        } = power_state
        {
            self.apply_static_interference(progress_q8, frame_seed);
        }

        Ok(())
    }

    /// Maps an isometric map cell `(cx, cy)` to radar pixel `(rx, ry)`.
    #[inline]
    pub fn cell_to_radar_px(&self, cx: i32, cy: i32, map_w: u16, map_h: u16) -> (i32, i32) {
        let s = self.size as i32;
        let pad = 4i32;
        let span = (s - pad * 2).max(1);
        let sum_dims = (map_w as i32 + map_h as i32).max(1);
        let rx = pad + ((cx - cy + map_h as i32) * span) / sum_dims;
        let ry = pad + ((cx + cy) * span) / sum_dims;
        (rx, ry)
    }

    fn apply_static_interference(&mut self, intensity_q8: u8, frame_seed: u32) {
        if intensity_q8 == 0 {
            return;
        }
        let mut rng = VisualRng::from_seed(frame_seed ^ 0x5A17_9C31);
        let alpha = intensity_q8 as u16;
        let inv_alpha = 255u16 - alpha;
        let size = self.size as usize;

        for y in 0..size {
            let scanline_boost = if (y as u32).wrapping_add(frame_seed).is_multiple_of(7) {
                28u8
            } else {
                0u8
            };
            for x in 0..size {
                let grain = (rng.next_i32() & 0x7F) as u8;
                let snow = grain.saturating_add(scanline_boost);
                let off = (y * size + x) * 4;
                // Slight green-cyan phosphor cast matching classic Westwood radar CRT static.
                let sr = snow.saturating_sub(14) as u16;
                let sg = snow.saturating_add(10) as u16;
                let sb = snow as u16;
                self.rgba[off] = ((self.rgba[off] as u16 * inv_alpha + sr * alpha) / 255) as u8;
                self.rgba[off + 1] =
                    ((self.rgba[off + 1] as u16 * inv_alpha + sg * alpha) / 255) as u8;
                self.rgba[off + 2] =
                    ((self.rgba[off + 2] as u16 * inv_alpha + sb * alpha) / 255) as u8;
                self.rgba[off + 3] = 255;
            }
        }
    }

    #[inline]
    fn set_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.size as i32 || y >= self.size as i32 {
            return;
        }
        let off = ((y as usize) * (self.size as usize) + (x as usize)) * 4;
        self.rgba[off..off + 4].copy_from_slice(&rgba);
    }

    fn draw_diamond_outline(&mut self, cx: i32, cy: i32, r: i32, rgba: [u8; 4]) {
        self.draw_line(cx, cy - r, cx + r, cy, rgba);
        self.draw_line(cx + r, cy, cx, cy + r, rgba);
        self.draw_line(cx, cy + r, cx - r, cy, rgba);
        self.draw_line(cx - r, cy, cx, cy - r, rgba);
    }

    fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, rgba: [u8; 4]) {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.set_pixel(x0, y0, rgba);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radar_synthesizes_isometric_diamond_visibility_blips_pings_and_static() {
        let map_w = 32u16;
        let map_h = 32u16;
        let mut terrain = vec![
            RadarTerrainCell {
                left_rgb: [48, 124, 52],
                right_rgb: [40, 108, 44],
                elevation: 2,
                visibility: RadarVisibility::Visible,
            };
            (map_w as usize) * (map_h as usize)
        ];
        // Mark north corner as shroud and east corner as fog.
        for y in 0..8 {
            for x in 0..8 {
                terrain[y * 32 + x].visibility = RadarVisibility::UnexploredShroud;
            }
        }
        for y in 0..8 {
            for x in 24..32 {
                terrain[y * 32 + x].visibility = RadarVisibility::ExploredFog;
            }
        }

        let blips = [
            // Ally base visible in center
            RadarBlip {
                cell: CellCoord::new(16, 16),
                house_id: HouseColorPreset::Blue as u8,
                footprint: [3, 3],
                is_building: true,
                is_ally: true,
                under_attack: false,
            },
            // Enemy hidden inside shroud (must NOT appear!)
            RadarBlip {
                cell: CellCoord::new(2, 2),
                house_id: HouseColorPreset::Red as u8,
                footprint: [2, 2],
                is_building: false,
                is_ally: false,
                under_attack: false,
            },
        ];
        let pings = [RadarPing {
            cell: CellCoord::new(16, 16),
            color_rgba: [255, 64, 64, 255],
            age_ticks: 4,
            max_ticks: 16,
        }];
        let vbox = RadarViewportBox {
            min_cell: CellCoord::new(10, 10),
            max_cell: CellCoord::new(22, 22),
        };

        let Ok(mut radar) = RadarMinimapSynthesizer::new(RadarSize::Size128) else {
            panic!("radar creation failed");
        };
        let res = radar.synthesize(
            map_w,
            map_h,
            &terrain,
            &blips,
            &pings,
            Some(vbox),
            RadarPowerState::Online,
            10,
        );
        assert!(res.is_ok());
        assert_eq!(radar.rgba8().len(), 128 * 128 * 4);

        // Center ally base should be blue.
        let (ax, ay) = radar.cell_to_radar_px(16, 16, map_w, map_h);
        let Some(ally_px) = radar.pixel_at(ax as u16, ay as u16) else {
            panic!("ally pixel out of bounds");
        };
        assert!(ally_px[2] > 200);

        // Hidden enemy in shroud should stay dark shroud (not bright red).
        let (ex, ey) = radar.cell_to_radar_px(2, 2, map_w, map_h);
        let Some(shroud_px) = radar.pixel_at(ex as u16, ey as u16) else {
            panic!("shroud pixel out of bounds");
        };
        assert!(shroud_px[0] < 32);

        let online_hash = radar.frame_hash_blake3();

        // Offline static must be deterministic for same seed and differ from online frame.
        let res_off1 = radar.synthesize(
            map_w,
            map_h,
            &terrain,
            &blips,
            &pings,
            Some(vbox),
            RadarPowerState::OfflineStatic { frame_seed: 77 },
            11,
        );
        assert!(res_off1.is_ok());
        let static_hash_a = radar.frame_hash_blake3();
        assert_ne!(online_hash, static_hash_a);

        let res_off2 = radar.synthesize(
            map_w,
            map_h,
            &terrain,
            &blips,
            &pings,
            Some(vbox),
            RadarPowerState::OfflineStatic { frame_seed: 77 },
            11,
        );
        assert!(res_off2.is_ok());
        assert_eq!(static_hash_a, radar.frame_hash_blake3());
    }
}
