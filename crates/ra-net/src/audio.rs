//! Rollback-safe audio deduplication and 8 ms micro-fade cancellation keyed by
//! `u64 = (tick << 32) | (slot << 16) | sound_id`.

/// Default micro-fade duration in milliseconds when cancelling a mispredicted voice.
pub const AUDIO_CANCEL_FADE_MS: u16 = 8;

/// History horizon retained for rollback voice reconciliation (covers the 8-tick ring + margin).
const AUDIO_KEEP_TICKS: u32 = 16;

/// Outcome of attempting to trigger a sound effect during normal or rollback re-simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioAction {
    /// Start a new audio voice; `catchup_ticks` indicates how far behind live tick it was emitted.
    Play { voice_id: u32, catchup_ticks: u32 },
    /// Exact `(tick, slot, sound_id)` already sounded on the prior timeline -> suppress duplicate!
    SuppressDuplicate,
}

/// Micro-fade cancellation event emitted when a previously predicted sound did not occur on the
/// corrected authoritative timeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioCancelEvent {
    pub voice_id: u32,
    pub fade_ms: u16,
}

#[derive(Clone, Copy, Default, Debug)]
struct AudioEntry {
    key: u64,
    tick: u32,
    voice_id: u32,
    active: bool,
    pending_reverify: bool,
}

/// Zero-allocation audio rollback deduplicator tracking up to 128 recent voices.
#[derive(Clone, Debug)]
pub struct AudioRollbackTracker {
    entries: [AudioEntry; 128],
    cancel_buf: [AudioCancelEvent; 32],
    cancel_len: usize,
    next_voice: u32,
    pub played_count: u64,
    pub suppressed_count: u64,
    pub cancelled_count: u64,
}

impl Default for AudioRollbackTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioRollbackTracker {
    pub const fn new() -> Self {
        Self {
            entries: [AudioEntry {
                key: 0,
                tick: 0,
                voice_id: 0,
                active: false,
                pending_reverify: false,
            }; 128],
            cancel_buf: [AudioCancelEvent {
                voice_id: 0,
                fade_ms: 0,
            }; 32],
            cancel_len: 0,
            next_voice: 1,
            played_count: 0,
            suppressed_count: 0,
            cancelled_count: 0,
        }
    }

    #[inline(always)]
    pub const fn make_key(tick: u32, slot: u16, sound_id: u16) -> u64 {
        ((tick as u64) << 32) | ((slot as u64) << 16) | (sound_id as u64)
    }

    /// Marks voices emitted at or after `rollback_tick` for re-verification prior to re-simulating.
    pub fn begin_rollback(&mut self, rollback_tick: u32) {
        self.cancel_len = 0;
        for e in &mut self.entries {
            if e.active && e.tick >= rollback_tick {
                e.pending_reverify = true;
            }
        }
    }

    /// Records or deduplicates a sound trigger `(tick, slot, sound_id)`.
    pub fn emit(
        &mut self,
        tick: u32,
        current_live_tick: u32,
        slot: u16,
        sound_id: u16,
    ) -> AudioAction {
        let key = Self::make_key(tick, slot, sound_id);
        let mut free_idx: Option<usize> = None;
        let mut oldest_idx = 0usize;
        let mut oldest_tick = u32::MAX;

        for (i, e) in self.entries.iter_mut().enumerate() {
            if e.active {
                if e.key == key {
                    e.pending_reverify = false;
                    self.suppressed_count += 1;
                    return AudioAction::SuppressDuplicate;
                }
                if e.tick < oldest_tick {
                    oldest_tick = e.tick;
                    oldest_idx = i;
                }
            } else if free_idx.is_none() {
                free_idx = Some(i);
            }
        }

        let dst = free_idx.unwrap_or(oldest_idx);
        let vid = self.next_voice;
        self.next_voice = self.next_voice.wrapping_add(1).max(1);
        self.entries[dst] = AudioEntry {
            key,
            tick,
            voice_id: vid,
            active: true,
            pending_reverify: false,
        };
        self.played_count += 1;
        AudioAction::Play {
            voice_id: vid,
            catchup_ticks: current_live_tick.saturating_sub(tick),
        }
    }

    /// Finalizes rollback reconciliation and returns 8 ms micro-fade cancellation events for
    /// mispredicted voices that disappeared on the corrected timeline.
    pub fn finish_rollback(&mut self, live_tick: u32) -> &[AudioCancelEvent] {
        self.cancel_len = 0;
        let min_keep = live_tick.saturating_sub(AUDIO_KEEP_TICKS);
        for e in &mut self.entries {
            if !e.active {
                continue;
            }
            if e.pending_reverify {
                if self.cancel_len < self.cancel_buf.len() {
                    self.cancel_buf[self.cancel_len] = AudioCancelEvent {
                        voice_id: e.voice_id,
                        fade_ms: AUDIO_CANCEL_FADE_MS,
                    };
                    self.cancel_len += 1;
                }
                e.active = false;
                e.pending_reverify = false;
                self.cancelled_count += 1;
            } else if e.tick < min_keep {
                e.active = false;
            }
        }
        &self.cancel_buf[..self.cancel_len]
    }

    #[inline]
    pub fn last_cancellations(&self) -> &[AudioCancelEvent] {
        &self.cancel_buf[..self.cancel_len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_replayed_voices_and_cancels_mispredicted_voices() {
        let mut tracker = AudioRollbackTracker::new();
        let a1 = tracker.emit(10, 10, 0, 7);
        let a2 = tracker.emit(11, 11, 1, 9);
        assert!(matches!(a1, AudioAction::Play { voice_id: 1, .. }));
        assert!(matches!(a2, AudioAction::Play { voice_id: 2, .. }));

        tracker.begin_rollback(10);
        // Sound (10, 0, 7) still occurs on corrected timeline -> suppressed duplicate.
        assert_eq!(tracker.emit(10, 12, 0, 7), AudioAction::SuppressDuplicate);
        // Sound (11, 1, 9) vanished on corrected timeline -> cancelled with 8 ms micro-fade!
        let cancelled = tracker.finish_rollback(12);
        assert_eq!(
            cancelled,
            &[AudioCancelEvent {
                voice_id: 2,
                fade_ms: AUDIO_CANCEL_FADE_MS,
            }]
        );
    }
}
