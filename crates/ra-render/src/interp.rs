//! 120/240Hz sub-tick visual interpolation and smooth damped tactical camera scrolling.
//!
//! Strictly decouples fixed deterministic simulation tick rates (`15 / 20 / 30 / 60 Hz`) from
//! high-refresh presentation (`120 / 240 Hz` or variable VRR) without ever mutating simulation
//! state. All interpolation math uses integer `alpha_q16` (`0..=65535`) and shortest-arc `Dir256`.

use ra_core::{world_to_screen_px, CoordStruct, Dir256};

use crate::batcher::CameraViewport;

/// Standard Westwood / modern deterministic simulation tick frequencies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SimTickRate {
    /// Authentic RA2 normal multiplayer/skirmish speed (15 Hz = 66,667 us/tick).
    Hz15,
    /// RA2 fast speed (20 Hz = 50,000 us/tick).
    Hz20,
    /// RA2 faster speed (30 Hz = 33,333 us/tick).
    Hz30,
    /// High-frequency deterministic skirmish mode (60 Hz = 16,667 us/tick).
    Hz60,
    /// Arbitrary positive tick rate in Hz.
    CustomHz(u32),
}

impl SimTickRate {
    /// Duration of one deterministic simulation tick in integer microseconds.
    #[inline]
    pub const fn tick_duration_us(self) -> u32 {
        match self {
            Self::Hz15 => 66_667,
            Self::Hz20 => 50_000,
            Self::Hz30 => 33_333,
            Self::Hz60 => 16_667,
            Self::CustomHz(hz) => match 1_000_000u32.saturating_add(hz / 2).checked_div(hz) {
                Some(us) => us,
                None => 66_667,
            },
        }
    }
}

/// Result returned each presentation frame (`120 / 240 Hz`) telling the runner how many fixed
/// simulation ticks to step and what `alpha_q16` fraction to interpolate visuals with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubTickStepResult {
    /// Number of deterministic simulation ticks to execute before rendering this frame.
    pub ticks_to_advance: u32,
    /// Sub-tick visual blend factor in `0..=65535` (`0` = previous tick, `65535` = current tick).
    pub alpha_q16: u16,
}

/// Fixed-timestep accumulator decoupling `15/20/30/60 Hz` simulation from `120/240 Hz` rendering.
#[derive(Clone, Debug)]
pub struct SubTickInterpolator {
    tick_duration_us: u32,
    max_frame_dt_us: u32,
    accum_us: u64,
    alpha_q16: u16,
    total_ticks_scheduled: u64,
}

impl SubTickInterpolator {
    /// Default spiral-of-death frame delta clamp (`250 ms`).
    pub const DEFAULT_MAX_FRAME_DT_US: u32 = 250_000;

    pub const fn new(tick_rate: SimTickRate) -> Self {
        Self {
            tick_duration_us: tick_rate.tick_duration_us(),
            max_frame_dt_us: Self::DEFAULT_MAX_FRAME_DT_US,
            accum_us: 0,
            alpha_q16: 0,
            total_ticks_scheduled: 0,
        }
    }

    pub fn set_tick_rate(&mut self, tick_rate: SimTickRate) {
        self.tick_duration_us = tick_rate.tick_duration_us().max(1);
        self.accum_us %= self.tick_duration_us as u64;
        self.alpha_q16 = self.compute_alpha_q16();
    }

    pub fn set_max_frame_dt_us(&mut self, max_frame_dt_us: u32) {
        self.max_frame_dt_us = max_frame_dt_us.max(self.tick_duration_us);
    }

    pub fn reset(&mut self) {
        self.accum_us = 0;
        self.alpha_q16 = 0;
    }

    /// Advances the presentation clock by `dt_us` (e.g. `8_333` us at 120 Hz or `4_167` us at
    /// 240 Hz), yielding the exact count of fixed simulation ticks to run and visual `alpha_q16`.
    pub fn advance_frame_us(&mut self, dt_us: u32) -> SubTickStepResult {
        let clamped_dt = dt_us.min(self.max_frame_dt_us) as u64;
        self.accum_us = self.accum_us.saturating_add(clamped_dt);

        let step = self.tick_duration_us.max(1) as u64;
        let ticks = (self.accum_us / step) as u32;
        self.accum_us %= step;
        self.total_ticks_scheduled = self.total_ticks_scheduled.saturating_add(ticks as u64);
        self.alpha_q16 = self.compute_alpha_q16();

        SubTickStepResult {
            ticks_to_advance: ticks,
            alpha_q16: self.alpha_q16,
        }
    }

    #[inline]
    pub const fn tick_duration_us(&self) -> u32 {
        self.tick_duration_us
    }

    #[inline]
    pub const fn alpha_q16(&self) -> u16 {
        self.alpha_q16
    }

    #[inline]
    pub fn alpha_f32(&self) -> f32 {
        self.alpha_q16 as f32 / 65535.0
    }

    #[inline]
    pub const fn total_ticks_scheduled(&self) -> u64 {
        self.total_ticks_scheduled
    }

    #[inline]
    fn compute_alpha_q16(&self) -> u16 {
        let step = self.tick_duration_us.max(1) as u64;
        let num = self.accum_us.saturating_mul(65_535) + (step / 2);
        (num / step).min(65_535) as u16
    }
}

/// Deterministic signed integer linear interpolation using `alpha_q16` (`0..=65535`).
#[inline]
pub const fn interpolate_i32_q16(prev: i32, curr: i32, alpha_q16: u16) -> i32 {
    if alpha_q16 == 0 {
        return prev;
    }
    if alpha_q16 == u16::MAX {
        return curr;
    }
    let diff = (curr as i64) - (prev as i64);
    let prod = diff * (alpha_q16 as i64);
    let rounded = if prod >= 0 {
        (prod + 32_767) / 65_535
    } else {
        (prod - 32_767) / 65_535
    };
    (prev as i64 + rounded) as i32
}

/// Deterministic 3D Westwood lepton coordinate interpolation using `alpha_q16` (`0..=65535`).
#[inline]
pub const fn interpolate_coord_q16(
    prev: CoordStruct,
    curr: CoordStruct,
    alpha_q16: u16,
) -> CoordStruct {
    CoordStruct {
        x: interpolate_i32_q16(prev.x, curr.x, alpha_q16),
        y: interpolate_i32_q16(prev.y, curr.y, alpha_q16),
        z: interpolate_i32_q16(prev.z, curr.z, alpha_q16),
    }
}

/// Shortest-arc deterministic `Dir256` angular interpolation across the `255 <-> 0` seam.
#[inline]
pub const fn interpolate_dir256_q16(prev: Dir256, curr: Dir256, alpha_q16: u16) -> Dir256 {
    if alpha_q16 == 0 {
        return prev;
    }
    if alpha_q16 == u16::MAX {
        return curr;
    }
    let delta = prev.shortest_delta(curr) as i64;
    let prod = delta * (alpha_q16 as i64);
    let step = if prod >= 0 {
        (prod + 32_767) / 65_535
    } else {
        (prod - 32_767) / 65_535
    };
    Dir256::new(((prev.raw() as i64) + step) as u8)
}

/// Visual-only entity pose snapshot captured at tick boundaries for `120/240 Hz` interpolation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityVisualPose {
    pub coord: CoordStruct,
    pub body_dir: Dir256,
    pub turret_dir: Dir256,
    pub pitch: i8,
    pub roll: i8,
    pub recoil_q4: i8,
}

/// Interpolates position, shortest-arc body/turret headings, slope tilt, banking roll, and barrel
/// recoil between `prev` and `curr` at `alpha_q16`.
#[inline]
pub const fn interpolate_entity_pose(
    prev: EntityVisualPose,
    curr: EntityVisualPose,
    alpha_q16: u16,
) -> EntityVisualPose {
    EntityVisualPose {
        coord: interpolate_coord_q16(prev.coord, curr.coord, alpha_q16),
        body_dir: interpolate_dir256_q16(prev.body_dir, curr.body_dir, alpha_q16),
        turret_dir: interpolate_dir256_q16(prev.turret_dir, curr.turret_dir, alpha_q16),
        pitch: interpolate_i32_q16(prev.pitch as i32, curr.pitch as i32, alpha_q16) as i8,
        roll: interpolate_i32_q16(prev.roll as i32, curr.roll as i32, alpha_q16) as i8,
        recoil_q4: interpolate_i32_q16(prev.recoil_q4 as i32, curr.recoil_q4 as i32, alpha_q16)
            as i8,
    }
}

/// Smooth damped tactical camera decoupled from simulation state for buttery `120/240 Hz` scrolling.
///
/// Tracks camera coordinates in Q8 sub-pixels (`256 = 1 px`) so even slow edge-scrolling at 240 Hz
/// advances smoothly without integer truncation stutter.
#[derive(Clone, Debug)]
pub struct TacticalCamera {
    current_px_q8: [i64; 2],
    target_px_q8: [i64; 2],
    bounds_min_px: [i32; 2],
    bounds_max_px: [i32; 2],
    viewport_w: i32,
    viewport_h: i32,
    /// Damping time constant in microseconds (smaller = snappier, e.g. `45_000` us).
    damping_tau_us: u32,
    shake_offset_px: [i32; 2],
}

impl TacticalCamera {
    /// Creates a tactical camera clamped within `[bounds_min_px, bounds_max_px]`.
    pub fn new(
        viewport_w: i32,
        viewport_h: i32,
        bounds_min_px: [i32; 2],
        bounds_max_px: [i32; 2],
    ) -> Self {
        let mut cam = Self {
            current_px_q8: [0, 0],
            target_px_q8: [0, 0],
            bounds_min_px,
            bounds_max_px: [
                bounds_max_px[0].max(bounds_min_px[0]),
                bounds_max_px[1].max(bounds_min_px[1]),
            ],
            viewport_w: viewport_w.max(1),
            viewport_h: viewport_h.max(1),
            damping_tau_us: 45_000,
            shake_offset_px: [0, 0],
        };
        cam.clamp_target();
        cam.snap_to_target();
        cam
    }

    pub fn set_damping_tau_us(&mut self, tau_us: u32) {
        self.damping_tau_us = tau_us.max(1_000);
    }

    pub fn set_viewport_size(&mut self, width: i32, height: i32) {
        self.viewport_w = width.max(1);
        self.viewport_h = height.max(1);
        self.clamp_target();
    }

    /// Pans the camera target by velocity `(vx, vy)` in screen pixels per second over `dt_us`.
    pub fn pan_velocity(&mut self, vel_px_per_sec: [i32; 2], dt_us: u32) {
        let dt = dt_us as i64;
        let dx_q8 = (vel_px_per_sec[0] as i64 * dt * 256) / 1_000_000;
        let dy_q8 = (vel_px_per_sec[1] as i64 * dt * 256) / 1_000_000;
        self.target_px_q8[0] = self.target_px_q8[0].saturating_add(dx_q8);
        self.target_px_q8[1] = self.target_px_q8[1].saturating_add(dy_q8);
        self.clamp_target();
    }

    /// Applies an immediate pixel drag delta (e.g. right-mouse / middle-mouse tactical drag).
    pub fn pan_delta_px(&mut self, dx_px: i32, dy_px: i32) {
        self.target_px_q8[0] = self.target_px_q8[0].saturating_add((dx_px as i64) << 8);
        self.target_px_q8[1] = self.target_px_q8[1].saturating_add((dy_px as i64) << 8);
        self.clamp_target();
    }

    /// Smoothly moves the camera target to center on a world lepton coordinate (e.g. radar click).
    pub fn center_on_world(&mut self, coord: CoordStruct) {
        let screen = world_to_screen_px(coord);
        let top_left_x = screen.x - self.viewport_w / 2;
        let top_left_y = screen.y - self.viewport_h / 2;
        self.target_px_q8[0] = (top_left_x as i64) << 8;
        self.target_px_q8[1] = (top_left_y as i64) << 8;
        self.clamp_target();
    }

    /// Immediately aligns current camera position with the clamped target (zero damping lag).
    pub fn snap_to_target(&mut self) {
        self.current_px_q8 = self.target_px_q8;
    }

    /// Sets a transient visual-only screen-shake offset (e.g. nuclear detonation).
    pub fn set_shake_offset_px(&mut self, offset: [i32; 2]) {
        self.shake_offset_px = offset;
    }

    /// Advances smooth exponential damping in fixed `1 ms` micro-steps for refresh-rate invariance
    /// across 60 Hz, 120 Hz, and 240 Hz displays.
    pub fn step_damped(&mut self, dt_us: u32) {
        let mut remaining = dt_us.min(250_000) as i64;
        let tau = self.damping_tau_us.max(1_000) as i64;
        while remaining > 0 {
            let slice = remaining.min(1_000);
            remaining -= slice;
            // Exact integer first-order decay: alpha = slice / (tau + slice) in Q16.
            let alpha_q16 = (slice * 65_536) / (tau + slice);
            for axis in 0..2 {
                let err = self.target_px_q8[axis] - self.current_px_q8[axis];
                let step = (err * alpha_q16) >> 16;
                if step == 0 && err != 0 {
                    self.current_px_q8[axis] += err.signum();
                } else {
                    self.current_px_q8[axis] += step;
                }
            }
        }
    }

    /// Current rounded camera top-left origin in screen pixels (including visual shake offset).
    #[inline]
    pub const fn origin_px(&self) -> [i32; 2] {
        [
            ((self.current_px_q8[0] + 128) >> 8) as i32 + self.shake_offset_px[0],
            ((self.current_px_q8[1] + 128) >> 8) as i32 + self.shake_offset_px[1],
        ]
    }

    /// Target camera top-left origin in screen pixels.
    #[inline]
    pub const fn target_origin_px(&self) -> [i32; 2] {
        [
            ((self.target_px_q8[0] + 128) >> 8) as i32,
            ((self.target_px_q8[1] + 128) >> 8) as i32,
        ]
    }

    #[inline]
    pub const fn to_viewport(&self, cull_margin: i32) -> CameraViewport {
        let [ox, oy] = self.origin_px();
        CameraViewport::new(ox, oy, self.viewport_w, self.viewport_h).with_margin(cull_margin)
    }

    fn clamp_target(&mut self) {
        let min_x = (self.bounds_min_px[0] as i64) << 8;
        let min_y = (self.bounds_min_px[1] as i64) << 8;
        let max_x =
            ((self.bounds_max_px[0] - self.viewport_w).max(self.bounds_min_px[0]) as i64) << 8;
        let max_y =
            ((self.bounds_max_px[1] - self.viewport_h).max(self.bounds_min_px[1]) as i64) << 8;
        self.target_px_q8[0] = self.target_px_q8[0].clamp(min_x, max_x);
        self.target_px_q8[1] = self.target_px_q8[1].clamp(min_y, max_y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_tick_interpolator_decouples_15hz_sim_from_240hz_display() {
        let mut interp = SubTickInterpolator::new(SimTickRate::Hz15);
        // Simulate 16 frames at 240 Hz (`4_167` us each -> 66,672 us total = 1 sim tick).
        let mut total_ticks = 0u32;
        let mut prev_alpha = 0u16;
        for frame in 0..15 {
            let step = interp.advance_frame_us(4_167);
            assert_eq!(step.ticks_to_advance, 0, "unexpected tick at frame {frame}");
            assert!(
                step.alpha_q16 > prev_alpha,
                "alpha must advance monotonically across 240Hz sub-frames"
            );
            prev_alpha = step.alpha_q16;
            total_ticks += step.ticks_to_advance;
        }
        let step16 = interp.advance_frame_us(4_167);
        total_ticks += step16.ticks_to_advance;
        assert_eq!(total_ticks, 1);
        assert!(step16.alpha_q16 < 100);
        assert_eq!(interp.total_ticks_scheduled(), 1);
    }

    #[test]
    fn dir256_shortest_arc_wrap_around_and_pose_interpolation() {
        // Cross 255 -> 0 seam forward: 250 -> 6 (delta = +12)
        assert_eq!(
            interpolate_dir256_q16(Dir256::new(250), Dir256::new(6), 0),
            Dir256::new(250)
        );
        assert_eq!(
            interpolate_dir256_q16(Dir256::new(250), Dir256::new(6), 32_768),
            Dir256::new(0)
        );
        assert_eq!(
            interpolate_dir256_q16(Dir256::new(250), Dir256::new(6), u16::MAX),
            Dir256::new(6)
        );

        // Cross 0 -> 255 seam backward: 6 -> 250 (delta = -12)
        assert_eq!(
            interpolate_dir256_q16(Dir256::new(6), Dir256::new(250), 32_768),
            Dir256::new(0)
        );
        // Quarter-way across seam: 254 -> 2 (delta = +4, 25% = +1 -> 255)
        assert_eq!(
            interpolate_dir256_q16(Dir256::new(254), Dir256::new(2), 16_384),
            Dir256::new(255)
        );

        let prev = EntityVisualPose {
            coord: CoordStruct::new(1000, 2000, 104),
            body_dir: Dir256::new(252),
            turret_dir: Dir256::new(10),
            pitch: -8,
            roll: 4,
            recoil_q4: -16,
        };
        let curr = EntityVisualPose {
            coord: CoordStruct::new(1400, 2800, 208),
            body_dir: Dir256::new(4),
            turret_dir: Dir256::new(250),
            pitch: 8,
            roll: -4,
            recoil_q4: 0,
        };
        let mid = interpolate_entity_pose(prev, curr, 32_768);
        assert_eq!(mid.coord, CoordStruct::new(1200, 2400, 156));
        assert_eq!(mid.body_dir, Dir256::new(0));
        assert_eq!(mid.turret_dir, Dir256::new(2));
        assert_eq!(mid.pitch, 0);
        assert_eq!(mid.roll, 0);
        assert_eq!(mid.recoil_q4, -8);
    }

    #[test]
    fn tactical_camera_damps_consistently_at_120hz_and_240hz() {
        let mut cam120 = TacticalCamera::new(1280, 720, [-2000, -2000], [4000, 4000]);
        let mut cam240 = TacticalCamera::new(1280, 720, [-2000, -2000], [4000, 4000]);
        cam120.pan_delta_px(600, 300);
        cam240.pan_delta_px(600, 300);

        for _ in 0..12 {
            cam120.step_damped(8_333);
        }
        for _ in 0..24 {
            cam240.step_damped(4_167);
        }

        let p120 = cam120.origin_px();
        let p240 = cam240.origin_px();
        assert!(p120[0] > 400 && p120[0] < 600);
        assert!((p120[0] - p240[0]).abs() <= 4);
        assert!((p120[1] - p240[1]).abs() <= 4);
    }
}
