//! Sandboxed `piccolo` Lua 5.4 campaign transpiler, hot-reload host, and Mod DSL.
//!
//! Intentionally decoupled from `ra-sim`: communicates through `ra_core::SimWorldBridge`
//! and `Copy` POD blackboards (`EntityBlackboard`, `MissionBlackboard`).

#![forbid(unsafe_code)]

pub mod dsl;
pub mod error;
pub mod hot_reload;
pub mod preflight;
pub mod sandbox;
pub mod scheduler;
pub mod transpiler;

pub use dsl::{
    CrateHookKind, LuaMissionDef, LuaModRegistry, LuaScriptStep, LuaTagDef, LuaTeamDef,
    LuaTriggerMeta, SuperWeaponHookKind, TriggerSubscriptions, UnitHookKind,
};
pub use error::SandboxError;
pub use hot_reload::{HotReloadManager, HotReloadReport, PendingScriptReload};
pub use preflight::{
    preflight_validate_untrusted_lua, preflight_validate_untrusted_lua_bytes,
    preflight_validate_with_limits, PiccoloLuaPreflight, DEFAULT_MAX_PREFLIGHT_MEMORY_BYTES,
    DEFAULT_MAX_PREFLIGHT_SOURCE_BYTES,
};
pub use ra_core::ENGINE_VERSION;
pub use sandbox::{CampaignBridgeContext, HookOutcome, LuaSandbox, SandboxConfig};
pub use scheduler::{
    BucketIndexStats, TickDispatchStats, TriggerBucketScheduler, MAX_LINKED_TRIGGER_DEPTH,
    MAX_VAR_CASCADE_WAVES,
};
pub use transpiler::{CampaignTranspiler, TranspiledCampaign, DEFAULT_MAX_TRIGGERS_PER_CHUNK};

#[cfg(test)]
mod integration_tests {
    use ra_cas::LuaPreflightValidator;
    use ra_core::{CoordStruct, GenerationalId, SimAction};
    use ra_ini::MissionIr;

    use super::*;
    use crate::sandbox::test_world::MockSimWorld;

    const ROC_SHOWCASE_LUA: &str = include_str!("../../../mods/roc_china_showcase/china_units.lua");
    const FOEHN_SHOWCASE_LUA: &str =
        include_str!("../../../mods/foehn_vanguard_showcase/prism_titan.lua");

    #[test]
    fn showcase_mods_pass_cas_preflight_and_execute_full_lifecycle_hooks() {
        let preflight = PiccoloLuaPreflight::default();
        assert!(preflight
            .validate_lua(
                "mods/roc_china_showcase/china_units.lua",
                ROC_SHOWCASE_LUA.as_bytes(),
            )
            .is_ok());
        assert!(preflight
            .validate_lua(
                "mods/foehn_vanguard_showcase/prism_titan.lua",
                FOEHN_SHOWCASE_LUA.as_bytes(),
            )
            .is_ok());

        let mut sb = LuaSandbox::default();
        let mut world = MockSimWorld::default();
        let mut hot = HotReloadManager::new();
        hot.queue_reload("mods/roc_china_showcase/china_units.lua", ROC_SHOWCASE_LUA);
        hot.queue_reload(
            "mods/foehn_vanguard_showcase/prism_titan.lua",
            FOEHN_SHOWCASE_LUA,
        );
        let report = hot.apply_at_tick_boundary(&mut sb, &mut world, None);
        assert!(report.failed.is_empty(), "failures: {:?}", report.failed);
        assert_eq!(report.generation, 1);
        assert!(world.units.contains_key("ROC_PLA_GUARD"));
        assert!(world.units.contains_key("ROC_APOC_OVERLORD"));
        assert!(world.units.contains_key("ROC_BUNKER_POST"));
        assert!(world.units.contains_key("FOEHN_PRISM_TITAN"));
        assert!(world.weapons.contains_key("FOEHN_PRISM_LANCE"));
        assert!(world.warheads.contains_key("ROC_AP_OVERLOAD"));
        assert!(world.crates.contains_key("CHRONO_OVERDRIVE_CRATE"));
        assert!(world.superweapons.contains_key("FOEHN_TEMPEST_SURGE"));

        // 1. ROC PLA Guard: deploy sandbag -> 35% incoming damage mitigation.
        let pla = GenerationalId::new(1, 1);
        world.insert_entity(pla, 10, CoordStruct::new(512, 512, 0), 200, 200);
        assert!(sb
            .call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnSpawn,
                pla,
                None,
                &mut world
            )
            .is_ok());
        assert_eq!(
            sb.call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnDamage,
                pla,
                Some(100),
                &mut world,
            ),
            Ok(HookOutcome::DamageOverride {
                damage: 100,
                absorbed: 0,
            })
        );
        assert_eq!(
            sb.call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnDeploy,
                pla,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Bool(true))
        );
        assert_eq!(
            sb.call_unit_hook(
                "ROC_PLA_GUARD",
                UnitHookKind::OnDamage,
                pla,
                Some(100),
                &mut world,
            ),
            Ok(HookOutcome::DamageOverride {
                damage: 65,
                absorbed: 35,
            })
        );

        // 2. ROC Apocalypse Overlord: 3rd salvo triggers overload + AttachEffect!
        let apoc = GenerationalId::new(2, 1);
        world.insert_entity(apoc, 10, CoordStruct::new(1024, 1024, 0), 850, 850);
        assert!(sb
            .call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnSpawn,
                apoc,
                None,
                &mut world,
            )
            .is_ok());
        assert_eq!(
            sb.call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnFire,
                apoc,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Int(100))
        );
        assert_eq!(
            sb.call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnFire,
                apoc,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Int(100))
        );
        assert_eq!(
            sb.call_unit_hook(
                "ROC_APOC_OVERLORD",
                UnitHookKind::OnFire,
                apoc,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Int(160))
        );
        assert!(world.actions.contains(&SimAction::ApplyAttachEffect {
            entity: apoc,
            effect_id: "ROC_SALVO_OVERLOAD".to_owned(),
            duration_ticks: 45,
        }));

        // 3. Foehn Prism Titan: regenerating shield + laser refraction + Chrono Overdrive Crate + Superweapon.
        let titan = GenerationalId::new(3, 2);
        world.insert_entity(titan, 9, CoordStruct::new(2048, 2048, 0), 600, 600);
        assert!(sb
            .call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnSpawn,
                titan,
                None,
                &mut world,
            )
            .is_ok());
        assert_eq!(
            sb.call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnDamage,
                titan,
                Some(220),
                &mut world,
            ),
            Ok(HookOutcome::DamageOverride {
                damage: 0,
                absorbed: 220,
            })
        );
        assert_eq!(
            world.entities.get(&titan).map(|e| e.blackboard.get_int(0)),
            Some(80)
        );
        // Tick through 20 cooldown ticks + 1 regen tick -> shield regenerates +15 (80 -> 95).
        for _ in 0..21 {
            assert!(sb
                .call_unit_hook(
                    "FOEHN_PRISM_TITAN",
                    UnitHookKind::OnTick,
                    titan,
                    None,
                    &mut world,
                )
                .is_ok());
        }
        assert_eq!(
            world.entities.get(&titan).map(|e| e.blackboard.get_int(0)),
            Some(95)
        );
        assert_eq!(
            sb.call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnFire,
                titan,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Int(1))
        );
        assert!(world.actions.contains(&SimAction::ApplyAttachEffect {
            entity: titan,
            effect_id: "FOEHN_REFRACTION_CHARGE".to_owned(),
            duration_ticks: 45,
        }));

        assert_eq!(
            sb.call_crate_pickup("CHRONO_OVERDRIVE_CRATE", titan, &mut world),
            Ok(HookOutcome::Bool(true))
        );
        assert!(world
            .entities
            .get(&titan)
            .is_some_and(|e| e.blackboard.get_flag(4)));

        let target = CoordStruct::new(4096, 3072, 0);
        assert_eq!(
            sb.call_superweapon_hook(
                "FOEHN_TEMPEST_SURGE",
                SuperWeaponHookKind::OnActivate,
                9,
                target,
                &mut world,
            ),
            Ok(HookOutcome::Bool(true))
        );
        assert!(world.actions.contains(&SimAction::FireSuperWeapon {
            sw_id: "FOEHN_TEMPEST_SURGE".to_owned(),
            house: 9,
            target,
        }));
    }

    #[test]
    fn tick_boundary_hot_reload_swaps_behavior_preserves_state_and_rolls_back_bad_scripts() {
        let mut sb = LuaSandbox::default();
        let mut world = MockSimWorld::default();
        let mut hot = HotReloadManager::new();

        // Load initial Foehn showcase + simple campaign with a Volatile tag that already fired.
        let map_ini = "\
            [Basic]\nName=HotReload Mission\nPlayer=Guild1\n\
            [Tags]\nTAG_DONE=0,DoneOnce,TR_DONE\n\
            [Triggers]\nTR_DONE=Guild1,<none>,DoneOnce,0,1,1,1,0\n\
            [Events]\nTR_DONE=1,8,0,0\n\
            [Actions]\nTR_DONE=1,36,0,5,0,0,0,0,A\n";
        let ir = MissionIr::parse_str(map_ini);
        let transpiled = CampaignTranspiler::transpile("hr_mission", &ir);
        assert!(sb
            .load_mission_chunks("hr_mission", &transpiled.chunks)
            .is_ok());

        let mut sched = TriggerBucketScheduler::new();
        assert!(sched.attach_mission(&sb, "hr_mission", &mut world).is_ok());
        assert!(sched.step_tick(&mut sb, &mut world).is_ok());
        assert!(sched.is_tag_fired_dead("TAG_DONE"));
        assert_eq!(world.mission.get_local(5), 1);

        // Load Prism Titan and damage its shield down to 100, clear cooldown.
        hot.queue_reload("prism.lua", FOEHN_SHOWCASE_LUA);
        let r1 = hot.apply_at_tick_boundary(&mut sb, &mut world, Some(&mut sched));
        assert!(r1.any_applied());

        let titan = GenerationalId::new(9, 4);
        world.insert_entity(titan, 9, CoordStruct::new(1000, 1000, 0), 600, 600);
        assert!(sb
            .call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnSpawn,
                titan,
                None,
                &mut world,
            )
            .is_ok());
        if let Some(e) = world.entities.get_mut(&titan) {
            e.blackboard.set_int(0, 100);
            e.blackboard.set_int(2, 0);
        }

        // 1. Hot-reload bad scripts (syntax error & sandbox determinism violation) -> must roll back!
        hot.queue_reload("broken_syntax.lua", "function bad(");
        hot.queue_reload("evil_global.lua", "leaked_global_state = 999");
        let bad_report = hot.apply_at_tick_boundary(&mut sb, &mut world, Some(&mut sched));
        assert!(!bad_report.any_applied());
        assert_eq!(bad_report.failed.len(), 2);
        assert_eq!(bad_report.generation, 1);

        // Existing hook still regenerates +15 -> 115.
        assert_eq!(
            sb.call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnTick,
                titan,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Int(115))
        );

        // 2. Hot-reload upgraded regen (+40/tick) at tick boundary -> preserves live 115 shield,
        //    MissionBlackboard LocalVar 5, and fired tombstone TAG_DONE!
        let upgraded = FOEHN_SHOWCASE_LUA.replace("shield + 15", "shield + 40");
        hot.queue_reload("prism.lua", upgraded);
        world.tick = 100;
        let ok_report = hot.apply_at_tick_boundary(&mut sb, &mut world, Some(&mut sched));
        assert!(ok_report.any_applied());
        assert!(ok_report.failed.is_empty());
        assert_eq!(ok_report.generation, 2);
        assert!(ok_report.rebuilt_buckets);
        assert!(sched.is_tag_fired_dead("TAG_DONE"));
        assert_eq!(world.mission.get_local(5), 1);

        // Next tick uses new +40 regen formula on the preserved 115 shield -> 155!
        assert_eq!(
            sb.call_unit_hook(
                "FOEHN_PRISM_TITAN",
                UnitHookKind::OnTick,
                titan,
                None,
                &mut world,
            ),
            Ok(HookOutcome::Int(155))
        );
    }
}
