//! Priority-ordered EVA tactical speech queue with per-clip cooldown deduplication.

use std::collections::BTreeMap;

/// Urgency level of an EVA tactical announcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum EvaPriority {
    /// Routine notifications ("Construction complete", "Unit ready").
    Low = 0,
    /// Important resource/status alerts ("Low power", "Insufficient funds").
    Normal = 1,
    /// Combat alerts ("Our base is under attack", "Unit lost").
    High = 2,
    /// Immediate superweapon / victory-defeat alerts ("Warning: Nuclear Missile launched").
    Critical = 3,
}

/// Request to play an EVA speech clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaClipRequest {
    pub sound_id: u16,
    pub priority: EvaPriority,
    pub subtitle_key: String,
    /// Minimum ticks before the same `sound_id` may be queued again.
    pub cooldown_ticks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct QueuedEva {
    req: EvaClipRequest,
    seq: u64,
}

/// Priority queue for EVA announcements that prevents alert spam and lets `Critical` warnings
/// interrupt lower-priority announcements.
#[derive(Debug, Clone, Default)]
pub struct EvaSpeechQueue {
    queue: Vec<QueuedEva>,
    active: Option<EvaClipRequest>,
    last_played_tick: BTreeMap<u16, u32>,
    next_seq: u64,
    max_queued: usize,
}

impl EvaSpeechQueue {
    pub fn new() -> Self {
        Self {
            queue: Vec::new(),
            active: None,
            last_played_tick: BTreeMap::new(),
            next_seq: 0,
            max_queued: 8,
        }
    }

    /// Attempts to enqueue an EVA speech request at `current_tick`.
    ///
    /// Returns `true` if accepted, or `false` if suppressed by cooldown or duplicate queue entry.
    pub fn enqueue(&mut self, current_tick: u32, req: EvaClipRequest) -> bool {
        if let Some(&last_tick) = self.last_played_tick.get(&req.sound_id) {
            if current_tick.saturating_sub(last_tick) < req.cooldown_ticks {
                return false;
            }
        }
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.sound_id == req.sound_id)
        {
            return false;
        }
        if self.queue.iter().any(|q| q.req.sound_id == req.sound_id) {
            return false;
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.queue.push(QueuedEva { req, seq });

        // Sort highest priority first, FIFO within equal priority.
        self.queue.sort_by(|a, b| {
            b.req
                .priority
                .cmp(&a.req.priority)
                .then_with(|| a.seq.cmp(&b.seq))
        });

        if self.queue.len() > self.max_queued {
            self.queue.truncate(self.max_queued);
        }
        true
    }

    /// Checks whether the next queued EVA clip should start now (either because `channel_busy`
    /// is `false`, or because a `Critical` clip preempts a non-`Critical` active clip).
    pub fn poll_next(&mut self, current_tick: u32, channel_busy: bool) -> Option<EvaClipRequest> {
        if !channel_busy {
            self.active = None;
        }
        let next_priority = self.queue.first()?.req.priority;
        if channel_busy {
            let active_priority = self
                .active
                .as_ref()
                .map_or(EvaPriority::Low, |a| a.priority);
            if next_priority < EvaPriority::Critical || active_priority == EvaPriority::Critical {
                return None;
            }
        }

        let popped = self.queue.remove(0).req;
        self.last_played_tick.insert(popped.sound_id, current_tick);
        self.active = Some(popped.clone());
        Some(popped)
    }

    /// Returns the currently active EVA request (for UI subtitles), if any.
    pub fn active_request(&self) -> Option<&EvaClipRequest> {
        self.active.as_ref()
    }

    /// Returns the number of queued waiting EVA announcements.
    pub fn pending_len(&self) -> usize {
        self.queue.len()
    }

    /// Clears queued and active EVA state (e.g. on mission restart).
    pub fn clear(&mut self) {
        self.queue.clear();
        self.active = None;
    }
}
