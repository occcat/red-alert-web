//! 64-byte aligned deterministic SoA ECS, 11 inline Westwood/RA2/YR/MO locomotors +
//! `PiggybackStack`, 4-edition economy/combat, native Ares/Phobos mechanics, `TeamScriptVm`,
//! and `ra_core::SimWorldBridge` integration.

#![forbid(unsafe_code)]

pub mod aligned;
pub mod combat;
pub mod economy;
pub mod ecs;
pub mod extensions;
pub mod locomotor;
pub mod mission_vm;
pub mod world;

pub use aligned::{AlignedCol, BlockI32, BlockU16, BlockU32, BlockU64, BlockU8, CacheLineScalar};
pub use combat::{
    award_kill_xp, build_spatial_entries, compute_warhead_damage, ImpactEvent, ProjectileKind,
    ProjectileSoA, ProjectileSpawn,
};
pub use economy::{
    building_center_coord, can_place_building_at, AiSkirmishDirector, CrateEffectKind, CrateItem,
    HarvesterPhase, HarvesterState, HouseEconomy, OreCell, OreGrid, ProductionOrder,
    ProductionQueue, ProductionQueueKind, ProductionTickEvent, VisibilityBitboard,
};
pub use ecs::{
    pack_flags_loco, unpack_category, unpack_flags, unpack_loco_id, with_loco_id, MissionState,
    UnitColdSoA, UnitHotSoA, VeterancyRank, VisualInterpSoA, UNIT_FLAG_AIRBORNE, UNIT_FLAG_ALIVE,
    UNIT_FLAG_BUILDING, UNIT_FLAG_CHRONO_FROZEN, UNIT_FLAG_CLOAKED, UNIT_FLAG_CRUSHER,
    UNIT_FLAG_DEPLOYED, UNIT_FLAG_EMP_DISABLED, UNIT_FLAG_FORCE_SHIELD, UNIT_FLAG_GARRISONED,
    UNIT_FLAG_HARVESTER, UNIT_FLAG_IMMUNE_PSIONICS, UNIT_FLAG_IRON_CURTAIN,
    UNIT_FLAG_MIND_CONTROLLED, UNIT_FLAG_ON_BRIDGE, UNIT_FLAG_OPEN_TOPPED, UNIT_FLAG_PRONE,
    UNIT_FLAG_REPAIRING, UNIT_FLAG_SENSORS, UNIT_FLAG_SUBMERGED,
};
pub use extensions::{
    ActiveSuperWeaponEffect, AttachEffectInstance, AttachEffectList, CaptureManager,
    EditionExtensions, EffectiveModifiers, EmpState, GarrisonBunkerState, GarrisonContainer,
    GarrisonKind, MindControlEntry, ShieldComponent, SlaveManager, SlaveMinerEntry,
    SlaveStepResult, SpawnManager, SpawnerEntry, SuperWeaponSlot,
};
pub use locomotor::{
    step_unit_locomotor, step_vector_leptons, CellReservations, LocoId, LocomotorState,
    LocomotorTickOutcome, PiggybackStack,
};
pub use mission_vm::{
    SimEvent, SimEventFeed, TeamInstance, TeamOrder, TeamScriptVm, SCRIPT_OP_ASSIGN_MISSION,
    SCRIPT_OP_ATTACK_NEAREST, SCRIPT_OP_ATTACK_WAYPOINT, SCRIPT_OP_GUARD_AREA,
    SCRIPT_OP_JUMP_TO_LINE, SCRIPT_OP_MOVE_WAYPOINT, SCRIPT_OP_PATROL_WAYPOINT, SCRIPT_OP_UNLOAD,
    SCRIPT_OP_WAIT_TICKS,
};
pub use ra_core::ENGINE_VERSION;
pub use world::{build_skirmish_preset_rules, SimCommand, SimWorld};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use ra_core::{
        CellCoord, CoordStruct, EditionId, GenerationalId, MissionOutcome, ModCrateDef,
        ModSuperWeaponDef, ModUnitDef, ModWarheadDef, ModWeaponDef, SimAction, SimWorldBridge,
        LEVEL_HEIGHT,
    };
    use ra_ini::{IniDocument, MissionIr};
    use ra_path::{BridgeKind, PassabilityGrid, TerrainKind};

    use super::*;

    fn build_bridge_grid() -> PassabilityGrid {
        let mut grid = PassabilityGrid::new(48, 48);
        for y in 20..=23i16 {
            for x in 0..48i16 {
                grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
            }
        }
        // Intact bridge at x = 16..=17 (ramps at y = 19, 24; deck at y = 20..=23).
        for x in 16..=17i16 {
            grid.set_terrain(CellCoord::new(x, 19), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(x, 24), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(x, 19), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(x, 24), BridgeKind::Ramp);
            for y in 20..=23i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }
        grid
    }

    #[test]
    fn aligned_64b_soa_layout_and_visual_hash_isolation() {
        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world = SimWorld::new(EditionId::Ra2, rules, 32, 32, 0x1234);
        let h0 = world.add_house("Americans", 10_000, false);
        for k in 0..32 {
            let _ = world.spawn_unit(
                "MTNK",
                h0,
                CellCoord::new((k % 8) + 2, (k / 8) + 2).to_lepton_center(0),
            );
        }
        assert_eq!((world.units.pos_x.as_slice().as_ptr() as usize) % 64, 0);
        assert_eq!((world.units.hp.as_slice().as_ptr() as usize) % 64, 0);
        assert_eq!((world.units.target_id.as_slice().as_ptr() as usize) % 64, 0);
        assert_eq!(
            (world.units.flags_loco.as_slice().as_ptr() as usize) % 64,
            0
        );

        let h_before = world.world_blake3();
        // Mutating purely cosmetic VisualInterpSoA & VisualRng MUST NOT change world_blake3!
        world.interp.prev_pos_x[0] = 999_999;
        let _ = world.visual_rng.next_i32();
        assert_eq!(world.world_blake3(), h_before);
    }

    #[test]
    fn all_eleven_locomotors_and_piggyback_stack() {
        let grid = build_bridge_grid();
        let rules = build_skirmish_preset_rules(EditionId::Yr);
        let mut world = SimWorld::with_grid(EditionId::Yr, Arc::new(rules), Arc::new(grid), 77);
        let h0 = world.add_house("Americans", 10_000, false);
        let h1 = world.add_house("Russians", 10_000, false);

        // 1. Drive crossing intact bridge over water
        let tank = world.spawn_unit("MTNK", h0, CellCoord::new(16, 17).to_lepton_center(0));
        // 2. Walk infantry sharing 5 sub-cells + prone
        let mut g_ids = Vec::new();
        for _ in 0..5 {
            g_ids.push(world.spawn_unit("E1", h0, CellCoord::new(6, 6).to_lepton_center(0)));
        }
        // Verify 5 distinct sub-cells assigned!
        let mut subcells = Vec::new();
        for &g in &g_ids {
            let idx = world.units.resolve_index(g).unwrap();
            subcells.push(world.cold.sub_cell[idx]);
        }
        subcells.sort_unstable();
        assert_eq!(subcells, vec![0, 1, 2, 3, 4]);
        // Set infantry[0] prone and verify flag
        let g0_idx = world.units.resolve_index(g_ids[0]).unwrap();
        world.locomotors[g0_idx].active = LocomotorState::Walk {
            sub_cell: 0,
            prone: true,
            prone_timer: 5,
        };

        // 3. Hover crossing water with sinusoidal bobbing
        let hover = world.spawn_unit("MTNK", h0, CellCoord::new(8, 19).to_lepton_center(0));
        let h_idx = world.units.resolve_index(hover).unwrap();
        world.locomotors[h_idx] = PiggybackStack::new(LocomotorState::for_kind(LocoId::Hover, 12));

        // 4. Fly banking & airport RTB reload
        let jet = world.spawn_unit("ORCA", h0, CellCoord::new(4, 4).to_lepton_center(0));
        let j_idx = world.units.resolve_index(jet).unwrap();
        world.locomotors[j_idx] = PiggybackStack::new(LocomotorState::Fly {
            cruise_z: 4 * LEVEL_HEIGHT,
            banking: 0,
            airport_id: GenerationalId::INVALID.to_u64(),
            ammo: 0,
            max_ammo: 4,
            returning_to_dock: true,
        });

        // 5. Jumpjet climbing to cruise_z and moving over obstacles
        let jj = world.spawn_unit("E1", h0, CellCoord::new(5, 10).to_lepton_center(0));
        let jj_idx = world.units.resolve_index(jj).unwrap();
        world.locomotors[jj_idx] =
            PiggybackStack::new(LocomotorState::for_kind(LocoId::Jumpjet, 16));

        // 6. Ship (Submarine) sailing beneath bridge + stealth submerge
        let sub = world.spawn_unit("SUB", h1, CellCoord::new(14, 21).to_lepton_center(0));

        // 7. Rocket launch -> cruise -> dive -> impact
        let rocket = world.spawn_unit("HORNET", h0, CellCoord::new(10, 10).to_lepton_center(0));
        let r_idx = world.units.resolve_index(rocket).unwrap();
        world.locomotors[r_idx] = PiggybackStack::new(LocomotorState::Rocket {
            cruise_z: 3 * LEVEL_HEIGHT,
            target_x: CellCoord::new(13, 10).to_lepton_center(0).x,
            target_y: CellCoord::new(13, 10).to_lepton_center(0).y,
            phase: 0,
            fuel_ticks: 120,
        });
        world.units.set_loco_id(r_idx, LocoId::Rocket as u8);

        // 8. Mech walker stride
        let mech = world.spawn_unit("HTNK", h0, CellCoord::new(22, 10).to_lepton_center(0));
        let m_idx = world.units.resolve_index(mech).unwrap();
        world.locomotors[m_idx] = PiggybackStack::new(LocomotorState::for_kind(LocoId::Mech, 12));

        // 9. Tunnel subterranean burrow -> transit -> emerge
        let tunnel = world.spawn_unit("HTNK", h0, CellCoord::new(26, 10).to_lepton_center(0));
        let t_idx = world.units.resolve_index(tunnel).unwrap();
        world.locomotors[t_idx] = PiggybackStack::new(LocomotorState::for_kind(LocoId::Tunnel, 12));

        // 10. Teleport Chrono Legionnaire jump + freeze
        let chrono = world.spawn_unit("E1", h0, CellCoord::new(30, 10).to_lepton_center(0));
        let c_idx = world.units.resolve_index(chrono).unwrap();
        world.locomotors[c_idx] =
            PiggybackStack::new(LocomotorState::for_kind(LocoId::Teleport, 12));

        // 11. DropPod piggybacking over Walk infantry -> restores Walk via end_piggyback()!
        let pod_land = CellCoord::new(34, 10).to_lepton_center(0);
        let droppod_inf = world.spawn_unit(
            "E1",
            h0,
            CoordStruct::new(pod_land.x, pod_land.y, 5 * LEVEL_HEIGHT),
        );
        let dp_idx = world.units.resolve_index(droppod_inf).unwrap();
        assert!(
            world.locomotors[dp_idx].push_piggyback(LocomotorState::DropPod {
                descent_speed: 64,
                landing_x: pod_land.x,
                landing_y: pod_land.y,
            })
        );
        assert!(world.locomotors[dp_idx].is_piggybacking());

        // Issue movement commands across all locomotors
        let cmds = vec![
            SimCommand::Move {
                units: vec![tank],
                dest: CellCoord::new(16, 26).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![hover],
                dest: CellCoord::new(8, 25).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![jet],
                dest: CellCoord::new(10, 4).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![jj],
                dest: CellCoord::new(10, 10).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![sub],
                dest: CellCoord::new(20, 21).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![mech],
                dest: CellCoord::new(25, 10).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![tunnel],
                dest: CellCoord::new(29, 10).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
            SimCommand::Move {
                units: vec![chrono],
                dest: CellCoord::new(35, 10).to_lepton_center(0),
                on_bridge: false,
                group_id: 0,
            },
        ];

        world.step_tick(&cmds);
        // After tick 1: chrono jumped immediately and entered chrono freeze; g0 is prone; sub submerged
        assert_eq!(
            world.entity_position(chrono).unwrap().to_cell(),
            CellCoord::new(35, 10)
        );
        assert!(world.units.has_flag(c_idx, UNIT_FLAG_CHRONO_FROZEN));
        assert!(world.units.has_flag(g0_idx, UNIT_FLAG_PRONE));
        let sub_idx = world.units.resolve_index(sub).unwrap();
        assert!(world.units.has_flag(sub_idx, UNIT_FLAG_SUBMERGED));

        // Advance 100 ticks so all 11 locomotors complete their trajectories!
        for _ in 0..100 {
            world.step_tick(&[]);
        }

        // Tank crossed intact bridge onto south bank (y >= 24)
        assert!(world.entity_position(tank).unwrap().to_cell().y >= 24);
        // Hover crossed water onto south bank
        assert!(world.entity_position(hover).unwrap().to_cell().y >= 24);
        // Jet reached dock and reloaded ammo back to 4
        if let LocomotorState::Fly { ammo, .. } = world.locomotors[j_idx].active {
            assert_eq!(ammo, 4);
        } else {
            panic!("expected Fly locomotor");
        }
        // Jumpjet climbed airborne and reached destination
        assert!(world.entity_position(jj).unwrap().z > 0);
        assert_eq!(
            world.entity_position(jj).unwrap().to_cell(),
            CellCoord::new(10, 10)
        );
        // Submarine sailed under bridge across x = 16..=17 to x >= 19
        assert!(world.entity_position(sub).unwrap().to_cell().x >= 19);
        // Rocket ascended, cruised, dived, impacted, and self-destructed
        assert!(!world.entity_exists(rocket));
        // Mech walked and incremented stride phase
        assert_eq!(
            world.entity_position(mech).unwrap().to_cell(),
            CellCoord::new(25, 10)
        );
        // Tunnel burrowed, transited underground, and emerged at (29, 10)
        assert_eq!(
            world.entity_position(tunnel).unwrap().to_cell(),
            CellCoord::new(29, 10)
        );
        assert_eq!(world.entity_position(tunnel).unwrap().z, 0);
        // DropPod landed at z = 0 and called end_piggyback() restoring Walk!
        assert!(!world.locomotors[dp_idx].is_piggybacking());
        assert_eq!(world.locomotors[dp_idx].active.id(), LocoId::Walk);
        assert_eq!(world.entity_position(droppod_inf).unwrap().z, 0);
    }

    #[test]
    fn economy_harvesting_power_six_factories_and_crates() {
        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world = SimWorld::new(EditionId::Ra2, rules, 40, 40, 99);
        let h0 = world.add_house("Americans", 10_000, false);

        // Place Ore & Gem field
        world.ore.set_ore(CellCoord::new(14, 10), 10, false);
        world.ore.set_ore(CellCoord::new(15, 10), 8, true);

        // 1. Deploy MCV -> GACNST
        let mcv = world.spawn_unit("AMCV", h0, CellCoord::new(10, 10).to_lepton_center(0));
        world.step_tick(&[SimCommand::Deploy { unit: mcv }]);
        assert!(!world.entity_exists(mcv));
        assert_eq!(
            world.house(h0).unwrap().owned_counts.get("gacnst").copied(),
            Some(1)
        );

        // Place Power, Refinery, Barracks, War Factory, Airforce Radar, Shipyard to test all 6 queues!
        let pp = world
            .place_building_direct("GAPOWR", h0, CellCoord::new(6, 10), 2, 2)
            .unwrap();
        let _refb = world
            .place_building_direct("GAREFN", h0, CellCoord::new(12, 10), 2, 2)
            .unwrap();
        let _bar = world
            .place_building_direct("GAPILE", h0, CellCoord::new(6, 14), 2, 2)
            .unwrap();
        let _wf = world
            .place_building_direct("GAWEAP", h0, CellCoord::new(10, 14), 2, 2)
            .unwrap();
        let _radar = world
            .place_building_direct("GARADA", h0, CellCoord::new(14, 14), 2, 2)
            .unwrap();
        let _yard = world
            .place_building_direct("GAYARD", h0, CellCoord::new(18, 14), 2, 2)
            .unwrap();

        assert!(!world.house(h0).unwrap().low_power);
        assert!(world.house(h0).unwrap().radar_online);

        // 2. Chrono Miner harvests Ore/Gem and teleports directly back to Refinery to unload!
        let _cmin = world.spawn_unit("CMIN", h0, CellCoord::new(14, 10).to_lepton_center(0));
        let earned_before = world.house(h0).unwrap().total_earned;
        for _ in 0..100 {
            world.step_tick(&[]);
        }
        assert!(world.house(h0).unwrap().total_earned > earned_before);

        // 3. Test all 6 factory queues + Hold + Cancel refund!
        let train_cmds = vec![
            SimCommand::Train {
                house_id: h0,
                techno_id: String::from("GAPOWR"),
            }, // Building
            SimCommand::Train {
                house_id: h0,
                techno_id: String::from("GAPILL"),
            }, // Defense
            SimCommand::Train {
                house_id: h0,
                techno_id: String::from("E1"),
            }, // Infantry
            SimCommand::Train {
                house_id: h0,
                techno_id: String::from("MTNK"),
            }, // Vehicle
            SimCommand::Train {
                house_id: h0,
                techno_id: String::from("ORCA"),
            }, // Aircraft
            SimCommand::Train {
                house_id: h0,
                techno_id: String::from("DEST"),
            }, // Naval
        ];
        world.step_tick(&train_cmds);
        for qk in ProductionQueueKind::ALL {
            assert_eq!(world.house(h0).unwrap().queues[qk.index()].orders.len(), 1);
        }

        // Step 10 ticks, hold Vehicle queue, cancel Aircraft queue and confirm refund
        for _ in 0..10 {
            world.step_tick(&[]);
        }
        let creds_before_cancel = world.house(h0).unwrap().credits;
        world.step_tick(&[
            SimCommand::HoldProduction {
                house_id: h0,
                queue: ProductionQueueKind::Vehicle,
            },
            SimCommand::CancelProduction {
                house_id: h0,
                queue: ProductionQueueKind::Aircraft,
            },
        ]);
        assert!(world.house(h0).unwrap().credits > creds_before_cancel);
        assert!(
            world.house(h0).unwrap().queues[ProductionQueueKind::Vehicle.index()].orders[0].on_hold
        );

        // 4. Sell Power Plant -> triggers Low Power -> Radar goes offline!
        let creds_pre_sell = world.house(h0).unwrap().credits;
        world.step_tick(&[SimCommand::SellBuilding {
            house_id: h0,
            building: pp,
        }]);
        assert!(world.house(h0).unwrap().credits > creds_pre_sell);
        assert!(world.house(h0).unwrap().low_power);
        assert!(!world.house(h0).unwrap().radar_online);

        // 5. Crate pickup grants money & reveal
        let scout = world.spawn_unit("MTNK", h0, CellCoord::new(25, 25).to_lepton_center(0));
        let _crate_id = world.spawn_crate(CellCoord::new(25, 25), CrateEffectKind::Money(2000));
        let earned_pre_crate = world.house(h0).unwrap().total_earned;
        world.step_tick(&[]);
        assert_eq!(
            world.house(h0).unwrap().total_earned,
            earned_pre_crate + 2000
        );
        assert!(world
            .house(h0)
            .unwrap()
            .shroud_explored
            .is_set(CellCoord::new(25, 25)));
        let _ = scout;
    }

    #[test]
    fn ra2_vanilla_vs_roc_china_skirmish_combat_loop() {
        let rules = build_skirmish_preset_rules(EditionId::Roc);
        assert!(rules
            .country("Confederation")
            .is_some_and(|c| c.is_china_override));

        let mut world = SimWorld::new(EditionId::Roc, rules, 48, 48, 2026);
        let allied = world.add_house("Americans", 12_000, true);
        let china = world.add_house("Confederation", 12_000, true);

        // Starting MCVs + small vanguard for both RA2 Allies and RoC China (PLA + Apocalypse)
        let _amcv = world.spawn_unit("AMCV", allied, CellCoord::new(8, 8).to_lepton_center(0));
        let _cmcv = world.spawn_unit("CMCV", china, CellCoord::new(26, 26).to_lepton_center(0));
        let _g1 = world.spawn_unit("MTNK", allied, CellCoord::new(15, 15).to_lepton_center(0));
        let _g2 = world.spawn_unit("MTNK", allied, CellCoord::new(16, 15).to_lepton_center(0));
        let _pla = world.spawn_unit("PLA", china, CellCoord::new(18, 15).to_lepton_center(0));
        let _apoc = world.spawn_unit("APOC", china, CellCoord::new(19, 15).to_lepton_center(0));

        for _ in 0..240 {
            world.step_tick(&[]);
        }

        // Both AI directors deployed their MCVs into GACNST / CACNST and constructed economy buildings!
        assert!(world
            .house(allied)
            .unwrap()
            .owned_counts
            .contains_key("gacnst"));
        assert!(world
            .house(china)
            .unwrap()
            .owned_counts
            .contains_key("cacnst"));
        assert!(world.house(allied).unwrap().total_spent > 0);
        assert!(world.house(china).unwrap().total_spent > 0);
        // Combat occurred via SpatialBitsetIndex + ProjectileSoA with real kills!
        let total_kills =
            world.house(allied).unwrap().units_killed + world.house(china).unwrap().units_killed;
        assert!(total_kills >= 1, "expected skirmish combat kills");
    }

    #[test]
    fn yuris_revenge_capture_slave_garrison_and_spawner() {
        let rules = build_skirmish_preset_rules(EditionId::Yr);
        let mut world = SimWorld::new(EditionId::Yr, rules, 40, 40, 303);
        let allied = world.add_house("Americans", 5_000, false);
        let yuri = world.add_house("YuriCountry", 5_000, false);

        // 1. Mastermind captures 4 enemy tanks (> safe limit 3) -> takes overload damage -> dies -> releases all!
        let mm = world.spawn_unit("MIND", yuri, CellCoord::new(10, 10).to_lepton_center(0));
        let mut tanks = Vec::new();
        for k in 0..4 {
            tanks.push(world.spawn_unit(
                "MTNK",
                allied,
                CellCoord::new(12 + k, 10).to_lepton_center(0),
            ));
        }
        for &t in &tanks {
            assert!(world.apply_mind_control(mm, t));
            assert_eq!(world.entity_house(t), Some(yuri));
        }
        let hp_before = world.entity_hp(mm).unwrap().0;
        for _ in 0..20 {
            world.step_tick(&[]);
        }
        assert!(
            world.entity_hp(mm).unwrap().0 < hp_before,
            "Mastermind must suffer overload damage above 3 captured units"
        );
        // Destroy Mastermind -> all 4 tanks return cleanly to Allied house!
        assert!(world.destroy_entity(mm, GenerationalId::INVALID));
        for &t in &tanks {
            assert_eq!(world.entity_house(t), Some(allied));
        }

        // 2. Slave Miner spawns slaves, deposits ore credits, and liberates slaves when destroyed
        let smin = world.spawn_unit("SMIN", yuri, CellCoord::new(20, 20).to_lepton_center(0));
        let yuri_before = world.house(yuri).unwrap().credits;
        for _ in 0..50 {
            world.step_tick(&[]);
        }
        let slaves = world.extensions.slaves.slaves_of(smin).to_vec();
        assert!(!slaves.is_empty());
        assert!(world.house(yuri).unwrap().credits > yuri_before);
        assert!(world.destroy_entity(smin, GenerationalId::INVALID));
        assert!(world.extensions.slaves.slaves_of(smin).is_empty());
        assert!(world.entity_exists(slaves[0]));

        // 3. Battle Fortress OpenTopped passenger fires out at nearby enemy!
        let bfrt = world.spawn_unit("BFRT", allied, CellCoord::new(28, 28).to_lepton_center(0));
        let gi = world.spawn_unit("E1", allied, CellCoord::new(28, 28).to_lepton_center(0));
        let target = world.spawn_unit("BRUTE", yuri, CellCoord::new(30, 28).to_lepton_center(0));
        let target_hp0 = world.entity_hp(target).unwrap().0;
        world.step_tick(&[SimCommand::EnterGarrison {
            occupant: gi,
            host: bfrt,
        }]);
        for _ in 0..15 {
            world.step_tick(&[]);
        }
        assert!(
            world.entity_hp(target).unwrap().0 < target_hp0,
            "OpenTopped Battle Fortress passenger must fire out at enemies"
        );

        // 4. SpawnManager (Carrier launching Hornets)
        let carrier = world.spawn_unit("DEST", allied, CellCoord::new(5, 30).to_lepton_center(0));
        world
            .extensions
            .spawners
            .register_spawner(carrier, "HORNET", 3, 5);
        for _ in 0..20 {
            world.step_tick(&[]);
        }
        assert_eq!(world.extensions.spawners.active_children(carrier).len(), 3);
    }

    #[test]
    fn mental_omega_220_armors_shield_attach_effect_bounty_re_and_19_superweapons() {
        // Build 220+ custom Ares armors on top of preset rules!
        let mut mo_ini = String::from("[ArmorTypes]\nmo_armor_0=heavy\n");
        for i in 1..220u16 {
            mo_ini.push_str(&format!("mo_armor_{i}=mo_armor_{}\n", i - 1));
        }
        mo_ini.push_str(
            "[Warheads]\n+=MO_AP\n\
             [MO_AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             Versus.mo_armor_200=20%\n",
        );
        let base_rules = build_skirmish_preset_rules(EditionId::Mo);
        let mut rules = base_rules;
        let mo_doc = IniDocument::parse_str(&mo_ini);
        rules.armors.compile_from_ini(&mo_doc);
        assert!(rules.armors.len() >= 231);
        let id_219 = rules.armors.get_id("mo_armor_219").unwrap();
        let wh_sec = mo_doc.section("MO_AP").unwrap();
        let versus = ra_ini::WarheadVersusTable::parse_from_section(wh_sec, &mut rules.armors);
        assert_eq!(versus.multiplier_permille(id_219, &rules.armors), 200);

        let mut world = SimWorld::new(EditionId::Mo, rules, 48, 48, 336);
        let h0 = world.add_house("Americans", 5_000, false);
        let h1 = world.add_house("Foehn", 5_000, false);

        // 1. Shield absorption, break, respawn, and self-healing on FOEHNTNK
        let foehn = world.spawn_unit("FOEHNTNK", h1, CellCoord::new(12, 12).to_lepton_center(0));
        let apoc = world.spawn_unit("APOC", h0, CellCoord::new(10, 12).to_lepton_center(0));
        let hull_hp0 = world.entity_hp(foehn).unwrap().0;
        assert_eq!(
            world
                .extensions
                .shields
                .get(&foehn.to_u64())
                .unwrap()
                .current,
            300
        );

        // Hit with 120 dmg -> absorbed entirely by 300-point shield, hull HP untouched!
        world.apply_direct_damage(foehn, 120, None, apoc);
        assert_eq!(world.entity_hp(foehn).unwrap().0, hull_hp0);
        assert_eq!(
            world
                .extensions
                .shields
                .get(&foehn.to_u64())
                .unwrap()
                .current,
            180
        );

        // Hit with 250 dmg -> breaks shield (180 absorbed, 70 overflow hits hull)
        world.apply_direct_damage(foehn, 250, None, apoc);
        assert!(
            world
                .extensions
                .shields
                .get(&foehn.to_u64())
                .unwrap()
                .broken
        );
        assert_eq!(world.entity_hp(foehn).unwrap().0, hull_hp0 - 70);

        // Respawn timer ticks down -> shield regenerates!
        for _ in 0..25 {
            world.step_tick(&[]);
        }
        if world.entity_exists(foehn) {
            let sh = world.extensions.shields.get(&foehn.to_u64()).unwrap();
            assert!(!sh.broken || sh.current > 0);
        }

        // 2. Bounty + Reverse Engineering on destroying FOEHNTNK with APOC
        let foehn2 = world.spawn_unit("FOEHNTNK", h1, CellCoord::new(30, 30).to_lepton_center(0));
        let creds_before = world.house(h0).unwrap().credits;
        assert!(world.destroy_entity(foehn2, apoc));
        assert!(
            world.house(h0).unwrap().credits > creds_before,
            "Bounty must award credits"
        );
        assert!(
            world
                .house(h0)
                .unwrap()
                .reverse_engineered
                .contains("foehntnk"),
            "Reverse Engineering must unlock FOEHNTNK"
        );

        // 3. AttachEffect modifiers (speed/firepower/cloak/EMP)
        world.enqueue_action(SimAction::ApplyAttachEffect {
            entity: apoc,
            effect_id: String::from("overclock_speed_rage"),
            duration_ticks: 30,
        });
        world.flush_actions();
        let mods = world.extensions.effective_modifiers(apoc);
        assert!(mods.speed_permille > 1000 && mods.firepower_permille > 1000);

        // 4. Fire ALL 19 SuperWeapon handlers cleanly!
        let all_sws = [
            "NukeSpecial",
            "IronCurtainSpecial",
            "ForceShieldSpecial",
            "ChronoSphereSpecial",
            "LightningStormSpecial",
            "PsychicDominatorSpecial",
            "GeneticMutatorSpecial",
            "PsychicRevealSpecial",
            "SpyPlaneSpecial",
            "ParaDropSpecial",
            "AmerParaDropSpecial",
            "UnitDeliverySpecial",
            "GenericWarheadSpecial",
            "EMPulseSpecial",
            "HunterSeekerSpecial",
            "DropPodSpecial",
            "BatterySpecial",
            "SonarPulseSpecial",
            "FirestormSpecial",
        ];
        let mut fired_count = 0usize;
        for (k, sw_id) in all_sws.iter().enumerate() {
            let target =
                CellCoord::new(15 + (k as i16 % 10), 15 + (k as i16 / 10)).to_lepton_center(0);
            if world.fire_superweapon_internal(h0, sw_id, target, true) {
                fired_count += 1;
            }
        }
        assert_eq!(fired_count, 19);
        for _ in 0..30 {
            world.step_tick(&[]);
        }
        assert!(world.house(h0).unwrap().credits >= 5_000 + 1_250);
    }

    #[test]
    fn sim_world_bridge_actions_mod_dsl_and_team_script_vm() {
        let rules = build_skirmish_preset_rules(EditionId::Mo);
        let mut world = SimWorld::new(EditionId::Mo, rules, 40, 40, 404);
        let h0 = world.add_house("Americans", 5_000, false);

        // Register all 5 runtime Lua Mod DSL definitions through SimWorldBridge
        world.register_mod_warhead(ModWarheadDef {
            id: String::from("MOD_PLASMA_WH"),
            cell_spread_leptons: 256,
            verses_permille: vec![(String::from("heavy"), 1500)],
            emp_ticks: 30,
            mind_control: false,
        });
        world.register_mod_weapon(ModWeaponDef {
            id: String::from("MOD_PLASMA_GUN"),
            damage: 120,
            range_leptons: 1536,
            rof_ticks: 15,
            warhead: String::from("MOD_PLASMA_WH"),
            projectile: String::from("Laser"),
            burst: 1,
        });
        world.register_mod_unit(ModUnitDef {
            id: String::from("MOD_TITAN"),
            display_name: String::from("Mod Titan"),
            cost: 1800,
            strength: 900,
            speed: 6,
            armor: String::from("heavy"),
            locomotor: String::from("Mech"),
            primary_weapon: Some(String::from("MOD_PLASMA_GUN")),
            secondary_weapon: None,
            art_image: None,
            shield_strength: 250,
        });
        world.register_mod_crate(ModCrateDef {
            id: String::from("MOD_CRATE"),
            display_name: String::from("Plasma Crate"),
            weight: 10,
            art_image: None,
        });
        world.register_mod_superweapon(ModSuperWeaponDef {
            id: String::from("MOD_SW"),
            display_name: String::from("Orbital Drop"),
            sw_type: String::from("DropPod"),
            recharge_ticks: 90,
            cameo_image: None,
        });

        // Compile a MissionIr with [TaskForces], [TeamTypes], and 1-indexed JumpToLine [ScriptTypes]
        let mission_doc = IniDocument::parse_str(
            "[Basic]\nName=Script Loop Test\nPlayer=Americans\n\
             [Waypoints]\n0=5005\n1=10010\n\
             [TaskForces]\n0=TF_MOD\n\
             [TF_MOD]\nName=Mod Squad\n0=2,MOD_TITAN\n\
             [ScriptTypes]\n0=SCR_LOOP\n\
             [SCR_LOOP]\nName=Patrol Loop\n0=3,0\n1=3,1\n2=6,1\n\
             [TeamTypes]\n0=TEAM_MOD\n\
             [TEAM_MOD]\nName=Reinforce Mod\nHouse=Americans\nTaskForce=TF_MOD\nScript=SCR_LOOP\nWaypoint=A\n",
        );
        let ir = Arc::new(MissionIr::compile(&mission_doc));
        world.load_mission_ir(ir);

        // Enqueue campaign SimActions via SimWorldBridge
        world.enqueue_action(SimAction::SetLocalVar {
            index: 7,
            value: 42,
        });
        world.enqueue_action(SimAction::SetGlobalVar {
            index: 3,
            value: 99,
        });
        world.enqueue_action(SimAction::StartMissionTimer { ticks: 60 });
        world.enqueue_action(SimAction::PlayEva {
            speech_id: String::from("EVA_REINFORCEMENTS"),
        });
        world.enqueue_action(SimAction::ShowSubtitle {
            csf_key: String::from("TXT_OBJ_1"),
            duration_ticks: 90,
        });
        world.enqueue_action(SimAction::PanCamera {
            coord: CellCoord::new(10, 10).to_lepton_center(0),
        });
        world.enqueue_action(SimAction::ReinforceTeam {
            team_id: String::from("TEAM_MOD"),
            waypoint: 0,
        });
        world.enqueue_action(SimAction::SetMissionOutcome {
            outcome: MissionOutcome::Victory,
        });

        for _ in 0..45 {
            world.step_tick(&[]);
        }

        assert_eq!(world.mission_blackboard().get_local(7), 42);
        assert_eq!(world.mission_blackboard().get_global(3), 99);
        assert_eq!(
            world.mission_blackboard().outcome(),
            MissionOutcome::Victory
        );
        assert!(world.mission_blackboard().mission_timer_ticks < 60);
        assert_eq!(world.house_unit_count(h0), 2);
        // TeamScriptVm looped back to step 0 via 1-indexed JumpToLine (`opcode=6, param=1`)!
        assert_eq!(world.team_vm.teams.len(), 1);
        assert!(world.team_vm.teams[0].jump_count >= 1);
        assert!(world
            .events
            .events()
            .iter()
            .any(|e| matches!(e, SimEvent::EvaCue { .. })));
    }

    #[test]
    fn rollback_bit_exact_determinism_and_fast_clone() {
        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world_a = SimWorld::new(EditionId::Ra2, rules.clone(), 48, 48, 0xCAFE_BABE);
        let mut world_b = SimWorld::new(EditionId::Ra2, rules, 48, 48, 0xCAFE_BABE);

        for w in [&mut world_a, &mut world_b] {
            let h0 = w.add_house("Americans", 10_000, false);
            let h1 = w.add_house("Russians", 10_000, false);
            for k in 0..250 {
                let x = (k % 20) as i16 + 2;
                let y = (k / 20) as i16 + 2;
                let _ = w.spawn_unit("MTNK", h0, CellCoord::new(x, y).to_lepton_center(0));
                let _ = w.spawn_unit(
                    "HTNK",
                    h1,
                    CellCoord::new(x + 22, y + 22).to_lepton_center(0),
                );
            }
        }
        assert_eq!(world_a.alive_unit_count(), 500);

        for _ in 0..10 {
            world_a.step_tick(&[]);
            world_b.step_tick(&[]);
        }
        assert_eq!(world_a.world_blake3(), world_b.world_blake3());
        assert_eq!(world_a.folded_blake3_64(), world_b.folded_blake3_64());

        // Measure 500-entity SimWorld::clone() speed and verify bit-exact rollback restoration!
        let t0 = Instant::now();
        let snapshot = world_a.clone();
        let clone_us = t0.elapsed().as_micros();
        assert!(
            clone_us < 10_000,
            "500-unit SimWorld::clone took {clone_us} us (expected compact rollback copy)"
        );

        for _ in 0..15 {
            world_a.step_tick(&[]);
        }
        let hash_after_25 = world_a.world_blake3();

        // Rollback to tick 10 snapshot and re-simulate 15 ticks -> MUST be 100% bit-identical!
        let mut restored = snapshot;
        for _ in 0..15 {
            restored.step_tick(&[]);
        }
        assert_eq!(restored.world_blake3(), hash_after_25);
        assert_eq!(restored.folded_blake3_64(), world_a.folded_blake3_64());
    }

    #[test]
    fn fifteen_unit_mixed_squad_attack_moves_across_two_cell_bridge_onto_enemy_cy() {
        let mut grid = PassabilityGrid::new(64, 64);
        // 3-cell wide horizontal river at y = 30..=32
        for y in 30..=32i16 {
            for x in 0..64i16 {
                grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
            }
        }
        // 2-cell wide Ramp+Deck bridge at x = 24..=25 (ramps y=29, 33; decks y=30..=32)
        for x in 24..=25i16 {
            grid.set_terrain(CellCoord::new(x, 29), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(x, 33), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(x, 29), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(x, 33), BridgeKind::Ramp);
            for y in 30..=32i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }

        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world = SimWorld::with_grid(EditionId::Ra2, Arc::new(rules), Arc::new(grid), 777);
        let player = world.add_house("Americans", 10_000, false);
        let enemy = world.add_house("Russians", 10_000, false);

        // Enemy 4x4 Construction Yard at (28..=31, 38..=41) -> interior (29, 39) is impassable!
        let enemy_cy = world
            .place_building_direct("NACNST", enemy, CellCoord::new(28, 38), 4, 4)
            .expect("enemy 4x4 CY should place cleanly");
        let cy_hp_before = world.entity_hp(enemy_cy).unwrap().0;

        // Spawn 15-unit mixed squad (8 GI infantry + 7 Grizzly tanks) north of the river.
        let mut squad = Vec::with_capacity(15);
        for k in 0..8i16 {
            let c = CellCoord::new(21 + (k % 4) * 2, 23 + (k / 4) * 2);
            squad.push(world.spawn_unit("E1", player, c.to_lepton_center(0)));
        }
        for k in 0..7i16 {
            let c = CellCoord::new(20 + (k % 4) * 2, 19 + (k / 4) * 2);
            squad.push(world.spawn_unit("MTNK", player, c.to_lepton_center(0)));
        }
        assert_eq!(squad.len(), 15);

        // Issue AttackMove directly onto the impassable interior cell of the 4x4 enemy CY!
        world.step_tick(&[SimCommand::AttackMove {
            units: squad.clone(),
            dest: CellCoord::new(29, 39).to_lepton_center(0),
        }]);

        // Tick 1 check: NO unit should silently drop its move order!
        for &u in &squad {
            let idx = world.units.resolve_index(u).unwrap();
            assert_eq!(
                world.cold.has_move_order[idx], 1,
                "unit {u:?} dropped move order on tick 1"
            );
        }

        // Advance simulation so the full 15-unit squad queues through the 2-cell bridge and engages!
        for _ in 0..450 {
            world.step_tick(&[]);
        }

        let crossed_count = squad
            .iter()
            .filter(|&&u| {
                world
                    .entity_position(u)
                    .is_some_and(|pos| pos.to_cell().y >= 33)
            })
            .count();
        assert_eq!(
            crossed_count, 15,
            "all 15 units (8 infantry + 7 tanks) must cross the 2-cell bridge onto south bank"
        );

        let cy_engaged = match world.entity_hp(enemy_cy) {
            None => true,
            Some((hp, _)) => hp < cy_hp_before,
        };
        assert!(
            cy_engaged,
            "squad must engage and damage/destroy the enemy 4x4 Construction Yard"
        );
    }

    #[test]
    fn calibrated_30hz_production_timing_and_multi_factory_bonus() {
        for speed in [700, 800, 1000] {
            let mut q = ProductionQueue::default();
            q.enqueue("E2", 100, speed);
            let t100 = q.orders[0].total_ticks;
            assert!(
                (75..=95).contains(&t100),
                "$100 infantry at speed={speed} took {t100} ticks"
            );

            let mut q2 = ProductionQueue::default();
            q2.enqueue("E1", 200, speed);
            let t200 = q2.orders[0].total_ticks;
            assert!(
                (125..=155).contains(&t200),
                "$200 GI at speed={speed} took {t200} ticks"
            );

            let mut q3 = ProductionQueue::default();
            q3.enqueue("GAPOWR", 800, speed);
            let t800 = q3.orders[0].total_ticks;
            assert!(
                (420..=485).contains(&t800),
                "$800 Power Plant at speed={speed} took {t800} ticks"
            );

            let mut q4 = ProductionQueue::default();
            q4.enqueue("GAWEAP", 2000, speed);
            let t2000 = q4.orders[0].total_ticks;
            assert!(
                (820..=960).contains(&t2000),
                "$2000 War Factory at speed={speed} took {t2000} ticks"
            );
        }

        // Multiple factories accelerate production (~0.85x per extra factory, floor 0.5x).
        let mut q_one = ProductionQueue::default();
        q_one.enqueue_with_factories("MTNK", 2000, 800, 1);
        let t_one = q_one.orders[0].total_ticks;

        let mut q_two = ProductionQueue::default();
        q_two.enqueue_with_factories("MTNK", 2000, 800, 2);
        let t_two = q_two.orders[0].total_ticks;
        assert_eq!(t_two, (t_one * 850) / 1000);

        let mut q_many = ProductionQueue::default();
        q_many.enqueue_with_factories("MTNK", 2000, 800, 8);
        let t_many = q_many.orders[0].total_ticks;
        assert_eq!(t_many, t_one / 2);
    }

    #[test]
    fn skirmish_ai_respects_pacing_reserve_and_launches_bridge_attack_wave() {
        let mut grid = PassabilityGrid::new(64, 64);
        for y in 30..=32i16 {
            for x in 0..64i16 {
                grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
            }
        }
        for x in 30..=31i16 {
            grid.set_terrain(CellCoord::new(x, 29), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(x, 33), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(x, 29), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(x, 33), BridgeKind::Ramp);
            for y in 30..=32i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }

        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world = SimWorld::with_grid(EditionId::Ra2, Arc::new(rules), Arc::new(grid), 909);
        let player = world.add_house("Americans", 12_000, false);
        let ai = world.add_house("Russians", 12_000, true);

        // Player NW base across the river (4x4 CY).
        let _p_cy = world
            .place_building_direct("GACNST", player, CellCoord::new(20, 18), 4, 4)
            .unwrap();

        // AI SE base with full production infrastructure + 5 combat vanguard units.
        let _e_cy = world
            .place_building_direct("NACNST", ai, CellCoord::new(40, 42), 4, 4)
            .unwrap();
        let _e_pow = world
            .place_building_direct("NAPOWR", ai, CellCoord::new(36, 42), 2, 2)
            .unwrap();
        let _e_ref = world
            .place_building_direct("NAREFN", ai, CellCoord::new(40, 47), 3, 2)
            .unwrap();
        let _e_bar = world
            .place_building_direct("NAHAND", ai, CellCoord::new(45, 42), 2, 2)
            .unwrap();
        let _e_wf = world
            .place_building_direct("NAWEAP", ai, CellCoord::new(40, 37), 3, 2)
            .unwrap();
        for k in 0..3i16 {
            let _ = world.spawn_unit("E2", ai, CellCoord::new(31 + k, 35).to_lepton_center(0));
        }
        for k in 0..2i16 {
            let _ = world.spawn_unit("HTNK", ai, CellCoord::new(30 + k, 37).to_lepton_center(0));
        }

        // Simulate 40 seconds at 30 Hz (1200 ticks).
        let mut crossed_north_bank = false;
        for _ in 0..1200 {
            world.step_tick(&[]);
            for i in 0..world.units.len() {
                if world.units.is_alive(i)
                    && world.units.house_id[i] == ai
                    && !world.units.has_flag(i, UNIT_FLAG_BUILDING)
                    && world.units.coord_at(i).to_cell().y <= 29
                {
                    crossed_north_bank = true;
                }
            }
        }

        let ai_director = world
            .ai_directors
            .iter()
            .find(|d| d.house_id == ai)
            .unwrap();
        assert!(
            ai_director.decision_interval_ticks >= 60,
            "AI decision cadence should be >= 60 ticks at 30Hz"
        );
        assert!(
            ai_director.waves_launched >= 1,
            "AI must launch at least one attack wave across the bridge"
        );
        assert!(
            crossed_north_bank,
            "AI attack wave must cross the bridge onto the north bank"
        );

        let ai_mobile_units = (0..world.units.len())
            .filter(|&i| {
                world.units.is_alive(i)
                    && world.units.house_id[i] == ai
                    && !world.units.has_flag(i, UNIT_FLAG_BUILDING)
            })
            .count();
        assert!(
            ai_mobile_units <= 20,
            "AI must not spam 45 units in 40s (got {ai_mobile_units})"
        );
        assert!(
            world.house(ai).unwrap().credits >= 1000,
            "AI must respect credit reserve floor instead of dumping all $12,000 immediately (got {})",
            world.house(ai).unwrap().credits
        );
    }

    #[test]
    fn crusher_never_crushes_friendly_or_allied_infantry_but_crushes_hostiles() {
        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world = SimWorld::new(EditionId::Ra2, rules, 32, 32, 1313);
        let h0 = world.add_house("Russians", 5_000, false);
        let h1 = world.add_house("Americans", 5_000, false);
        let h2 = world.add_house("Confederation", 5_000, false);
        world.set_allied(h0, h1, true);

        // APOC (`Crusher=yes`) drives directly across same-house GI, allied GI, and hostile PLA.
        let apoc = world.spawn_unit("APOC", h0, CellCoord::new(6, 10).to_lepton_center(0));
        let friendly_inf = world.spawn_unit("E2", h0, CellCoord::new(8, 10).to_lepton_center(0));
        let allied_inf = world.spawn_unit("E1", h1, CellCoord::new(10, 10).to_lepton_center(0));
        let hostile_inf = world.spawn_unit("PLA", h2, CellCoord::new(12, 10).to_lepton_center(0));
        // Disarm hostile infantry and crusher so we isolate pure crushing mechanics.
        for &u in &[apoc, friendly_inf, allied_inf, hostile_inf] {
            let idx = world.units.resolve_index(u).unwrap();
            world.units.range_leptons[idx] = 0;
        }

        world.step_tick(&[SimCommand::Move {
            units: vec![apoc],
            dest: CellCoord::new(15, 10).to_lepton_center(0),
            on_bridge: false,
            group_id: 0,
        }]);
        for _ in 0..160 {
            world.step_tick(&[]);
        }

        assert!(
            world.entity_exists(friendly_inf),
            "UNIT_FLAG_CRUSHER must NEVER crush same-house infantry"
        );
        assert!(
            world.entity_exists(allied_inf),
            "UNIT_FLAG_CRUSHER must NEVER crush allied (!is_hostile) infantry"
        );
        assert!(
            !world.entity_exists(hostile_inf),
            "UNIT_FLAG_CRUSHER should crush hostile infantry on contact"
        );
        assert!(world.events.events().iter().any(|e| matches!(
            e,
            SimEvent::UnitDestroyed { entity, house, .. } if *entity == hostile_inf && *house == h2
        )));
    }

    #[test]
    fn friendly_splash_safety_bridge_survival_and_damage_loss_events() {
        let grid = build_bridge_grid();
        let rules = build_skirmish_preset_rules(EditionId::Ra2);
        let mut world = SimWorld::with_grid(EditionId::Ra2, Arc::new(rules), Arc::new(grid), 2027);
        let player = world.add_house("Americans", 10_000, false);
        let enemy = world.add_house("Russians", 10_000, false);

        // 1. Friendly AP splash (`CellSpread=1.5`) fired at an adjacent enemy must NOT hurt allies!
        let friendly_tank =
            world.spawn_unit("MTNK", player, CellCoord::new(8, 8).to_lepton_center(0));
        let friendly_gi = world.spawn_unit("E1", player, CellCoord::new(10, 8).to_lepton_center(0));
        let enemy_dummy =
            world.spawn_unit("NACNST", enemy, CellCoord::new(11, 8).to_lepton_center(0));
        // Enemy structure has no weapon, so any damage on friendly_gi could ONLY be friendly splash.
        let gi_hp0 = world.entity_hp(friendly_gi).unwrap().0;
        let tank_hp0 = world.entity_hp(friendly_tank).unwrap().0;
        let dummy_hp0 = world.entity_hp(enemy_dummy).unwrap().0;

        for _ in 0..90 {
            world.step_tick(&[]);
        }
        assert_eq!(
            world.entity_hp(friendly_gi).unwrap().0,
            gi_hp0,
            "friendly GI adjacent to enemy target must not suffer lethal friendly-fire splash"
        );
        assert_eq!(
            world.entity_hp(friendly_tank).unwrap().0,
            tank_hp0,
            "firing friendly tank must not splash itself"
        );
        assert!(
            world
                .entity_hp(enemy_dummy)
                .is_none_or(|(hp, _)| hp < dummy_hp0),
            "friendly weapons must still damage the hostile target"
        );
        assert!(
            world.events.events().iter().any(|e| matches!(
                e,
                SimEvent::UnitDamaged {
                    entity,
                    house,
                    attacker_house,
                    damage,
                    ..
                } if *entity == enemy_dummy && *house == enemy && *attacker_house == player && *damage > 0
            )),
            "SimEvent::UnitDamaged must record victim house, attacker house, damage, and coords"
        );

        // 2. Ground units crossing bridge ramps/decks survive intact with 0 damage.
        let bridge_gi = world.spawn_unit("E1", player, CellCoord::new(16, 17).to_lepton_center(0));
        let bridge_tank =
            world.spawn_unit("MTNK", player, CellCoord::new(17, 17).to_lepton_center(0));
        let b_gi_hp0 = world.entity_hp(bridge_gi).unwrap().0;
        let b_tank_hp0 = world.entity_hp(bridge_tank).unwrap().0;
        world.step_tick(&[SimCommand::Move {
            units: vec![bridge_gi, bridge_tank],
            dest: CellCoord::new(16, 26).to_lepton_center(0),
            on_bridge: false,
            group_id: 1,
        }]);
        for _ in 0..160 {
            world.step_tick(&[]);
        }
        assert_eq!(world.entity_hp(bridge_gi).map(|(h, _)| h), Some(b_gi_hp0));
        assert_eq!(
            world.entity_hp(bridge_tank).map(|(h, _)| h),
            Some(b_tank_hp0)
        );
        assert!(world.entity_position(bridge_gi).unwrap().to_cell().y >= 24);
        assert!(world.entity_position(bridge_tank).unwrap().to_cell().y >= 24);

        // 3. Hostile fire on an off-screen friendly unit records both UnitDamaged and UnitDestroyed.
        world.events.clear();
        let scout = world.spawn_unit("E1", player, CellCoord::new(36, 36).to_lepton_center(0));
        let sniper = world.spawn_unit("HTNK", enemy, CellCoord::new(38, 36).to_lepton_center(0));
        let scout_idx = world.units.resolve_index(scout).unwrap();
        world.units.range_leptons[scout_idx] = 0;
        for _ in 0..240 {
            world.step_tick(&[]);
        }
        assert!(!world.entity_exists(scout));
        let has_damaged = world.events.events().iter().any(|e| {
            matches!(
                e,
                SimEvent::UnitDamaged {
                    entity,
                    house,
                    attacker_house,
                    ..
                } if *entity == scout && *house == player && *attacker_house == enemy
            )
        });
        let has_destroyed = world.events.events().iter().any(|e| {
            matches!(
                e,
                SimEvent::UnitDestroyed {
                    entity,
                    house,
                    killer,
                    ..
                } if *entity == scout && *house == player && *killer == sniper
            )
        });
        assert!(
            has_damaged,
            "expected SimEvent::UnitDamaged for player scout"
        );
        assert!(
            has_destroyed,
            "expected SimEvent::UnitDestroyed for player scout"
        );
    }
}
