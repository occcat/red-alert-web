//! Dual-peer deterministic lockstep & 8-tick snapshot prediction rollback verifier
//! (`ra-qa lockstep-verify`) plus `.rarpl` replay re-execution bit-parity check.

use std::collections::BTreeMap;
use std::time::Instant;

use ra_core::{to_hex_lower, CellCoord, EditionId, GenerationalId};
use ra_net::{
    decode_packet, encode_packet, fold_blake3_64, AdaptiveLockstepEngine, AuthoritativeTurn,
    LocalAckEvent, ModPackHash, NetCommand, ProduceAction, ReplayArchive, ReplayHeader,
    ReplayPlayerSlot, RoomManifest, RoomManifestGuard, SyncMode,
};
use ra_sim::{build_skirmish_preset_rules, SimCommand, SimWorld};
use serde::{Deserialize, Serialize};

/// Configuration for `ra-qa lockstep-verify`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockstepVerifyConfig {
    pub ticks: u32,
    pub rtt_ms: u32,
    pub seed: u32,
}

impl Default for LockstepVerifyConfig {
    fn default() -> Self {
        Self {
            ticks: 500,
            rtt_ms: 120,
            seed: 4242,
        }
    }
}

/// Verification summary for one synchronization regime (low-RTT lockstep or high-RTT rollback).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockstepPhaseSummary {
    pub mode_name: String,
    pub rtt_ms: u32,
    pub ticks: u32,
    pub rollbacks: u64,
    pub resim_ticks: u64,
    pub packets_encoded: usize,
    pub avg_packet_bytes: f64,
    pub max_packet_bytes: usize,
    pub peer_a_blake3: String,
    pub peer_b_blake3: String,
    pub parity_ok: bool,
    pub per_tick_checks_passed: u32,
    pub desync_probe_caught: bool,
}

/// Combined report covering low-RTT lockstep, high-RTT 8-tick rollback, and `.rarpl` replay parity.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockstepVerifyReport {
    pub low_rtt_lockstep: LockstepPhaseSummary,
    pub high_rtt_rollback: LockstepPhaseSummary,
    pub rarpl_bytes: usize,
    pub rarpl_keyframes: usize,
    pub rarpl_replay_blake3: String,
    pub rarpl_parity_ok: bool,
    pub all_passed: bool,
    pub elapsed_ms: f64,
}

fn build_peer_world(seed: u32) -> (SimWorld, Vec<GenerationalId>, Vec<GenerationalId>) {
    let rules = build_skirmish_preset_rules(EditionId::Yr);
    let mut world = SimWorld::new(EditionId::Yr, rules, 64, 64, seed);
    let h0 = world.add_house("Americans", 12_000, false);
    let h1 = world.add_house("Russians", 12_000, false);

    let _ = world.place_building_direct("GACNST", h0, CellCoord::new(6, 6), 3, 3);
    let _ = world.place_building_direct("GAPOWR", h0, CellCoord::new(10, 6), 2, 2);
    let _ = world.place_building_direct("GAWEAP", h0, CellCoord::new(6, 10), 3, 2);

    let _ = world.place_building_direct("NACNST", h1, CellCoord::new(50, 50), 3, 3);
    let _ = world.place_building_direct("NAPOWR", h1, CellCoord::new(46, 50), 2, 2);
    let _ = world.place_building_direct("NAWEAP", h1, CellCoord::new(50, 45), 3, 2);

    let mut squad_a = Vec::with_capacity(12);
    let mut squad_b = Vec::with_capacity(12);
    for k in 0..12i16 {
        squad_a.push(world.spawn_unit(
            "MTNK",
            h0,
            CellCoord::new(14 + (k % 4), 14 + (k / 4)).to_lepton_center(0),
        ));
        squad_b.push(world.spawn_unit(
            "HTNK",
            h1,
            CellCoord::new(42 + (k % 4), 42 + (k / 4)).to_lepton_center(0),
        ));
    }
    (world, squad_a, squad_b)
}

fn build_verified_guard() -> Result<RoomManifestGuard, String> {
    let manifest = RoomManifest::new(
        EditionId::Yr,
        [0x42; 32],
        [0x77; 32],
        vec![ModPackHash::new("yr-core", [0x99; 32])],
    );
    let mut guard = RoomManifestGuard::new(manifest.clone(), 2);
    guard
        .verify_peer(0, &manifest)
        .map_err(|e| format!("slot 0 manifest verify failed: {e:?}"))?;
    guard
        .verify_peer(1, &manifest)
        .map_err(|e| format!("slot 1 manifest verify failed: {e:?}"))?;
    Ok(guard)
}

fn net_commands_to_sim(turn_cmds: &[(u8, Vec<NetCommand>)]) -> Vec<SimCommand> {
    let mut out = Vec::new();
    for (slot, cmds) in turn_cmds {
        let house_id = *slot;
        for cmd in cmds {
            match cmd {
                NetCommand::MegaMission {
                    units,
                    mission,
                    target,
                    dest,
                    ..
                } => {
                    if let Some(tgt) = target {
                        out.push(SimCommand::AttackTarget {
                            units: units.clone(),
                            target: *tgt,
                        });
                    } else if *mission == 5 {
                        out.push(SimCommand::AttackMove {
                            units: units.clone(),
                            dest: *dest,
                        });
                    } else {
                        out.push(SimCommand::Move {
                            units: units.clone(),
                            dest: *dest,
                            on_bridge: false,
                            group_id: house_id + 1,
                        });
                    }
                }
                NetCommand::Produce {
                    action: ProduceAction::Start,
                    rtti_type,
                    ..
                } => {
                    let techno_id = match *rtti_type {
                        1 => "MTNK",
                        2 => "HTNK",
                        _ => "E1",
                    };
                    out.push(SimCommand::Train {
                        house_id,
                        techno_id: techno_id.to_owned(),
                    });
                }
                NetCommand::AllianceOp {
                    target_house,
                    allied,
                } => {
                    out.push(SimCommand::SetAllied {
                        house_a: house_id,
                        house_b: *target_house,
                        allied: *allied,
                    });
                }
                _ => {}
            }
        }
    }
    out
}

fn step_sim_world(world: &mut SimWorld, _tick: u32, turn_cmds: &[(u8, Vec<NetCommand>)]) {
    let sim_cmds = net_commands_to_sim(turn_cmds);
    world.step_tick(&sim_cmds);
}

fn hash_sim_world(world: &SimWorld) -> u64 {
    fold_blake3_64(&world.world_blake3())
}

fn scripted_command_for(
    tick: u32,
    slot: u8,
    squad_a: &[GenerationalId],
    squad_b: &[GenerationalId],
) -> Option<NetCommand> {
    if slot == 0 && tick % 25 == 4 {
        let step = ((tick / 25) % 4) as i16;
        let dest = CellCoord::new(24 + step * 3, 24 + step * 2).to_lepton_center(0);
        return Some(NetCommand::MegaMission {
            units: squad_a.to_vec(),
            mission: 5,
            target: None,
            dest,
            follow: None,
            queued: false,
        });
    }
    if slot == 1 && tick % 25 == 7 {
        let step = ((tick / 25) % 4) as i16;
        let dest = CellCoord::new(34 - step * 3, 34 - step * 2).to_lepton_center(0);
        return Some(NetCommand::MegaMission {
            units: squad_b.to_vec(),
            mission: 5,
            target: None,
            dest,
            follow: None,
            queued: false,
        });
    }
    if slot == 0 && tick % 80 == 12 {
        return Some(NetCommand::Produce {
            action: ProduceAction::Start,
            factory_queue: 3,
            rtti_type: 1,
            count: 1,
        });
    }
    if slot == 1 && tick % 80 == 18 {
        return Some(NetCommand::Produce {
            action: ProduceAction::Start,
            factory_queue: 3,
            rtti_type: 2,
            count: 1,
        });
    }
    None
}

fn run_low_rtt_phase(
    ticks: u32,
    seed: u32,
) -> Result<(LockstepPhaseSummary, ReplayArchive, [u8; 32]), String> {
    let (mut world_a, squad_a, squad_b) = build_peer_world(seed);
    let (mut world_b, _, _) = build_peer_world(seed);
    let init_h = hash_sim_world(&world_a);

    let mut eng_a =
        AdaptiveLockstepEngine::new(0, world_a.clone(), init_h, build_verified_guard()?);
    let mut eng_b =
        AdaptiveLockstepEngine::new(1, world_b.clone(), init_h, build_verified_guard()?);
    let mode_a = eng_a.update_rtt_ms(25);
    let mode_b = eng_b.update_rtt_ms(25);
    if !matches!(mode_a, SyncMode::CrispLockstep { .. }) || mode_a != mode_b {
        return Err(format!("expected CrispLockstep at 25ms, got {mode_a:?}"));
    }

    let mut archive = ReplayArchive::new(ReplayHeader {
        edition: EditionId::Yr,
        map_hash: [0x77; 32],
        rules_hash: [0x42; 32],
        mod_pack_hashes: vec![[0x99; 32]],
        rng_seed: seed,
        total_ticks: ticks,
        players: vec![
            ReplayPlayerSlot {
                slot: 0,
                name: String::from("PeerA"),
                side: 0,
                team: 1,
                color: 3,
                is_ai: false,
            },
            ReplayPlayerSlot {
                slot: 1,
                name: String::from("PeerB"),
                side: 1,
                team: 2,
                color: 2,
                is_ai: false,
            },
        ],
    });
    archive.record_keyframe_hash(0, init_h);

    let mut scheduled: BTreeMap<u32, Vec<(u8, Vec<NetCommand>)>> = BTreeMap::new();
    let mut packets_encoded = 0usize;
    let mut total_pkt_bytes = 0usize;
    let mut max_pkt_bytes = 0usize;
    let mut per_tick_checks_passed = 0u32;

    for tick in 1..=ticks {
        if let Some(cmd_a) = scripted_command_for(tick, 0, &squad_a, &squad_b) {
            let (_sched, acks) = eng_a.submit_local_command(cmd_a);
            if !acks
                .iter()
                .any(|a| matches!(a, LocalAckEvent::ImmediateVoice { .. }))
            {
                return Err(String::from(
                    "missing ImmediateVoice local ack in low-RTT mode",
                ));
            }
        }
        if let Some(cmd_b) = scripted_command_for(tick, 1, &squad_a, &squad_b) {
            let _ = eng_b.submit_local_command(cmd_b);
        }

        // Round-trip binary encode_packet -> decode_packet across simulated wire!
        for pkt in eng_a.drain_outbox().into_iter().chain(eng_b.drain_outbox()) {
            let wire = encode_packet(&pkt).map_err(|e| format!("encode_packet failed: {e:?}"))?;
            packets_encoded += 1;
            total_pkt_bytes += wire.len();
            max_pkt_bytes = max_pkt_bytes.max(wire.len());
            let decoded =
                decode_packet(&wire).map_err(|e| format!("decode_packet failed: {e:?}"))?;
            if decoded.turn_tick <= ticks {
                scheduled
                    .entry(decoded.turn_tick)
                    .or_default()
                    .push((decoded.sender_slot, decoded.commands));
            }
        }

        let cmds = scheduled.remove(&tick).unwrap_or_default();
        for (slot, list) in &cmds {
            archive.record_turn(tick, *slot, list.clone());
        }

        let turn = AuthoritativeTurn {
            tick,
            player_commands: cmds,
            peer_hashes: Vec::new(),
        };
        let rep_a = eng_a
            .receive_authoritative_turn(&mut world_a, turn.clone(), step_sim_world, hash_sim_world)
            .map_err(|e| format!("low-RTT peer A tick {tick} failed: {e:?}"))?;
        let rep_b = eng_b
            .receive_authoritative_turn(&mut world_b, turn, step_sim_world, hash_sim_world)
            .map_err(|e| format!("low-RTT peer B tick {tick} failed: {e:?}"))?;

        let ha = world_a.world_blake3();
        let hb = world_b.world_blake3();
        if ha != hb {
            return Err(format!(
                "low-RTT world_blake3 divergence on tick {tick}: {} != {}",
                to_hex_lower(&ha),
                to_hex_lower(&hb)
            ));
        }
        if eng_a
            .verify_frame_sync(tick, 1, rep_b.local_folded_hash)
            .is_some()
            || eng_b
                .verify_frame_sync(tick, 0, rep_a.local_folded_hash)
                .is_some()
        {
            return Err(format!("unexpected FrameSync mismatch on tick {tick}"));
        }
        if tick % 300 == 0 {
            archive.record_keyframe_hash(tick, rep_a.local_folded_hash);
        }
        per_tick_checks_passed += 1;
    }

    let final_a = world_a.world_blake3();
    let final_b = world_b.world_blake3();
    let desync_probe_caught = eng_a
        .verify_frame_sync(ticks, 1, fold_blake3_64(&final_b) ^ 1)
        .is_some();
    let avg_packet_bytes = if packets_encoded > 0 {
        total_pkt_bytes as f64 / packets_encoded as f64
    } else {
        0.0
    };

    let summary = LockstepPhaseSummary {
        mode_name: String::from("CrispLockstep(1t)"),
        rtt_ms: 25,
        ticks,
        rollbacks: eng_a.total_rollbacks + eng_b.total_rollbacks,
        resim_ticks: eng_a.total_resim_ticks + eng_b.total_resim_ticks,
        packets_encoded,
        avg_packet_bytes,
        max_packet_bytes: max_pkt_bytes,
        peer_a_blake3: to_hex_lower(&final_a),
        peer_b_blake3: to_hex_lower(&final_b),
        parity_ok: final_a == final_b && desync_probe_caught,
        per_tick_checks_passed,
        desync_probe_caught,
    };

    Ok((summary, archive, final_a))
}

fn run_high_rtt_rollback_phase(
    ticks: u32,
    rtt_ms: u32,
    seed: u32,
) -> Result<LockstepPhaseSummary, String> {
    let eff_rtt = rtt_ms.max(80);
    let (mut world_a, squad_a, squad_b) = build_peer_world(seed);
    let (mut world_b, _, _) = build_peer_world(seed);
    let init_h = hash_sim_world(&world_a);

    let mut eng_a =
        AdaptiveLockstepEngine::new(0, world_a.clone(), init_h, build_verified_guard()?);
    let mut eng_b =
        AdaptiveLockstepEngine::new(1, world_b.clone(), init_h, build_verified_guard()?);
    let mode = eng_a.update_rtt_ms(eff_rtt);
    eng_b.update_rtt_ms(eff_rtt);
    if !matches!(mode, SyncMode::PredictiveRollback { .. }) {
        return Err(format!(
            "expected PredictiveRollback at {eff_rtt}ms, got {mode:?}"
        ));
    }

    // Simulated one-way jitter lag of 3 ticks so Peer A predicts 3 ticks ahead before remote B turns arrive!
    let sim_lag_ticks: u32 = 3;
    let mut auth_timeline: BTreeMap<u32, Vec<(u8, Vec<NetCommand>)>> = BTreeMap::new();
    let mut packets_encoded = 0usize;
    let mut total_pkt_bytes = 0usize;
    let mut max_pkt_bytes = 0usize;
    let mut per_tick_checks_passed = 0u32;

    for live in 1..=ticks {
        if let Some(cmd_a) = scripted_command_for(live, 0, &squad_a, &squad_b) {
            let _ = eng_a.submit_local_command(cmd_a);
        }
        if let Some(cmd_b) = scripted_command_for(live, 1, &squad_a, &squad_b) {
            let _ = eng_b.submit_local_command(cmd_b);
        }

        for pkt in eng_a.drain_outbox().into_iter().chain(eng_b.drain_outbox()) {
            let wire = encode_packet(&pkt).map_err(|e| format!("encode_packet failed: {e:?}"))?;
            packets_encoded += 1;
            total_pkt_bytes += wire.len();
            max_pkt_bytes = max_pkt_bytes.max(wire.len());
            let decoded =
                decode_packet(&wire).map_err(|e| format!("decode_packet failed: {e:?}"))?;
            auth_timeline
                .entry(decoded.turn_tick)
                .or_default()
                .push((decoded.sender_slot, decoded.commands));
        }

        // Peer A speculatively predicts `live` while waiting for delayed remote authoritative turn.
        let _ = eng_a
            .predict_local_tick(&mut world_a, step_sim_world, hash_sim_world)
            .map_err(|e| format!("peer A predict tick {live} failed: {e:?}"))?;
        let _ = eng_b
            .predict_local_tick(&mut world_b, step_sim_world, hash_sim_world)
            .map_err(|e| format!("peer B predict tick {live} failed: {e:?}"))?;

        if live > sim_lag_ticks {
            let commit_tick = live - sim_lag_ticks;
            let cmds = auth_timeline.remove(&commit_tick).unwrap_or_default();
            let turn = AuthoritativeTurn {
                tick: commit_tick,
                player_commands: cmds,
                peer_hashes: Vec::new(),
            };
            let _ = eng_a
                .receive_authoritative_turn(
                    &mut world_a,
                    turn.clone(),
                    step_sim_world,
                    hash_sim_world,
                )
                .map_err(|e| format!("peer A commit {commit_tick} failed: {e:?}"))?;
            let _ = eng_b
                .receive_authoritative_turn(&mut world_b, turn, step_sim_world, hash_sim_world)
                .map_err(|e| format!("peer B commit {commit_tick} failed: {e:?}"))?;

            let ha = eng_a.confirmed_hash_at(commit_tick);
            let hb = eng_b.confirmed_hash_at(commit_tick);
            if ha.is_none() || ha != hb {
                return Err(format!(
                    "rollback confirmed hash mismatch at tick {commit_tick}: {ha:?} != {hb:?}"
                ));
            }
            per_tick_checks_passed += 1;
        }
    }

    // Drain remaining lagged authoritative turns `(ticks - sim_lag_ticks + 1)..=ticks`.
    let drain_start = ticks.saturating_sub(sim_lag_ticks) + 1;
    for commit_tick in drain_start..=ticks {
        let cmds = auth_timeline.remove(&commit_tick).unwrap_or_default();
        let turn = AuthoritativeTurn {
            tick: commit_tick,
            player_commands: cmds,
            peer_hashes: Vec::new(),
        };
        let _ = eng_a
            .receive_authoritative_turn(&mut world_a, turn.clone(), step_sim_world, hash_sim_world)
            .map_err(|e| format!("peer A drain {commit_tick} failed: {e:?}"))?;
        let _ = eng_b
            .receive_authoritative_turn(&mut world_b, turn, step_sim_world, hash_sim_world)
            .map_err(|e| format!("peer B drain {commit_tick} failed: {e:?}"))?;

        let ha = eng_a.confirmed_hash_at(commit_tick);
        let hb = eng_b.confirmed_hash_at(commit_tick);
        if ha.is_none() || ha != hb {
            return Err(format!(
                "rollback drain hash mismatch at tick {commit_tick}: {ha:?} != {hb:?}"
            ));
        }
        per_tick_checks_passed += 1;
    }

    let final_a = world_a.world_blake3();
    let final_b = world_b.world_blake3();
    if final_a != final_b {
        return Err(format!(
            "high-RTT final world_blake3 divergence: {} != {}",
            to_hex_lower(&final_a),
            to_hex_lower(&final_b)
        ));
    }

    let desync_probe_caught = eng_a
        .verify_frame_sync(ticks, 1, fold_blake3_64(&final_b) ^ 1)
        .is_some();
    let total_rollbacks = eng_a.total_rollbacks + eng_b.total_rollbacks;
    let avg_packet_bytes = if packets_encoded > 0 {
        total_pkt_bytes as f64 / packets_encoded as f64
    } else {
        0.0
    };

    Ok(LockstepPhaseSummary {
        mode_name: String::from("PredictiveRollback(8t)"),
        rtt_ms: eff_rtt,
        ticks,
        rollbacks: total_rollbacks,
        resim_ticks: eng_a.total_resim_ticks + eng_b.total_resim_ticks,
        packets_encoded,
        avg_packet_bytes,
        max_packet_bytes: max_pkt_bytes,
        peer_a_blake3: to_hex_lower(&final_a),
        peer_b_blake3: to_hex_lower(&final_b),
        parity_ok: final_a == final_b && total_rollbacks > 0 && desync_probe_caught,
        per_tick_checks_passed,
        desync_probe_caught,
    })
}

/// Runs full dual-peer verification across low-RTT lockstep, high-RTT 8-tick snapshot rollback,
/// and `.rarpl` replay archive re-execution + keyframe timeline scrubbing.
pub fn run_lockstep_verify(cfg: &LockstepVerifyConfig) -> Result<LockstepVerifyReport, String> {
    if cfg.ticks < 30 {
        return Err(String::from(
            "ticks must be >= 30 to exercise rollback and commands",
        ));
    }
    let start = Instant::now();

    let (low_rtt_lockstep, archive, expected_blake3) = run_low_rtt_phase(cfg.ticks, cfg.seed)?;
    let high_rtt_rollback = run_high_rtt_rollback_phase(cfg.ticks, cfg.rtt_ms, cfg.seed)?;

    // Encode & decode `.rarpl` archive, test 300-tick keyframe scrub, and replay from scratch!
    let rarpl_raw = archive
        .encode_bytes()
        .map_err(|e| format!("rarpl encode failed: {e:?}"))?;
    let decoded = ReplayArchive::decode_bytes(&rarpl_raw)
        .map_err(|e| format!("rarpl decode failed: {e:?}"))?;

    if let Some(kf) = decoded.seek_keyframe_for_tick(cfg.ticks) {
        let _tail = ReplayArchive::decode_turns_from_keyframe(&rarpl_raw, kf)
            .map_err(|e| format!("rarpl keyframe scrub failed: {e:?}"))?;
    }

    let (mut replay_world, _, _) = build_peer_world(decoded.header.rng_seed);
    let mut turns_by_tick: BTreeMap<u32, Vec<(u8, Vec<NetCommand>)>> = BTreeMap::new();
    for rt in &decoded.turns {
        turns_by_tick
            .entry(rt.tick)
            .or_default()
            .push((rt.sender_slot, rt.commands.clone()));
    }
    for tick in 1..=decoded.header.total_ticks {
        let cmds = turns_by_tick.remove(&tick).unwrap_or_default();
        step_sim_world(&mut replay_world, tick, &cmds);
    }
    let replay_blake3 = replay_world.world_blake3();
    let rarpl_parity_ok = replay_blake3 == expected_blake3;
    if !rarpl_parity_ok {
        return Err(format!(
            ".rarpl replay hash mismatch: {} != {}",
            to_hex_lower(&replay_blake3),
            to_hex_lower(&expected_blake3)
        ));
    }

    let all_passed = low_rtt_lockstep.parity_ok && high_rtt_rollback.parity_ok && rarpl_parity_ok;
    if !all_passed {
        return Err(String::from(
            "lockstep verification failed one or more checks",
        ));
    }

    Ok(LockstepVerifyReport {
        low_rtt_lockstep,
        high_rtt_rollback,
        rarpl_bytes: rarpl_raw.len(),
        rarpl_keyframes: decoded.keyframes.len(),
        rarpl_replay_blake3: to_hex_lower(&replay_blake3),
        rarpl_parity_ok,
        all_passed,
        elapsed_ms: start.elapsed().as_secs_f64() * 1_000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockstep_verify_passes_low_rtt_high_rtt_rollback_and_rarpl_replay() {
        let cfg = LockstepVerifyConfig {
            ticks: 120,
            rtt_ms: 120,
            seed: 4242,
        };
        let report = match run_lockstep_verify(&cfg) {
            Ok(r) => r,
            Err(e) => panic!("lockstep_verify failed: {e}"),
        };
        assert!(report.all_passed);
        assert!(report.low_rtt_lockstep.parity_ok);
        assert!(report.high_rtt_rollback.parity_ok);
        assert!(report.high_rtt_rollback.rollbacks > 0);
        assert!(report.high_rtt_rollback.desync_probe_caught);
        assert!(report.rarpl_parity_ok);
        assert!(report.rarpl_bytes > 0);
        assert_eq!(
            report.low_rtt_lockstep.peer_a_blake3,
            report.rarpl_replay_blake3
        );
    }
}
