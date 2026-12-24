//! Deterministic rollback audio deduplication and 8 ms (`352`-frame) raised-cosine micro-fade.

use std::collections::{BTreeMap, BTreeSet};

use core::f32::consts::PI;

/// Duration of the rollback cancellation micro-fade in milliseconds.
pub const MICRO_FADE_MS: u32 = 8;

/// Number of stereo frames at `44_100` Hz corresponding to `8` ms (`44_100 * 8 / 1000 = 352`).
pub const MICRO_FADE_FRAMES: usize = 352;

/// Number of recent ticks retained for rollback event reconciliation.
pub const ROLLBACK_WINDOW_TICKS: u32 = 16;

/// Packed 64-bit rollback deduplication key: `(tick << 32) | (slot << 16) | sound_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SoundEventKey(pub u64);

impl SoundEventKey {
    #[inline]
    pub const fn new(tick: u32, slot: u16, sound_id: u16) -> Self {
        Self(((tick as u64) << 32) | ((slot as u64) << 16) | (sound_id as u64))
    }

    #[inline]
    pub const fn tick(self) -> u32 {
        (self.0 >> 32) as u32
    }

    #[inline]
    pub const fn slot(self) -> u16 {
        ((self.0 >> 16) & 0xFFFF) as u16
    }

    #[inline]
    pub const fn sound_id(self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }
}

/// Decision returned by [`AudioRollbackTracker::emit`] during normal execution or rollback replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollbackEmitDecision {
    /// Sound has not played for this `(tick, slot, sound_id)`; allocate a mixer channel.
    PlayNew(SoundEventKey),
    /// Identical event was already playing from before rollback; keep it playing seamlessly.
    KeepPlaying(SoundEventKey),
}

/// Tracks recently emitted sounds across a 16-tick rollback window so re-simulated events
/// are neither double-triggered nor abruptly cut with audible DC pops.
#[derive(Debug, Clone, Default)]
pub struct AudioRollbackTracker {
    /// Active key -> mixer channel index.
    active: BTreeMap<SoundEventKey, usize>,
    /// Keys from `rollback_tick..` that must be re-confirmed during rollback replay.
    pending_confirm: BTreeSet<SoundEventKey>,
    /// Whether the simulation is currently inside a rollback re-simulation pass.
    in_rollback: bool,
    /// Lowest tick being re-simulated during the active rollback pass.
    rollback_target_tick: u32,
}

impl AudioRollbackTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if a rollback re-simulation pass is currently active.
    #[inline]
    pub fn is_rolling_back(&self) -> bool {
        self.in_rollback
    }

    /// Begins a rollback re-simulation starting from `target_tick`.
    ///
    /// All previously active events with `key.tick() >= target_tick` are placed into
    /// `pending_confirm`; any event not re-emitted before [`Self::finish_rollback`] will be
    /// smoothly faded out over [`MICRO_FADE_FRAMES`].
    pub fn begin_rollback(&mut self, target_tick: u32) {
        self.in_rollback = true;
        self.rollback_target_tick = target_tick;
        self.pending_confirm.clear();
        for &key in self.active.keys() {
            if key.tick() >= target_tick {
                self.pending_confirm.insert(key);
            }
        }
    }

    /// Records a sound trigger at `(tick, slot, sound_id)` and prunes expired window entries.
    pub fn emit(&mut self, tick: u32, slot: u16, sound_id: u16) -> RollbackEmitDecision {
        let min_tick = tick.saturating_sub(ROLLBACK_WINDOW_TICKS);
        self.active.retain(|k, _| k.tick() >= min_tick);

        let key = SoundEventKey::new(tick, slot, sound_id);
        if self.in_rollback && self.pending_confirm.remove(&key) {
            return RollbackEmitDecision::KeepPlaying(key);
        }
        if self.active.contains_key(&key) {
            return RollbackEmitDecision::KeepPlaying(key);
        }
        RollbackEmitDecision::PlayNew(key)
    }

    /// Associates a newly allocated mixer `channel` with `key`.
    pub fn register_channel(&mut self, key: SoundEventKey, channel: usize) {
        self.active.insert(key, channel);
    }

    /// Removes any tracking entries referencing `channel` (e.g. when the channel finishes or is stolen).
    pub fn clear_channel(&mut self, channel: usize) {
        self.active.retain(|_, ch| *ch != channel);
    }

    /// Completes the rollback re-simulation and returns sorted, unique mixer channel indices
    /// belonging to phantom events that were not re-emitted and must enter micro-fadeout.
    pub fn finish_rollback(&mut self) -> Vec<usize> {
        self.in_rollback = false;
        let mut channels_to_fade = BTreeSet::new();
        let unconfirmed = std::mem::take(&mut self.pending_confirm);
        for key in unconfirmed {
            if let Some(ch) = self.active.remove(&key) {
                channels_to_fade.insert(ch);
            }
        }
        channels_to_fade.into_iter().collect()
    }
}

/// Evaluates the smooth raised-cosine fade-out gain in `[0.0, 1.0]`.
///
/// When `remaining == total` (fade start), gain is `1.0`; as `remaining` approaches `0`,
/// gain smoothly curves down to `0.0` with zero slope discontinuity at both endpoints.
#[inline]
pub fn cosine_fade_gain(remaining_frames: usize, total_frames: usize) -> f32 {
    if total_frames == 0 || remaining_frames == 0 {
        return 0.0;
    }
    if remaining_frames >= total_frames {
        return 1.0;
    }
    let progress = (remaining_frames as f32) / (total_frames as f32);
    0.5 * (1.0 - (PI * progress).cos())
}
