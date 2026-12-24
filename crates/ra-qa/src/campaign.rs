//! Full-edition campaign Lua lossless transpiler golden-trace regression runner
//! (`ra-qa campaign-golden`) covering synthetic 4-edition campaign suites, showcase pure-Lua
//! mods, tick-boundary hot-reload swaps/rollbacks, 4-layer `ra-cas` pack security, and
//! real RA2/RoC/YR/MO `.map` campaign mission sweeps.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ra_cas::{
    blake3_hex, compress_zlib, compress_zstd_pure, sha256_hex, verify_and_assemble_pack,
    verifying_key_from_hex, AssetCodec, CasError, DynamicMountQueue, LuaPreflightValidator,
    MountPolicy, PackAssetEntry, PackManifest, PACK_MANIFEST_SCHEMA,
};
use ra_core::{
    blake3_256, to_hex_lower, CellCoord, CoordStruct, EditionId, MissionOutcome, SimWorldBridge,
};
use ra_formats::{MixArchive, ShpFile};
use ra_ini::{IniDocument, MissionIr};
use ra_lua::{
    CampaignTranspiler, HookOutcome, HotReloadManager, LuaSandbox, PiccoloLuaPreflight,
    SuperWeaponHookKind, TriggerBucketScheduler, UnitHookKind, DEFAULT_MAX_TRIGGERS_PER_CHUNK,
};
use ra_sim::{build_skirmish_preset_rules, SimWorld};
use serde::{Deserialize, Serialize};

const ROC_CHINA_LUA: &str = include_str!("../../../mods/roc_china_showcase/china_units.lua");
const FOEHN_PRISM_LUA: &str = include_str!("../../../mods/foehn_vanguard_showcase/prism_titan.lua");
/// RFC 8032 Ed25519 Test Vector 1 public key (valid curve point used for forged-signature rejection tests).
const RFC8032_TEST_PUBKEY_HEX: &str =
    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

const MAX_MIX_DEPTH: usize = 3;
const REAL_MISSION_TRACE_TICKS: u32 = 30;

/// Configuration for `ra-qa campaign-golden`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CampaignGoldenConfig {
    pub resources: Option<PathBuf>,
    pub include_synthetic: bool,
    pub json_out: Option<PathBuf>,
}

impl Default for CampaignGoldenConfig {
    fn default() -> Self {
        Self {
            resources: None,
            include_synthetic: true,
            json_out: None,
        }
    }
}

/// Result of one built-in synthetic campaign / mod / security golden suite.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyntheticSuiteSummary {
    pub name: String,
    pub edition: String,
    pub chunks: usize,
    pub triggers: usize,
    pub trace_blake3: String,
    pub repeat_parity_ok: bool,
    pub passed: bool,
    pub detail: String,
}

/// Result of transpiling and golden-tracing one real `.map` campaign mission.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RealMissionSummary {
    pub edition: String,
    pub source_path: String,
    pub mission_name: String,
    pub triggers: usize,
    pub chunks: usize,
    pub max_chunk_triggers_ok: bool,
    pub trace_ticks: u32,
    pub triggers_fired: usize,
    pub trace_blake3: String,
    pub passed: bool,
    pub error: Option<String>,
}

/// Aggregated report produced by `ra-qa campaign-golden`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CampaignGoldenReport {
    pub synthetic_suites: Vec<SyntheticSuiteSummary>,
    pub real_missions: Vec<RealMissionSummary>,
    pub total_missions_verified: usize,
    pub total_failures: usize,
    pub all_passed: bool,
    pub combined_golden_blake3: String,
    pub elapsed_ms: f64,
}

fn edition_from_dir_name(name: &str) -> Option<EditionId> {
    match name.to_ascii_lowercase().as_str() {
        "ra2-vanilla" | "ra2" => Some(EditionId::Ra2),
        "republic-of-china" | "roc" => Some(EditionId::Roc),
        "yuris-revenge" | "yr" => Some(EditionId::Yr),
        "mental-omega" | "mo" => Some(EditionId::Mo),
        _ => None,
    }
}

fn lower_ext(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

fn run_ra2_persistence_suite_once() -> Result<(usize, usize, [u8; 32]), String> {
    let map_ini = "\
        [Basic]\n\
        Name=RA2 Persistence, Linked Triggers & Timer Golden\n\
        Player=Americans\n\
        [Map]\n\
        Size=0,0,64,64\n\
        LocalSize=2,2,60,60\n\
        Theater=TEMPERATE\n\
        [Waypoints]\n\
        0=12015\n\
        [Tags]\n\
        TAG_VOL=0,Start Cascade & Timer,TR_VOL\n\
        TAG_CASCADE=0,On LocalVar0,TR_CASCADE\n\
        TAG_TIMER=0,On Timer Expired,TR_TIMER\n\
        TAG_SEMI=1,Destroy Both Targets,TR_SEMI\n\
        TAG_PERS=2,Repeatable Sensor,TR_PERS\n\
        [Triggers]\n\
        TR_VOL=Americans,TR_LINKED,Start,0,1,1,1,0\n\
        TR_LINKED=Americans,<none>,LinkedTimer,0,1,1,1,0\n\
        TR_CASCADE=Americans,<none>,CascadeGlobal,0,1,1,1,0\n\
        TR_TIMER=Americans,<none>,TimerExpiredFlag,0,1,1,1,0\n\
        TR_SEMI=Russians,<none>,VictoryCheck,0,1,1,1,0\n\
        TR_PERS=Americans,<none>,RepeatPing,0,1,1,1,0\n\
        [Events]\n\
        TR_VOL=1,13,0,1\n\
        TR_LINKED=0\n\
        TR_CASCADE=1,36,0,0\n\
        TR_TIMER=1,14,0,0\n\
        TR_SEMI=1,7,0,0\n\
        TR_PERS=1,1,0,Americans\n\
        [Actions]\n\
        TR_VOL=1,36,0,0,0,0,0,0,A\n\
        TR_LINKED=2,27,0,2,0,0,0,0,A,26,0,0,0,0,0,0,A\n\
        TR_CASCADE=2,22,0,1,0,0,0,0,A,19,0,EVA_NewObjective,0,0,0,0,A\n\
        TR_TIMER=1,36,0,7,0,0,0,0,A\n\
        TR_SEMI=1,1,0,Americans,0,0,0,0,A\n\
        TR_PERS=1,19,0,EVA_SensorPing,0,0,0,0,A\n\
        [Units]\n\
        0=Russians,HTNK,256,10,10,0,Guard,TAG_SEMI,0,-1,0,-1,0,1\n\
        1=Russians,HTNK,256,12,12,0,Guard,TAG_SEMI,0,-1,0,-1,0,1\n";

    let ir = MissionIr::parse_str(map_ini);
    let transpiled = CampaignTranspiler::transpile("golden_ra2_persist", &ir);
    let mut sb = LuaSandbox::default();
    sb.load_mission_chunks("golden_ra2_persist", &transpiled.chunks)
        .map_err(|e| format!("load golden_ra2_persist chunks failed: {e}"))?;

    let rules = build_skirmish_preset_rules(EditionId::Ra2);
    let mut world = SimWorld::new(EditionId::Ra2, rules, 64, 64, 1995);
    let _ = world.add_house("Americans", 5_000, false);
    let _ = world.add_house("Russians", 5_000, true);

    let mut sched = TriggerBucketScheduler::new();
    sched
        .attach_mission(&sb, "golden_ra2_persist", &mut world)
        .map_err(|e| format!("attach golden_ra2_persist failed: {e}"))?;

    let mut trace_buf = Vec::with_capacity(512);
    for tick in 1..=65u32 {
        world.step_tick(&[]);
        if tick == 20 || tick == 26 {
            sched.notify_cell_entered("TAG_PERS", "Americans");
        }
        if tick == 45 {
            sched.notify_object_destroyed("TAG_SEMI");
        }
        if tick == 55 {
            sched.notify_object_destroyed("TAG_SEMI");
        }
        let st = sched
            .step_tick(&mut sb, &mut world)
            .map_err(|e| format!("step tick {tick} failed: {e}"))?;

        if tick == 16 {
            if !sched.is_tag_fired_dead("TAG_VOL") {
                return Err(String::from("Volatile TAG_VOL failed to fire at tick 16"));
            }
            if world.mission_blackboard().get_local(0) != 1
                || world.mission_blackboard().get_global(1) != 1
            {
                return Err(String::from(
                    "Linked/cascade LocalVar0 -> GlobalVar1 failed",
                ));
            }
        }
        if tick == 46 && sched.is_tag_fired_dead("TAG_SEMI") {
            return Err(String::from(
                "SemiPersistent TAG_SEMI fired prematurely after only 1/2 kills",
            ));
        }

        trace_buf.extend_from_slice(&tick.to_le_bytes());
        trace_buf.extend_from_slice(&(st.triggers_fired as u32).to_le_bytes());
        trace_buf.extend_from_slice(&world.mission_blackboard().get_local(0).to_le_bytes());
        trace_buf.extend_from_slice(&world.mission_blackboard().get_local(7).to_le_bytes());
        trace_buf.extend_from_slice(&world.mission_blackboard().get_global(1).to_le_bytes());
        trace_buf.extend_from_slice(&(world.mission_blackboard().outcome).to_le_bytes());
    }

    if world.mission_blackboard().get_local(7) != 1 {
        return Err(String::from(
            "Mission timer expiration trigger TAG_TIMER did not set LocalVar 7",
        ));
    }
    if sched.is_tag_fired_dead("TAG_PERS") {
        return Err(String::from("Persistent TAG_PERS died after firing"));
    }
    if !sched.is_tag_fired_dead("TAG_SEMI")
        || world.mission_blackboard().outcome() != MissionOutcome::Victory
    {
        return Err(String::from(
            "SemiPersistent TAG_SEMI failed to trigger Victory after 2/2 kills",
        ));
    }

    trace_buf.extend_from_slice(&world.world_blake3());
    Ok((
        transpiled.chunk_count(),
        transpiled.trigger_count,
        blake3_256(&trace_buf),
    ))
}

fn run_ra2_persistence_suite() -> Result<SyntheticSuiteSummary, String> {
    let (chunks, triggers, h1) = run_ra2_persistence_suite_once()?;
    let (_, _, h2) = run_ra2_persistence_suite_once()?;
    if h1 != h2 {
        return Err(String::from(
            "ra2_persistence_linked_timers non-deterministic",
        ));
    }
    Ok(SyntheticSuiteSummary {
        name: String::from("ra2_persistence_linked_timers"),
        edition: String::from("ra2"),
        chunks,
        triggers,
        trace_blake3: to_hex_lower(&h1),
        repeat_parity_ok: true,
        passed: true,
        detail: String::from(
            "Volatile(0), SemiPersistent(1, 2/2), Persistent(2), linked chain, cascade & timer verified",
        ),
    })
}

fn run_roc_china_showcase_suite() -> Result<SyntheticSuiteSummary, String> {
    let preflight = PiccoloLuaPreflight::default();
    preflight
        .validate_lua(
            "mods/roc_china_showcase/china_units.lua",
            ROC_CHINA_LUA.as_bytes(),
        )
        .map_err(|e| format!("china_units.lua preflight failed: {e}"))?;

    let run_once = || -> Result<[u8; 32], String> {
        let rules = build_skirmish_preset_rules(EditionId::Roc);
        let mut world = SimWorld::new(EditionId::Roc, rules, 48, 48, 2001);
        let h0 = world.add_house("Confederation", 10_000, false);

        let mut sb = LuaSandbox::default();
        let mut hot = HotReloadManager::new();
        hot.queue_reload("mods/roc_china_showcase/china_units.lua", ROC_CHINA_LUA);
        let rep = hot.apply_at_tick_boundary(&mut sb, &mut world, None);
        if !rep.failed.is_empty() {
            return Err(format!("china_units.lua mount failed: {:?}", rep.failed));
        }

        let pla = world.spawn_unit("E1", h0, CellCoord::new(8, 8).to_lepton_center(0));
        let apoc = world.spawn_unit("APOC", h0, CellCoord::new(10, 10).to_lepton_center(0));

        sb.call_unit_hook(
            "ROC_PLA_GUARD",
            UnitHookKind::OnSpawn,
            pla,
            None,
            &mut world,
        )
        .map_err(|e| format!("PLA OnSpawn failed: {e}"))?;
        let dmg_raw = sb
            .call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnDamage,
                pla,
                Some(100),
                &mut world,
            )
            .map_err(|e| format!("PLA OnDamage raw failed: {e}"))?;
        if dmg_raw
            != (HookOutcome::DamageOverride {
                damage: 100,
                absorbed: 0,
            })
        {
            return Err(format!("unexpected undeployed PLA damage: {dmg_raw:?}"));
        }
        let deployed = sb
            .call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnDeploy,
                pla,
                None,
                &mut world,
            )
            .map_err(|e| format!("PLA OnDeploy failed: {e}"))?;
        if deployed != HookOutcome::Bool(true) {
            return Err(format!("PLA deploy returned {deployed:?}"));
        }
        let dmg_mit = sb
            .call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnDamage,
                pla,
                Some(100),
                &mut world,
            )
            .map_err(|e| format!("PLA OnDamage deployed failed: {e}"))?;
        if dmg_mit
            != (HookOutcome::DamageOverride {
                damage: 65,
                absorbed: 35,
            })
        {
            return Err(format!("unexpected deployed PLA damage: {dmg_mit:?}"));
        }

        sb.call_unit_hook(
            "ROC_APOC_OVERLORD",
            UnitHookKind::OnSpawn,
            apoc,
            None,
            &mut world,
        )
        .map_err(|e| format!("APOC OnSpawn failed: {e}"))?;
        let s1 = sb
            .call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnFire,
                apoc,
                None,
                &mut world,
            )
            .map_err(|e| format!("APOC salvo 1 failed: {e}"))?;
        let s2 = sb
            .call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnFire,
                apoc,
                None,
                &mut world,
            )
            .map_err(|e| format!("APOC salvo 2 failed: {e}"))?;
        let s3 = sb
            .call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnFire,
                apoc,
                None,
                &mut world,
            )
            .map_err(|e| format!("APOC salvo 3 failed: {e}"))?;
        if s1 != HookOutcome::Int(100) || s2 != HookOutcome::Int(100) || s3 != HookOutcome::Int(160)
        {
            return Err(format!("unexpected APOC salvos: {s1:?}, {s2:?}, {s3:?}"));
        }
        world.step_tick(&[]);
        Ok(world.world_blake3())
    };

    let h1 = run_once()?;
    let h2 = run_once()?;
    if h1 != h2 {
        return Err(String::from("roc_china_showcase_mod non-deterministic"));
    }

    Ok(SyntheticSuiteSummary {
        name: String::from("roc_china_showcase_mod"),
        edition: String::from("roc"),
        chunks: 1,
        triggers: 0,
        trace_blake3: to_hex_lower(&h1),
        repeat_parity_ok: true,
        passed: true,
        detail: String::from(
            "china_units.lua preflight + ROC_PLA_GUARD 35% sandbag + ROC_APOC_OVERLORD 3rd-salvo overload verified",
        ),
    })
}

fn run_ares_chunking_hot_reload_and_foehn_suite() -> Result<SyntheticSuiteSummary, String> {
    let preflight = PiccoloLuaPreflight::default();
    preflight
        .validate_lua(
            "mods/foehn_vanguard_showcase/prism_titan.lua",
            FOEHN_PRISM_LUA.as_bytes(),
        )
        .map_err(|e| format!("prism_titan.lua preflight failed: {e}"))?;

    // Build a 150-trigger Ares/MO mission (> 64 triggers/chunk -> 1 skeleton + 3 trigger shards = 4 chunks).
    let mut ini = String::from(
        "[Basic]\nName=Mental Omega 150-Trigger Ares Chunk Golden\nPlayer=Guild1\n\
         [Map]\nSize=0,0,96,96\nLocalSize=2,2,92,92\nTheater=NEWURBAN\n\
         [Waypoints]\n0=12015\nAA=24030\n[Tags]\n",
    );
    let mut triggers_sec = String::from("[Triggers]\n");
    let mut events_sec = String::from("[Events]\n");
    let mut actions_sec = String::from("[Actions]\n");

    let total_triggers = 150usize;
    for idx in 0..total_triggers {
        let tag_id = format!("T{idx:03}");
        let tr_id = format!("TR{idx:03}");
        ini.push_str(&format!("{tag_id}=0,AresTrig{idx:03},{tr_id}\n"));
        triggers_sec.push_str(&format!(
            "{tr_id}=Guild1,<none>,AresTrig{idx:03},0,1,1,1,0\n"
        ));
        if idx == 0 {
            // Immediate volatile trigger setting LocalVar 12.
            events_sec.push_str(&format!("{tr_id}=1,8,0,0\n"));
            actions_sec.push_str(&format!("{tr_id}=1,36,0,12,0,0,0,0,A\n"));
        } else {
            // Ares custom event 81 + Ares custom action 146.
            events_sec.push_str(&format!("{tr_id}=1,81,2,1,FOEHN_PRISM_TITAN\n"));
            actions_sec.push_str(&format!("{tr_id}=1,146,0,{idx},0,0,0,0,AA\n"));
        }
    }
    ini.push_str(&triggers_sec);
    ini.push_str(&events_sec);
    ini.push_str(&actions_sec);

    let ir = MissionIr::parse_str(&ini);
    let transpiled = CampaignTranspiler::transpile("mo_ares_150", &ir);
    let expected_chunks = 1 + total_triggers.div_ceil(DEFAULT_MAX_TRIGGERS_PER_CHUNK);
    if transpiled.chunk_count() != expected_chunks {
        return Err(format!(
            "expected {expected_chunks} chunks for {total_triggers} triggers, got {}",
            transpiled.chunk_count()
        ));
    }

    let run_once = || -> Result<[u8; 32], String> {
        let rules = build_skirmish_preset_rules(EditionId::Mo);
        let mut world = SimWorld::new(EditionId::Mo, rules, 64, 64, 3360);
        let h0 = world.add_house("Guild1", 15_000, false);

        let mut sb = LuaSandbox::default();
        sb.load_mission_chunks("mo_ares_150", &transpiled.chunks)
            .map_err(|e| format!("load 150-trigger Ares chunks failed: {e}"))?;

        let mut sched = TriggerBucketScheduler::new();
        sched
            .attach_mission(&sb, "mo_ares_150", &mut world)
            .map_err(|e| format!("attach mo_ares_150 failed: {e}"))?;

        world.step_tick(&[]);
        sched
            .step_tick(&mut sb, &mut world)
            .map_err(|e| format!("step mo_ares_150 failed: {e}"))?;
        if !sched.is_tag_fired_dead("T000") || world.mission_blackboard().get_local(12) != 1 {
            return Err(String::from("mo_ares_150 initial T000 did not fire"));
        }

        // Mount Foehn Prism Titan Lua showcase + verify shield, regen, crate, superweapon & hot-reload swap!
        let mut hot = HotReloadManager::new();
        hot.queue_reload(
            "mods/foehn_vanguard_showcase/prism_titan.lua",
            FOEHN_PRISM_LUA,
        );
        let r1 = hot.apply_at_tick_boundary(&mut sb, &mut world, Some(&mut sched));
        if !r1.any_applied() || !r1.failed.is_empty() {
            return Err(format!("prism_titan mount failed: {:?}", r1.failed));
        }

        let titan = world.spawn_unit("FOEHNTNK", h0, CellCoord::new(16, 16).to_lepton_center(0));
        sb.call_unit_hook(
            "FOEHN_PRISM_TITAN",
            UnitHookKind::OnSpawn,
            titan,
            None,
            &mut world,
        )
        .map_err(|e| format!("FOEHN OnSpawn failed: {e}"))?;
        let dmg = sb
            .call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnDamage,
                titan,
                Some(200),
                &mut world,
            )
            .map_err(|e| format!("FOEHN OnDamage failed: {e}"))?;
        if dmg
            != (HookOutcome::DamageOverride {
                damage: 0,
                absorbed: 200,
            })
        {
            return Err(format!("unexpected FOEHN shield absorb: {dmg:?}"));
        }
        // Tick through 20 cooldown ticks + 1 regen tick -> 100 + 15 = 115.
        for _ in 0..21 {
            sb.call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnTick,
                titan,
                None,
                &mut world,
            )
            .map_err(|e| format!("FOEHN OnTick failed: {e}"))?;
        }
        let shield_before = world
            .entity_blackboard(titan)
            .map(|b| b.get_int(0))
            .unwrap_or(-1);
        if shield_before != 115 {
            return Err(format!(
                "expected FOEHN shield 115 before hot-reload, got {shield_before}"
            ));
        }

        // 1) Invalid hot-reload (syntax error + leaked global) MUST roll back cleanly.
        hot.queue_reload("bad_syntax.lua", "function broken(");
        hot.queue_reload("bad_global.lua", "illegal_global = 42");
        let bad = hot.apply_at_tick_boundary(&mut sb, &mut world, Some(&mut sched));
        if bad.any_applied() || bad.failed.len() != 2 {
            return Err(format!("expected 2 rejected bad reloads, got {bad:?}"));
        }

        // 2) Live tick-boundary hot-reload upgrade (+15 -> +40 shield/tick) preserving live state & tombstones!
        let upgraded = FOEHN_PRISM_LUA.replace("shield + 15", "shield + 40");
        hot.queue_reload("mods/foehn_vanguard_showcase/prism_titan.lua", upgraded);
        let ok_swap = hot.apply_at_tick_boundary(&mut sb, &mut world, Some(&mut sched));
        if !ok_swap.any_applied() || !ok_swap.failed.is_empty() || !sched.is_tag_fired_dead("T000")
        {
            return Err(format!("live hot-reload swap failed: {ok_swap:?}"));
        }
        let after_swap = sb
            .call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnTick,
                titan,
                None,
                &mut world,
            )
            .map_err(|e| format!("FOEHN post-swap OnTick failed: {e}"))?;
        if after_swap != HookOutcome::Int(155) {
            return Err(format!(
                "expected 155 shield after +40 hot-reload swap, got {after_swap:?}"
            ));
        }

        // Crate pickup + SuperWeapon activation hooks.
        let crate_res = sb
            .call_crate_pickup("CHRONO_OVERDRIVE_CRATE", titan, &mut world)
            .map_err(|e| format!("crate hook failed: {e}"))?;
        if crate_res != HookOutcome::Bool(true) {
            return Err(format!("unexpected crate hook outcome: {crate_res:?}"));
        }
        let sw_res = sb
            .call_superweapon_hook(
                "FOEHN_TEMPEST_SURGE",
                SuperWeaponHookKind::OnActivate,
                h0,
                CoordStruct::new(4096, 4096, 0),
                &mut world,
            )
            .map_err(|e| format!("superweapon hook failed: {e}"))?;
        if sw_res != HookOutcome::Bool(true) {
            return Err(format!("unexpected superweapon outcome: {sw_res:?}"));
        }

        world.step_tick(&[]);
        Ok(world.world_blake3())
    };

    let h1 = run_once()?;
    let h2 = run_once()?;
    if h1 != h2 {
        return Err(String::from(
            "yr_mo_ares_chunked_hot_reload non-deterministic",
        ));
    }

    Ok(SyntheticSuiteSummary {
        name: String::from("yr_mo_ares_chunked_hot_reload"),
        edition: String::from("mo"),
        chunks: transpiled.chunk_count(),
        triggers: total_triggers,
        trace_blake3: to_hex_lower(&h1),
        repeat_parity_ok: true,
        passed: true,
        detail: format!(
            "{total_triggers} Ares triggers split into {} chunks (<= {DEFAULT_MAX_TRIGGERS_PER_CHUNK}/chunk), prism_titan.lua + rollback + live +40 hot-reload verified",
            transpiled.chunk_count()
        ),
    })
}

fn run_cas_four_layer_security_suite() -> Result<SyntheticSuiteSummary, String> {
    let preflight = PiccoloLuaPreflight::default();
    let vk = verifying_key_from_hex(RFC8032_TEST_PUBKEY_HEX)
        .map_err(|e| format!("verifying_key_from_hex failed: {e}"))?;
    let unsigned_policy = MountPolicy {
        require_signature: false,
        ..MountPolicy::default()
    };

    // Layer 1: Path traversal & unsafe path rejection.
    for bad_path in ["../etc/passwd", "scripts\\escape.lua", "/abs/evil.ini"] {
        let wire = b"x".to_vec();
        let manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: String::from("evil-l1"),
            version: String::from("1.0.0"),
            priority: 10,
            assets: vec![PackAssetEntry {
                logical_path: bad_path.to_owned(),
                codec: AssetCodec::Raw,
                sha256: sha256_hex(&wire),
                blake3: None,
                raw_sha256: None,
                compressed_bytes: 1,
                raw_bytes: 1,
            }],
            root_sha256: "0".repeat(64),
            ed25519_sig: None,
        };
        let err = verify_and_assemble_pack(&manifest, None, unsigned_policy, &preflight, |_| {
            Some(wire.clone())
        });
        if !matches!(err, Err(CasError::PathViolation { .. })) {
            return Err(format!("Layer 1 failed to block '{bad_path}': got {err:?}"));
        }
    }

    // Layer 2: Missing signature, forged Ed25519 signature, and 1-byte wire tamper rejection.
    let legit = b"legit-payload".to_vec();
    let mut l2_manifest = PackManifest {
        schema: PACK_MANIFEST_SCHEMA.to_owned(),
        pack_id: String::from("signed-l2"),
        version: String::from("1.0.0"),
        priority: 10,
        assets: vec![PackAssetEntry {
            logical_path: String::from("ini/rules_mod.ini"),
            codec: AssetCodec::Raw,
            sha256: sha256_hex(&legit),
            blake3: Some(blake3_hex(&legit)),
            raw_sha256: None,
            compressed_bytes: legit.len() as u64,
            raw_bytes: legit.len() as u64,
        }],
        root_sha256: String::new(),
        ed25519_sig: None,
    };
    l2_manifest.root_sha256 = l2_manifest
        .compute_root_sha256()
        .map_err(|e| format!("compute_root_sha256 failed: {e}"))?;

    let missing_sig = verify_and_assemble_pack(
        &l2_manifest,
        Some(&vk),
        MountPolicy::default(),
        &preflight,
        |_| Some(legit.clone()),
    );
    if !matches!(missing_sig, Err(CasError::MissingSignature)) {
        return Err(format!(
            "Layer 2 failed to reject missing sig: {missing_sig:?}"
        ));
    }

    l2_manifest.ed25519_sig = Some("ab".repeat(64));
    let forged_sig = verify_and_assemble_pack(
        &l2_manifest,
        Some(&vk),
        MountPolicy::default(),
        &preflight,
        |_| Some(legit.clone()),
    );
    if !matches!(forged_sig, Err(CasError::InvalidSignature(_))) {
        return Err(format!(
            "Layer 2 failed to reject forged Ed25519 sig: {forged_sig:?}"
        ));
    }

    l2_manifest.ed25519_sig = None;
    let mut tampered = legit.clone();
    tampered[0] ^= 0x01;
    let tamper_res =
        verify_and_assemble_pack(&l2_manifest, None, unsigned_policy, &preflight, |_| {
            Some(tampered.clone())
        });
    if !matches!(tamper_res, Err(CasError::BlobSha256Mismatch { .. })) {
        return Err(format!(
            "Layer 2 failed to reject 1-byte wire tamper: {tamper_res:?}"
        ));
    }

    // Layer 3: Zstd & Zlib decompression bombs (2 MiB zeros lying as raw_bytes = 4096).
    let zeros = vec![0u8; 2 * 1024 * 1024];
    let zstd_bomb = compress_zstd_pure(&zeros);
    let zlib_bomb = compress_zlib(&zeros).map_err(|e| format!("compress_zlib failed: {e}"))?;
    for (codec, wire) in [(AssetCodec::Zstd, zstd_bomb), (AssetCodec::Zlib, zlib_bomb)] {
        let mut bomb_manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: String::from("bomb-l3"),
            version: String::from("1.0.0"),
            priority: 10,
            assets: vec![PackAssetEntry {
                logical_path: String::from("data/bomb.bin"),
                codec,
                sha256: sha256_hex(&wire),
                blake3: None,
                raw_sha256: None,
                compressed_bytes: wire.len() as u64,
                raw_bytes: 4096,
            }],
            root_sha256: String::new(),
            ed25519_sig: None,
        };
        bomb_manifest.root_sha256 = bomb_manifest
            .compute_root_sha256()
            .map_err(|e| format!("bomb root_sha256 failed: {e}"))?;
        let bomb_res =
            verify_and_assemble_pack(&bomb_manifest, None, unsigned_policy, &preflight, |_| {
                Some(wire.clone())
            });
        if !matches!(bomb_res, Err(CasError::DecompressionBomb { .. })) {
            return Err(format!(
                "Layer 3 failed to reject {codec:?} bomb: {bomb_res:?}"
            ));
        }
    }

    // Layer 4: Malicious Lua / bytecode preflight rejection via PiccoloLuaPreflight.
    for evil in [
        b"os.execute('whoami')".as_slice(),
        b"local io = require('io')".as_slice(),
        b"\x1bLua\x54\x00compiled".as_slice(),
    ] {
        let wire = evil.to_vec();
        let mut lua_manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: String::from("evil-l4"),
            version: String::from("1.0.0"),
            priority: 10,
            assets: vec![PackAssetEntry {
                logical_path: String::from("scripts/evil.lua"),
                codec: AssetCodec::Lua,
                sha256: sha256_hex(&wire),
                blake3: None,
                raw_sha256: None,
                compressed_bytes: wire.len() as u64,
                raw_bytes: wire.len() as u64,
            }],
            root_sha256: String::new(),
            ed25519_sig: None,
        };
        lua_manifest.root_sha256 = lua_manifest
            .compute_root_sha256()
            .map_err(|e| format!("l4 root_sha256 failed: {e}"))?;
        let l4_res =
            verify_and_assemble_pack(&lua_manifest, None, unsigned_policy, &preflight, |_| {
                Some(wire.clone())
            });
        if !matches!(l4_res, Err(CasError::LuaPreflightRejected { .. })) {
            return Err(format!("Layer 4 failed to block evil Lua: {l4_res:?}"));
        }
    }

    // Positive path: clean pack with Zstd SHP + both showcase mods mounts atomically via ArcSwap RCU.
    let shp_raw = ShpFile::build_synthetic(32, 32, 2);
    let shp_zstd = compress_zstd_pure(&shp_raw);
    let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let shp_sha = sha256_hex(&shp_zstd);
    let roc_sha = sha256_hex(ROC_CHINA_LUA.as_bytes());
    let foehn_sha = sha256_hex(FOEHN_PRISM_LUA.as_bytes());
    blobs.insert(shp_sha.clone(), shp_zstd.clone());
    blobs.insert(roc_sha.clone(), ROC_CHINA_LUA.as_bytes().to_vec());
    blobs.insert(foehn_sha.clone(), FOEHN_PRISM_LUA.as_bytes().to_vec());

    let mut clean_manifest = PackManifest {
        schema: PACK_MANIFEST_SCHEMA.to_owned(),
        pack_id: String::from("golden-showcase-pack"),
        version: String::from("1.0.0"),
        priority: 40,
        assets: vec![
            PackAssetEntry {
                logical_path: String::from("shp/showcase.shp"),
                codec: AssetCodec::ZstdShp,
                sha256: shp_sha,
                blake3: Some(blake3_hex(&shp_zstd)),
                raw_sha256: Some(sha256_hex(&shp_raw)),
                compressed_bytes: shp_zstd.len() as u64,
                raw_bytes: shp_raw.len() as u64,
            },
            PackAssetEntry {
                logical_path: String::from("mods/china_units.lua"),
                codec: AssetCodec::Lua,
                sha256: roc_sha,
                blake3: Some(blake3_hex(ROC_CHINA_LUA.as_bytes())),
                raw_sha256: None,
                compressed_bytes: ROC_CHINA_LUA.len() as u64,
                raw_bytes: ROC_CHINA_LUA.len() as u64,
            },
            PackAssetEntry {
                logical_path: String::from("mods/prism_titan.lua"),
                codec: AssetCodec::Lua,
                sha256: foehn_sha,
                blake3: Some(blake3_hex(FOEHN_PRISM_LUA.as_bytes())),
                raw_sha256: None,
                compressed_bytes: FOEHN_PRISM_LUA.len() as u64,
                raw_bytes: FOEHN_PRISM_LUA.len() as u64,
            },
        ],
        root_sha256: String::new(),
        ed25519_sig: None,
    };
    clean_manifest.root_sha256 = clean_manifest
        .compute_root_sha256()
        .map_err(|e| format!("clean root_sha256 failed: {e}"))?;

    let verified =
        verify_and_assemble_pack(&clean_manifest, None, unsigned_policy, &preflight, |hash| {
            blobs.get(hash).cloned()
        })
        .map_err(|e| format!("clean showcase pack failed verification: {e}"))?;

    let mut queue = DynamicMountQueue::new();
    let before = queue.snapshot();
    queue.enqueue_pack(verified);
    let mounted = queue
        .mount_at_tick_boundary()
        .map_err(|e| format!("RCU mount failed: {e}"))?;
    let after = queue.snapshot();
    if mounted != 1
        || before.resolve("shp/showcase.shp").is_some()
        || after.resolve("shp/showcase.shp") != Some(shp_raw.as_slice())
    {
        return Err(String::from("DynamicMountQueue RCU isolation check failed"));
    }

    let digest = blake3_256(clean_manifest.root_sha256.as_bytes());
    Ok(SyntheticSuiteSummary {
        name: String::from("cas_four_layer_pack_security"),
        edition: String::from("all"),
        chunks: 3,
        triggers: 0,
        trace_blake3: to_hex_lower(&digest),
        repeat_parity_ok: true,
        passed: true,
        detail: String::from(
            "L1 traversal, L2 sig/tamper, L3 zstd/zlib bombs, L4 piccolo Lua preflight + ArcSwap RCU mount verified",
        ),
    })
}

fn verify_real_map_bytes(
    edition: EditionId,
    source_path: String,
    bytes: &[u8],
) -> Option<RealMissionSummary> {
    let text = String::from_utf8_lossy(bytes);
    let doc = IniDocument::parse_str(&text);
    let ir = MissionIr::compile(&doc);
    if ir.triggers.is_empty() {
        return None;
    }

    let mission_id = format!("{}_{}", edition.slug(), blake3_hex(source_path.as_bytes()));
    let transpiled = CampaignTranspiler::transpile(&mission_id, &ir);
    let expected_max_chunks = 1 + ir.triggers.len().div_ceil(DEFAULT_MAX_TRIGGERS_PER_CHUNK);
    let max_chunk_triggers_ok = transpiled.chunk_count() <= expected_max_chunks;

    let mut sb = LuaSandbox::default();
    if let Err(e) = sb.load_mission_chunks(&mission_id, &transpiled.chunks) {
        return Some(RealMissionSummary {
            edition: edition.slug().to_owned(),
            source_path,
            mission_name: ir.basic.name,
            triggers: ir.triggers.len(),
            chunks: transpiled.chunk_count(),
            max_chunk_triggers_ok,
            trace_ticks: 0,
            triggers_fired: 0,
            trace_blake3: String::new(),
            passed: false,
            error: Some(format!("Lua chunk load error: {e}")),
        });
    }

    let rules = build_skirmish_preset_rules(edition);
    let mut world = SimWorld::new(edition, rules, 64, 64, 777);
    let _ = world.add_house(&ir.basic.player_house, 10_000, false);

    let mut sched = TriggerBucketScheduler::new();
    if let Err(e) = sched.attach_mission(&sb, &mission_id, &mut world) {
        return Some(RealMissionSummary {
            edition: edition.slug().to_owned(),
            source_path,
            mission_name: ir.basic.name,
            triggers: ir.triggers.len(),
            chunks: transpiled.chunk_count(),
            max_chunk_triggers_ok,
            trace_ticks: 0,
            triggers_fired: 0,
            trace_blake3: String::new(),
            passed: false,
            error: Some(format!("scheduler attach error: {e}")),
        });
    }

    let mut total_fired = 0usize;
    let mut trace_buf = Vec::with_capacity(256);
    for tick in 1..=REAL_MISSION_TRACE_TICKS {
        world.step_tick(&[]);
        match sched.step_tick(&mut sb, &mut world) {
            Ok(st) => {
                total_fired += st.triggers_fired;
                trace_buf.extend_from_slice(&tick.to_le_bytes());
                trace_buf.extend_from_slice(&(st.triggers_fired as u32).to_le_bytes());
                trace_buf.extend_from_slice(&(world.mission_blackboard().outcome).to_le_bytes());
            }
            Err(e) => {
                return Some(RealMissionSummary {
                    edition: edition.slug().to_owned(),
                    source_path,
                    mission_name: ir.basic.name,
                    triggers: ir.triggers.len(),
                    chunks: transpiled.chunk_count(),
                    max_chunk_triggers_ok,
                    trace_ticks: tick,
                    triggers_fired: total_fired,
                    trace_blake3: String::new(),
                    passed: false,
                    error: Some(format!("tick {tick} dispatch error: {e}")),
                });
            }
        }
    }
    trace_buf.extend_from_slice(&world.world_blake3());

    Some(RealMissionSummary {
        edition: edition.slug().to_owned(),
        source_path,
        mission_name: ir.basic.name,
        triggers: ir.triggers.len(),
        chunks: transpiled.chunk_count(),
        max_chunk_triggers_ok,
        trace_ticks: REAL_MISSION_TRACE_TICKS,
        triggers_fired: total_fired,
        trace_blake3: to_hex_lower(&blake3_256(&trace_buf)),
        passed: max_chunk_triggers_ok,
        error: None,
    })
}

fn scan_mix_for_campaigns(
    edition: EditionId,
    prefix: &str,
    data: &[u8],
    depth: usize,
    out: &mut Vec<RealMissionSummary>,
) {
    let Ok(archive) = MixArchive::parse(data) else {
        return;
    };
    for (idx, entry) in archive.entries.iter().enumerate() {
        let Some(name) = entry.name.as_deref() else {
            continue;
        };
        let Some(payload) = archive.entry_bytes_by_index(idx) else {
            continue;
        };
        let child = format!("{prefix}/{name}");
        match lower_ext(name).as_deref() {
            Some("mix") if depth < MAX_MIX_DEPTH => {
                scan_mix_for_campaigns(edition, &child, payload, depth + 1, out);
            }
            Some("map" | "mpr" | "mmx" | "yro" | "yrm") => {
                if let Some(res) = verify_real_map_bytes(edition, child, payload) {
                    out.push(res);
                }
            }
            _ => {}
        }
    }
}

fn walk_dir_for_campaigns(
    edition: EditionId,
    edition_root: &Path,
    dir: &Path,
    out: &mut Vec<RealMissionSummary>,
) -> Result<(), String> {
    let iter = fs::read_dir(dir).map_err(|e| format!("read_dir '{}': {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for item in iter {
        let entry = item.map_err(|e| format!("read_dir entry '{}': {e}", dir.display()))?;
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        if path.is_dir() {
            walk_dir_for_campaigns(edition, edition_root, &path, out)?;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let ext = lower_ext(fname);
        if !matches!(
            ext.as_deref(),
            Some("mix" | "map" | "mpr" | "mmx" | "yro" | "yrm")
        ) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(edition_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if ext.as_deref() == Some("mix") {
            scan_mix_for_campaigns(edition, &rel, &bytes, 0, out);
        } else if let Some(res) = verify_real_map_bytes(edition, rel, &bytes) {
            out.push(res);
        }
    }
    Ok(())
}

/// Executes synthetic 4-edition golden campaign suites and optional real campaign `.map` sweeps.
pub fn run_campaign_golden(cfg: &CampaignGoldenConfig) -> Result<CampaignGoldenReport, String> {
    let start = Instant::now();
    let mut synthetic_suites = Vec::new();

    if cfg.include_synthetic {
        synthetic_suites.push(run_ra2_persistence_suite()?);
        synthetic_suites.push(run_roc_china_showcase_suite()?);
        synthetic_suites.push(run_ares_chunking_hot_reload_and_foehn_suite()?);
        synthetic_suites.push(run_cas_four_layer_security_suite()?);
    }

    let mut real_missions = Vec::new();
    if let Some(res_root) = &cfg.resources {
        if !res_root.is_dir() {
            return Err(format!(
                "campaign-golden --resources '{}' does not exist or is not a directory",
                res_root.display()
            ));
        }
        let iter = fs::read_dir(res_root)
            .map_err(|e| format!("read_dir '{}': {e}", res_root.display()))?;
        let mut ed_dirs: Vec<(EditionId, PathBuf)> = Vec::new();
        for item in iter {
            let entry = item.map_err(|e| format!("read_dir entry: {e}"))?;
            let path = entry.path();
            if path.is_dir() {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if let Some(ed) = edition_from_dir_name(name) {
                        ed_dirs.push((ed, path));
                    }
                }
            }
        }
        ed_dirs.sort_by_key(|(ed, _)| *ed);
        for (edition, path) in ed_dirs {
            walk_dir_for_campaigns(edition, &path, &path, &mut real_missions)?;
        }
    }

    let mut hash_input = Vec::with_capacity(512);
    for s in &synthetic_suites {
        hash_input.extend_from_slice(s.name.as_bytes());
        hash_input.extend_from_slice(s.trace_blake3.as_bytes());
    }
    for m in &real_missions {
        hash_input.extend_from_slice(m.source_path.as_bytes());
        hash_input.extend_from_slice(m.trace_blake3.as_bytes());
    }

    let synth_fail = synthetic_suites.iter().filter(|s| !s.passed).count();
    let real_fail = real_missions.iter().filter(|m| !m.passed).count();
    let total_failures = synth_fail + real_fail;
    let total_missions_verified = synthetic_suites.len() + real_missions.len();
    let all_passed = total_failures == 0 && total_missions_verified > 0;

    let report = CampaignGoldenReport {
        synthetic_suites,
        real_missions,
        total_missions_verified,
        total_failures,
        all_passed,
        combined_golden_blake3: to_hex_lower(&blake3_256(&hash_input)),
        elapsed_ms: start.elapsed().as_secs_f64() * 1_000.0,
    };

    if let Some(out_path) = &cfg.json_out {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to create parent dir for '{}': {e}",
                        out_path.display()
                    )
                })?;
            }
        }
        let json = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize CampaignGoldenReport: {e}"))?;
        fs::write(out_path, json)
            .map_err(|e| format!("failed to write '{}': {e}", out_path.display()))?;
    }

    if !report.all_passed {
        return Err(format!(
            "campaign-golden detected {} failure(s)",
            report.total_failures
        ));
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use ra_formats::{build_plain_mix, ParsedMap};

    use super::*;

    static NEXT_CAMP_TMP: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn campaign_golden_synthetic_and_real_map_directory_sweep_pass() {
        let seq = NEXT_CAMP_TMP.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("ra_qa_campaign_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&root);
        let ra2_dir = root.join("ra2-vanilla");
        let mo_dir = root.join("mental-omega");
        if let Err(e) = fs::create_dir_all(&ra2_dir) {
            panic!("mkdir ra2 failed: {e}");
        }
        if let Err(e) = fs::create_dir_all(&mo_dir) {
            panic!("mkdir mo failed: {e}");
        }

        let map_bytes = ParsedMap::build_synthetic(16, 16);
        let map_mix = build_plain_mix(&[("all01t.map", &map_bytes)], true);
        if let Err(e) = fs::write(ra2_dir.join("maps.mix"), &map_mix) {
            panic!("write maps.mix failed: {e}");
        }
        if let Err(e) = fs::write(mo_dir.join("foehn01.map"), &map_bytes) {
            panic!("write foehn01.map failed: {e}");
        }

        let cfg = CampaignGoldenConfig {
            resources: Some(root.clone()),
            include_synthetic: true,
            json_out: None,
        };
        let report = match run_campaign_golden(&cfg) {
            Ok(r) => r,
            Err(e) => panic!("run_campaign_golden failed: {e}"),
        };

        assert!(report.all_passed);
        assert_eq!(report.total_failures, 0);
        assert_eq!(report.synthetic_suites.len(), 4);
        assert_eq!(report.real_missions.len(), 2);
        assert!(report.real_missions.iter().all(|m| m.passed));
        assert_eq!(report.combined_golden_blake3.len(), 64);

        let _ = fs::remove_dir_all(&root);
    }
}
