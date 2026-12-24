//! 64-channel isometric spatial stereo audio mixer with per-tick deduplication,
//! EVA priority speech channel, dedicated looping BGM channel, and 8 ms rollback cosine fade.

use std::collections::BTreeMap;

use core::f32::consts::FRAC_PI_2;
use ra_core::{world_to_screen_px, CoordStruct, LEPTONS_PER_CELL};

use crate::bgm::{BgmController, BgmState, BgmTrack};
use crate::eva::{EvaClipRequest, EvaSpeechQueue};
use crate::resample::StereoClip;
use crate::rollback::{
    cosine_fade_gain, AudioRollbackTracker, RollbackEmitDecision, SoundEventKey, MICRO_FADE_FRAMES,
};

/// Maximum simultaneous spatial/UI sound effect channels.
pub const MAX_SFX_CHANNELS: usize = 64;

/// Default maximum hearing distance in Westwood leptons (`24` isometric cells).
pub const DEFAULT_MAX_HEARING_LEPTONS: u32 = 24 * (LEPTONS_PER_CELL as u32);

/// Default horizontal screen pixel span mapping to full left/right stereo panning.
pub const DEFAULT_STEREO_PAN_WIDTH_PX: i32 = 960;

/// Isometric camera listener controlling spatial attenuation and stereo panning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpatialListener {
    pub camera_center: CoordStruct,
    pub max_hearing_leptons: u32,
    pub stereo_pan_width_px: i32,
}

impl Default for SpatialListener {
    fn default() -> Self {
        Self {
            camera_center: CoordStruct::ZERO,
            max_hearing_leptons: DEFAULT_MAX_HEARING_LEPTONS,
            stereo_pan_width_px: DEFAULT_STEREO_PAN_WIDTH_PX,
        }
    }
}

/// Computed stereo gains (`left`, `right`) for a world-space sound source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialGains {
    pub left: f32,
    pub right: f32,
    pub attenuation: f32,
    pub audible: bool,
}

/// Computes isometric distance attenuation and equal-power stereo panning gains.
pub fn compute_spatial_gains(listener: &SpatialListener, source: CoordStruct) -> SpatialGains {
    if listener.max_hearing_leptons == 0 {
        return SpatialGains {
            left: 0.0,
            right: 0.0,
            attenuation: 0.0,
            audible: false,
        };
    }

    let dist = listener.camera_center.distance_2d(source);
    if dist >= listener.max_hearing_leptons {
        return SpatialGains {
            left: 0.0,
            right: 0.0,
            attenuation: 0.0,
            audible: false,
        };
    }

    let norm_dist = (dist as f32) / (listener.max_hearing_leptons as f32);
    let attenuation = (1.0 - norm_dist * norm_dist).clamp(0.0, 1.0);

    let listener_px = world_to_screen_px(listener.camera_center);
    let source_px = world_to_screen_px(source);
    let half_span = (listener.stereo_pan_width_px.max(2) / 2) as f32;
    let pan = (((source_px.x - listener_px.x) as f32) / half_span).clamp(-1.0, 1.0);

    // Equal-power pan law: pan = -1 -> (1, 0), pan = 0 -> (0.707, 0.707), pan = +1 -> (0, 1).
    let angle = (pan + 1.0) * 0.5 * FRAC_PI_2;
    let left = attenuation * angle.cos();
    let right = attenuation * angle.sin();

    SpatialGains {
        left,
        right,
        attenuation,
        audible: attenuation > 0.001,
    }
}

#[derive(Debug, Clone, Default)]
struct MixerChannel {
    active: bool,
    sound_id: u16,
    frame_cursor: usize,
    gain_left: f32,
    gain_right: f32,
    looping: bool,
    started_order: u64,
    fade_remaining: usize,
    fade_total: usize,
    event_key: Option<SoundEventKey>,
}

impl MixerChannel {
    fn reset(&mut self) {
        self.active = false;
        self.frame_cursor = 0;
        self.fade_remaining = 0;
        self.fade_total = 0;
        self.event_key = None;
    }

    fn begin_fade_out(&mut self, frames: usize) {
        if !self.active {
            return;
        }
        if frames == 0 {
            self.reset();
            return;
        }
        if self.fade_total == 0 || frames < self.fade_remaining {
            self.fade_total = frames;
            self.fade_remaining = frames;
        }
    }

    fn is_fading(&self) -> bool {
        self.fade_total > 0
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingSpatialEvent {
    tick: u32,
    slot: u16,
    sound_id: u16,
    gains: SpatialGains,
}

/// Self-contained 64-channel isometric spatial mixer for both desktop and WebAssembly targets.
#[derive(Debug, Clone)]
pub struct AudioMixer {
    sfx_bank: BTreeMap<u16, StereoClip>,
    channels: Vec<MixerChannel>,
    eva_channel: MixerChannel,
    eva_queue: EvaSpeechQueue,
    bgm_channel: MixerChannel,
    bgm: BgmController,
    listener: SpatialListener,
    rollback: AudioRollbackTracker,
    pending_tick_sfx: BTreeMap<u16, PendingSpatialEvent>,
    master_volume: f32,
    sfx_volume: f32,
    eva_volume: f32,
    muted: bool,
    play_seq: u64,
}

impl Default for AudioMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioMixer {
    pub fn new() -> Self {
        Self {
            sfx_bank: BTreeMap::new(),
            channels: vec![MixerChannel::default(); MAX_SFX_CHANNELS],
            eva_channel: MixerChannel::default(),
            eva_queue: EvaSpeechQueue::new(),
            bgm_channel: MixerChannel::default(),
            bgm: BgmController::new(),
            listener: SpatialListener::default(),
            rollback: AudioRollbackTracker::new(),
            pending_tick_sfx: BTreeMap::new(),
            master_volume: 1.0,
            sfx_volume: 1.0,
            eva_volume: 1.0,
            muted: false,
            play_seq: 0,
        }
    }

    /// Registers a `44_100` Hz stereo clip under `sound_id`.
    pub fn register_clip(&mut self, sound_id: u16, clip: StereoClip) {
        self.sfx_bank.insert(sound_id, clip);
    }

    /// Returns `true` if `sound_id` is registered in the sound bank.
    pub fn has_clip(&self, sound_id: u16) -> bool {
        self.sfx_bank.contains_key(&sound_id)
    }

    /// Updates the camera listener position used for spatial attenuation & stereo pan.
    pub fn set_listener(&mut self, listener: SpatialListener) {
        self.listener = listener;
    }

    pub fn listener(&self) -> SpatialListener {
        self.listener
    }

    pub fn set_master_volume(&mut self, volume: f32) {
        self.master_volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_sfx_volume(&mut self, volume: f32) {
        self.sfx_volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_eva_volume(&mut self, volume: f32) {
        self.eva_volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Mutable access to the BGM playlist controller.
    pub fn bgm_mut(&mut self) -> &mut BgmController {
        &mut self.bgm
    }

    /// Read-only access to the BGM playlist controller.
    pub fn bgm(&self) -> &BgmController {
        &self.bgm
    }

    /// Read-only access to the EVA speech queue.
    pub fn eva_queue(&self) -> &EvaSpeechQueue {
        &self.eva_queue
    }

    /// Registers and immediately plays a BGM track by index using the dedicated looping BGM channel.
    pub fn play_bgm_track(&mut self, track_index: usize, looping: bool) -> bool {
        if !self.bgm.play_track(track_index, looping) {
            return false;
        }
        if let Some(track) = self.bgm.current_track() {
            if track.clip.is_some() {
                self.bgm_channel = MixerChannel {
                    active: true,
                    sound_id: track.id,
                    frame_cursor: 0,
                    gain_left: 1.0,
                    gain_right: 1.0,
                    looping,
                    started_order: self.next_play_seq(),
                    fade_remaining: 0,
                    fade_total: 0,
                    event_key: None,
                };
            } else {
                self.bgm_channel.reset();
            }
        }
        true
    }

    /// Convenience helper to add a BGM track directly to the playlist.
    pub fn add_bgm_track(&mut self, track: BgmTrack) -> usize {
        self.bgm.push_track(track)
    }

    /// Stops the dedicated BGM channel and updates [`BgmController`].
    pub fn stop_bgm(&mut self) {
        self.bgm.stop();
        self.bgm_channel.reset();
    }

    /// Queues a world-space spatial sound for `tick` with per-tick `sound_id` deduplication.
    ///
    /// When multiple units trigger the same `sound_id` in the same tick, only the loudest
    /// (closest to the camera) instance is retained when [`Self::flush_tick`] executes.
    pub fn queue_spatial(&mut self, tick: u32, slot: u16, sound_id: u16, world_pos: CoordStruct) {
        if !self.sfx_bank.contains_key(&sound_id) {
            return;
        }
        let gains = compute_spatial_gains(&self.listener, world_pos);
        if !gains.audible {
            return;
        }
        let replace = match self.pending_tick_sfx.get(&sound_id) {
            Some(existing) => gains.attenuation > existing.gains.attenuation,
            None => true,
        };
        if replace {
            self.pending_tick_sfx.insert(
                sound_id,
                PendingSpatialEvent {
                    tick,
                    slot,
                    sound_id,
                    gains,
                },
            );
        }
    }

    /// Flushes all deduplicated spatial sounds queued for the current tick into active SFX channels
    /// and advances the EVA priority speech queue.
    pub fn flush_tick(&mut self, current_tick: u32) -> usize {
        let pending = std::mem::take(&mut self.pending_tick_sfx);
        let mut started = 0usize;
        for event in pending.into_values() {
            if self.trigger_with_gains(event.tick, event.slot, event.sound_id, event.gains) {
                started += 1;
            }
        }
        self.tick_eva(current_tick);
        started
    }

    /// Immediately plays a world-space spatial sound without waiting for [`Self::flush_tick`].
    pub fn play_spatial_now(
        &mut self,
        tick: u32,
        slot: u16,
        sound_id: u16,
        world_pos: CoordStruct,
    ) -> bool {
        if !self.sfx_bank.contains_key(&sound_id) {
            return false;
        }
        let gains = compute_spatial_gains(&self.listener, world_pos);
        if !gains.audible {
            return false;
        }
        self.trigger_with_gains(tick, slot, sound_id, gains)
    }

    /// Immediately plays a centered non-spatial UI sound effect (button clicks, radar ping).
    pub fn play_ui(&mut self, tick: u32, sound_id: u16) -> bool {
        if !self.sfx_bank.contains_key(&sound_id) {
            return false;
        }
        let gains = SpatialGains {
            left: 0.707_106_77,
            right: 0.707_106_77,
            attenuation: 1.0,
            audible: true,
        };
        self.trigger_with_gains(tick, u16::MAX, sound_id, gains)
    }

    /// Enqueues an EVA announcement with priority scheduling and cooldown deduplication.
    pub fn enqueue_eva(&mut self, current_tick: u32, request: EvaClipRequest) -> bool {
        let accepted = self.eva_queue.enqueue(current_tick, request);
        self.tick_eva(current_tick);
        accepted
    }

    /// Polls [`EvaSpeechQueue`] and starts or preempts the dedicated EVA channel when eligible.
    pub fn tick_eva(&mut self, current_tick: u32) -> bool {
        let busy = self.eva_channel.active;
        let Some(next) = self.eva_queue.poll_next(current_tick, busy) else {
            return false;
        };
        if !self.sfx_bank.contains_key(&next.sound_id) {
            return false;
        }
        self.eva_channel = MixerChannel {
            active: true,
            sound_id: next.sound_id,
            frame_cursor: 0,
            gain_left: 1.0,
            gain_right: 1.0,
            looping: false,
            started_order: self.next_play_seq(),
            fade_remaining: 0,
            fade_total: 0,
            event_key: None,
        };
        true
    }

    /// Notifies the audio rollback tracker that a simulation rollback to `target_tick` is starting.
    pub fn begin_rollback(&mut self, target_tick: u32) {
        self.pending_tick_sfx.clear();
        self.rollback.begin_rollback(target_tick);
    }

    /// Completes the rollback re-simulation and initiates an 8 ms (`352`-frame) raised-cosine
    /// micro-fade on every phantom channel that was not re-triggered.
    pub fn finish_rollback(&mut self) -> usize {
        let to_fade = self.rollback.finish_rollback();
        let mut count = 0usize;
        for ch_idx in to_fade {
            if let Some(ch) = self.channels.get_mut(ch_idx) {
                if ch.active {
                    ch.begin_fade_out(MICRO_FADE_FRAMES);
                    count += 1;
                }
            }
        }
        count
    }

    /// Number of currently active spatial/UI SFX channels (`0..=64`).
    pub fn active_sfx_channels(&self) -> usize {
        self.channels.iter().filter(|c| c.active).count()
    }

    /// Returns `true` if the dedicated EVA channel is currently speaking.
    pub fn is_eva_speaking(&self) -> bool {
        self.eva_channel.active
    }

    /// Returns `true` if the dedicated BGM channel is actively mixing PCM audio.
    pub fn is_bgm_playing(&self) -> bool {
        self.bgm_channel.active && self.bgm.state() == BgmState::Playing
    }

    /// Mixes interleaved stereo `f32` frames (`[L0, R0, L1, R1, ...]`) into `out`.
    pub fn mix_stereo_f32(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let frames = out.len() / 2;
        if frames == 0 {
            return;
        }

        let master = if self.muted { 0.0 } else { self.master_volume };
        let sfx_scale = master * self.sfx_volume;
        let eva_scale = master * self.eva_volume;
        let bgm_scale = master * self.bgm.volume();

        // 1. Mix 64 spatial/UI SFX channels.
        for ch_idx in 0..self.channels.len() {
            let mut finished = false;
            if let Some(ch) = self.channels.get_mut(ch_idx) {
                if !ch.active {
                    continue;
                }
                let Some(clip) = self.sfx_bank.get(&ch.sound_id) else {
                    ch.reset();
                    self.rollback.clear_channel(ch_idx);
                    continue;
                };
                finished = mix_channel_into(ch, clip, out, frames, sfx_scale);
            }
            if finished {
                self.rollback.clear_channel(ch_idx);
            }
        }

        // 2. Mix dedicated EVA speech channel.
        if self.eva_channel.active {
            if let Some(clip) = self.sfx_bank.get(&self.eva_channel.sound_id) {
                let _ = mix_channel_into(&mut self.eva_channel, clip, out, frames, eva_scale);
            } else {
                self.eva_channel.reset();
            }
        }

        // 3. Mix dedicated looping BGM channel when active and not paused.
        if self.bgm_channel.active && self.bgm.state() == BgmState::Playing {
            if let Some(track) = self.bgm.current_track() {
                if let Some(ref clip) = track.clip {
                    let _ = mix_channel_into(&mut self.bgm_channel, clip, out, frames, bgm_scale);
                }
            }
        }

        // 4. Soft-clip / clamp output to [-1.0, 1.0] to prevent harsh digital wrap-around.
        for sample in out.iter_mut() {
            *sample = soft_limit(*sample);
        }
    }

    /// Mixes interleaved stereo `i16` frames (`[L0, R0, L1, R1, ...]`) into `out`.
    pub fn mix_stereo_i16(&mut self, out: &mut [i16]) {
        let mut buf = vec![0.0f32; out.len()];
        self.mix_stereo_f32(&mut buf);
        for (dst, &src) in out.iter_mut().zip(buf.iter()) {
            *dst = (src * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        }
    }

    fn trigger_with_gains(
        &mut self,
        tick: u32,
        slot: u16,
        sound_id: u16,
        gains: SpatialGains,
    ) -> bool {
        let key = match self.rollback.emit(tick, slot, sound_id) {
            RollbackEmitDecision::KeepPlaying(_) => return false,
            RollbackEmitDecision::PlayNew(k) => k,
        };

        let ch_idx = self.allocate_sfx_channel();
        self.rollback.clear_channel(ch_idx);
        let order = self.next_play_seq();
        if let Some(ch) = self.channels.get_mut(ch_idx) {
            *ch = MixerChannel {
                active: true,
                sound_id,
                frame_cursor: 0,
                gain_left: gains.left,
                gain_right: gains.right,
                looping: false,
                started_order: order,
                fade_remaining: 0,
                fade_total: 0,
                event_key: Some(key),
            };
        }
        self.rollback.register_channel(key, ch_idx);
        true
    }

    /// Finds an idle SFX channel, or steals the oldest fading channel, or steals the oldest active channel.
    fn allocate_sfx_channel(&self) -> usize {
        if let Some((idx, _)) = self.channels.iter().enumerate().find(|(_, c)| !c.active) {
            return idx;
        }
        if let Some((idx, _)) = self
            .channels
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_fading())
            .min_by_key(|(_, c)| c.started_order)
        {
            return idx;
        }
        self.channels
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| c.started_order)
            .map_or(0, |(idx, _)| idx)
    }

    #[inline]
    fn next_play_seq(&mut self) -> u64 {
        let v = self.play_seq;
        self.play_seq = self.play_seq.saturating_add(1);
        v
    }
}

fn mix_channel_into(
    ch: &mut MixerChannel,
    clip: &StereoClip,
    out: &mut [f32],
    frames: usize,
    bus_scale: f32,
) -> bool {
    let total_clip_frames = clip.frame_count();
    if total_clip_frames == 0 {
        ch.reset();
        return true;
    }

    for frame in 0..frames {
        if ch.frame_cursor >= total_clip_frames {
            if ch.looping {
                ch.frame_cursor = 0;
            } else {
                ch.reset();
                return true;
            }
        }

        let fade = if ch.fade_total > 0 {
            if ch.fade_remaining == 0 {
                ch.reset();
                return true;
            }
            let g = cosine_fade_gain(ch.fade_remaining, ch.fade_total);
            ch.fade_remaining -= 1;
            g
        } else {
            1.0
        };

        if let Some((sl, sr)) = clip.frame_f32(ch.frame_cursor) {
            let scale = bus_scale * fade;
            let dst = frame * 2;
            out[dst] += sl * ch.gain_left * scale;
            out[dst + 1] += sr * ch.gain_right * scale;
        }
        ch.frame_cursor += 1;

        if ch.fade_total > 0 && ch.fade_remaining == 0 {
            ch.reset();
            return true;
        }
    }

    false
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    if x.abs() <= 0.9 {
        x
    } else {
        x.tanh()
    }
}
