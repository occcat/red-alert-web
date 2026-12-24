//! Player-friendly adaptive RTS lockstep and 8-tick ring-buffer prediction rollback engine.
//!
//! - Low RTT (`<= 60 ms`): crisp `1–2` tick Command Lockstep + immediate local acknowledgement
//!   hooks (EVA/unit voice response and destination cursor pulse).
//! - Higher RTT (`> 60 ms`): automatic 8-tick ring-buffer snapshot prediction hiding that
//!   rolls back & fast-forwards `< 8` ticks seamlessly when remote commands arrive and emits
//!   [`RollbackMarker`] notifications for [`AudioRollbackTracker`].
//! - Per-tick `folded_blake3_64` verification detecting any 1-bit state divergence on the
//!   exact tick it occurs.

use std::collections::BTreeMap;

use ra_core::CellCoord;

use crate::audio::AudioRollbackTracker;
use crate::codec::PROTOCOL_VERSION;
use crate::command::{EventType, NetCommand, NetPacket};
use crate::manifest::RoomManifestGuard;

/// Maximum supported multiplayer slots (`2..=8`).
pub const MAX_PLAYERS: usize = 8;
/// Ring-buffer depth for speculative prediction snapshots (`8` ticks).
pub const PREDICTION_WINDOW_TICKS: usize = 8;
/// RTT threshold (milliseconds) separating crisp lockstep from predictive rollback hiding.
pub const LOW_RTT_THRESHOLD_MS: u32 = 60;

const CONFIRMED_HASH_HISTORY_LIMIT: usize = 512;

/// Folds a 256-bit BLAKE3 digest into a 64-bit wire checksum by XORing all four 64-bit lanes.
///
/// Any 1-bit flip in the 256-bit digest flips a bit in the returned 64-bit value.
#[inline]
pub fn fold_blake3_64(digest: &[u8; 32]) -> u64 {
    let w0 = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    let w1 = u64::from_le_bytes([
        digest[8], digest[9], digest[10], digest[11], digest[12], digest[13], digest[14],
        digest[15],
    ]);
    let w2 = u64::from_le_bytes([
        digest[16], digest[17], digest[18], digest[19], digest[20], digest[21], digest[22],
        digest[23],
    ]);
    let w3 = u64::from_le_bytes([
        digest[24], digest[25], digest[26], digest[27], digest[28], digest[29], digest[30],
        digest[31],
    ]);
    w0 ^ w1 ^ w2 ^ w3
}

/// Active synchronization policy auto-selected from measured peer RTT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    /// Low RTT (`<= 60 ms`): deterministic `1–2` tick Command Lockstep with zero rollback jitter.
    CrispLockstep { input_delay_ticks: u32 },
    /// Higher RTT (`> 60 ms`): automatic `8`-tick snapshot ring-buffer prediction hiding.
    PredictiveRollback {
        input_delay_ticks: u32,
        max_prediction_ticks: u32,
    },
}

impl SyncMode {
    /// Auto-tunes synchronization parameters from smoothed `rtt_ms`.
    #[inline]
    pub const fn for_rtt_ms(rtt_ms: u32) -> Self {
        if rtt_ms <= 30 {
            Self::CrispLockstep {
                input_delay_ticks: 1,
            }
        } else if rtt_ms <= LOW_RTT_THRESHOLD_MS {
            Self::CrispLockstep {
                input_delay_ticks: 2,
            }
        } else {
            Self::PredictiveRollback {
                input_delay_ticks: 2,
                max_prediction_ticks: PREDICTION_WINDOW_TICKS as u32,
            }
        }
    }

    #[inline]
    pub const fn input_delay_ticks(self) -> u32 {
        match self {
            Self::CrispLockstep { input_delay_ticks }
            | Self::PredictiveRollback {
                input_delay_ticks, ..
            } => input_delay_ticks,
        }
    }

    #[inline]
    pub const fn max_prediction_ticks(self) -> u32 {
        match self {
            Self::CrispLockstep { .. } => 0,
            Self::PredictiveRollback {
                max_prediction_ticks,
                ..
            } => max_prediction_ticks,
        }
    }
}

/// Immediate local UX acknowledgement emitted when the local player issues a command,
/// giving zero-latency feel even while commands travel through lockstep scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalAckEvent {
    /// Trigger immediate EVA / selected unit voice acknowledgement.
    ImmediateVoice {
        event_type: EventType,
        unit_count: u16,
    },
    /// Render immediate destination/attack cursor confirmation pulse at `target_cell`.
    CursorPulse {
        target_cell: CellCoord,
        is_attack: bool,
    },
    /// Command scheduled onto the authoritative lockstep turn timeline.
    CommandQueued {
        scheduled_tick: u32,
        event_type: EventType,
    },
}

/// Marker emitted whenever speculative prediction rolls back and fast-forwards,
/// informing [`AudioRollbackTracker`] and visual smoothers of the exact tick span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RollbackMarker {
    pub rollback_to_tick: u32,
    pub resimulated_to_tick: u32,
    pub depth: u32,
}

/// Exact-tick state hash divergence report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesyncEvent {
    pub tick: u32,
    pub peer_slot: u8,
    pub local_folded_hash: u64,
    pub remote_folded_hash: u64,
}

/// Complete authoritative turn delivered by the relay or peer mesh for a single tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritativeTurn {
    pub tick: u32,
    /// Per-slot command bundles (canonicalized by ascending player slot).
    pub player_commands: Vec<(u8, Vec<NetCommand>)>,
    /// Optional per-peer `folded_blake3_64` state hashes reported for `tick`.
    pub peer_hashes: Vec<(u8, u64)>,
}

impl AuthoritativeTurn {
    /// Normalizes commands by ascending slot and drops empty command lists for canonical comparison.
    pub fn canonical_commands(&self) -> Vec<(u8, Vec<NetCommand>)> {
        let mut by_slot: BTreeMap<u8, Vec<NetCommand>> = BTreeMap::new();
        for (slot, cmds) in &self.player_commands {
            let entry = by_slot.entry(*slot).or_default();
            for c in cmds {
                if !matches!(c, NetCommand::Empty | NetCommand::FrameSync { .. }) {
                    entry.push(c.clone());
                }
            }
        }
        by_slot.retain(|_, v| !v.is_empty());
        by_slot.into_iter().collect()
    }
}

/// Result of advancing or reconciling a simulation tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnStepReport {
    pub mode: SyncMode,
    pub live_tick: u32,
    pub confirmed_tick: u32,
    pub advanced: bool,
    pub rollback: Option<RollbackMarker>,
    pub desync: Option<DesyncEvent>,
    pub local_folded_hash: u64,
}

/// Error returned by [`AdaptiveLockstepEngine`] when pre-match or timeline invariants fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockstepError {
    /// Room manifest alignment has not completed across all players yet.
    ManifestNotVerified,
    /// Authoritative turn arrived out of contiguous tick order (`expected`, `received`).
    OutOfOrderTurn { expected: u32, received: u32 },
    /// Required pre-tick snapshot was missing from the 8-tick ring buffer.
    SnapshotUnavailable { required_tick: u32 },
}

#[derive(Clone, Debug)]
struct SnapshotEntry<S> {
    tick: u32,
    state: S,
    folded_hash: u64,
}

/// Player-friendly adaptive Command Lockstep + 8-tick ring-buffer snapshot prediction engine.
#[derive(Clone, Debug)]
pub struct AdaptiveLockstepEngine<S: Clone> {
    local_slot: u8,
    player_count: u8,
    rtt_ms: u32,
    mode: SyncMode,
    live_tick: u32,
    confirmed_tick: u32,
    manifest_guard: RoomManifestGuard,
    ring: [Option<SnapshotEntry<S>>; PREDICTION_WINDOW_TICKS],
    local_scheduled: BTreeMap<u32, Vec<NetCommand>>,
    predicted_turns: BTreeMap<u32, Vec<(u8, Vec<NetCommand>)>>,
    confirmed_hashes: BTreeMap<u32, u64>,
    outbox: Vec<NetPacket>,
    pub audio_tracker: AudioRollbackTracker,
    pub total_rollbacks: u64,
    pub total_resim_ticks: u64,
    pub last_desync: Option<DesyncEvent>,
}

impl<S: Clone> AdaptiveLockstepEngine<S> {
    /// Initializes an adaptive lockstep engine at tick `0`, capturing the tick-0 snapshot.
    pub fn new(
        local_slot: u8,
        initial_state: S,
        initial_folded_hash: u64,
        manifest_guard: RoomManifestGuard,
    ) -> Self {
        let player_count = manifest_guard.player_count();
        let mut ring: [Option<SnapshotEntry<S>>; PREDICTION_WINDOW_TICKS] =
            core::array::from_fn(|_| None);
        ring[0] = Some(SnapshotEntry {
            tick: 0,
            state: initial_state,
            folded_hash: initial_folded_hash,
        });
        let mut confirmed_hashes = BTreeMap::new();
        confirmed_hashes.insert(0, initial_folded_hash);

        Self {
            local_slot,
            player_count,
            rtt_ms: 20,
            mode: SyncMode::for_rtt_ms(20),
            live_tick: 0,
            confirmed_tick: 0,
            manifest_guard,
            ring,
            local_scheduled: BTreeMap::new(),
            predicted_turns: BTreeMap::new(),
            confirmed_hashes,
            outbox: Vec::new(),
            audio_tracker: AudioRollbackTracker::new(),
            total_rollbacks: 0,
            total_resim_ticks: 0,
            last_desync: None,
        }
    }

    #[inline]
    pub fn manifest_guard(&self) -> &RoomManifestGuard {
        &self.manifest_guard
    }

    #[inline]
    pub fn manifest_guard_mut(&mut self) -> &mut RoomManifestGuard {
        &mut self.manifest_guard
    }

    #[inline(always)]
    pub const fn local_slot(&self) -> u8 {
        self.local_slot
    }

    #[inline(always)]
    pub const fn player_count(&self) -> u8 {
        self.player_count
    }

    #[inline(always)]
    pub const fn mode(&self) -> SyncMode {
        self.mode
    }

    #[inline(always)]
    pub const fn rtt_ms(&self) -> u32 {
        self.rtt_ms
    }

    #[inline(always)]
    pub const fn live_tick(&self) -> u32 {
        self.live_tick
    }

    #[inline(always)]
    pub const fn confirmed_tick(&self) -> u32 {
        self.confirmed_tick
    }

    /// Updates measured round-trip latency and auto-tunes between crisp `1–2` tick
    /// Command Lockstep (`<= 60 ms`) and `8`-tick predictive rollback (`> 60 ms`).
    pub fn update_rtt_ms(&mut self, rtt_ms: u32) -> SyncMode {
        self.rtt_ms = rtt_ms;
        self.mode = SyncMode::for_rtt_ms(rtt_ms);
        self.mode
    }

    /// Submits a local player command, immediately returning UX acknowledgement hooks
    /// (EVA/unit voice + destination cursor pulse) and queuing a wire packet for `live_tick + delay`.
    pub fn submit_local_command(&mut self, mut cmd: NetCommand) -> (u32, Vec<LocalAckEvent>) {
        if let NetCommand::MegaMission { ref mut units, .. }
        | NetCommand::UnitOrder { ref mut units, .. }
        | NetCommand::WaypointOp { ref mut units, .. } = cmd
        {
            NetCommand::canonicalize_units(units);
        }

        let scheduled_tick = self
            .live_tick
            .saturating_add(self.mode.input_delay_ticks().max(1));
        let mut acks = Vec::with_capacity(3);
        let ev = cmd.event_type();

        match &cmd {
            NetCommand::MegaMission {
                units,
                target,
                dest,
                ..
            } => {
                acks.push(LocalAckEvent::ImmediateVoice {
                    event_type: ev,
                    unit_count: units.len().min(u16::MAX as usize) as u16,
                });
                acks.push(LocalAckEvent::CursorPulse {
                    target_cell: dest.to_cell(),
                    is_attack: target.is_some(),
                });
            }
            NetCommand::UnitOrder { units, .. } => {
                acks.push(LocalAckEvent::ImmediateVoice {
                    event_type: ev,
                    unit_count: units.len().min(u16::MAX as usize) as u16,
                });
            }
            NetCommand::FireSuperWeapon { target_cell, .. } => {
                acks.push(LocalAckEvent::ImmediateVoice {
                    event_type: ev,
                    unit_count: 1,
                });
                acks.push(LocalAckEvent::CursorPulse {
                    target_cell: *target_cell,
                    is_attack: true,
                });
            }
            NetCommand::BuildingOp { cell, .. } => {
                acks.push(LocalAckEvent::ImmediateVoice {
                    event_type: ev,
                    unit_count: 1,
                });
                acks.push(LocalAckEvent::CursorPulse {
                    target_cell: *cell,
                    is_attack: false,
                });
            }
            NetCommand::Produce { .. } => {
                acks.push(LocalAckEvent::ImmediateVoice {
                    event_type: ev,
                    unit_count: 1,
                });
            }
            _ => {}
        }

        acks.push(LocalAckEvent::CommandQueued {
            scheduled_tick,
            event_type: ev,
        });

        self.local_scheduled
            .entry(scheduled_tick)
            .or_default()
            .push(cmd.clone());

        self.outbox.push(NetPacket {
            protocol_version: PROTOCOL_VERSION,
            sender_slot: self.local_slot,
            turn_tick: scheduled_tick,
            commands: vec![cmd],
        });

        (scheduled_tick, acks)
    }

    /// Drains outbound [`NetPacket`]s ready to be transmitted over WebSocket/HTTP/TCP/UDP.
    pub fn drain_outbox(&mut self) -> Vec<NetPacket> {
        core::mem::take(&mut self.outbox)
    }

    /// Returns the stored confirmed `folded_blake3_64` digest for `tick`, if still retained.
    pub fn confirmed_hash_at(&self, tick: u32) -> Option<u64> {
        self.confirmed_hashes.get(&tick).copied()
    }

    /// Verifies a remote peer's `FrameSync` `folded_blake3_64` hash for `tick`, detecting
    /// any 1-bit divergence on the exact tick it occurs.
    pub fn verify_frame_sync(
        &mut self,
        tick: u32,
        peer_slot: u8,
        remote_folded_hash: u64,
    ) -> Option<DesyncEvent> {
        let local_folded_hash = self.confirmed_hash_at(tick)?;
        if local_folded_hash != remote_folded_hash {
            let ev = DesyncEvent {
                tick,
                peer_slot,
                local_folded_hash,
                remote_folded_hash,
            };
            self.last_desync = Some(ev);
            Some(ev)
        } else {
            None
        }
    }

    /// Speculatively advances one local tick when running in `PredictiveRollback` mode (`RTT > 60 ms`).
    ///
    /// - In `CrispLockstep` mode (`RTT <= 60 ms`), returns `advanced: false` without speculative drift.
    /// - In `PredictiveRollback` mode, advances up to `7` ticks ahead (`live_tick - confirmed_tick < 7`,
    ///   keeping the pre-tick snapshot for `confirmed_tick` intact inside the 8-tick ring buffer!).
    pub fn predict_local_tick<F, H>(
        &mut self,
        state: &mut S,
        mut step_fn: F,
        hash_fn: H,
    ) -> Result<TurnStepReport, LockstepError>
    where
        F: FnMut(&mut S, u32, &[(u8, Vec<NetCommand>)]),
        H: Fn(&S) -> u64,
    {
        if !self.manifest_guard.all_verified() {
            return Err(LockstepError::ManifestNotVerified);
        }

        let max_ahead = self
            .mode
            .max_prediction_ticks()
            .min((PREDICTION_WINDOW_TICKS - 1) as u32);
        let ahead = self.live_tick.saturating_sub(self.confirmed_tick);
        if max_ahead == 0 || ahead >= max_ahead {
            let current_hash = hash_fn(state);
            return Ok(TurnStepReport {
                mode: self.mode,
                live_tick: self.live_tick,
                confirmed_tick: self.confirmed_tick,
                advanced: false,
                rollback: None,
                desync: None,
                local_folded_hash: current_hash,
            });
        }

        // Ensure current pre-step state is preserved in the 8-tick snapshot ring.
        let pre_hash = hash_fn(state);
        self.save_snapshot(self.live_tick, state, pre_hash);

        let next_tick = self.live_tick + 1;
        let predicted = self.build_predicted_turn(next_tick);
        step_fn(state, next_tick, &predicted);
        let post_hash = hash_fn(state);
        self.live_tick = next_tick;
        self.predicted_turns.insert(next_tick, predicted);
        self.save_snapshot(next_tick, state, post_hash);

        Ok(TurnStepReport {
            mode: self.mode,
            live_tick: self.live_tick,
            confirmed_tick: self.confirmed_tick,
            advanced: true,
            rollback: None,
            desync: None,
            local_folded_hash: post_hash,
        })
    }

    /// Commits the next authoritative turn (`confirmed_tick + 1`), automatically rolling back
    /// and fast-forwarding through the 8-tick snapshot ring whenever remote commands invalidate
    /// speculative prediction, emitting [`RollbackMarker`] for [`AudioRollbackTracker`], and
    /// checking per-tick `folded_blake3_64` hashes for exact-tick divergence.
    pub fn receive_authoritative_turn<F, H>(
        &mut self,
        state: &mut S,
        turn: AuthoritativeTurn,
        mut step_fn: F,
        hash_fn: H,
    ) -> Result<TurnStepReport, LockstepError>
    where
        F: FnMut(&mut S, u32, &[(u8, Vec<NetCommand>)]),
        H: Fn(&S) -> u64,
    {
        if !self.manifest_guard.all_verified() {
            return Err(LockstepError::ManifestNotVerified);
        }

        let expected = self.confirmed_tick + 1;
        if turn.tick != expected {
            return Err(LockstepError::OutOfOrderTurn {
                expected,
                received: turn.tick,
            });
        }

        let auth_cmds = turn.canonical_commands();
        let mut rollback_marker: Option<RollbackMarker> = None;

        if turn.tick > self.live_tick {
            // Crisp lockstep (or caught up): step directly from live_tick -> turn.tick.
            let pre_hash = hash_fn(state);
            self.save_snapshot(self.live_tick, state, pre_hash);
            step_fn(state, turn.tick, &auth_cmds);
            let h = hash_fn(state);
            self.live_tick = turn.tick;
            self.confirmed_tick = turn.tick;
            self.save_snapshot(turn.tick, state, h);
            self.record_confirmed_hash(turn.tick, h);
        } else {
            // This tick was already speculatively simulated!
            let was_predicted = self.predicted_turns.remove(&turn.tick).unwrap_or_default();

            if was_predicted == auth_cmds {
                // Exact prediction hit -> zero rollback needed!
                let confirmed_hash = self
                    .snapshot_hash(turn.tick)
                    .unwrap_or_else(|| hash_fn(state));
                self.confirmed_tick = turn.tick;
                self.record_confirmed_hash(turn.tick, confirmed_hash);
            } else {
                // Misprediction -> restore snapshot at `turn.tick - 1` and re-simulate `[turn.tick ..= live_tick]`.
                let base_tick = turn.tick - 1;
                let restored =
                    self.load_snapshot(base_tick)
                        .ok_or(LockstepError::SnapshotUnavailable {
                            required_tick: base_tick,
                        })?;
                *state = restored;

                let target_live = self.live_tick;
                let depth = target_live - turn.tick + 1;
                self.audio_tracker.begin_rollback(turn.tick);

                // Re-simulate authoritative tick `turn.tick`
                step_fn(state, turn.tick, &auth_cmds);
                let auth_hash = hash_fn(state);
                self.save_snapshot(turn.tick, state, auth_hash);
                self.record_confirmed_hash(turn.tick, auth_hash);
                self.confirmed_tick = turn.tick;

                // Fast-forward remaining speculative ticks `(turn.tick + 1) ..= target_live`
                for resim_tick in (turn.tick + 1)..=target_live {
                    let cmds = self
                        .predicted_turns
                        .get(&resim_tick)
                        .cloned()
                        .unwrap_or_else(|| self.build_predicted_turn(resim_tick));
                    step_fn(state, resim_tick, &cmds);
                    let h = hash_fn(state);
                    self.save_snapshot(resim_tick, state, h);
                }

                self.audio_tracker.finish_rollback(target_live);
                self.total_rollbacks += 1;
                self.total_resim_ticks += depth as u64;
                rollback_marker = Some(RollbackMarker {
                    rollback_to_tick: turn.tick,
                    resimulated_to_tick: target_live,
                    depth,
                });
            }
        }

        self.local_scheduled.remove(&turn.tick);

        // Verify per-tick `folded_blake3_64` hashes supplied by peers (or embedded FrameSync cmds).
        let mut desync = None;
        for &(peer_slot, remote_hash) in &turn.peer_hashes {
            if let Some(ev) = self.verify_frame_sync(turn.tick, peer_slot, remote_hash) {
                desync = Some(ev);
                break;
            }
        }
        if desync.is_none() {
            for (peer_slot, cmds) in &turn.player_commands {
                for cmd in cmds {
                    if let NetCommand::FrameSync {
                        tick,
                        folded_blake3_64,
                    } = *cmd
                    {
                        if let Some(ev) = self.verify_frame_sync(tick, *peer_slot, folded_blake3_64)
                        {
                            desync = Some(ev);
                            break;
                        }
                    }
                }
                if desync.is_some() {
                    break;
                }
            }
        }

        let live_hash = hash_fn(state);
        Ok(TurnStepReport {
            mode: self.mode,
            live_tick: self.live_tick,
            confirmed_tick: self.confirmed_tick,
            advanced: true,
            rollback: rollback_marker,
            desync,
            local_folded_hash: live_hash,
        })
    }

    fn build_predicted_turn(&self, tick: u32) -> Vec<(u8, Vec<NetCommand>)> {
        let Some(local_cmds) = self.local_scheduled.get(&tick) else {
            return Vec::new();
        };
        let filtered: Vec<NetCommand> = local_cmds
            .iter()
            .filter(|c| !matches!(c, NetCommand::Empty | NetCommand::FrameSync { .. }))
            .cloned()
            .collect();
        if filtered.is_empty() {
            Vec::new()
        } else {
            vec![(self.local_slot, filtered)]
        }
    }

    fn save_snapshot(&mut self, tick: u32, state: &S, folded_hash: u64) {
        let slot = (tick as usize) % PREDICTION_WINDOW_TICKS;
        self.ring[slot] = Some(SnapshotEntry {
            tick,
            state: state.clone(),
            folded_hash,
        });
    }

    fn load_snapshot(&self, tick: u32) -> Option<S> {
        let slot = (tick as usize) % PREDICTION_WINDOW_TICKS;
        let entry = self.ring[slot].as_ref()?;
        if entry.tick == tick {
            Some(entry.state.clone())
        } else {
            None
        }
    }

    fn snapshot_hash(&self, tick: u32) -> Option<u64> {
        let slot = (tick as usize) % PREDICTION_WINDOW_TICKS;
        let entry = self.ring[slot].as_ref()?;
        if entry.tick == tick {
            Some(entry.folded_hash)
        } else {
            None
        }
    }

    fn record_confirmed_hash(&mut self, tick: u32, folded_hash: u64) {
        self.confirmed_hashes.insert(tick, folded_hash);
        while self.confirmed_hashes.len() > CONFIRMED_HASH_HISTORY_LIMIT {
            if let Some(&oldest) = self.confirmed_hashes.keys().next() {
                self.confirmed_hashes.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ra_core::{blake3_256, CoordStruct, EditionId, GenerationalId};

    use super::*;
    use crate::manifest::RoomManifest;

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct ToySimState {
        tick: u32,
        unit_x: [i32; 2],
        checksum_acc: u64,
    }

    impl ToySimState {
        fn step(&mut self, tick: u32, turn_cmds: &[(u8, Vec<NetCommand>)]) {
            self.tick = tick;
            for (slot, cmds) in turn_cmds {
                let idx = (*slot as usize) & 1;
                for cmd in cmds {
                    if let NetCommand::MegaMission { dest, .. } = cmd {
                        self.unit_x[idx] = self.unit_x[idx].wrapping_add(dest.x);
                    }
                }
            }
            self.checksum_acc = self
                .checksum_acc
                .wrapping_mul(6364136223846793005)
                .wrapping_add(
                    ((self.tick as u64) << 32)
                        ^ (self.unit_x[0] as u32 as u64)
                        ^ ((self.unit_x[1] as u32 as u64) << 16),
                );
        }

        fn folded_hash(&self) -> u64 {
            let mut buf = [0u8; 20];
            buf[0..4].copy_from_slice(&self.tick.to_le_bytes());
            buf[4..8].copy_from_slice(&self.unit_x[0].to_le_bytes());
            buf[8..12].copy_from_slice(&self.unit_x[1].to_le_bytes());
            buf[12..20].copy_from_slice(&self.checksum_acc.to_le_bytes());
            fold_blake3_64(&blake3_256(&buf))
        }
    }

    fn verified_guard() -> RoomManifestGuard {
        let m = RoomManifest::new(EditionId::Ra2, [1; 32], [2; 32], vec![]);
        let mut g = RoomManifestGuard::new(m.clone(), 2);
        assert_eq!(g.verify_peer(0, &m), Ok(()));
        assert_eq!(g.verify_peer(1, &m), Ok(()));
        g
    }

    #[test]
    fn adaptive_mode_low_rtt_lockstep_and_high_rtt_8tick_rollback_convergence() {
        let mut state_a = ToySimState::default();
        let mut state_b = ToySimState::default();
        let init_h = state_a.folded_hash();

        let mut eng_a = AdaptiveLockstepEngine::new(0, state_a.clone(), init_h, verified_guard());
        let mut eng_b = AdaptiveLockstepEngine::new(1, state_b.clone(), init_h, verified_guard());

        // Low RTT (<= 60 ms): crisp 1–2 tick Command Lockstep + immediate local acks.
        assert_eq!(
            eng_a.update_rtt_ms(25),
            SyncMode::CrispLockstep {
                input_delay_ticks: 1
            }
        );
        assert_eq!(
            eng_a.update_rtt_ms(55),
            SyncMode::CrispLockstep {
                input_delay_ticks: 2
            }
        );

        let move_a = NetCommand::MegaMission {
            units: vec![GenerationalId::new(1, 1)],
            mission: 1,
            target: None,
            dest: CoordStruct::new(256, 0, 0),
            follow: None,
            queued: false,
        };
        let (sched_a, acks) = eng_a.submit_local_command(move_a.clone());
        assert_eq!(sched_a, 2);
        assert!(acks
            .iter()
            .any(|a| matches!(a, LocalAckEvent::ImmediateVoice { .. })));
        assert!(acks
            .iter()
            .any(|a| matches!(a, LocalAckEvent::CursorPulse { .. })));

        // In low RTT lockstep, predict_local_tick does not speculatively drift ahead.
        let r0 =
            eng_a.predict_local_tick(&mut state_a, ToySimState::step, ToySimState::folded_hash);
        assert!(matches!(
            r0,
            Ok(TurnStepReport {
                advanced: false,
                ..
            })
        ));

        // High RTT (> 60 ms): automatically switches to 8-tick predictive rollback!
        assert_eq!(
            eng_a.update_rtt_ms(120),
            SyncMode::PredictiveRollback {
                input_delay_ticks: 2,
                max_prediction_ticks: 8,
            }
        );
        eng_b.update_rtt_ms(120);

        // Peer A predicts 5 ticks ahead before remote peer B's command at tick 2 arrives.
        for _ in 1..=5 {
            let rep =
                eng_a.predict_local_tick(&mut state_a, ToySimState::step, ToySimState::folded_hash);
            assert!(matches!(rep, Ok(TurnStepReport { advanced: true, .. })));
        }
        assert_eq!(eng_a.live_tick(), 5);
        assert_eq!(eng_a.confirmed_tick(), 0);

        // Remote Peer B actually issued a move on tick 2!
        let move_b = NetCommand::MegaMission {
            units: vec![GenerationalId::new(2, 1)],
            mission: 1,
            target: None,
            dest: CoordStruct::new(512, 0, 0),
            follow: None,
            queued: false,
        };

        // Tick 1 authoritative (empty) -> matches prediction, zero rollback.
        let t1 = AuthoritativeTurn {
            tick: 1,
            player_commands: vec![],
            peer_hashes: vec![],
        };
        let r1 = eng_a.receive_authoritative_turn(
            &mut state_a,
            t1.clone(),
            ToySimState::step,
            ToySimState::folded_hash,
        );
        assert!(matches!(r1, Ok(TurnStepReport { rollback: None, .. })));
        let _ = eng_b.receive_authoritative_turn(
            &mut state_b,
            t1,
            ToySimState::step,
            ToySimState::folded_hash,
        );

        // Tick 2 authoritative includes Peer B's move -> Peer A rolls back from tick 5 to tick 2
        // (depth 4 < 8) and fast-forwards cleanly, emitting RollbackMarker!
        let t2 = AuthoritativeTurn {
            tick: 2,
            player_commands: vec![(0, vec![move_a]), (1, vec![move_b])],
            peer_hashes: vec![],
        };
        let r2 = match eng_a.receive_authoritative_turn(
            &mut state_a,
            t2.clone(),
            ToySimState::step,
            ToySimState::folded_hash,
        ) {
            Ok(r) => r,
            Err(e) => panic!("turn 2 failed: {e:?}"),
        };
        assert_eq!(
            r2.rollback,
            Some(RollbackMarker {
                rollback_to_tick: 2,
                resimulated_to_tick: 5,
                depth: 4,
            })
        );
        assert_eq!(eng_a.total_rollbacks, 1);

        // Bring Peer B cleanly through ticks 2..=5 and confirm bit-exact state convergence!
        let _ = eng_b.receive_authoritative_turn(
            &mut state_b,
            t2,
            ToySimState::step,
            ToySimState::folded_hash,
        );
        for tick in 3..=5u32 {
            let empty_turn = AuthoritativeTurn {
                tick,
                player_commands: vec![],
                peer_hashes: vec![],
            };
            let _ = eng_a.receive_authoritative_turn(
                &mut state_a,
                empty_turn.clone(),
                ToySimState::step,
                ToySimState::folded_hash,
            );
            let _ = eng_b.receive_authoritative_turn(
                &mut state_b,
                empty_turn,
                ToySimState::step,
                ToySimState::folded_hash,
            );
        }
        assert_eq!(state_a, state_b);
        assert_eq!(eng_a.confirmed_hash_at(5), eng_b.confirmed_hash_at(5));

        // 1-bit divergence on tick 5 is caught on exact tick 5!
        let true_h = match eng_a.confirmed_hash_at(5) {
            Some(h) => h,
            None => panic!("missing tick 5 hash"),
        };
        let flipped_1bit = true_h ^ 1;
        let desync = eng_a.verify_frame_sync(5, 1, flipped_1bit);
        assert_eq!(
            desync,
            Some(DesyncEvent {
                tick: 5,
                peer_slot: 1,
                local_folded_hash: true_h,
                remote_folded_hash: flipped_1bit,
            })
        );
    }

    #[test]
    fn refuses_simulation_until_room_manifest_verified() {
        let m = RoomManifest::new(EditionId::Yr, [1; 32], [2; 32], vec![]);
        let guard = RoomManifestGuard::new(m, 2);
        let mut s = ToySimState::default();
        let mut eng = AdaptiveLockstepEngine::new(0, s.clone(), s.folded_hash(), guard);
        assert_eq!(
            eng.predict_local_tick(&mut s, ToySimState::step, ToySimState::folded_hash),
            Err(LockstepError::ManifestNotVerified)
        );
    }
}
