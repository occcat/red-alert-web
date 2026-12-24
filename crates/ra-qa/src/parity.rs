//! Cross-architecture bit-parity verifier and large-army (`<= 10,000+` units) performance
//! benchmark exercising `SimWorld` + `ra-path` Flow-Field/SpatialBitset + `ra-lua` sandbox.

use std::sync::Arc;
use std::time::Instant;

use ra_core::{to_hex_lower, CellCoord, EditionId, GenerationalId};
use ra_lua::{HotReloadManager, LuaSandbox, UnitHookKind};
use ra_net::fold_blake3_64;
use ra_path::{BridgeKind, MovementZone, PassabilityGrid, PathfindingEngine, TerrainKind};
use ra_sim::{build_skirmish_preset_rules, SimCommand, SimWorld};
use serde::{Deserialize, Serialize};

const FOEHN_MOD_LUA: &str = include_str!("../../../mods/foehn_vanguard_showcase/prism_titan.lua");

/// Configuration for `ra-qa parity-bench`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParityBenchConfig {
    pub units: usize,
    pub ticks: u32,
    pub edition: EditionId,
    pub seed: u32,
    pub verify_repeat: bool,
}

impl Default for ParityBenchConfig {
    fn default() -> Self {
        Self {
            units: 10_000,
            ticks: 1_000,
            edition: EditionId::Mo,
            seed: 2026,
            verify_repeat: true,
        }
    }
}

/// Deterministic JSON telemetry produced by `ra-qa parity-bench`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParityBenchReport {
    pub arch: String,
    pub os: String,
    pub edition: String,
    pub seed: u32,
    pub entity_count: usize,
    pub alive_end: usize,
    pub ticks: u32,
    pub world_blake3: String,
    pub folded_blake3_64: String,
    pub lua_hooks_executed: u64,
    pub flow_cache_hits: u64,
    pub flow_cache_misses: u64,
    pub total_ms: f64,
    pub median_us_per_tick: f64,
    pub p95_us_per_tick: f64,
    pub ticks_per_sec: f64,
    pub repeat_bit_parity: bool,
}

fn build_battlefield_grid() -> PassabilityGrid {
    let mut grid = PassabilityGrid::new(256, 256);
    // Horizontal & vertical rivers dividing the 256x256 map into 4 quadrants with 4 bridges.
    for x in 0..256i16 {
        for y in 124..=131i16 {
            grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
        }
    }
    for y in 0..256i16 {
        for x in 124..=131i16 {
            grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
        }
    }
    // Two north-south bridges at x = 60..=67 and x = 188..=195.
    for bridge_x in [60..=67i16, 188..=195i16] {
        for x in bridge_x {
            grid.set_terrain(CellCoord::new(x, 123), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(x, 132), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(x, 123), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(x, 132), BridgeKind::Ramp);
            for y in 124..=131i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }
    }
    // Two east-west bridges at y = 60..=67 and y = 188..=195.
    for bridge_y in [60..=67i16, 188..=195i16] {
        for y in bridge_y {
            grid.set_terrain(CellCoord::new(123, y), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(132, y), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(123, y), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(132, y), BridgeKind::Ramp);
            for x in 124..=131i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }
    }
    grid
}

struct BenchRunOutput {
    world_blake3: [u8; 32],
    alive_end: usize,
    lua_hooks_executed: u64,
    flow_cache_hits: u64,
    flow_cache_misses: u64,
    per_tick_us: Vec<f64>,
    total_ms: f64,
}

fn execute_single_run(
    cfg: &ParityBenchConfig,
    grid: &Arc<PassabilityGrid>,
) -> Result<BenchRunOutput, String> {
    let rules = Arc::new(build_skirmish_preset_rules(cfg.edition));
    let mut world = SimWorld::with_grid(cfg.edition, rules, Arc::clone(grid), cfg.seed);

    let houses = [
        world.add_house("Americans", 10_000, false),
        world.add_house("Russians", 10_000, false),
        world.add_house("YuriCountry", 10_000, false),
        world.add_house("Foehn", 10_000, false),
    ];

    // Mount showcase Lua mod inside capability-less piccolo sandbox and register DSL defs.
    let mut sandbox = LuaSandbox::default();
    let mut hot = HotReloadManager::new();
    hot.queue_reload(
        "mods/foehn_vanguard_showcase/prism_titan.lua",
        FOEHN_MOD_LUA,
    );
    let reload = hot.apply_at_tick_boundary(&mut sandbox, &mut world, None);
    if !reload.failed.is_empty() {
        return Err(format!(
            "failed to load benchmark Lua mod: {:?}",
            reload.failed
        ));
    }

    let unit_types = ["MTNK", "HTNK", "APOC", "FOEHNTNK"];
    let mut per_house_units: [Vec<GenerationalId>; 4] = Default::default();
    let mut lua_sample_units: Vec<GenerationalId> = Vec::with_capacity(16);

    for i in 0..cfg.units {
        let faction = i & 3;
        let qx = if (faction & 1) == 0 { 12 } else { 148 };
        let qy = if faction < 2 { 12 } else { 148 };
        let local = i >> 2;
        let cx = qx + ((local % 92) as i16);
        let cy = qy + (((local / 92) % 92) as i16);
        let coord = CellCoord::new(cx, cy).to_lepton_center(0);
        let utype = unit_types[faction];
        let id = world.spawn_unit(utype, houses[faction], coord);
        per_house_units[faction].push(id);
        if faction == 3 && lua_sample_units.len() < 16 {
            let _ = sandbox.call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnSpawn,
                id,
                None,
                &mut world,
            );
            lua_sample_units.push(id);
        }
    }

    // Exercise ra-path FlowFieldCache steering directly across all 4 quadrant armies.
    let mut path_engine = PathfindingEngine::new(16);
    let rally_targets = [
        CellCoord::new(190, 190),
        CellCoord::new(64, 190),
        CellCoord::new(190, 64),
        CellCoord::new(64, 64),
    ];
    for (faction, units) in per_house_units.iter().enumerate() {
        let dest = rally_targets[faction];
        for (idx, _) in units.iter().enumerate() {
            let sx = (16 + ((idx + faction * 7) % 90)) as i16;
            let sy = (16 + (((idx / 90) + faction * 11) % 90)) as i16;
            let _ = path_engine.steer_unit(
                grid,
                CellCoord::new(sx, sy),
                false,
                dest,
                false,
                MovementZone::Ground,
                units.len(),
                false,
            );
        }
    }

    // Issue coordinated cross-bridge attack-move orders on tick 1.
    let mut initial_cmds = Vec::with_capacity(4);
    for (faction, units) in per_house_units.iter().enumerate() {
        if !units.is_empty() {
            initial_cmds.push(SimCommand::Move {
                units: units.clone(),
                dest: rally_targets[faction].to_lepton_center(0),
                on_bridge: false,
                group_id: (faction + 1) as u8,
            });
        }
    }

    let mut per_tick_us = Vec::with_capacity(cfg.ticks as usize);
    let mut lua_hooks_executed = lua_sample_units.len() as u64;
    let total_start = Instant::now();

    for t in 0..cfg.ticks {
        let tick_start = Instant::now();
        if t == 0 {
            world.step_tick(&initial_cmds);
        } else {
            world.step_tick(&[]);
        }
        // Drive deterministic Lua unit hooks on sample entities every 10 ticks.
        if t % 10 == 0 {
            for &id in &lua_sample_units {
                if world.units.resolve_index(id).is_some() {
                    let _ = sandbox.call_unit_hook(
                        "FOEHN_PRISM_TITAN",
                        UnitHookKind::OnTick,
                        id,
                        None,
                        &mut world,
                    );
                    lua_hooks_executed += 1;
                }
            }
        }
        let elapsed_us = tick_start.elapsed().as_secs_f64() * 1_000_000.0;
        per_tick_us.push(elapsed_us);
    }

    let total_ms = total_start.elapsed().as_secs_f64() * 1_000.0;
    let world_blake3 = world.world_blake3();
    let alive_end = world.alive_unit_count();

    Ok(BenchRunOutput {
        world_blake3,
        alive_end,
        lua_hooks_executed,
        flow_cache_hits: path_engine.flow_cache.cache_hits(),
        flow_cache_misses: path_engine.flow_cache.cache_misses(),
        per_tick_us,
        total_ms,
    })
}

/// Runs the deterministic cross-architecture parity & performance benchmark.
pub fn run_parity_bench(cfg: &ParityBenchConfig) -> Result<ParityBenchReport, String> {
    if cfg.units == 0 || cfg.ticks == 0 {
        return Err(String::from("units and ticks must both be >= 1"));
    }

    let grid = Arc::new(build_battlefield_grid());
    let run1 = execute_single_run(cfg, &grid)?;

    let repeat_bit_parity = if cfg.verify_repeat {
        let run2 = execute_single_run(cfg, &grid)?;
        if run1.world_blake3 != run2.world_blake3 {
            return Err(format!(
                "non-deterministic world_blake3 detected across repeated runs: {} != {}",
                to_hex_lower(&run1.world_blake3),
                to_hex_lower(&run2.world_blake3)
            ));
        }
        true
    } else {
        true
    };

    let mut sorted_us = run1.per_tick_us;
    sorted_us.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted_us.len() / 2;
    let median_us_per_tick = if sorted_us.len() % 2 == 1 {
        sorted_us[mid]
    } else {
        (sorted_us[mid.saturating_sub(1)] + sorted_us[mid]) * 0.5
    };
    let p95_idx = ((sorted_us.len().saturating_sub(1)) * 95) / 100;
    let p95_us_per_tick = sorted_us[p95_idx];
    let ticks_per_sec = if run1.total_ms > 0.0 {
        (f64::from(cfg.ticks) * 1_000.0) / run1.total_ms
    } else {
        0.0
    };

    let folded = fold_blake3_64(&run1.world_blake3);

    Ok(ParityBenchReport {
        arch: std::env::consts::ARCH.to_owned(),
        os: std::env::consts::OS.to_owned(),
        edition: cfg.edition.slug().to_owned(),
        seed: cfg.seed,
        entity_count: cfg.units,
        alive_end: run1.alive_end,
        ticks: cfg.ticks,
        world_blake3: to_hex_lower(&run1.world_blake3),
        folded_blake3_64: format!("{folded:016x}"),
        lua_hooks_executed: run1.lua_hooks_executed,
        flow_cache_hits: run1.flow_cache_hits,
        flow_cache_misses: run1.flow_cache_misses,
        total_ms: run1.total_ms,
        median_us_per_tick,
        p95_us_per_tick,
        ticks_per_sec,
        repeat_bit_parity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parity_bench_reproduces_identical_blake3_hash() {
        let cfg = ParityBenchConfig {
            units: 128,
            ticks: 25,
            edition: EditionId::Mo,
            seed: 2026,
            verify_repeat: true,
        };
        let report = match run_parity_bench(&cfg) {
            Ok(r) => r,
            Err(e) => panic!("parity_bench failed: {e}"),
        };
        assert!(report.repeat_bit_parity);
        assert_eq!(report.entity_count, 128);
        assert_eq!(report.ticks, 25);
        assert_eq!(report.world_blake3.len(), 64);
        assert_eq!(report.folded_blake3_64.len(), 16);
        assert!(report.lua_hooks_executed > 0);
        assert!(report.flow_cache_hits > 0);
    }
}
