//! Unified 4-edition deterministic `SimWorld` combining 64B-aligned SoA ECS, 11 inline
//! locomotors + `PiggybackStack`, 6-factory economy, spatial-bitset combat, native YR/MO
//! Ares/Phobos extensions, `TeamScriptVm`, and `ra_core::SimWorldBridge`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ra_core::{
    atan2_dir256, Blake3Hasher, CellCoord, CoordStruct, Dir256, EditionId, EntityBlackboard,
    GenerationalId, MissionBlackboard, ModCrateDef, ModSuperWeaponDef, ModUnitDef, ModWarheadDef,
    ModWeaponDef, SimAction, SimRng, SimWorldBridge, VisualRng, BRIDGE_HEIGHT, LEPTONS_PER_CELL,
    LEVEL_HEIGHT,
};
use ra_ini::{
    IniDocument, LocomotorKind as IniLocomotorKind, MissionIr, RulesRegistry, SuperWeaponType,
    TechnoCategory,
};
use ra_path::{
    BridgeKind, MovementZone, PassabilityGrid, PathfindingEngine, SpatialBitsetIndex, SpatialEntry,
    ThreatQuery, MAX_HOUSES, TARGET_STEALTHED,
};

use crate::combat::{
    award_kill_xp, build_spatial_entries, compute_warhead_damage, ImpactEvent, ProjectileKind,
    ProjectileSoA, ProjectileSpawn,
};
use crate::economy::{
    building_center_coord, can_place_building_at, AiSkirmishDirector, CrateEffectKind, CrateItem,
    HarvesterPhase, HarvesterState, HouseEconomy, OreGrid, ProductionQueueKind,
    ProductionTickEvent,
};
use crate::ecs::{
    pack_flags_loco, MissionState, UnitColdSoA, UnitHotSoA, VeterancyRank, VisualInterpSoA,
    UNIT_FLAG_AIRBORNE, UNIT_FLAG_ALIVE, UNIT_FLAG_BUILDING, UNIT_FLAG_CHRONO_FROZEN,
    UNIT_FLAG_CLOAKED, UNIT_FLAG_CRUSHER, UNIT_FLAG_DEPLOYED, UNIT_FLAG_EMP_DISABLED,
    UNIT_FLAG_FORCE_SHIELD, UNIT_FLAG_GARRISONED, UNIT_FLAG_HARVESTER, UNIT_FLAG_IMMUNE_PSIONICS,
    UNIT_FLAG_IRON_CURTAIN, UNIT_FLAG_MIND_CONTROLLED, UNIT_FLAG_ON_BRIDGE, UNIT_FLAG_OPEN_TOPPED,
    UNIT_FLAG_REPAIRING, UNIT_FLAG_SENSORS, UNIT_FLAG_SUBMERGED,
};
use crate::extensions::{
    ActiveSuperWeaponEffect, AttachEffectInstance, EditionExtensions, EmpState, GarrisonKind,
    ShieldComponent, SuperWeaponSlot,
};
use crate::locomotor::{
    step_unit_locomotor, CellReservations, LocoId, LocomotorState, PiggybackStack,
};
use crate::mission_vm::{SimEvent, SimEventFeed, TeamOrder, TeamScriptVm};

/// Lockstep deterministic command submitted by players or AI on a simulation tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimCommand {
    Move {
        units: Vec<GenerationalId>,
        dest: CoordStruct,
        on_bridge: bool,
        group_id: u8,
    },
    AttackMove {
        units: Vec<GenerationalId>,
        dest: CoordStruct,
    },
    AttackTarget {
        units: Vec<GenerationalId>,
        target: GenerationalId,
    },
    Deploy {
        unit: GenerationalId,
    },
    Train {
        house_id: u8,
        techno_id: String,
    },
    PlaceBuilding {
        house_id: u8,
        queue: ProductionQueueKind,
        origin: CellCoord,
    },
    HoldProduction {
        house_id: u8,
        queue: ProductionQueueKind,
    },
    CancelProduction {
        house_id: u8,
        queue: ProductionQueueKind,
    },
    SellBuilding {
        house_id: u8,
        building: GenerationalId,
    },
    ToggleRepair {
        house_id: u8,
        building: GenerationalId,
    },
    FireSuperWeapon {
        house_id: u8,
        sw_id: String,
        target: CoordStruct,
    },
    EnterGarrison {
        occupant: GenerationalId,
        host: GenerationalId,
    },
    ExitGarrison {
        host: GenerationalId,
    },
    SetRallyPoint {
        house_id: u8,
        cell: CellCoord,
    },
    MindControl {
        controller: GenerationalId,
        victim: GenerationalId,
    },
    SetAllied {
        house_a: u8,
        house_b: u8,
        allied: bool,
    },
}

/// Zero-`unsafe` lazy container for derived deterministic caches (`SpatialBitsetIndex`,
/// `PathfindingEngine`).
///
/// Cloning returns an empty cache (`~0 ns` overhead) so `SimWorld::clone()` copies ONLY
/// compact SoA simulation state (~20–48 us for rollback snapshots) while reconstructing
/// identical deterministic caches lazily if a snapshot is later restored and stepped.
#[derive(Debug, Default)]
struct DerivedCaches {
    spatial: Option<SpatialBitsetIndex>,
    pathfinder: Option<PathfindingEngine>,
    spatial_entries: Vec<SpatialEntry>,
    impacts: Vec<ImpactEvent>,
    alliances_synced: bool,
}

impl Clone for DerivedCaches {
    #[inline]
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl DerivedCaches {
    fn ensure_pathfinder(&mut self) -> &mut PathfindingEngine {
        self.pathfinder
            .get_or_insert_with(|| PathfindingEngine::new(32))
    }

    fn ensure_spatial(&mut self, allied_pairs: &BTreeSet<(u8, u8)>) -> &mut SpatialBitsetIndex {
        let idx = self
            .spatial
            .get_or_insert_with(|| SpatialBitsetIndex::with_capacity(256));
        if !self.alliances_synced {
            for &(a, b) in allied_pairs {
                idx.set_allied(a, b, true);
            }
            self.alliances_synced = true;
        }
        idx
    }
}

/// Complete 4-edition deterministic RTS simulation world.
#[derive(Clone, Debug)]
pub struct SimWorld {
    pub tick: u32,
    pub edition: EditionId,
    pub rng: SimRng,
    /// Cosmetic-only PRNG strictly excluded from [`Self::world_blake3`].
    pub visual_rng: VisualRng,
    pub rules: Arc<RulesRegistry>,
    pub mission: Option<Arc<MissionIr>>,
    pub grid: Arc<PassabilityGrid>,
    pub units: UnitHotSoA,
    pub cold: UnitColdSoA,
    /// Previous-tick interpolation coordinates strictly excluded from [`Self::world_blake3`].
    pub interp: VisualInterpSoA,
    pub locomotors: Vec<PiggybackStack>,
    pub reservations: CellReservations,
    pub projectiles: ProjectileSoA,
    pub houses: Vec<HouseEconomy>,
    pub ore: OreGrid,
    pub harvesters: BTreeMap<u32, HarvesterState>,
    pub crates: Vec<CrateItem>,
    next_crate_id: u32,
    pub ai_directors: Vec<AiSkirmishDirector>,
    pub extensions: EditionExtensions,
    pub team_vm: TeamScriptVm,
    pub mission_blackboard: MissionBlackboard,
    pub pending_actions: Vec<SimAction>,
    pub events: SimEventFeed,
    free_slots: Vec<u32>,
    type_names: Vec<String>,
    type_name_to_idx: BTreeMap<String, u16>,
    warhead_names: Vec<String>,
    warhead_name_to_idx: BTreeMap<String, u16>,
    allied_pairs: BTreeSet<(u8, u8)>,
    caches: DerivedCaches,
}

impl SimWorld {
    /// Creates a new empty [`SimWorld`] for `edition`, `rules`, and map dimensions `(width, height)`.
    pub fn new(
        edition: EditionId,
        rules: RulesRegistry,
        width: u16,
        height: u16,
        seed: u32,
    ) -> Self {
        let grid = PassabilityGrid::new(width, height);
        Self::with_grid(edition, Arc::new(rules), Arc::new(grid), seed)
    }

    /// Creates a [`SimWorld`] using pre-built [`RulesRegistry`] and [`PassabilityGrid`].
    pub fn with_grid(
        edition: EditionId,
        rules: Arc<RulesRegistry>,
        grid: Arc<PassabilityGrid>,
        seed: u32,
    ) -> Self {
        let w = grid.width();
        let h = grid.height();
        let mut world = Self {
            tick: 0,
            edition,
            rng: SimRng::from_seed(seed),
            visual_rng: VisualRng::from_seed(seed ^ 0xA5A5_5A5A),
            rules,
            mission: None,
            grid,
            units: UnitHotSoA::with_capacity(64),
            cold: UnitColdSoA::with_capacity(64),
            interp: VisualInterpSoA::with_capacity(64),
            locomotors: Vec::with_capacity(64),
            reservations: CellReservations::default(),
            projectiles: ProjectileSoA::with_capacity(64),
            houses: Vec::new(),
            ore: OreGrid::new(w, h),
            harvesters: BTreeMap::new(),
            crates: Vec::new(),
            next_crate_id: 1,
            ai_directors: Vec::new(),
            extensions: EditionExtensions::default(),
            team_vm: TeamScriptVm::default(),
            mission_blackboard: MissionBlackboard::new(),
            pending_actions: Vec::new(),
            events: SimEventFeed::default(),
            free_slots: Vec::new(),
            type_names: Vec::new(),
            type_name_to_idx: BTreeMap::new(),
            warhead_names: Vec::new(),
            warhead_name_to_idx: BTreeMap::new(),
            allied_pairs: BTreeSet::new(),
            caches: DerivedCaches::default(),
        };
        world.intern_warhead("default");
        world
    }

    /// Adds a house (`0..8`) with starting credits and optional skirmish AI director.
    pub fn add_house(&mut self, country_id: &str, starting_credits: i32, is_ai: bool) -> u8 {
        let house_id = (self.houses.len().min(MAX_HOUSES - 1)) as u8;
        let side_id = self
            .rules
            .side_of_country(country_id)
            .map_or_else(|| String::from("GDI"), |s| s.id.clone());
        let w = self.grid.width();
        let h = self.grid.height();
        self.houses.push(HouseEconomy::new(
            house_id,
            country_id,
            side_id,
            starting_credits,
            w,
            h,
            is_ai,
        ));
        if is_ai {
            self.ai_directors.push(AiSkirmishDirector::new(house_id));
        }
        house_id
    }

    /// Configures diplomatic alliance between two houses.
    pub fn set_allied(&mut self, house_a: u8, house_b: u8, allied: bool) {
        if house_a == house_b {
            return;
        }
        let pair = if house_a < house_b {
            (house_a, house_b)
        } else {
            (house_b, house_a)
        };
        if allied {
            self.allied_pairs.insert(pair);
        } else {
            self.allied_pairs.remove(&pair);
        }
        if let Some(ref mut sp) = self.caches.spatial {
            sp.set_allied(house_a, house_b, allied);
        }
    }

    #[inline]
    pub fn is_hostile(&self, house_a: u8, house_b: u8) -> bool {
        if house_a == house_b {
            return false;
        }
        let pair = if house_a < house_b {
            (house_a, house_b)
        } else {
            (house_b, house_a)
        };
        !self.allied_pairs.contains(&pair)
    }

    pub fn house(&self, house_id: u8) -> Option<&HouseEconomy> {
        self.houses.get(usize::from(house_id))
    }

    pub fn house_mut(&mut self, house_id: u8) -> Option<&mut HouseEconomy> {
        self.houses.get_mut(usize::from(house_id))
    }

    /// Returns total live entity count across all houses.
    pub fn alive_unit_count(&self) -> usize {
        (0..self.units.len())
            .filter(|&i| self.units.is_alive(i))
            .count()
    }

    /// Returns live entity count owned by `house_id`.
    pub fn house_unit_count(&self, house_id: u8) -> usize {
        (0..self.units.len())
            .filter(|&i| self.units.is_alive(i) && self.units.house_id[i] == house_id)
            .count()
    }

    /// Resolves the interned techno type name (`"MTNK"`, `"PLA"`, etc.) of entity `id`.
    pub fn entity_type_name(&self, id: GenerationalId) -> Option<&str> {
        let idx = self.units.resolve_index(id)?;
        let tid = self.cold.type_id[idx] as usize;
        self.type_names.get(tid).map(String::as_str)
    }

    fn intern_type(&mut self, name: &str) -> u16 {
        let key = name.to_ascii_lowercase();
        if let Some(&idx) = self.type_name_to_idx.get(&key) {
            return idx;
        }
        let idx = u16::try_from(self.type_names.len()).unwrap_or(u16::MAX);
        self.type_names.push(name.to_owned());
        self.type_name_to_idx.insert(key, idx);
        idx
    }

    fn intern_warhead(&mut self, name: &str) -> u16 {
        let key = name.to_ascii_lowercase();
        if let Some(&idx) = self.warhead_name_to_idx.get(&key) {
            return idx;
        }
        let idx = u16::try_from(self.warhead_names.len()).unwrap_or(u16::MAX);
        self.warhead_names.push(name.to_owned());
        self.warhead_name_to_idx.insert(key, idx);
        idx
    }

    /// Spawns any compiled techno (or fallback unit) at `coord` for `house_id`, wiring
    /// its locomotor, shield, EMP, spawner, garrison/bunker, harvester, and superweapon hooks.
    pub fn spawn_unit(
        &mut self,
        type_id: &str,
        house_id: u8,
        coord: CoordStruct,
    ) -> GenerationalId {
        let rules_opt = self.rules.techno(type_id).cloned();
        let (
            category,
            strength,
            speed,
            armor_id,
            loco_id,
            rot,
            range_leptons,
            is_crusher,
            is_harvester,
            is_teleporter,
            is_cloakable,
            has_sensors,
            is_open_topped,
            immune_psionics,
            power,
            is_radar,
            sw1,
            sw2,
            shield_rules,
            emp_rules,
            passengers,
            can_occupy_fire,
            bunkerable,
            resource_gatherer,
            resource_destination,
        ) = if let Some(ref tr) = rules_opt {
            let range = tr
                .primary
                .as_deref()
                .and_then(|w| self.rules.weapon(w))
                .map_or(0, |w| w.range_leptons);
            let is_radar = tr.id.to_ascii_uppercase().contains("RADA")
                || tr.id.to_ascii_uppercase().contains("SPY")
                || tr.id.to_ascii_uppercase().contains("AIRC");
            (
                tr.category,
                tr.strength.max(1),
                (tr.speed.clamp(0, 64) * 6) as u16, // Westwood speed scale -> leptons/tick
                tr.armor.0,
                LocoId::from_ini(&tr.locomotor),
                (tr.rot.clamp(1, 32) * 2) as u8,
                range,
                tr.crusher,
                tr.harvester || tr.resource_gatherer,
                tr.teleporter || tr.locomotor == IniLocomotorKind::Teleport,
                tr.cloakable,
                tr.sensors,
                tr.open_topped,
                tr.immune_to_psionics,
                tr.power,
                is_radar,
                tr.super_weapon.clone(),
                tr.super_weapon2.clone(),
                tr.shield.clone(),
                tr.emp.clone(),
                tr.passengers,
                tr.can_occupy_fire,
                tr.bunkerable,
                tr.resource_gatherer,
                tr.resource_destination,
            )
        } else {
            (
                TechnoCategory::Vehicle,
                250,
                32,
                0,
                LocoId::Drive,
                12,
                5 * LEPTONS_PER_CELL,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                0,
                false,
                None,
                None,
                None,
                ra_ini::AresEmpRules::default(),
                0,
                false,
                false,
                false,
                false,
            )
        };

        let effective_loco = if category == TechnoCategory::Building {
            LocoId::None
        } else if loco_id == LocoId::None {
            match category {
                TechnoCategory::Infantry => LocoId::Walk,
                TechnoCategory::Aircraft => LocoId::Fly,
                TechnoCategory::Vehicle => LocoId::Drive,
                TechnoCategory::Building => LocoId::None,
            }
        } else {
            loco_id
        };

        let mut flags = UNIT_FLAG_ALIVE;
        if category == TechnoCategory::Building {
            flags |= UNIT_FLAG_BUILDING;
        }
        if is_crusher {
            flags |= UNIT_FLAG_CRUSHER;
        }
        if is_harvester {
            flags |= UNIT_FLAG_HARVESTER;
        }
        if is_cloakable {
            flags |= UNIT_FLAG_CLOAKED;
        }
        if has_sensors {
            flags |= UNIT_FLAG_SENSORS;
        }
        if is_open_topped {
            flags |= UNIT_FLAG_OPEN_TOPPED;
        }
        if immune_psionics {
            flags |= UNIT_FLAG_IMMUNE_PSIONICS;
        }
        if matches!(
            effective_loco,
            LocoId::Fly | LocoId::Jumpjet | LocoId::Rocket | LocoId::DropPod
        ) && coord.z > 0
        {
            flags |= UNIT_FLAG_AIRBORNE;
        }

        let packed_fl = pack_flags_loco(flags, effective_loco as u8, category);
        let type_idx = self.intern_type(type_id);
        let mut loco_state = LocomotorState::for_kind(effective_loco, rot);
        if let LocomotorState::Ship {
            ref mut can_submerge,
            ..
        } = loco_state
        {
            if is_cloakable {
                *can_submerge = true;
            }
        }

        let (idx, generation) = if let Some(reused) = self.free_slots.pop() {
            let i = reused as usize;
            let next_gen = self.units.generation[i].saturating_add(1).max(1);
            self.units.generation[i] = next_gen;
            self.units.pos_x[i] = coord.x;
            self.units.pos_y[i] = coord.y;
            self.units.pos_z[i] = coord.z;
            self.units.hp[i] = strength;
            self.units.target_id[i] = GenerationalId::INVALID.to_u64();
            self.units.range_leptons[i] = range_leptons;
            self.units.cooldown[i] = 0;
            self.units.speed_leptons[i] = speed;
            self.units.armor_type[i] = armor_id;
            self.units.body_facing[i] = 0;
            self.units.turret_facing[i] = 0;
            self.units.house_id[i] = house_id;
            self.units.flags_loco[i] = packed_fl;

            self.cold.type_id[i] = type_idx;
            self.cold.max_hp[i] = strength;
            self.cold.veterancy[i] = VeterancyRank::Rookie as u8;
            self.cold.xp[i] = 0;
            self.cold.tag_id[i] = 0;
            self.cold.mission_state[i] = MissionState::Guard as u8;
            self.cold.original_house[i] = house_id;
            self.cold.sub_cell[i] = if category == TechnoCategory::Infantry {
                0
            } else {
                255
            };
            self.cold.move_dest_x[i] = coord.x;
            self.cold.move_dest_y[i] = coord.y;
            self.cold.move_dest_on_bridge[i] = 0;
            self.cold.has_move_order[i] = 0;
            self.cold.group_id[i] = 0;
            self.cold.foundation_w[i] = 1;
            self.cold.foundation_h[i] = 1;
            self.cold.invuln_ticks[i] = 0;
            self.cold.burst_remaining[i] = 0;
            self.cold.blackboard[i] = EntityBlackboard::new();

            self.interp.set_at(i, coord, Dir256::ZERO, Dir256::ZERO);
            self.locomotors[i] = PiggybackStack::new(loco_state);
            (i, next_gen)
        } else {
            let i = self.units.len();
            self.units.generation.push(1);
            self.units.pos_x.push(coord.x);
            self.units.pos_y.push(coord.y);
            self.units.pos_z.push(coord.z);
            self.units.hp.push(strength);
            self.units.target_id.push(GenerationalId::INVALID.to_u64());
            self.units.range_leptons.push(range_leptons);
            self.units.cooldown.push(0);
            self.units.speed_leptons.push(speed);
            self.units.armor_type.push(armor_id);
            self.units.body_facing.push(0);
            self.units.turret_facing.push(0);
            self.units.house_id.push(house_id);
            self.units.flags_loco.push(packed_fl);

            self.cold.type_id.push(type_idx);
            self.cold.max_hp.push(strength);
            self.cold.veterancy.push(VeterancyRank::Rookie as u8);
            self.cold.xp.push(0);
            self.cold.tag_id.push(0);
            self.cold.mission_state.push(MissionState::Guard as u8);
            self.cold.original_house.push(house_id);
            self.cold
                .sub_cell
                .push(if category == TechnoCategory::Infantry {
                    0
                } else {
                    255
                });
            self.cold.move_dest_x.push(coord.x);
            self.cold.move_dest_y.push(coord.y);
            self.cold.move_dest_on_bridge.push(0);
            self.cold.has_move_order.push(0);
            self.cold.group_id.push(0);
            self.cold.foundation_w.push(1);
            self.cold.foundation_h.push(1);
            self.cold.invuln_ticks.push(0);
            self.cold.burst_remaining.push(0);
            self.cold.blackboard.push(EntityBlackboard::new());

            self.interp.push_initial(coord, Dir256::ZERO, Dir256::ZERO);
            self.locomotors.push(PiggybackStack::new(loco_state));
            (i, 1)
        };

        let id = GenerationalId::new(idx as u32, generation);
        let cell = coord.to_cell();
        if category == TechnoCategory::Infantry {
            if let Some(sc) = self.reservations.try_reserve_subcell(cell, false, None, id) {
                self.cold.sub_cell[idx] = sc as u8;
                if let LocomotorState::Walk {
                    ref mut sub_cell, ..
                } = self.locomotors[idx].active
                {
                    *sub_cell = sc as u8;
                }
            }
        } else if category == TechnoCategory::Vehicle && effective_loco == LocoId::Drive {
            let _ = self.reservations.try_reserve_vehicle(cell, false, id);
        }

        // Register Ares Shield / EMP components when declared in rules.
        if let Some(sr) = shield_rules {
            self.extensions
                .shields
                .insert(id.to_u64(), ShieldComponent::from_rules(&sr));
        }
        if emp_rules.immune_to_emp || emp_rules.cap > 0 {
            self.extensions
                .emp_states
                .insert(id.to_u64(), EmpState::from_rules(&emp_rules));
        }

        // Register YR Garrison / Battle Fortress / TankBunker containers.
        if is_open_topped && passengers > 0 {
            self.extensions.garrison.register_container(
                id,
                GarrisonKind::OpenToppedTransport,
                passengers,
                can_occupy_fire || is_open_topped,
            );
        } else if category == TechnoCategory::Building && passengers > 0 {
            let kind = if type_id.to_ascii_uppercase().contains("BUNK") {
                GarrisonKind::TankBunker
            } else {
                GarrisonKind::CivilianBuilding
            };
            self.extensions
                .garrison
                .register_container(id, kind, passengers, true);
        } else if bunkerable && category == TechnoCategory::Building {
            self.extensions
                .garrison
                .register_container(id, GarrisonKind::TankBunker, 1, true);
        }

        // Register Slave Miner (`SMIN` or `resource_gatherer && resource_destination`) vs standard Harvester.
        if resource_gatherer && resource_destination {
            self.extensions.slaves.register_miner(id, "SLAV", 5);
        } else if is_harvester && category == TechnoCategory::Vehicle {
            let ref_id = self
                .find_nearest_refinery(house_id, coord)
                .unwrap_or(GenerationalId::INVALID);
            self.harvesters
                .insert(idx as u32, HarvesterState::new(is_teleporter, ref_id));
        }

        // Update house ownership, power grid, and superweapon unlocks.
        let norm_id = type_id.to_ascii_lowercase();
        if let Some(house) = self.houses.get_mut(usize::from(house_id)) {
            *house.owned_counts.entry(norm_id).or_insert(0) += 1;
            if power > 0 {
                house.power_output = house.power_output.saturating_add(power);
            } else if power < 0 {
                house.power_drain = house.power_drain.saturating_add(-power);
            }
            if is_radar {
                house.has_radar_building = true;
            }
            house.refresh_power_state();
        }
        for sw_name in [sw1, sw2].into_iter().flatten() {
            self.grant_superweapon(house_id, &sw_name);
        }

        self.events.push(SimEvent::UnitSpawned {
            entity: id,
            type_id: type_id.to_owned(),
            house: house_id,
            coord,
        });
        id
    }

    /// Grants a superweapon slot to `house_id` from `RulesRegistry`.
    pub fn grant_superweapon(&mut self, house_id: u8, sw_id: &str) {
        let key = sw_id.to_ascii_lowercase();
        let slot = if let Some(sw) = self.rules.superweapon(sw_id) {
            SuperWeaponSlot::new(
                sw.id.clone(),
                sw.sw_type.clone(),
                sw.recharge_ticks_15hz.max(15),
                sw.is_powered,
            )
        } else {
            SuperWeaponSlot::new(sw_id, SuperWeaponType::from_ini_str(sw_id), 90, false)
        };
        self.extensions
            .superweapons
            .entry(house_id)
            .or_default()
            .entry(key)
            .or_insert(slot);
    }

    /// Destroys entity `id`, releasing reservations, mind-control links, slaves, garrisons,
    /// power totals, bounties, and reverse-engineering unlocks cleanly in `O(1)`.
    pub fn destroy_entity(&mut self, id: GenerationalId, killer: GenerationalId) -> bool {
        let Some(idx) = self.units.resolve_index(id) else {
            return false;
        };
        let house_id = self.units.house_id[idx];
        let coord = self.units.coord_at(idx);
        let type_name = self
            .type_names
            .get(self.cold.type_id[idx] as usize)
            .cloned()
            .unwrap_or_default();
        let was_building = self.units.has_flag(idx, UNIT_FLAG_BUILDING);
        let fw = self.cold.foundation_w[idx];
        let fh = self.cold.foundation_h[idx];

        // Mark slot dead & push onto free list (generational ID invalidates stale refs in O(1)!).
        self.units.hp[idx] = 0;
        self.units.set_flag(idx, UNIT_FLAG_ALIVE, false);
        self.cold.has_move_order[idx] = 0;
        self.harvesters.remove(&(idx as u32));
        self.free_slots.push(idx as u32);
        self.reservations
            .release_all_for_entity(coord.to_cell(), id);
        if was_building {
            let origin = CellCoord::new(
                coord.to_cell().x - i16::from(fw / 2),
                coord.to_cell().y - i16::from(fh / 2),
            );
            Arc::make_mut(&mut self.grid).remove_building(origin, u16::from(fw), u16::from(fh));
        }

        // Update owner house power & tech counts.
        let rules_opt = self.rules.techno(&type_name).cloned();
        let norm_id = type_name.to_ascii_lowercase();
        if let Some(house) = self.houses.get_mut(usize::from(house_id)) {
            house.units_lost = house.units_lost.saturating_add(1);
            if let Some(cnt) = house.owned_counts.get_mut(&norm_id) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    house.owned_counts.remove(&norm_id);
                }
            }
            if let Some(ref tr) = rules_opt {
                if tr.power > 0 {
                    house.power_output = house.power_output.saturating_sub(tr.power);
                } else if tr.power < 0 {
                    house.power_drain = house.power_drain.saturating_sub(-tr.power);
                }
            }
            house.refresh_power_state();
        }

        // Killer rewards: veterancy XP, Bounty credits, and Mental Omega Reverse Engineering!
        if let Some(kidx) = self.units.resolve_index(killer) {
            let killer_house = self.units.house_id[kidx];
            if self.is_hostile(killer_house, house_id) {
                let victim_cost = rules_opt.as_ref().map_or(200, |r| r.cost.max(50));
                let killer_type = self
                    .type_names
                    .get(self.cold.type_id[kidx] as usize)
                    .cloned()
                    .unwrap_or_default();
                let killer_rules = self.rules.techno(&killer_type).cloned();
                let killer_cost = killer_rules.as_ref().map_or(300, |r| r.cost.max(100));

                if let Some(new_rank) = award_kill_xp(
                    kidx,
                    victim_cost,
                    killer_cost,
                    self.rules.general.veteran_ratio_permille,
                    &mut self.units,
                    &mut self.cold,
                ) {
                    self.events.push(SimEvent::UnitPromoted {
                        entity: killer,
                        rank: new_rank,
                    });
                }

                if let Some(kh) = self.houses.get_mut(usize::from(killer_house)) {
                    kh.units_killed = kh.units_killed.saturating_add(1);
                    // Bounty check (killer has `bounty` or victim grants `bounty_value`).
                    let bounty_amt = if killer_rules.as_ref().is_some_and(|r| r.bounty) {
                        (victim_cost / 4).max(25)
                    } else if let Some(ref vr) = rules_opt {
                        vr.bounty_value.max(0)
                    } else {
                        0
                    };
                    if bounty_amt > 0 {
                        kh.add_credits(bounty_amt);
                        self.events.push(SimEvent::BountyAwarded {
                            house: killer_house,
                            credits: bounty_amt,
                        });
                    }

                    // Mental Omega / Ares Reverse Engineering unlock when destroying eligible enemy tech.
                    if let Some(ref vr) = rules_opt {
                        if vr.can_be_reversed {
                            let unlocked = norm_id.clone();
                            if kh.reverse_engineered.insert(unlocked.clone()) {
                                self.events.push(SimEvent::ReverseEngineered {
                                    house: killer_house,
                                    unlocked_type: unlocked,
                                });
                            }
                        }
                    }
                }
            }
        }

        // YR / MO extension cleanups:
        // 1. Mind control release on controller death.
        let freed = self.extensions.capture.on_controller_death(id);
        for victim_id in freed {
            if let Some(vidx) = self.units.resolve_index(victim_id) {
                let orig = self.cold.original_house[vidx];
                self.units.house_id[vidx] = orig;
                self.units.set_flag(vidx, UNIT_FLAG_MIND_CONTROLLED, false);
                self.events.push(SimEvent::MindControlReleased {
                    victim: victim_id,
                    restored_house: orig,
                });
            }
        }
        self.extensions.capture.on_victim_removed(id);

        // 2. Slave Miner destruction liberates surviving slaves!
        let freed_slaves = self.extensions.slaves.on_miner_destroyed(id);
        for slave_id in freed_slaves {
            if let Some(sidx) = self.units.resolve_index(slave_id) {
                self.cold.mission_state[sidx] = MissionState::Idle as u8;
                self.units.set_flag(sidx, UNIT_FLAG_MIND_CONTROLLED, false);
            }
        }
        self.extensions.slaves.on_slave_destroyed(id);

        // 3. Garrison / Battle Fortress / TankBunker destruction evicts occupants around wreck.
        let evicted = self.extensions.garrison.on_host_destroyed(id);
        for occ in evicted {
            if let Some(oidx) = self.units.resolve_index(occ) {
                self.units.set_flag(oidx, UNIT_FLAG_GARRISONED, false);
                self.units.set_coord(oidx, coord);
            }
        }

        // 4. Spawner cleanup (Carrier / Dreadnought).
        let _ = self.extensions.spawners.on_owner_destroyed(id);
        self.extensions.spawners.on_child_destroyed(id);
        self.extensions.remove_entity_components(id);
        self.team_vm.remove_dead_member(id);

        self.events.push(SimEvent::UnitDestroyed {
            entity: id,
            type_id: type_name,
            house: house_id,
            killer,
            coord,
        });
        self.events.push(SimEvent::TriggerDirty {
            reason: String::from("unit_destroyed"),
        });
        true
    }

    /// Places a building directly onto `PassabilityGrid` (used by MCV deploy and placement commands).
    pub fn place_building_direct(
        &mut self,
        type_id: &str,
        house_id: u8,
        origin: CellCoord,
        w: u8,
        h: u8,
    ) -> Option<GenerationalId> {
        let coord = building_center_coord(origin, w, h);
        let id = self.spawn_unit(type_id, house_id, coord);
        if !Arc::make_mut(&mut self.grid).place_building(origin, u16::from(w), u16::from(h), id) {
            let _ = self.destroy_entity(id, GenerationalId::INVALID);
            return None;
        }
        if let Some(idx) = self.units.resolve_index(id) {
            self.cold.foundation_w[idx] = w;
            self.cold.foundation_h[idx] = h;
        }
        self.events.push(SimEvent::BuildingPlaced {
            entity: id,
            type_id: type_id.to_owned(),
            house: house_id,
            origin,
        });
        Some(id)
    }

    /// Deploys an MCV (or convertible unit) into its `deploy_to` structure (e.g. `AMCV`->`GACNST`, `CMCV`->`CACNST`).
    pub fn deploy_unit(&mut self, unit: GenerationalId) -> Option<GenerationalId> {
        let idx = self.units.resolve_index(unit)?;
        let house_id = self.units.house_id[idx];
        let coord = self.units.coord_at(idx);
        let type_name = self
            .type_names
            .get(self.cold.type_id[idx] as usize)?
            .clone();
        let deploy_target = self
            .rules
            .techno(&type_name)
            .and_then(|t| t.deploy_to.clone().or_else(|| t.convert_deploy.clone()));

        if let Some(target_type) = deploy_target {
            let cell = coord.to_cell();
            let origin = CellCoord::new(cell.x.saturating_sub(1), cell.y.saturating_sub(1));
            self.destroy_entity(unit, GenerationalId::INVALID);
            let placed = self.place_building_direct(&target_type, house_id, origin, 2, 2);
            if placed.is_some() {
                return placed;
            }
            // Fallback 1x1 placement at exact cell if 2x2 was partially blocked.
            return self.place_building_direct(&target_type, house_id, cell, 1, 1);
        }

        // Otherwise toggle deployed combat stance (e.g. GI / Guardian GI / Desolator).
        let now_deployed = !self.units.has_flag(idx, UNIT_FLAG_DEPLOYED);
        self.units.set_flag(idx, UNIT_FLAG_DEPLOYED, now_deployed);
        if now_deployed {
            self.cold.has_move_order[idx] = 0;
        }
        Some(unit)
    }

    /// Loads pre-placed objects and `[TeamTypes]`/`[ScriptTypes]` from a compiled [`MissionIr`].
    pub fn load_mission_ir(&mut self, ir: Arc<MissionIr>) {
        self.mission = Some(Arc::clone(&ir));
        for u in &ir.units {
            let h = self.resolve_house_by_name(&u.house);
            let _ = self.spawn_unit(&u.techno_id, h, u.cell.to_lepton_center(0));
        }
        for inf in &ir.infantry {
            let h = self.resolve_house_by_name(&inf.house);
            let _ = self.spawn_unit(&inf.techno_id, h, inf.cell.to_lepton_center(0));
        }
        for s in &ir.structures {
            let h = self.resolve_house_by_name(&s.house);
            let _ = self.place_building_direct(&s.techno_id, h, s.cell, 2, 2);
        }
        for a in &ir.aircraft {
            let h = self.resolve_house_by_name(&a.house);
            let _ = self.spawn_unit(&a.techno_id, h, a.cell.to_lepton_center(3 * LEVEL_HEIGHT));
        }
    }

    fn resolve_house_by_name(&self, name: &str) -> u8 {
        self.houses
            .iter()
            .find(|h| {
                h.country_id.eq_ignore_ascii_case(name) || h.side_id.eq_ignore_ascii_case(name)
            })
            .map_or(0, |h| h.house_id)
    }

    /// Spawns a goodie crate at `cell`.
    pub fn spawn_crate(&mut self, cell: CellCoord, kind: CrateEffectKind) -> u32 {
        let id = self.next_crate_id;
        self.next_crate_id = self.next_crate_id.saturating_add(1);
        self.crates.push(CrateItem { id, cell, kind });
        id
    }

    /// Advances the entire simulation by exactly 1 deterministic tick (`15 Hz` or `30 Hz`).
    pub fn step_tick(&mut self, commands: &[SimCommand]) {
        // 0. Capture previous-tick positions/facings for smooth visual interpolation (excluded from hash).
        self.interp.capture_from_hot(&self.units);

        // 1. Flush queued Lua/campaign SimActions and apply lockstep player/AI commands.
        self.flush_actions();
        for cmd in commands {
            self.apply_command(cmd);
        }

        // 2. Step mission countdown timer if active.
        if self.mission_blackboard.mission_timer_active != 0
            && self.mission_blackboard.mission_timer_ticks > 0
        {
            self.mission_blackboard.mission_timer_ticks -= 1;
            if self.mission_blackboard.mission_timer_ticks == 0 {
                self.events.push(SimEvent::TriggerDirty {
                    reason: String::from("mission_timer_expired"),
                });
            }
        }

        // 3. Step Ore growth, 6-category factory queues, repair ticks, and Skirmish AI.
        self.ore.step_growth(self.tick);
        self.step_economy_and_production();
        self.step_skirmish_ai();

        // 4. Step harvesters (including Chrono Miner teleport return) and crate pickups.
        self.step_harvesters();
        self.step_crates();

        // 5. Step all 11 inline locomotors + PiggybackStack & refresh per-house visibility bitboards.
        self.step_locomotors();
        self.refresh_visibility();

        // 6. Step YR/MO native extensions (AttachEffects, EMP, Shields, Capture overload,
        //    Slave Miners, Spawners, SuperWeapon recharge & active effects).
        self.step_extensions();

        // 7. Step campaign `[TeamTypes]`/`[ScriptTypes]` VM.
        self.step_team_vm();

        // 8. Step SpatialBitsetIndex target acquisition, weapons (incl. OpenTopped/Garrison),
        //    ProjectileSoA flight, and warhead/armor/shield damage resolution.
        self.step_combat();

        self.tick = self.tick.saturating_add(1);
    }

    /// Executes all queued [`SimAction`]s enqueued through [`SimWorldBridge`].
    pub fn flush_actions(&mut self) {
        let actions = core::mem::take(&mut self.pending_actions);
        for action in actions {
            match action {
                SimAction::SpawnUnit {
                    unit_id,
                    house,
                    coord,
                } => {
                    let _ = self.spawn_unit(&unit_id, house, coord);
                }
                SimAction::DestroyEntity { entity } => {
                    let _ = self.destroy_entity(entity, GenerationalId::INVALID);
                }
                SimAction::SetEntityVar {
                    entity,
                    slot,
                    value,
                } => {
                    if let Some(bb) = self.entity_blackboard_mut(entity) {
                        bb.set_int(usize::from(slot), value);
                    }
                }
                SimAction::SetLocalVar { index, value } => {
                    self.mission_blackboard.set_local(usize::from(index), value);
                    self.events.push(SimEvent::TriggerDirty {
                        reason: String::from("local_var_changed"),
                    });
                }
                SimAction::SetGlobalVar { index, value } => {
                    self.mission_blackboard
                        .set_global(usize::from(index), value);
                    self.events.push(SimEvent::TriggerDirty {
                        reason: String::from("global_var_changed"),
                    });
                }
                SimAction::PlayEva { speech_id } => {
                    self.events.push(SimEvent::EvaCue { speech_id });
                }
                SimAction::ShowSubtitle {
                    csf_key,
                    duration_ticks,
                } => {
                    self.events.push(SimEvent::Subtitle {
                        csf_key,
                        duration_ticks,
                    });
                }
                SimAction::PanCamera { coord } => {
                    self.events.push(SimEvent::CameraPan { coord });
                }
                SimAction::StartMissionTimer { ticks } => {
                    self.mission_blackboard.mission_timer_ticks = ticks.max(0);
                    self.mission_blackboard.mission_timer_active = 1;
                }
                SimAction::StopMissionTimer => {
                    self.mission_blackboard.mission_timer_active = 0;
                }
                SimAction::SetMissionOutcome { outcome } => {
                    self.mission_blackboard.set_outcome(outcome);
                    self.events
                        .push(SimEvent::MissionOutcomeChanged { outcome });
                }
                SimAction::FireSuperWeapon {
                    sw_id,
                    house,
                    target,
                } => {
                    let _ = self.fire_superweapon_internal(house, &sw_id, target, true);
                }
                SimAction::ReinforceTeam { team_id, waypoint } => {
                    self.reinforce_team(&team_id, waypoint);
                }
                SimAction::ChronoshiftUnits { units, dest } => {
                    self.chronoshift_units(&units, dest);
                }
                SimAction::ApplyAttachEffect {
                    entity,
                    effect_id,
                    duration_ticks,
                } => {
                    if self.units.resolve_index(entity).is_some() {
                        self.extensions
                            .attach_effects
                            .entry(entity.to_u64())
                            .or_default()
                            .apply(AttachEffectInstance::from_preset(
                                &effect_id,
                                duration_ticks,
                            ));
                    }
                }
                SimAction::CustomCommand { tag, payload } => {
                    self.events.push(SimEvent::CustomCommand { tag, payload });
                }
            }
        }
    }

    /// Applies one lockstep [`SimCommand`].
    pub fn apply_command(&mut self, cmd: &SimCommand) {
        match cmd {
            SimCommand::Move {
                units,
                dest,
                on_bridge,
                group_id,
            } => {
                let dest_on_bridge = *on_bridge || self.is_bridge_deck_only_cell(dest.to_cell());
                for &id in units {
                    if let Some(idx) = self.units.resolve_index(id) {
                        self.cold.move_dest_x[idx] = dest.x;
                        self.cold.move_dest_y[idx] = dest.y;
                        self.cold.move_dest_on_bridge[idx] = u8::from(dest_on_bridge);
                        self.cold.has_move_order[idx] = 1;
                        self.cold.group_id[idx] = *group_id;
                        self.cold.mission_state[idx] = MissionState::Move as u8;
                        self.units.target_id[idx] = GenerationalId::INVALID.to_u64();
                        self.reset_locomotor_stuck(idx);
                    }
                }
            }
            SimCommand::AttackMove { units, dest } => {
                let dest_on_bridge = self.is_bridge_deck_only_cell(dest.to_cell());
                for &id in units {
                    if let Some(idx) = self.units.resolve_index(id) {
                        self.cold.move_dest_x[idx] = dest.x;
                        self.cold.move_dest_y[idx] = dest.y;
                        self.cold.move_dest_on_bridge[idx] = u8::from(dest_on_bridge);
                        self.cold.has_move_order[idx] = 1;
                        self.cold.group_id[idx] = 1;
                        self.cold.mission_state[idx] = MissionState::AttackMove as u8;
                        self.reset_locomotor_stuck(idx);
                    }
                }
            }
            SimCommand::AttackTarget { units, target } => {
                let target_pos = self.units.resolve_index(*target).map(|tidx| {
                    (
                        self.units.coord_at(tidx),
                        self.units.has_flag(tidx, UNIT_FLAG_ON_BRIDGE),
                    )
                });
                let use_group = u8::from(units.len() > 1);
                for &id in units {
                    if let Some(idx) = self.units.resolve_index(id) {
                        self.units.target_id[idx] = target.to_u64();
                        self.cold.mission_state[idx] = MissionState::Attack as u8;
                        if let Some((tcoord, ton_bridge)) = target_pos {
                            let range = self.units.range_leptons[idx].max(0) as u32;
                            if self.units.coord_at(idx).distance_2d(tcoord) > range {
                                self.cold.move_dest_x[idx] = tcoord.x;
                                self.cold.move_dest_y[idx] = tcoord.y;
                                self.cold.move_dest_on_bridge[idx] = u8::from(ton_bridge);
                                self.cold.has_move_order[idx] = 1;
                                self.cold.group_id[idx] = use_group;
                                self.reset_locomotor_stuck(idx);
                            } else {
                                self.cold.has_move_order[idx] = 0;
                            }
                        }
                    }
                }
            }
            SimCommand::Deploy { unit } => {
                let _ = self.deploy_unit(*unit);
            }
            SimCommand::Train {
                house_id,
                techno_id,
            } => {
                let Some(tr) = self.rules.techno(techno_id).cloned() else {
                    return;
                };
                let q_kind = ProductionQueueKind::classify(&tr);
                let build_speed = self.rules.general.build_speed_permille;
                if let Some(house) = self.houses.get_mut(usize::from(*house_id)) {
                    if house.can_produce(&tr) {
                        let factory_count = house.factory_count_for(q_kind, &self.rules);
                        house.queues[q_kind.index()].enqueue_with_factories(
                            &tr.id,
                            tr.cost,
                            build_speed,
                            factory_count,
                        );
                    }
                }
            }
            SimCommand::PlaceBuilding {
                house_id,
                queue,
                origin,
            } => {
                let ready_id = self
                    .houses
                    .get(usize::from(*house_id))
                    .and_then(|h| h.queues[queue.index()].ready_building().map(str::to_owned));
                let Some(tech_id) = ready_id else {
                    return;
                };
                let centers = self.friendly_building_centers(*house_id);
                if !can_place_building_at(&self.grid, *origin, 2, 2, &centers, 12) {
                    return;
                }
                if self
                    .place_building_direct(&tech_id, *house_id, *origin, 2, 2)
                    .is_some()
                {
                    if let Some(h) = self.houses.get_mut(usize::from(*house_id)) {
                        let _ = h.queues[queue.index()].consume_ready_building();
                    }
                }
            }
            SimCommand::HoldProduction { house_id, queue } => {
                if let Some(h) = self.houses.get_mut(usize::from(*house_id)) {
                    let _ = h.queues[queue.index()].toggle_hold();
                }
            }
            SimCommand::CancelProduction { house_id, queue } => {
                if let Some(h) = self.houses.get_mut(usize::from(*house_id)) {
                    let refund = h.queues[queue.index()].cancel_front();
                    h.credits = h.credits.saturating_add(refund);
                }
            }
            SimCommand::SellBuilding { house_id, building } => {
                let Some(idx) = self.units.resolve_index(*building) else {
                    return;
                };
                if self.units.house_id[idx] != *house_id
                    || !self.units.has_flag(idx, UNIT_FLAG_BUILDING)
                {
                    return;
                }
                let coord = self.units.coord_at(idx);
                let type_name = self
                    .type_names
                    .get(self.cold.type_id[idx] as usize)
                    .cloned()
                    .unwrap_or_default();
                let cost = self.rules.techno(&type_name).map_or(500, |t| t.cost);
                let refund = ((i64::from(cost)
                    * i64::from(self.rules.general.refund_percent_permille))
                    / 1000) as i32;
                if let Some(h) = self.houses.get_mut(usize::from(*house_id)) {
                    h.add_credits(refund);
                }
                self.destroy_entity(*building, GenerationalId::INVALID);
                let crew_type = self.rules.general.allied_crew.clone();
                let _ = self.spawn_unit(&crew_type, *house_id, coord);
                self.events.push(SimEvent::BuildingSold {
                    entity: *building,
                    house: *house_id,
                    refund,
                });
            }
            SimCommand::ToggleRepair { house_id, building } => {
                if let Some(idx) = self.units.resolve_index(*building) {
                    if self.units.house_id[idx] == *house_id
                        && self.units.has_flag(idx, UNIT_FLAG_BUILDING)
                    {
                        let rep = !self.units.has_flag(idx, UNIT_FLAG_REPAIRING);
                        self.units.set_flag(idx, UNIT_FLAG_REPAIRING, rep);
                    }
                }
            }
            SimCommand::FireSuperWeapon {
                house_id,
                sw_id,
                target,
            } => {
                let _ = self.fire_superweapon_internal(*house_id, sw_id, *target, false);
            }
            SimCommand::EnterGarrison { occupant, host } => {
                if let (Some(oidx), Some(hidx)) = (
                    self.units.resolve_index(*occupant),
                    self.units.resolve_index(*host),
                ) {
                    if self.extensions.garrison.enter(*host, *occupant) {
                        self.units.set_flag(oidx, UNIT_FLAG_GARRISONED, true);
                        self.cold.has_move_order[oidx] = 0;
                        let hcoord = self.units.coord_at(hidx);
                        self.units.set_coord(oidx, hcoord);
                    }
                }
            }
            SimCommand::ExitGarrison { host } => {
                let hcoord = self
                    .units
                    .resolve_index(*host)
                    .map_or(CoordStruct::ZERO, |i| self.units.coord_at(i));
                let evicted = self.extensions.garrison.evict_all(*host);
                for occ in evicted {
                    if let Some(oidx) = self.units.resolve_index(occ) {
                        self.units.set_flag(oidx, UNIT_FLAG_GARRISONED, false);
                        self.units
                            .set_coord(oidx, hcoord.offset(LEPTONS_PER_CELL, 0, 0));
                    }
                }
            }
            SimCommand::SetRallyPoint { house_id, cell } => {
                if let Some(h) = self.houses.get_mut(usize::from(*house_id)) {
                    h.rally_point = Some(*cell);
                }
            }
            SimCommand::MindControl { controller, victim } => {
                let _ = self.apply_mind_control(*controller, *victim);
            }
            SimCommand::SetAllied {
                house_a,
                house_b,
                allied,
            } => {
                self.set_allied(*house_a, *house_b, *allied);
            }
        }
    }

    fn friendly_building_centers(&self, house_id: u8) -> Vec<CellCoord> {
        let mut out = Vec::new();
        for i in 0..self.units.len() {
            if self.units.is_alive(i)
                && self.units.house_id[i] == house_id
                && self.units.has_flag(i, UNIT_FLAG_BUILDING)
            {
                out.push(self.units.coord_at(i).to_cell());
            }
        }
        out
    }

    fn find_nearest_refinery(&self, house_id: u8, origin: CoordStruct) -> Option<GenerationalId> {
        let mut best: Option<(u32, GenerationalId)> = None;
        for i in 0..self.units.len() {
            if !self.units.is_alive(i)
                || self.units.house_id[i] != house_id
                || !self.units.has_flag(i, UNIT_FLAG_BUILDING)
            {
                continue;
            }
            let Some(tname) = self.type_names.get(self.cold.type_id[i] as usize) else {
                continue;
            };
            let is_ref = self
                .rules
                .techno(tname)
                .is_some_and(|t| t.refinery || t.resource_destination);
            if !is_ref {
                continue;
            }
            let dist = origin.distance_2d(self.units.coord_at(i));
            let id = self.units.id_at(i);
            if best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, id));
            }
        }
        best.map(|(_, id)| id)
    }

    fn find_factory_exit(&self, house_id: u8, queue: ProductionQueueKind) -> CoordStruct {
        let wanted = match queue {
            ProductionQueueKind::Infantry => "InfantryType",
            ProductionQueueKind::Vehicle | ProductionQueueKind::Naval => "UnitType",
            ProductionQueueKind::Aircraft => "AircraftType",
            _ => "",
        };
        for i in 0..self.units.len() {
            if !self.units.is_alive(i)
                || self.units.house_id[i] != house_id
                || !self.units.has_flag(i, UNIT_FLAG_BUILDING)
            {
                continue;
            }
            if let Some(tname) = self.type_names.get(self.cold.type_id[i] as usize) {
                if self.rules.techno(tname).is_some_and(|t| {
                    t.factory
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case(wanted))
                }) {
                    return self.units.coord_at(i).offset(
                        2 * LEPTONS_PER_CELL,
                        2 * LEPTONS_PER_CELL,
                        0,
                    );
                }
            }
        }
        // Fallback near any friendly building.
        if let Some(c) = self.friendly_building_centers(house_id).first().copied() {
            return c.to_lepton_center(0).offset(2 * LEPTONS_PER_CELL, 0, 0);
        }
        CellCoord::new(8, 8).to_lepton_center(0)
    }

    fn step_economy_and_production(&mut self) {
        let mut completed_units: Vec<(u8, ProductionQueueKind, String)> = Vec::new();
        let tick = self.tick;

        for house in &mut self.houses {
            if house.bonus_power_ticks > 0 {
                house.bonus_power_ticks -= 1;
                if house.bonus_power_ticks == 0 {
                    house.bonus_power_output = 0;
                    house.refresh_power_state();
                }
            }
            let low_power = house.low_power;
            let hid = house.house_id;
            for q_kind in ProductionQueueKind::ALL {
                let ev = house.queues[q_kind.index()].step_tick(
                    q_kind,
                    tick,
                    low_power,
                    &mut house.credits,
                    &mut house.total_spent,
                );
                if let ProductionTickEvent::UnitCompleted(tech_id) = ev {
                    completed_units.push((hid, q_kind, tech_id));
                }
            }
        }

        for (house_id, q_kind, tech_id) in completed_units {
            let spawn_coord = self.find_factory_exit(house_id, q_kind);
            let unit_id = self.spawn_unit(&tech_id, house_id, spawn_coord);
            if let Some(rally) = self
                .houses
                .get(usize::from(house_id))
                .and_then(|h| h.rally_point)
            {
                if let Some(idx) = self.units.resolve_index(unit_id) {
                    let rc = rally.to_lepton_center(0);
                    self.cold.move_dest_x[idx] = rc.x;
                    self.cold.move_dest_y[idx] = rc.y;
                    self.cold.has_move_order[idx] = 1;
                    self.cold.mission_state[idx] = MissionState::Move as u8;
                }
            }
        }

        // Progressive building repair (`UNIT_FLAG_REPAIRING`).
        let repair_step = self.rules.general.repair_step.max(1);
        for i in 0..self.units.len() {
            if !self.units.is_alive(i) || !self.units.has_flag(i, UNIT_FLAG_REPAIRING) {
                continue;
            }
            if self.units.hp[i] >= self.cold.max_hp[i] {
                self.units.set_flag(i, UNIT_FLAG_REPAIRING, false);
                continue;
            }
            let h = usize::from(self.units.house_id[i]);
            if let Some(house) = self.houses.get_mut(h) {
                let cost = 5;
                if house.credits >= cost {
                    house.credits -= cost;
                    house.total_spent += i64::from(cost);
                    self.units.hp[i] = (self.units.hp[i] + repair_step).min(self.cold.max_hp[i]);
                }
            }
        }
    }

    fn step_skirmish_ai(&mut self) {
        for dir in &mut self.ai_directors {
            dir.train_cooldown_ticks = dir.train_cooldown_ticks.saturating_sub(1);
            dir.wave_cooldown_ticks = dir.wave_cooldown_ticks.saturating_sub(1);
        }

        let directors = self.ai_directors.clone();
        let mut cmds: Vec<SimCommand> = Vec::new();
        let mut trained_houses: Vec<u8> = Vec::new();
        let mut launched_houses: Vec<u8> = Vec::new();

        for dir in &directors {
            let interval = dir.decision_interval_ticks.max(1);
            if !self.tick.is_multiple_of(interval) {
                continue;
            }
            let hid = dir.house_id;
            let Some(house) = self.houses.get(usize::from(hid)) else {
                continue;
            };

            // 1. Deploy any idle MCV.
            for i in 0..self.units.len() {
                if !self.units.is_alive(i) || self.units.house_id[i] != hid {
                    continue;
                }
                if let Some(tname) = self.type_names.get(self.cold.type_id[i] as usize) {
                    if self
                        .rules
                        .techno(tname)
                        .is_some_and(|t| t.deploy_to.is_some())
                    {
                        cmds.push(SimCommand::Deploy {
                            unit: self.units.id_at(i),
                        });
                    }
                }
            }

            // 2. Place any ready building near friendly Construction Yard / base.
            if house.queues[ProductionQueueKind::Building.index()]
                .ready_building()
                .is_some()
            {
                let centers = self.friendly_building_centers(hid);
                if let Some(&anchor) = centers.first() {
                    let offsets = [(3, 0), (0, 3), (-3, 0), (0, -3), (3, 3), (-3, 3), (3, -3)];
                    for (dx, dy) in offsets {
                        let cand = CellCoord::new(anchor.x + dx, anchor.y + dy);
                        if can_place_building_at(&self.grid, cand, 2, 2, &centers, 12) {
                            cmds.push(SimCommand::PlaceBuilding {
                                house_id: hid,
                                queue: ProductionQueueKind::Building,
                                origin: cand,
                            });
                            break;
                        }
                    }
                }
            } else if house.queues[ProductionQueueKind::Building.index()]
                .orders
                .is_empty()
            {
                if let Some(next_b) = dir.pick_next_building(house, &self.rules) {
                    cmds.push(SimCommand::Train {
                        house_id: hid,
                        techno_id: next_b.id.clone(),
                    });
                }
            }

            // Count live mobile combat units and idle wave candidates owned by this AI house.
            let mut total_combat_units = 0usize;
            let mut idle_attackers = Vec::new();
            for i in 0..self.units.len() {
                if self.units.is_alive(i)
                    && self.units.house_id[i] == hid
                    && !self.units.has_flag(i, UNIT_FLAG_BUILDING)
                    && !self.units.has_flag(i, UNIT_FLAG_HARVESTER)
                    && self.units.range_leptons[i] > 0
                {
                    total_combat_units += 1;
                    if self.cold.has_move_order[i] == 0 {
                        idle_attackers.push(self.units.id_at(i));
                    }
                }
            }

            // 3. Train combat infantry/vehicles at a realistic cadence while respecting reserve credits.
            if dir.train_cooldown_ticks == 0 && total_combat_units < dir.max_combat_units {
                let prefer_veh = (self.tick / interval).is_multiple_of(2);
                if let Some(unit_rule) = dir.pick_next_combat_unit(house, &self.rules, prefer_veh) {
                    let qk = ProductionQueueKind::classify(unit_rule);
                    let emergency_defense =
                        total_combat_units < 3 && house.credits >= unit_rule.cost.max(100);
                    let above_reserve = house.credits
                        >= dir
                            .min_credit_reserve
                            .saturating_add(unit_rule.cost.min(1000));
                    if house.queues[qk.index()].orders.is_empty()
                        && (above_reserve || emergency_defense)
                    {
                        cmds.push(SimCommand::Train {
                            house_id: hid,
                            techno_id: unit_rule.id.clone(),
                        });
                        trained_houses.push(hid);
                    }
                }
            }

            // 4. Dispatch coordinated attack wave toward nearest reachable enemy cell.
            if dir.wave_cooldown_ticks == 0 && idle_attackers.len() >= dir.attack_wave_threshold {
                let anchor_cell = idle_attackers
                    .first()
                    .and_then(|&id| self.units.resolve_index(id))
                    .map(|idx| self.units.coord_at(idx).to_cell());
                if let Some((enemy_pos, _on_bridge)) =
                    self.find_reachable_enemy_target(hid, anchor_cell)
                {
                    cmds.push(SimCommand::AttackMove {
                        units: idle_attackers,
                        dest: enemy_pos,
                    });
                    launched_houses.push(hid);
                }
            }
        }

        for cmd in &cmds {
            self.apply_command(cmd);
        }
        for hid in trained_houses {
            if let Some(d) = self.ai_directors.iter_mut().find(|d| d.house_id == hid) {
                d.train_cooldown_ticks = 90;
            }
        }
        for hid in launched_houses {
            if let Some(d) = self.ai_directors.iter_mut().find(|d| d.house_id == hid) {
                d.waves_launched = d.waves_launched.saturating_add(1);
                d.wave_cooldown_ticks = 300;
            }
        }
    }

    #[inline]
    fn is_bridge_deck_only_cell(&self, cell: CellCoord) -> bool {
        !self.grid.is_passable(cell, MovementZone::Ground, false)
            && self.grid.bridge_kind_at(cell) == BridgeKind::Deck
            && self.grid.is_bridge_intact(cell)
            && self.grid.is_passable(cell, MovementZone::Ground, true)
    }

    #[inline]
    fn reset_locomotor_stuck(&mut self, idx: usize) {
        match &mut self.locomotors[idx].active {
            LocomotorState::Drive { stuck_ticks, .. }
            | LocomotorState::Mech { stuck_ticks, .. } => {
                *stuck_ticks = 0;
            }
            _ => {}
        }
    }

    /// Finds a reachable combat destination adjacent to the nearest enemy force/structure,
    /// returning `(coord, on_bridge)` so attack waves never target impassable building interiors.
    fn find_reachable_enemy_target(
        &self,
        house_id: u8,
        from_cell: Option<CellCoord>,
    ) -> Option<(CoordStruct, bool)> {
        let mut best_idx: Option<usize> = None;
        let mut best_dist = u32::MAX;
        for i in 0..self.units.len() {
            if !self.units.is_alive(i) || !self.is_hostile(house_id, self.units.house_id[i]) {
                continue;
            }
            let d = match from_cell {
                Some(origin) => origin.manhattan_distance(self.units.coord_at(i).to_cell()),
                None => 0,
            };
            if best_idx.is_none() || d < best_dist {
                best_dist = d;
                best_idx = Some(i);
                if from_cell.is_none() {
                    break;
                }
            }
        }

        let target_idx = best_idx?;
        let target_coord = self.units.coord_at(target_idx);
        let target_cell = target_coord.to_cell();
        let target_on_bridge = self.units.has_flag(target_idx, UNIT_FLAG_ON_BRIDGE);

        if target_on_bridge
            && self.grid.bridge_kind_at(target_cell) == BridgeKind::Deck
            && self.grid.is_bridge_intact(target_cell)
        {
            return Some((target_cell.to_lepton_center(BRIDGE_HEIGHT), true));
        }
        if self
            .grid
            .is_passable(target_cell, MovementZone::Ground, false)
        {
            return Some((target_coord, false));
        }

        // Target is inside an impassable building footprint or over water/cliff: pick the closest
        // passable perimeter cell in Chebyshev rings `r = 1..=8`.
        let mut best_cell: Option<(u32, CellCoord, bool)> = None;
        for r in 1i16..=8 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let cand = CellCoord::new(target_cell.x + dx, target_cell.y + dy);
                    let ground_ok = self.grid.is_passable(cand, MovementZone::Ground, false);
                    let bridge_ok = !ground_ok
                        && self.grid.bridge_kind_at(cand) == BridgeKind::Deck
                        && self.grid.is_bridge_intact(cand)
                        && self.grid.is_passable(cand, MovementZone::Ground, true);
                    if !ground_ok && !bridge_ok {
                        continue;
                    }
                    let dist = from_cell.map_or(0, |o| o.manhattan_distance(cand));
                    let better = match best_cell {
                        None => true,
                        Some((bd, bc, _)) => {
                            dist < bd || (dist == bd && (cand.y, cand.x) < (bc.y, bc.x))
                        }
                    };
                    if better {
                        best_cell = Some((dist, cand, bridge_ok));
                    }
                }
            }
            if let Some((_, cell, on_bridge)) = best_cell {
                let z = if on_bridge {
                    BRIDGE_HEIGHT
                } else {
                    i32::from(self.grid.elevation_at(cell)) * LEVEL_HEIGHT
                };
                return Some((cell.to_lepton_center(z), on_bridge));
            }
        }

        Some((target_coord, target_on_bridge))
    }

    fn find_any_enemy_coord(&self, house_id: u8) -> Option<CoordStruct> {
        self.find_reachable_enemy_target(house_id, None)
            .map(|(coord, _)| coord)
    }

    fn step_harvesters(&mut self) {
        let keys: Vec<u32> = self.harvesters.keys().copied().collect();
        for u_idx in keys {
            let idx = u_idx as usize;
            if !self.units.is_alive(idx) {
                self.harvesters.remove(&u_idx);
                continue;
            }
            let house_id = self.units.house_id[idx];
            let cur_coord = self.units.coord_at(idx);
            let cur_cell = cur_coord.to_cell();
            let Some(mut hs) = self.harvesters.get(&u_idx).copied() else {
                continue;
            };

            // Refresh refinery pointer if invalid/destroyed.
            if self.units.resolve_index(hs.refinery_id).is_none() {
                hs.refinery_id = self
                    .find_nearest_refinery(house_id, cur_coord)
                    .unwrap_or(GenerationalId::INVALID);
            }

            match hs.phase {
                HarvesterPhase::Seeking => {
                    let target = hs
                        .target_ore
                        .filter(|&c| self.ore.get(c).amount > 0)
                        .or_else(|| self.ore.find_nearest_ore(cur_cell));
                    if let Some(ore_cell) = target {
                        hs.target_ore = Some(ore_cell);
                        if cur_cell.manhattan_distance(ore_cell) <= 1 {
                            hs.phase = HarvesterPhase::Harvesting;
                            hs.work_ticks = 0;
                            self.cold.has_move_order[idx] = 0;
                        } else if self.cold.has_move_order[idx] == 0 {
                            let dest = ore_cell.to_lepton_center(0);
                            self.cold.move_dest_x[idx] = dest.x;
                            self.cold.move_dest_y[idx] = dest.y;
                            self.cold.has_move_order[idx] = 1;
                            self.cold.mission_state[idx] = MissionState::Harvest as u8;
                        }
                    }
                }
                HarvesterPhase::Harvesting => {
                    hs.work_ticks = hs.work_ticks.saturating_add(1);
                    if hs.work_ticks >= 4 {
                        hs.work_ticks = 0;
                        let mined = hs.target_ore.map_or(0, |c| self.ore.harvest(c, 1));
                        if mined > 0 {
                            hs.load_credits = hs.load_credits.saturating_add(mined);
                        } else {
                            hs.target_ore = self.ore.find_nearest_ore(cur_cell);
                            if hs.load_credits > 0 || hs.target_ore.is_none() {
                                hs.phase = HarvesterPhase::Returning;
                            } else {
                                hs.phase = HarvesterPhase::Seeking;
                            }
                        }
                        if hs.load_credits >= hs.max_load_credits {
                            hs.phase = HarvesterPhase::Returning;
                        }
                    }
                }
                HarvesterPhase::Returning => {
                    let Some(ref_idx) = self.units.resolve_index(hs.refinery_id) else {
                        continue;
                    };
                    let ref_coord = self.units.coord_at(ref_idx);
                    if hs.is_chrono {
                        // Chrono Miner instant teleport return directly to Refinery!
                        let drop_pos = ref_coord.offset(LEPTONS_PER_CELL, 0, 0);
                        self.reservations
                            .release_all_for_entity(cur_cell, self.units.id_at(idx));
                        self.units.set_coord(idx, drop_pos);
                        self.cold.has_move_order[idx] = 0;
                        hs.phase = HarvesterPhase::Unloading;
                        hs.work_ticks = 0;
                    } else if cur_coord.distance_2d(ref_coord) <= (2 * LEPTONS_PER_CELL) as u32 {
                        self.cold.has_move_order[idx] = 0;
                        hs.phase = HarvesterPhase::Unloading;
                        hs.work_ticks = 0;
                    } else if self.cold.has_move_order[idx] == 0 {
                        self.cold.move_dest_x[idx] = ref_coord.x;
                        self.cold.move_dest_y[idx] = ref_coord.y;
                        self.cold.has_move_order[idx] = 1;
                        self.cold.mission_state[idx] = MissionState::ReturnOre as u8;
                    }
                }
                HarvesterPhase::Unloading => {
                    hs.work_ticks = hs.work_ticks.saturating_add(1);
                    if hs.work_ticks >= 5 {
                        if let Some(house) = self.houses.get_mut(usize::from(house_id)) {
                            house.add_credits(hs.load_credits);
                        }
                        hs.load_credits = 0;
                        hs.work_ticks = 0;
                        hs.phase = HarvesterPhase::Seeking;
                    }
                }
            }

            self.harvesters.insert(u_idx, hs);
        }
    }

    fn step_crates(&mut self) {
        if self.crates.is_empty() {
            return;
        }
        let mut collected: Vec<(usize, usize)> = Vec::new();
        for (c_idx, cr) in self.crates.iter().enumerate() {
            for u_idx in 0..self.units.len() {
                if !self.units.is_alive(u_idx) || self.units.has_flag(u_idx, UNIT_FLAG_BUILDING) {
                    continue;
                }
                if self.units.coord_at(u_idx).to_cell() == cr.cell {
                    collected.push((c_idx, u_idx));
                    break;
                }
            }
        }
        for (c_idx, u_idx) in collected.into_iter().rev() {
            let cr = self.crates.remove(c_idx);
            let uid = self.units.id_at(u_idx);
            let hid = self.units.house_id[u_idx];
            match cr.kind {
                CrateEffectKind::Money(amt) => {
                    if let Some(h) = self.houses.get_mut(usize::from(hid)) {
                        h.add_credits(amt);
                    }
                }
                CrateEffectKind::Heal => {
                    self.units.hp[u_idx] = self.cold.max_hp[u_idx];
                }
                CrateEffectKind::Veteran => {
                    let next = (self.cold.veterancy[u_idx] + 1).min(VeterancyRank::Elite as u8);
                    self.cold.veterancy[u_idx] = next;
                }
                CrateEffectKind::Firepower => {
                    self.extensions
                        .attach_effects
                        .entry(uid.to_u64())
                        .or_default()
                        .apply(AttachEffectInstance::from_preset("crate_firepower", 900));
                }
                CrateEffectKind::Speed => {
                    self.extensions
                        .attach_effects
                        .entry(uid.to_u64())
                        .or_default()
                        .apply(AttachEffectInstance::from_preset("crate_speed", 900));
                }
                CrateEffectKind::Armor => {
                    self.extensions
                        .attach_effects
                        .entry(uid.to_u64())
                        .or_default()
                        .apply(AttachEffectInstance::from_preset("crate_armor", 900));
                }
                CrateEffectKind::RevealMap => {
                    if let Some(h) = self.houses.get_mut(usize::from(hid)) {
                        h.shroud_explored.reveal_all();
                        h.fog_visible.reveal_all();
                    }
                }
                CrateEffectKind::BonusUnit(ref utype) => {
                    let _ = self.spawn_unit(utype, hid, cr.cell.to_lepton_center(0));
                }
                CrateEffectKind::Custom(_) => {}
            }
            self.events.push(SimEvent::CratePickedUp {
                entity: uid,
                house: hid,
                crate_id: cr.id,
            });
        }
    }

    fn step_locomotors(&mut self) {
        let n = self.units.len();
        let grid = Arc::clone(&self.grid);
        let pathfinder = self.caches.ensure_pathfinder();
        let mut rocket_impacts: Vec<(GenerationalId, CoordStruct, u8)> = Vec::new();

        for i in 0..n {
            if !self.units.is_alive(i) || self.units.has_flag(i, UNIT_FLAG_GARRISONED) {
                continue;
            }
            let id = self.units.id_at(i);
            let mods = self.extensions.effective_modifiers(id);
            let vet_speed = match VeterancyRank::from_u8(self.cold.veterancy[i]) {
                VeterancyRank::Rookie => 1000,
                VeterancyRank::Veteran => 1150,
                VeterancyRank::Elite => 1250,
            };
            let speed_mult =
                ((i64::from(mods.speed_permille) * i64::from(vet_speed)) / 1000) as i32;
            let outcome = step_unit_locomotor(
                i,
                speed_mult,
                &mut self.units,
                &mut self.cold,
                &mut self.locomotors[i],
                &grid,
                pathfinder,
                &mut self.reservations,
            );
            if outcome.rocket_impacted {
                rocket_impacts.push((id, self.units.coord_at(i), self.units.house_id[i]));
            }
        }

        // Detonate impacted V3/Dreadnought rockets.
        for (rocket_id, impact_coord, house_id) in rocket_impacts {
            let wh_idx = self.intern_warhead("default");
            self.resolve_impact(ImpactEvent {
                coord: impact_coord,
                target_id: GenerationalId::INVALID,
                source_id: rocket_id,
                owner_house: house_id,
                damage: 250,
                warhead_idx: wh_idx,
                spread_leptons: 2 * LEPTONS_PER_CELL,
            });
            let _ = self.destroy_entity(rocket_id, GenerationalId::INVALID);
        }

        // Resolve hostile-only vehicle crushing (`UNIT_FLAG_CRUSHER` vs hostile crushable infantry).
        self.step_crushing();
    }

    fn step_crushing(&mut self) {
        let n = self.units.len();
        let mut crushed: Vec<(GenerationalId, GenerationalId)> = Vec::new();
        for i in 0..n {
            if !self.units.is_alive(i)
                || !self.units.has_flag(i, UNIT_FLAG_CRUSHER)
                || self.units.has_flag(
                    i,
                    UNIT_FLAG_BUILDING
                        | UNIT_FLAG_AIRBORNE
                        | UNIT_FLAG_GARRISONED
                        | UNIT_FLAG_EMP_DISABLED
                        | UNIT_FLAG_CHRONO_FROZEN,
                )
                || self.cold.has_move_order[i] == 0
            {
                continue;
            }
            let crusher_house = self.units.house_id[i];
            let crusher_coord = self.units.coord_at(i);
            let crusher_on_bridge = self.units.has_flag(i, UNIT_FLAG_ON_BRIDGE);
            let crusher_id = self.units.id_at(i);

            for j in 0..n {
                if i == j
                    || !self.units.is_alive(j)
                    || self.units.category_at(j) != TechnoCategory::Infantry
                    || !self.is_hostile(crusher_house, self.units.house_id[j])
                    || self.units.has_flag(
                        j,
                        UNIT_FLAG_AIRBORNE
                            | UNIT_FLAG_GARRISONED
                            | UNIT_FLAG_IRON_CURTAIN
                            | UNIT_FLAG_FORCE_SHIELD,
                    )
                    || self.units.has_flag(j, UNIT_FLAG_ON_BRIDGE) != crusher_on_bridge
                {
                    continue;
                }
                if crusher_coord.distance_2d(self.units.coord_at(j)) > 96 {
                    continue;
                }
                let is_crushable = self
                    .type_names
                    .get(self.cold.type_id[j] as usize)
                    .and_then(|tname| self.rules.techno(tname))
                    .is_none_or(|tr| tr.crushable);
                if is_crushable {
                    crushed.push((self.units.id_at(j), crusher_id));
                }
            }
        }
        for (victim_id, crusher_id) in crushed {
            let _ = self.destroy_entity(victim_id, crusher_id);
        }
    }

    fn refresh_visibility(&mut self) {
        for h in &mut self.houses {
            h.fog_visible.clear();
        }
        for i in 0..self.units.len() {
            if !self.units.is_alive(i) || self.units.has_flag(i, UNIT_FLAG_GARRISONED) {
                continue;
            }
            let hid = usize::from(self.units.house_id[i]);
            let Some(house) = self.houses.get_mut(hid) else {
                continue;
            };
            let cell = self.units.coord_at(i).to_cell();
            let sight = self
                .type_names
                .get(self.cold.type_id[i] as usize)
                .and_then(|n| self.rules.techno(n))
                .map_or(5, |t| t.sight.clamp(2, 12));
            house.shroud_explored.reveal_circle(cell, sight);
            house.fog_visible.reveal_circle(cell, sight);
        }
    }

    fn step_extensions(&mut self) {
        // 1. Invulnerability countdowns (Iron Curtain / Force Shield).
        for i in 0..self.units.len() {
            if !self.units.is_alive(i) {
                continue;
            }
            if self.cold.invuln_ticks[i] > 0 {
                self.cold.invuln_ticks[i] -= 1;
                if self.cold.invuln_ticks[i] == 0 {
                    self.units.set_flag(i, UNIT_FLAG_IRON_CURTAIN, false);
                    self.units.set_flag(i, UNIT_FLAG_FORCE_SHIELD, false);
                }
            }
            // Elite self-healing every 30 ticks.
            if self.tick.is_multiple_of(30)
                && self.cold.veterancy[i] >= VeterancyRank::Elite as u8
                && self.units.hp[i] < self.cold.max_hp[i]
            {
                self.units.hp[i] = (self.units.hp[i] + 10).min(self.cold.max_hp[i]);
            }
        }

        // 2. AttachEffect decay + cloak/decloak/EMP sync.
        let ae_keys: Vec<u64> = self.extensions.attach_effects.keys().copied().collect();
        for key in ae_keys {
            let id = GenerationalId::from_u64(key);
            if let Some(list) = self.extensions.attach_effects.get_mut(&key) {
                list.step_tick();
                let empty = list.effects.is_empty();
                let mods = list.effective_modifiers();
                if let Some(idx) = self.units.resolve_index(id) {
                    if mods.force_decloak {
                        self.units.set_flag(idx, UNIT_FLAG_CLOAKED, false);
                        self.units.set_flag(idx, UNIT_FLAG_SUBMERGED, false);
                    } else if mods.grants_cloak {
                        self.units.set_flag(idx, UNIT_FLAG_CLOAKED, true);
                    }
                    if mods.emp_disable {
                        self.units.set_flag(idx, UNIT_FLAG_EMP_DISABLED, true);
                    }
                }
                if empty {
                    self.extensions.attach_effects.remove(&key);
                }
            }
        }

        // 3. EMP timer decay.
        let emp_keys: Vec<u64> = self.extensions.emp_states.keys().copied().collect();
        for key in emp_keys {
            let id = GenerationalId::from_u64(key);
            let active = self
                .extensions
                .emp_states
                .get_mut(&key)
                .is_some_and(EmpState::step_tick);
            if let Some(idx) = self.units.resolve_index(id) {
                let ae_emp = self.extensions.effective_modifiers(id).emp_disable;
                self.units
                    .set_flag(idx, UNIT_FLAG_EMP_DISABLED, active || ae_emp);
            }
        }

        // 4. Ares/Phobos Shield respawn & self-healing.
        let shield_keys: Vec<u64> = self.extensions.shields.keys().copied().collect();
        for key in shield_keys {
            let id = GenerationalId::from_u64(key);
            let low_power = self
                .units
                .resolve_index(id)
                .and_then(|idx| self.houses.get(usize::from(self.units.house_id[idx])))
                .is_some_and(|h| h.low_power);
            if let Some(sh) = self.extensions.shields.get_mut(&key) {
                sh.step_tick(low_power);
            }
        }

        // 5. CaptureManager Mastermind overload damage (`> safe_limit` controlled units).
        let overload_hits = self.extensions.capture.step_overload();
        for (controller, dmg) in overload_hits {
            self.apply_direct_damage(controller, dmg, None, GenerationalId::INVALID);
        }

        // 6. SlaveManager slave spawning & credit deposits.
        let (slave_spawns, slave_deposits) = self.extensions.slaves.step();
        for (miner_id, slave_type) in slave_spawns {
            if let Some(midx) = self.units.resolve_index(miner_id) {
                let house = self.units.house_id[midx];
                let pos = self.units.coord_at(midx).offset(LEPTONS_PER_CELL, 0, 0);
                let sid = self.spawn_unit(&slave_type, house, pos);
                self.extensions.slaves.attach_slave(miner_id, sid);
            }
        }
        for (miner_id, credits) in slave_deposits {
            if let Some(midx) = self.units.resolve_index(miner_id) {
                let hid = usize::from(self.units.house_id[midx]);
                if let Some(h) = self.houses.get_mut(hid) {
                    h.add_credits(credits);
                }
            }
        }

        // 7. SpawnManager (Carrier Hornets / Dreadnought Missiles / Boris MiGs).
        let ready_spawns = self.extensions.spawners.step_ready_launches();
        for (owner, spawn_type) in ready_spawns {
            if let Some(oidx) = self.units.resolve_index(owner) {
                let hid = self.units.house_id[oidx];
                let pos = self.units.coord_at(oidx).offset(0, 0, 2 * LEVEL_HEIGHT);
                let child = self.spawn_unit(&spawn_type, hid, pos);
                self.extensions.spawners.record_spawn(owner, child);
            }
        }

        // 8. SuperWeapon slot recharge & active multi-tick SW effects.
        let sw_houses: Vec<u8> = self.extensions.superweapons.keys().copied().collect();
        for hid in sw_houses {
            let low_power = self
                .houses
                .get(usize::from(hid))
                .is_some_and(|h| h.low_power);
            if let Some(map) = self.extensions.superweapons.get_mut(&hid) {
                for slot in map.values_mut() {
                    if slot.step_tick(low_power) {
                        self.events.push(SimEvent::SuperWeaponReady {
                            house: hid,
                            sw_id: slot.sw_id.clone(),
                        });
                    }
                }
            }
        }

        let mut active_sw = core::mem::take(&mut self.extensions.active_sw_effects);
        let mut remaining_sw = Vec::with_capacity(active_sw.len());
        for mut eff in active_sw.drain(..) {
            eff.ticks_remaining = eff.ticks_remaining.saturating_sub(1);
            match eff.sw_type {
                SuperWeaponType::LightningStorm => {
                    if eff.ticks_remaining.is_multiple_of(10) {
                        let ox = self
                            .rng
                            .next_ranged(-eff.radius_leptons, eff.radius_leptons);
                        let oy = self
                            .rng
                            .next_ranged(-eff.radius_leptons, eff.radius_leptons);
                        let strike = eff.target.offset(ox, oy, 0);
                        let wh_idx =
                            self.intern_warhead(eff.warhead_id.as_deref().unwrap_or("default"));
                        self.resolve_impact(ImpactEvent {
                            coord: strike,
                            target_id: GenerationalId::INVALID,
                            source_id: GenerationalId::INVALID,
                            owner_house: eff.house_id,
                            damage: eff.damage,
                            warhead_idx: wh_idx,
                            spread_leptons: 2 * LEPTONS_PER_CELL,
                        });
                    }
                }
                SuperWeaponType::Nuke => {
                    if eff.ticks_remaining == 0 {
                        let wh_idx =
                            self.intern_warhead(eff.warhead_id.as_deref().unwrap_or("default"));
                        self.resolve_impact(ImpactEvent {
                            coord: eff.target,
                            target_id: GenerationalId::INVALID,
                            source_id: GenerationalId::INVALID,
                            owner_house: eff.house_id,
                            damage: eff.damage,
                            warhead_idx: wh_idx,
                            spread_leptons: eff.radius_leptons,
                        });
                    }
                }
                SuperWeaponType::PsychicDominator if eff.ticks_remaining == 0 => {
                    self.detonate_psychic_dominator(eff.house_id, eff.target, eff.radius_leptons);
                }
                _ => {}
            }
            if eff.ticks_remaining > 0 {
                remaining_sw.push(eff);
            }
        }
        self.extensions.active_sw_effects = remaining_sw;
    }

    fn step_team_vm(&mut self) {
        let mission_ref = self.mission.clone();
        let orders = self.team_vm.step_all(mission_ref.as_deref());
        for order in orders {
            match order {
                TeamOrder::MoveTo { members, dest } => {
                    self.apply_command(&SimCommand::Move {
                        units: members,
                        dest: dest.to_lepton_center(0),
                        on_bridge: false,
                        group_id: 2,
                    });
                }
                TeamOrder::AttackMoveTo { members, dest } => {
                    self.apply_command(&SimCommand::AttackMove {
                        units: members,
                        dest: dest.to_lepton_center(0),
                    });
                }
                TeamOrder::HuntNearest { members } => {
                    if let Some(&first) = members.first() {
                        if let Some(idx) = self.units.resolve_index(first) {
                            let h = self.units.house_id[idx];
                            if let Some(dest) = self.find_any_enemy_coord(h) {
                                self.apply_command(&SimCommand::AttackMove {
                                    units: members,
                                    dest,
                                });
                            }
                        }
                    }
                }
                TeamOrder::GuardArea { members } => {
                    for id in members {
                        if let Some(idx) = self.units.resolve_index(id) {
                            self.cold.mission_state[idx] = MissionState::AreaGuard as u8;
                        }
                    }
                }
                TeamOrder::UnloadAll { members } => {
                    for id in members {
                        self.apply_command(&SimCommand::ExitGarrison { host: id });
                    }
                }
            }
        }
    }

    fn step_combat(&mut self) {
        // 1. Rebuild 2-level 64-bit SpatialBitsetIndex in O(N).
        let allied_pairs = self.allied_pairs.clone();
        let mut entries = core::mem::take(&mut self.caches.spatial_entries);
        build_spatial_entries(&self.units, &mut entries);
        {
            let spatial = self.caches.ensure_spatial(&allied_pairs);
            spatial.rebuild(&entries);
        }
        self.caches.spatial_entries = entries;

        // 2. Cooldowns, masked spatial target acquisition, and firing (including OpenTopped / Garrison).
        let n = self.units.len();
        let mut hitscan_impacts: Vec<ImpactEvent> = Vec::new();
        let mut pending_spawns: Vec<ProjectileSpawn> = Vec::new();
        let mut pending_mind_controls: Vec<(GenerationalId, GenerationalId)> = Vec::new();

        for i in 0..n {
            if !self.units.is_alive(i) {
                continue;
            }
            if self.units.cooldown[i] > 0 {
                self.units.cooldown[i] -= 1;
            }
            if self.units.has_flag(i, UNIT_FLAG_EMP_DISABLED)
                || self.units.has_flag(i, UNIT_FLAG_CHRONO_FROZEN)
            {
                continue;
            }
            // Garrisoned infantry fire through their host container if `can_fire_out` is enabled.
            let is_garrisoned = self.units.has_flag(i, UNIT_FLAG_GARRISONED);
            let origin = if is_garrisoned {
                let uid = self.units.id_at(i);
                let Some(host) = self.extensions.garrison.host_of(uid) else {
                    continue;
                };
                if !self
                    .extensions
                    .garrison
                    .container(host)
                    .is_some_and(|c| c.can_fire_out)
                {
                    continue;
                }
                let Some(hidx) = self.units.resolve_index(host) else {
                    continue;
                };
                self.units.coord_at(hidx)
            } else {
                self.units.coord_at(i)
            };

            let range = self.units.range_leptons[i];
            if range <= 0 || self.units.cooldown[i] > 0 {
                continue;
            }

            let attacker_house = self.units.house_id[i];
            let attacker_id = self.units.id_at(i);
            let has_sensors = self.units.has_flag(i, UNIT_FLAG_SENSORS);

            // Validate current target or acquire via hardware-tzcnt SpatialBitsetIndex.
            let mut target_opt: Option<(GenerationalId, CoordStruct)> = None;
            let cur_tid = GenerationalId::from_u64(self.units.target_id[i]);
            if let Some(tidx) = self.units.resolve_index(cur_tid) {
                if self.is_hostile(attacker_house, self.units.house_id[tidx]) {
                    let tcoord = self.units.coord_at(tidx);
                    if origin.distance_2d(tcoord) <= range as u32 {
                        target_opt = Some((cur_tid, tcoord));
                        if self.cold.mission_state[i] == MissionState::Attack as u8 {
                            self.cold.has_move_order[i] = 0;
                        }
                    }
                }
            }
            if target_opt.is_none() {
                let mut q = ThreatQuery::new(origin, attacker_house, range);
                if has_sensors {
                    q.excluded_flags &= !TARGET_STEALTHED;
                }
                if let Some(ref sp) = self.caches.spatial {
                    if let Some(cand) = sp.query_enemies_in_range(&q) {
                        self.units.target_id[i] = cand.id.to_u64();
                        target_opt = Some((cand.id, cand.coord));
                    }
                }
            }

            let Some((target_id, target_coord)) = target_opt else {
                continue;
            };

            // Point turret toward target.
            let dir = atan2_dir256(target_coord.x - origin.x, target_coord.y - origin.y);
            self.units.turret_facing[i] = dir.raw();

            // Resolve weapon rules (elite override if Elite, occupy weapon if garrisoned).
            let type_name = self
                .type_names
                .get(self.cold.type_id[i] as usize)
                .cloned()
                .unwrap_or_default();
            let tr_opt = self.rules.techno(&type_name);
            let is_elite = self.cold.veterancy[i] >= VeterancyRank::Elite as u8;
            let weapon_name = tr_opt.and_then(|t| {
                if is_garrisoned {
                    t.occupy_weapon.as_deref().or(t.primary.as_deref())
                } else if is_elite {
                    t.elite_primary.as_deref().or(t.primary.as_deref())
                } else {
                    t.primary.as_deref()
                }
            });
            let weapon = weapon_name.and_then(|w| self.rules.weapon(w));
            let is_mind_controller = tr_opt.is_some_and(|t| t.mind_control);

            let (damage, rof, warhead_name, proj_kind, speed, spread) = if let Some(w) = weapon {
                let wh_name = w.warhead.clone();
                let spread = self
                    .rules
                    .warhead(&wh_name)
                    .map_or(0, |wh| wh.cell_spread_leptons);
                let kind = ProjectileKind::from_projectile_name(
                    &w.projectile,
                    w.is_laser,
                    w.is_electric_bolt,
                );
                (
                    w.damage,
                    w.rof.max(1),
                    wh_name,
                    kind,
                    w.speed.clamp(32, 256) as u16,
                    spread,
                )
            } else {
                (
                    40,
                    20,
                    String::from("default"),
                    ProjectileKind::Hitscan,
                    128,
                    0,
                )
            };

            // Apply ROF modifiers (veterancy + AttachEffect).
            let mods = self.extensions.effective_modifiers(attacker_id);
            let vet_rof = if is_elite { 750 } else { 1000 };
            let eff_rof = ((i64::from(rof) * i64::from(mods.rof_permille) * vet_rof) / 1_000_000)
                .clamp(2, i64::from(u16::MAX)) as u16;
            self.units.cooldown[i] = eff_rof;

            // Firing decloaks submerged submarines temporarily.
            if let LocomotorState::Ship {
                ref mut surface_timer,
                ref mut submerged,
                ..
            } = self.locomotors[i].active
            {
                *submerged = false;
                *surface_timer = 45;
            }

            let wh_is_mc = self
                .rules
                .warhead(&warhead_name)
                .is_some_and(|wh| wh.mind_control);
            if is_mind_controller || wh_is_mc {
                pending_mind_controls.push((attacker_id, target_id));
                continue;
            }

            let wh_idx = self.intern_warhead(&warhead_name);
            if proj_kind == ProjectileKind::Hitscan {
                hitscan_impacts.push(ImpactEvent {
                    coord: target_coord,
                    target_id,
                    source_id: attacker_id,
                    owner_house: attacker_house,
                    damage,
                    warhead_idx: wh_idx,
                    spread_leptons: spread,
                });
            } else {
                pending_spawns.push(ProjectileSpawn {
                    origin,
                    target_coord,
                    target_id,
                    source_id: attacker_id,
                    damage,
                    spread_leptons: spread,
                    speed_leptons: speed,
                    warhead_idx: wh_idx,
                    kind: proj_kind,
                    owner_house: attacker_house,
                });
            }
        }

        for sp in pending_spawns {
            self.projectiles.spawn(sp);
        }
        for (ctrl, victim) in pending_mind_controls {
            let _ = self.apply_mind_control(ctrl, victim);
        }

        // 3. Step ProjectileSoA and resolve all hitscan + projectile impacts.
        let mut impacts = core::mem::take(&mut self.caches.impacts);
        impacts.clear();
        impacts.extend(hitscan_impacts);
        self.projectiles.step_all(&self.units, &mut impacts);
        for impact in impacts.drain(..) {
            self.resolve_impact(impact);
        }
        self.caches.impacts = impacts;
    }

    fn resolve_impact(&mut self, impact: ImpactEvent) {
        let wh_name = self
            .warhead_names
            .get(impact.warhead_idx as usize)
            .cloned()
            .unwrap_or_else(|| String::from("default"));
        let warhead = self.rules.warhead(&wh_name).cloned();

        self.events.push(SimEvent::ProjectileImpact {
            coord: impact.coord,
            damage: impact.damage,
            owner_house: impact.owner_house,
        });

        let attacker_vet = self
            .units
            .resolve_index(impact.source_id)
            .map_or(VeterancyRank::Rookie, |i| {
                VeterancyRank::from_u8(self.cold.veterancy[i])
            });
        let attacker_fp = self
            .extensions
            .effective_modifiers(impact.source_id)
            .firepower_permille;

        // Collect affected targets: splash radius (`spread_leptons > 0`) or direct target hit.
        let mut victim_list: Vec<(GenerationalId, u32)> = Vec::new();
        if impact.spread_leptons > 0 {
            let spread = impact.spread_leptons as u32;
            for i in 0..self.units.len() {
                if !self.units.is_alive(i) || self.units.has_flag(i, UNIT_FLAG_GARRISONED) {
                    continue;
                }
                let d = impact.coord.distance_2d(self.units.coord_at(i));
                if d <= spread {
                    victim_list.push((self.units.id_at(i), d));
                }
            }
        } else if self.units.resolve_index(impact.target_id).is_some() {
            victim_list.push((impact.target_id, 0));
        }

        for (vid, dist) in victim_list {
            let Some(vidx) = self.units.resolve_index(vid) else {
                continue;
            };
            let victim_house = self.units.house_id[vidx];
            let is_ally = !self.is_hostile(impact.owner_house, victim_house);

            if impact.damage > 0 {
                // Firing unit never damages itself with its own weapon splash.
                if impact.source_id.is_valid() && vid == impact.source_id {
                    continue;
                }
                if is_ally {
                    if warhead.as_ref().is_some_and(|w| !w.affects_allies) {
                        continue;
                    }
                    // Standard unit/turret weapons aimed at enemies must not deal lethal
                    // friendly-fire collateral splash or EMP/debuffs to adjacent allied units.
                    if impact.source_id.is_valid() && vid != impact.target_id {
                        continue;
                    }
                } else if warhead.as_ref().is_some_and(|w| !w.affects_enemies) {
                    continue;
                }
            } else if impact.damage < 0 && !is_ally {
                continue;
            }

            let v_flags = self.units.flags_loco[vidx];
            let v_armor = ra_ini::ArmorTypeId(self.units.armor_type[vidx]);
            let v_vet = VeterancyRank::from_u8(self.cold.veterancy[vidx]);
            let v_armor_mult = self.extensions.effective_modifiers(vid).armor_permille;

            let eff_dmg = compute_warhead_damage(
                impact.damage,
                warhead.as_ref(),
                &self.rules.armors,
                v_armor,
                v_flags,
                attacker_vet,
                v_vet,
                attacker_fp,
                v_armor_mult,
                dist,
                impact.spread_leptons,
            );

            // Apply warhead EMP / AttachEffect side effects even if shield absorbs hull damage.
            if let Some(ref wh) = warhead {
                if wh.emp_duration > 0 {
                    let emp = self.extensions.emp_states.entry(vid.to_u64()).or_default();
                    if emp.apply_emp(wh.emp_duration.clamp(1, i32::from(u16::MAX)) as u16) {
                        self.units.set_flag(vidx, UNIT_FLAG_EMP_DISABLED, true);
                    }
                }
                if let Some(ref ae_rules) = wh.attach_effect {
                    self.extensions
                        .attach_effects
                        .entry(vid.to_u64())
                        .or_default()
                        .apply(AttachEffectInstance::from_rules(&wh.id, ae_rules));
                }
            }

            if eff_dmg != 0 {
                self.apply_direct_damage_with_house(
                    vid,
                    eff_dmg,
                    warhead.as_ref(),
                    impact.source_id,
                    Some(impact.owner_house),
                );
            }
        }
    }

    pub fn apply_direct_damage(
        &mut self,
        victim: GenerationalId,
        raw_damage: i32,
        warhead: Option<&ra_ini::WarheadRules>,
        killer: GenerationalId,
    ) {
        self.apply_direct_damage_with_house(victim, raw_damage, warhead, killer, None);
    }

    fn apply_direct_damage_with_house(
        &mut self,
        victim: GenerationalId,
        raw_damage: i32,
        warhead: Option<&ra_ini::WarheadRules>,
        killer: GenerationalId,
        explicit_attacker_house: Option<u8>,
    ) {
        let Some(vidx) = self.units.resolve_index(victim) else {
            return;
        };
        if raw_damage < 0 {
            // Healing/repair hit.
            self.units.hp[vidx] = (self.units.hp[vidx] - raw_damage).min(self.cold.max_hp[vidx]);
            return;
        }
        if self
            .units
            .has_flag(vidx, UNIT_FLAG_IRON_CURTAIN | UNIT_FLAG_FORCE_SHIELD)
        {
            return;
        }

        // Ares / Phobos Shield absorption runs before hull HP deduction!
        let mut absorbed = 0i32;
        let mut hull_damage = raw_damage;
        let low_power = self
            .houses
            .get(usize::from(self.units.house_id[vidx]))
            .is_some_and(|h| h.low_power);
        if let Some(shield) = self.extensions.shields.get_mut(&victim.to_u64()) {
            let (abs, overflow) =
                shield.absorb_damage(raw_damage, warhead, &self.rules.armors, low_power);
            absorbed = abs;
            hull_damage = overflow;
        }

        let total_applied = absorbed.saturating_add(hull_damage);
        if total_applied <= 0 {
            return;
        }

        let house = self.units.house_id[vidx];
        let coord = self.units.coord_at(vidx);
        let type_id = self
            .type_names
            .get(self.cold.type_id[vidx] as usize)
            .cloned()
            .unwrap_or_default();
        let attacker_house = explicit_attacker_house
            .or_else(|| {
                self.units
                    .resolve_index(killer)
                    .map(|k| self.units.house_id[k])
            })
            .unwrap_or(u8::MAX);

        if hull_damage > 0 {
            self.units.hp[vidx] = self.units.hp[vidx].saturating_sub(hull_damage);
        }

        self.events.push(SimEvent::UnitDamaged {
            entity: victim,
            type_id,
            house,
            attacker_house,
            damage: total_applied,
            hp_remaining: self.units.hp[vidx].max(0),
            coord,
        });

        if hull_damage > 0 && self.units.hp[vidx] <= 0 {
            let _ = self.destroy_entity(victim, killer);
        }
    }

    /// Executes Yuri/Mastermind mind control from `controller` onto `victim`.
    pub fn apply_mind_control(
        &mut self,
        controller: GenerationalId,
        victim: GenerationalId,
    ) -> bool {
        let (Some(cidx), Some(vidx)) = (
            self.units.resolve_index(controller),
            self.units.resolve_index(victim),
        ) else {
            return false;
        };
        if self.units.has_flag(vidx, UNIT_FLAG_IMMUNE_PSIONICS)
            || self.units.has_flag(vidx, UNIT_FLAG_BUILDING)
        {
            return false;
        }
        let ctrl_house = self.units.house_id[cidx];
        if self.units.house_id[vidx] == ctrl_house {
            return false;
        }
        let ctrl_type = self
            .type_names
            .get(self.cold.type_id[cidx] as usize)
            .cloned()
            .unwrap_or_default();
        let is_mastermind = ctrl_type.eq_ignore_ascii_case("MIND")
            || ctrl_type.to_ascii_lowercase().contains("mastermind");
        let (safe_limit, allow_overload) = if is_mastermind { (3, true) } else { (1, false) };

        if let Some(evicted) =
            self.extensions
                .capture
                .capture(controller, victim, safe_limit, allow_overload)
        {
            if let Some(eidx) = self.units.resolve_index(evicted) {
                let orig = self.cold.original_house[eidx];
                self.units.house_id[eidx] = orig;
                self.units.set_flag(eidx, UNIT_FLAG_MIND_CONTROLLED, false);
                self.events.push(SimEvent::MindControlReleased {
                    victim: evicted,
                    restored_house: orig,
                });
            }
        }

        self.units.house_id[vidx] = ctrl_house;
        self.units.set_flag(vidx, UNIT_FLAG_MIND_CONTROLLED, true);
        self.cold.mission_state[vidx] = MissionState::Captured as u8;
        self.events
            .push(SimEvent::MindControlCaptured { controller, victim });
        true
    }

    fn detonate_psychic_dominator(&mut self, house_id: u8, target: CoordStruct, radius: i32) {
        let r = radius.max(3 * LEPTONS_PER_CELL) as u32;
        for i in 0..self.units.len() {
            if !self.units.is_alive(i)
                || self.units.house_id[i] == house_id
                || self.units.has_flag(i, UNIT_FLAG_IMMUNE_PSIONICS)
                || self.units.has_flag(i, UNIT_FLAG_BUILDING)
            {
                continue;
            }
            if target.distance_2d(self.units.coord_at(i)) <= r {
                self.units.house_id[i] = house_id;
                self.units.set_flag(i, UNIT_FLAG_MIND_CONTROLLED, true);
                self.events.push(SimEvent::MindControlCaptured {
                    controller: GenerationalId::INVALID,
                    victim: self.units.id_at(i),
                });
            }
        }
    }

    /// Chronoshifts `units` onto `dest` by pushing `LocomotorState::Teleport` onto each unit's `PiggybackStack`.
    pub fn chronoshift_units(&mut self, units: &[GenerationalId], dest: CoordStruct) {
        for (offset_i, &id) in units.iter().enumerate() {
            let Some(idx) = self.units.resolve_index(id) else {
                continue;
            };
            let shift_x = dest.x + (offset_i as i32) * LEPTONS_PER_CELL;
            let shift_y = dest.y;
            let warp = LocomotorState::Teleport {
                freeze_ticks: 0,
                cooldown_ticks: 0,
                warp_dest_x: shift_x,
                warp_dest_y: shift_y,
                pending_warp: true,
            };
            if self.locomotors[idx].push_piggyback(warp) {
                self.units.set_loco_id(idx, LocoId::Teleport as u8);
            }
        }
    }

    fn reinforce_team(&mut self, team_id: &str, waypoint: u16) {
        let Some(ir) = self.mission.clone() else {
            return;
        };
        let Some(team_def) = ir.teams.get(team_id) else {
            return;
        };
        let spawn_cell = ir
            .waypoints
            .get(&waypoint)
            .copied()
            .or_else(|| {
                team_def
                    .waypoint
                    .and_then(|w| ir.waypoints.get(&w).copied())
            })
            .unwrap_or_else(|| CellCoord::new(4, 4));
        let house_id = self.resolve_house_by_name(&team_def.house);
        let mut members = Vec::new();
        if let Some(tf) = ir.task_forces.get(&team_def.task_force_id) {
            for entry in &tf.entries {
                for k in 0..entry.count {
                    let pos = spawn_cell
                        .to_lepton_center(0)
                        .offset((k as i32) * 128, 0, 0);
                    let id = self.spawn_unit(&entry.techno_id, house_id, pos);
                    if team_def.droppod {
                        if let Some(idx) = self.units.resolve_index(id) {
                            self.units.pos_z[idx] = 6 * LEVEL_HEIGHT;
                            self.units.set_flag(idx, UNIT_FLAG_AIRBORNE, true);
                            let dp = LocomotorState::DropPod {
                                descent_speed: 48,
                                landing_x: pos.x,
                                landing_y: pos.y,
                            };
                            if self.locomotors[idx].push_piggyback(dp) {
                                self.units.set_loco_id(idx, LocoId::DropPod as u8);
                            }
                        }
                    }
                    members.push(id);
                }
            }
        }
        if !members.is_empty() {
            self.team_vm.spawn_team_instance(
                team_def.id.clone(),
                team_def.script_id.clone(),
                house_id,
                members,
            );
        }
    }

    /// Fires any of the 19+ Vanilla/YR/Ares superweapon handlers.
    pub fn fire_superweapon_internal(
        &mut self,
        house_id: u8,
        sw_id: &str,
        target: CoordStruct,
        bypass_charge: bool,
    ) -> bool {
        let key = sw_id.to_ascii_lowercase();
        let sw_type = if !bypass_charge {
            let Some(slot) = self
                .extensions
                .superweapons
                .get_mut(&house_id)
                .and_then(|m| m.get_mut(&key))
            else {
                return false;
            };
            if !slot.ready {
                return false;
            }
            let t = slot.sw_type.clone();
            slot.consume_fire();
            t
        } else {
            self.rules.superweapon(sw_id).map_or_else(
                || SuperWeaponType::from_ini_str(sw_id),
                |s| s.sw_type.clone(),
            )
        };

        let sw_rules = self.rules.superweapon(sw_id).cloned();
        let sw_damage =
            sw_rules
                .as_ref()
                .map_or(500, |s| if s.sw_damage > 0 { s.sw_damage } else { 500 });
        let sw_radius = sw_rules.as_ref().map_or(4 * LEPTONS_PER_CELL, |s| {
            if s.range_leptons > 0 {
                s.range_leptons
            } else {
                4 * LEPTONS_PER_CELL
            }
        });
        let sw_wh = sw_rules.as_ref().and_then(|s| s.sw_warhead.clone());

        match &sw_type {
            SuperWeaponType::Nuke => {
                self.extensions
                    .active_sw_effects
                    .push(ActiveSuperWeaponEffect {
                        sw_id: sw_id.to_owned(),
                        sw_type: SuperWeaponType::Nuke,
                        house_id,
                        target,
                        ticks_remaining: 15,
                        damage: sw_damage.max(600),
                        radius_leptons: sw_radius.max(5 * LEPTONS_PER_CELL),
                        warhead_id: sw_wh,
                    });
            }
            SuperWeaponType::IronCurtain => {
                let r = (3 * LEPTONS_PER_CELL) as u32;
                let mut inf_to_kill = Vec::new();
                for i in 0..self.units.len() {
                    if !self.units.is_alive(i) {
                        continue;
                    }
                    if target.distance_2d(self.units.coord_at(i)) <= r {
                        if self.units.category_at(i) == TechnoCategory::Infantry {
                            inf_to_kill.push(self.units.id_at(i));
                        } else {
                            self.units.set_flag(i, UNIT_FLAG_IRON_CURTAIN, true);
                            self.cold.invuln_ticks[i] = 300;
                        }
                    }
                }
                for inf in inf_to_kill {
                    let _ = self.destroy_entity(inf, GenerationalId::INVALID);
                }
            }
            SuperWeaponType::ForceShield => {
                let r = (4 * LEPTONS_PER_CELL) as u32;
                for i in 0..self.units.len() {
                    if self.units.is_alive(i)
                        && self.units.house_id[i] == house_id
                        && self.units.has_flag(i, UNIT_FLAG_BUILDING)
                        && target.distance_2d(self.units.coord_at(i)) <= r
                    {
                        self.units.set_flag(i, UNIT_FLAG_FORCE_SHIELD, true);
                        self.cold.invuln_ticks[i] = 240;
                    }
                }
            }
            SuperWeaponType::ChronoSphere | SuperWeaponType::ChronoWarp => {
                let r = (3 * LEPTONS_PER_CELL) as u32;
                let mut to_warp = Vec::new();
                for i in 0..self.units.len() {
                    if self.units.is_alive(i)
                        && self.units.house_id[i] == house_id
                        && !self.units.has_flag(i, UNIT_FLAG_BUILDING)
                        && target.distance_2d(self.units.coord_at(i)) <= r
                    {
                        to_warp.push(self.units.id_at(i));
                    }
                }
                self.chronoshift_units(&to_warp, target.offset(5 * LEPTONS_PER_CELL, 0, 0));
            }
            SuperWeaponType::LightningStorm => {
                self.extensions
                    .active_sw_effects
                    .push(ActiveSuperWeaponEffect {
                        sw_id: sw_id.to_owned(),
                        sw_type: SuperWeaponType::LightningStorm,
                        house_id,
                        target,
                        ticks_remaining: 50,
                        damage: 250,
                        radius_leptons: 5 * LEPTONS_PER_CELL,
                        warhead_id: sw_wh,
                    });
            }
            SuperWeaponType::PsychicDominator => {
                self.extensions
                    .active_sw_effects
                    .push(ActiveSuperWeaponEffect {
                        sw_id: sw_id.to_owned(),
                        sw_type: SuperWeaponType::PsychicDominator,
                        house_id,
                        target,
                        ticks_remaining: 10,
                        damage: 300,
                        radius_leptons: 3 * LEPTONS_PER_CELL,
                        warhead_id: sw_wh,
                    });
            }
            SuperWeaponType::GeneticMutator => {
                let r = (4 * LEPTONS_PER_CELL) as u32;
                let mut to_mutate = Vec::new();
                for i in 0..self.units.len() {
                    if self.units.is_alive(i)
                        && self.units.category_at(i) == TechnoCategory::Infantry
                        && !self.units.has_flag(i, UNIT_FLAG_IMMUNE_PSIONICS)
                        && target.distance_2d(self.units.coord_at(i)) <= r
                    {
                        to_mutate.push((self.units.id_at(i), self.units.coord_at(i)));
                    }
                }
                for (inf_id, pos) in to_mutate {
                    let _ = self.destroy_entity(inf_id, GenerationalId::INVALID);
                    let _ = self.spawn_unit("BRUTE", house_id, pos);
                }
            }
            SuperWeaponType::PsychicReveal | SuperWeaponType::SpyPlane => {
                let rad = if matches!(sw_type, SuperWeaponType::SpyPlane) {
                    12
                } else {
                    10
                };
                if let Some(h) = self.houses.get_mut(usize::from(house_id)) {
                    h.shroud_explored.reveal_circle(target.to_cell(), rad);
                    h.fog_visible.reveal_circle(target.to_cell(), rad);
                }
            }
            SuperWeaponType::ParaDrop
            | SuperWeaponType::AmerParaDrop
            | SuperWeaponType::UnitDelivery => {
                let types = sw_rules
                    .as_ref()
                    .filter(|s| !s.deliver_types.is_empty())
                    .map(|s| s.deliver_types.clone())
                    .unwrap_or_else(|| vec![self.rules.general.allied_crew.clone(); 3]);
                for (k, ut) in types.iter().enumerate() {
                    let pos = target.offset((k as i32) * 128, 0, 0);
                    let _ = self.spawn_unit(ut, house_id, pos);
                }
            }
            SuperWeaponType::DropPod => {
                let types = sw_rules
                    .as_ref()
                    .filter(|s| !s.deliver_types.is_empty())
                    .map(|s| s.deliver_types.clone())
                    .unwrap_or_else(|| vec![self.rules.general.allied_crew.clone(); 2]);
                for (k, ut) in types.iter().enumerate() {
                    let land = target.offset((k as i32) * 192, 0, 0);
                    let spawn_pos = CoordStruct::new(land.x, land.y, 6 * LEVEL_HEIGHT);
                    let id = self.spawn_unit(ut, house_id, spawn_pos);
                    if let Some(idx) = self.units.resolve_index(id) {
                        let dp = LocomotorState::DropPod {
                            descent_speed: 48,
                            landing_x: land.x,
                            landing_y: land.y,
                        };
                        if self.locomotors[idx].push_piggyback(dp) {
                            self.units.set_loco_id(idx, LocoId::DropPod as u8);
                        }
                    }
                }
            }
            SuperWeaponType::GenericWarhead => {
                let wh_idx = self.intern_warhead(sw_wh.as_deref().unwrap_or("default"));
                self.resolve_impact(ImpactEvent {
                    coord: target,
                    target_id: GenerationalId::INVALID,
                    source_id: GenerationalId::INVALID,
                    owner_house: house_id,
                    damage: sw_damage,
                    warhead_idx: wh_idx,
                    spread_leptons: sw_radius,
                });
            }
            SuperWeaponType::EMPulse => {
                let r = sw_radius.max(5 * LEPTONS_PER_CELL) as u32;
                let dur = self.rules.general.emp_duration.clamp(30, 600) as u16;
                for i in 0..self.units.len() {
                    if self.units.is_alive(i)
                        && self.is_hostile(house_id, self.units.house_id[i])
                        && target.distance_2d(self.units.coord_at(i)) <= r
                    {
                        let id = self.units.id_at(i);
                        let emp = self.extensions.emp_states.entry(id.to_u64()).or_default();
                        if emp.apply_emp(dur) {
                            self.units.set_flag(i, UNIT_FLAG_EMP_DISABLED, true);
                        }
                    }
                }
            }
            SuperWeaponType::HunterSeeker => {
                let hs = self.spawn_unit("SEEKER", house_id, target);
                if let Some(idx) = self.units.resolve_index(hs) {
                    self.locomotors[idx] = PiggybackStack::new(LocomotorState::Rocket {
                        cruise_z: 3 * LEVEL_HEIGHT,
                        target_x: target.x,
                        target_y: target.y,
                        phase: 0,
                        fuel_ticks: 180,
                    });
                    self.units.set_loco_id(idx, LocoId::Rocket as u8);
                    if let Some(enemy) = self.find_any_enemy_coord(house_id) {
                        self.cold.move_dest_x[idx] = enemy.x;
                        self.cold.move_dest_y[idx] = enemy.y;
                        self.cold.has_move_order[idx] = 1;
                    }
                }
            }
            SuperWeaponType::Battery => {
                let bonus_money = sw_rules.as_ref().map_or(1000, |s| {
                    if s.money_amount > 0 {
                        s.money_amount
                    } else {
                        1000
                    }
                });
                if let Some(h) = self.houses.get_mut(usize::from(house_id)) {
                    h.add_credits(bonus_money);
                    h.bonus_power_output = h.bonus_power_output.saturating_add(200);
                    h.bonus_power_ticks = 300;
                    h.refresh_power_state();
                }
            }
            SuperWeaponType::SonarPulse => {
                let r = (10 * LEPTONS_PER_CELL) as u32;
                for i in 0..self.units.len() {
                    if self.units.is_alive(i)
                        && self.is_hostile(house_id, self.units.house_id[i])
                        && target.distance_2d(self.units.coord_at(i)) <= r
                    {
                        self.units.set_flag(i, UNIT_FLAG_CLOAKED, false);
                        self.units.set_flag(i, UNIT_FLAG_SUBMERGED, false);
                        self.extensions
                            .attach_effects
                            .entry(self.units.id_at(i).to_u64())
                            .or_default()
                            .apply(AttachEffectInstance::from_preset("sonar_decloak", 180));
                    }
                }
            }
            SuperWeaponType::Firestorm => {
                for i in 0..self.units.len() {
                    if self.units.is_alive(i)
                        && self.units.house_id[i] == house_id
                        && self.units.has_flag(i, UNIT_FLAG_BUILDING)
                    {
                        self.units.set_flag(i, UNIT_FLAG_FORCE_SHIELD, true);
                        self.cold.invuln_ticks[i] = 180;
                    }
                }
            }
            SuperWeaponType::Custom(_) => {}
        }

        self.events.push(SimEvent::SuperWeaponFired {
            house: house_id,
            sw_id: sw_id.to_owned(),
            sw_type,
            target,
        });
        self.events.push(SimEvent::TriggerDirty {
            reason: String::from("superweapon_fired"),
        });
        true
    }

    /// Computes the bit-exact 256-bit BLAKE3 simulation state hash across every deterministic
    /// subsystem (`x86_64` / `aarch64` / `wasm32` identical!).
    ///
    /// Strictly **excludes** `interp` (`VisualInterpSoA`), `visual_rng`, and `caches`.
    pub fn world_blake3(&self) -> [u8; 32] {
        let mut hasher = Blake3Hasher::new();
        hasher.update(&self.tick.to_le_bytes());
        hasher.update(&[self.edition as u8]);
        hasher.update(&self.rng.0.index1.to_le_bytes());
        hasher.update(&self.rng.0.index2.to_le_bytes());
        hasher.update(bytemuck::cast_slice(&self.rng.0.table));

        self.units.hash_into(&mut hasher);
        self.cold.hash_into(&mut hasher);
        hasher.update(&(self.locomotors.len() as u32).to_le_bytes());
        for stack in &self.locomotors {
            stack.hash_into(&mut hasher);
        }
        self.reservations.hash_into(&mut hasher);
        self.projectiles.hash_into(&mut hasher);

        hasher.update(&(self.houses.len() as u32).to_le_bytes());
        for h in &self.houses {
            h.hash_into(&mut hasher);
        }
        self.ore.hash_into(&mut hasher);
        hasher.update(&(self.harvesters.len() as u32).to_le_bytes());
        for (&k, hs) in &self.harvesters {
            hasher.update(&k.to_le_bytes());
            hs.hash_into(&mut hasher);
        }
        hasher.update(&(self.crates.len() as u32).to_le_bytes());
        for cr in &self.crates {
            cr.hash_into(&mut hasher);
        }
        for ai in &self.ai_directors {
            ai.hash_into(&mut hasher);
        }
        self.extensions.hash_into(&mut hasher);
        self.team_vm.hash_into(&mut hasher);
        hasher.update(bytemuck::bytes_of(&self.mission_blackboard));
        hasher.finalize()
    }

    /// Folds [`Self::world_blake3`] into a compact 64-bit lockstep sync checksum (`ra-net`).
    pub fn folded_blake3_64(&self) -> u64 {
        let digest = self.world_blake3();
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
}

impl SimWorldBridge for SimWorld {
    fn current_tick(&self) -> u32 {
        self.tick
    }

    fn edition(&self) -> EditionId {
        self.edition
    }

    fn entity_exists(&self, id: GenerationalId) -> bool {
        self.units.resolve_index(id).is_some()
    }

    fn entity_position(&self, id: GenerationalId) -> Option<CoordStruct> {
        let idx = self.units.resolve_index(id)?;
        Some(self.units.coord_at(idx))
    }

    fn entity_house(&self, id: GenerationalId) -> Option<u8> {
        let idx = self.units.resolve_index(id)?;
        Some(self.units.house_id[idx])
    }

    fn entity_hp(&self, id: GenerationalId) -> Option<(i32, i32)> {
        let idx = self.units.resolve_index(id)?;
        Some((self.units.hp[idx], self.cold.max_hp[idx]))
    }

    fn entity_blackboard(&self, id: GenerationalId) -> Option<&EntityBlackboard> {
        let idx = self.units.resolve_index(id)?;
        self.cold.blackboard.get(idx)
    }

    fn entity_blackboard_mut(&mut self, id: GenerationalId) -> Option<&mut EntityBlackboard> {
        let idx = self.units.resolve_index(id)?;
        self.cold.blackboard.get_mut(idx)
    }

    fn mission_blackboard(&self) -> &MissionBlackboard {
        &self.mission_blackboard
    }

    fn mission_blackboard_mut(&mut self) -> &mut MissionBlackboard {
        &mut self.mission_blackboard
    }

    fn enqueue_action(&mut self, action: SimAction) {
        self.pending_actions.push(action);
    }

    fn register_mod_unit(&mut self, def: ModUnitDef) {
        Arc::make_mut(&mut self.rules).inject_mod_unit(&def);
    }

    fn register_mod_weapon(&mut self, def: ModWeaponDef) {
        Arc::make_mut(&mut self.rules).inject_mod_weapon(&def);
    }

    fn register_mod_warhead(&mut self, def: ModWarheadDef) {
        Arc::make_mut(&mut self.rules).inject_mod_warhead(&def);
    }

    fn register_mod_crate(&mut self, def: ModCrateDef) {
        Arc::make_mut(&mut self.rules).inject_mod_crate(&def);
    }

    fn register_mod_superweapon(&mut self, def: ModSuperWeaponDef) {
        Arc::make_mut(&mut self.rules).inject_mod_superweapon(&def);
    }
}

/// Builds a self-contained deterministic [`RulesRegistry`] for quick skirmish/QA scenarios
/// across any of the 4 supported editions (`ra2`, `roc`, `yr`, `mo`).
pub fn build_skirmish_preset_rules(edition: EditionId) -> RulesRegistry {
    let base_ini = "\
        [General]\nBuildSpeed=0.8\nBaseUnit=AMCV,SMCV,CMCV\n\
        [Sides]\nGDI=Americans\nNod=Russians,Confederation\nThirdSide=YuriCountry\nFourthSide=Foehn\n\
        [Countries]\n0=Americans\n1=Russians\n2=Confederation\n3=YuriCountry\n4=Foehn\n\
        [Americans]\nSide=GDI\nMultiplay=yes\n\
        [Russians]\nSide=Nod\nMultiplay=yes\n\
        [Confederation]\nSide=Nod\nMultiplay=yes\n\
        [YuriCountry]\nSide=ThirdSide\nMultiplay=yes\n\
        [Foehn]\nSide=FourthSide\nMultiplay=yes\n\
        [BuildingTypes]\n0=GACNST\n1=GAPOWR\n2=GAREFN\n3=GAPILE\n4=GAWEAP\n5=CACNST\n6=NAPOWR\n7=NAREFN\n8=NAHAND\n9=NAWEAP\n10=YACNST\n11=CIVBUNK\n12=TANKBUNK\n13=NACNST\n14=GARADA\n15=GAPILL\n16=GAAIRC\n17=GAYARD\n\
        [InfantryTypes]\n0=E1\n1=E2\n2=PLA\n3=SLAV\n4=BRUTE\n5=YURI\n\
        [VehicleTypes]\n0=AMCV\n1=CMCV\n2=MTNK\n3=HTNK\n4=APOC\n5=CMIN\n6=HARV\n7=BFRT\n8=SMIN\n9=MIND\n10=FOEHNTNK\n11=SMCV\n12=DEST\n13=SUB\n\
        [AircraftTypes]\n0=ORCA\n1=HORNET\n\
        [GACNST]\nName=Allied Construction Yard\nOwner=Americans\nCost=2500\nStrength=1500\nArmor=concrete\nTechLevel=1\nConstructionYard=yes\nPower=20\n\
        [GAPOWR]\nName=Power Plant\nOwner=Americans\nCost=600\nStrength=750\nArmor=wood\nTechLevel=1\nPower=200\nPrerequisite=GACNST\n\
        [GAREFN]\nName=Ore Refinery\nOwner=Americans\nCost=1500\nStrength=1000\nArmor=wood\nTechLevel=1\nPower=-50\nRefinery=yes\nPrerequisite=GAPOWR\n\
        [GAPILE]\nName=Barracks\nOwner=Americans\nCost=500\nStrength=600\nArmor=wood\nTechLevel=1\nPower=-10\nFactory=InfantryType\nPrerequisite=GAPOWR\n\
        [GAWEAP]\nName=War Factory\nOwner=Americans\nCost=1500\nStrength=1000\nArmor=steel\nTechLevel=1\nPower=-25\nFactory=UnitType\nPrerequisite=GAREFN\n\
        [GARADA]\nName=Airforce Command\nOwner=Americans\nCost=1000\nStrength=800\nArmor=steel\nTechLevel=1\nPower=-100\nFactory=AircraftType\nPrerequisite=GAPOWR\n\
        [GAAIRC]\nName=Airport\nOwner=Americans\nCost=1000\nStrength=800\nArmor=steel\nTechLevel=1\nPower=-50\nFactory=AircraftType\nPrerequisite=GAPOWR\n\
        [GAYARD]\nName=Naval Shipyard\nOwner=Americans\nCost=1000\nStrength=1000\nArmor=steel\nTechLevel=1\nPower=-20\nFactory=UnitType\nPrerequisite=GAPOWR\n\
        [GAPILL]\nName=Pillbox\nOwner=Americans\nCost=500\nStrength=400\nArmor=steel\nTechLevel=1\nPower=0\nPrimary=M60\nPrerequisite=GAPILE\n\
        [NACNST]\nName=Soviet Construction Yard\nOwner=Russians\nCost=2500\nStrength=1500\nArmor=concrete\nTechLevel=1\nConstructionYard=yes\nPower=20\n\
        [CACNST]\nName=China Construction Yard\nOwner=Confederation\nCost=2500\nStrength=1500\nArmor=concrete\nTechLevel=1\nConstructionYard=yes\nPower=20\n\
        [NAPOWR]\nName=Tesla Reactor\nOwner=Russians,Confederation\nCost=600\nStrength=750\nArmor=wood\nTechLevel=1\nPower=150\n\
        [NAREFN]\nName=Soviet Ore Refinery\nOwner=Russians,Confederation\nCost=1500\nStrength=1000\nArmor=wood\nTechLevel=1\nPower=-50\nRefinery=yes\nPrerequisite=NAPOWR\n\
        [NAHAND]\nName=Soviet Barracks\nOwner=Russians,Confederation\nCost=500\nStrength=600\nArmor=wood\nTechLevel=1\nPower=-10\nFactory=InfantryType\nPrerequisite=NAPOWR\n\
        [NAWEAP]\nName=Soviet War Factory\nOwner=Russians,Confederation\nCost=1500\nStrength=1000\nArmor=steel\nTechLevel=1\nPower=-25\nFactory=UnitType\nPrerequisite=NAREFN\n\
        [YACNST]\nName=Yuri Construction Yard\nOwner=YuriCountry\nCost=2500\nStrength=1500\nArmor=concrete\nTechLevel=1\nConstructionYard=yes\nPower=20\n\
        [CIVBUNK]\nName=Civilian Bunker\nOwner=Americans,Russians,Confederation\nCost=500\nStrength=1200\nArmor=concrete\nTechLevel=1\nPassengers=4\nCanOccupyFire=yes\n\
        [TANKBUNK]\nName=Tank Bunker\nOwner=YuriCountry\nCost=400\nStrength=800\nArmor=concrete\nTechLevel=1\nBunkerable=yes\nPassengers=1\n\
        [E1]\nName=GI\nOwner=Americans\nCost=200\nStrength=125\nArmor=none\nSpeed=5\nTechLevel=1\nPrimary=M60\nOccupyWeapon=M60\nLocomotor=Walk\nPrerequisite=GAPILE\n\
        [E2]\nName=Conscript\nOwner=Russians\nCost=100\nStrength=125\nArmor=none\nSpeed=5\nTechLevel=1\nPrimary=M60\nLocomotor=Walk\nPrerequisite=NAHAND\n\
        [PLA]\nName=PLA Infantry\nOwner=Confederation\nCost=150\nStrength=200\nArmor=flak\nSpeed=5\nTechLevel=1\nPrimary=M60\nLocomotor=Walk\nPrerequisite=NAHAND\n\
        [SLAV]\nName=Slave\nOwner=YuriCountry\nCost=50\nStrength=100\nArmor=none\nSpeed=5\nTechLevel=1\nLocomotor=Walk\n\
        [BRUTE]\nName=Brute\nOwner=YuriCountry\nCost=500\nStrength=300\nArmor=flak\nSpeed=5\nTechLevel=1\nPrimary=M60\nLocomotor=Walk\n\
        [YURI]\nName=Yuri Clone\nOwner=YuriCountry\nCost=800\nStrength=125\nArmor=none\nSpeed=5\nTechLevel=1\nPrimary=PsiWave\nMindControl=yes\nLocomotor=Walk\n\
        [AMCV]\nName=Allied MCV\nOwner=Americans\nCost=2500\nStrength=1000\nArmor=heavy\nSpeed=4\nTechLevel=1\nDeploysInto=GACNST\nLocomotor=Drive\n\
        [SMCV]\nName=Soviet MCV\nOwner=Russians\nCost=2500\nStrength=1000\nArmor=heavy\nSpeed=4\nTechLevel=1\nDeploysInto=NACNST\nLocomotor=Drive\n\
        [CMCV]\nName=China MCV\nOwner=Confederation\nCost=2500\nStrength=1000\nArmor=heavy\nSpeed=4\nTechLevel=1\nDeploysInto=CACNST\nLocomotor=Drive\n\
        [DEST]\nName=Destroyer\nOwner=Americans\nCost=1000\nStrength=600\nArmor=heavy\nSpeed=6\nTechLevel=1\nPrimary=105mm\nLocomotor=Ship\nPrerequisite=GAYARD\n\
        [SUB]\nName=Typhoon Sub\nOwner=Russians\nCost=1000\nStrength=600\nArmor=heavy\nSpeed=5\nTechLevel=1\nPrimary=105mm\nCloakable=yes\nLocomotor=Ship\n\
        [MTNK]\nName=Grizzly Tank\nOwner=Americans\nCost=700\nStrength=300\nArmor=heavy\nSpeed=7\nTechLevel=1\nPrimary=105mm\nLocomotor=Drive\nPrerequisite=GAWEAP\n\
        [HTNK]\nName=Rhino Tank\nOwner=Russians,Confederation\nCost=900\nStrength=400\nArmor=heavy\nSpeed=6\nTechLevel=1\nPrimary=120mm\nLocomotor=Drive\nPrerequisite=NAWEAP\n\
        [APOC]\nName=Apocalypse Tank\nOwner=Russians,Confederation\nCost=1750\nStrength=800\nArmor=heavy\nSpeed=4\nTechLevel=1\nPrimary=120mm\nCrusher=yes\nBounty=yes\nCanBeReversed=yes\nLocomotor=Drive\nPrerequisite=NAWEAP\n\
        [CMIN]\nName=Chrono Miner\nOwner=Americans\nCost=1400\nStrength=1000\nArmor=heavy\nSpeed=5\nTechLevel=1\nHarvester=yes\nTeleporter=yes\nLocomotor=Drive\n\
        [HARV]\nName=War Miner\nOwner=Russians,Confederation\nCost=1400\nStrength=1000\nArmor=heavy\nSpeed=5\nTechLevel=1\nHarvester=yes\nLocomotor=Drive\n\
        [BFRT]\nName=Battle Fortress\nOwner=Americans\nCost=2000\nStrength=900\nArmor=heavy\nSpeed=5\nTechLevel=1\nOpenTopped=yes\nCanOccupyFire=yes\nPassengers=5\nLocomotor=Drive\n\
        [SMIN]\nName=Slave Miner\nOwner=YuriCountry\nCost=1500\nStrength=1000\nArmor=heavy\nSpeed=4\nTechLevel=1\nResourceGatherer=yes\nResourceDestination=yes\nLocomotor=Drive\n\
        [MIND]\nName=Mastermind\nOwner=YuriCountry\nCost=1750\nStrength=500\nArmor=heavy\nSpeed=5\nTechLevel=1\nPrimary=PsiWave\nMindControl=yes\nLocomotor=Drive\n\
        [FOEHNTNK]\nName=Foehn Tank\nOwner=Foehn\nCost=1400\nStrength=450\nArmor=heavy\nSpeed=7\nTechLevel=1\nPrimary=120mm\nShield.Strength=300\nShield.Respawn=150\nShield.Respawn.Rate=20\nShield.SelfHealing=25\nShield.SelfHealing.Rate=10\nBounty=yes\nCanBeReversed=yes\nLocomotor=Drive\n\
        [ORCA]\nName=Harrier\nOwner=Americans\nCost=1200\nStrength=150\nArmor=light\nSpeed=12\nTechLevel=1\nPrimary=Maverick\nLocomotor=Fly\n\
        [HORNET]\nName=Hornet\nOwner=Americans\nCost=100\nStrength=80\nArmor=light\nSpeed=14\nTechLevel=1\nPrimary=Maverick\nLocomotor=Fly\n\
        [M60]\nDamage=25\nROF=12\nRange=5\nWarhead=SA\nProjectile=Invisible\n\
        [105mm]\nDamage=65\nROF=25\nRange=6\nWarhead=AP\nProjectile=Cannon\nSpeed=100\n\
        [120mm]\nDamage=90\nROF=28\nRange=6.5\nWarhead=AP\nProjectile=Cannon\nSpeed=100\n\
        [Maverick]\nDamage=75\nROF=20\nRange=7\nWarhead=AP\nProjectile=AAMissile\nSpeed=120\n\
        [PsiWave]\nDamage=1\nROF=15\nRange=6\nWarhead=MindControlWH\nProjectile=Invisible\n\
        [Warheads]\n0=SA\n1=AP\n2=MindControlWH\n\
        [SA]\nVerses=100%,80%,50%,25%,25%,25%,25%,25%,25%,100%,100%\n\
        [AP]\nVerses=25%,25%,35%,75%,100%,100%,50%,60%,35%,100%,100%\nCellSpread=1.5\nPercentAtMax=50%\n\
        [MindControlWH]\nMindControl=yes\nVerses=100%,100%,100%,100%,100%,100%,0%,0%,0%,100%,100%\n\
        [SuperWeaponTypes]\n0=NukeSpecial\n1=IronCurtainSpecial\n2=ForceShieldSpecial\n3=ChronoSphereSpecial\n4=LightningStormSpecial\n5=PsychicDominatorSpecial\n6=GeneticMutatorSpecial\n7=PsychicRevealSpecial\n8=SpyPlaneSpecial\n9=ParaDropSpecial\n10=AmerParaDropSpecial\n11=UnitDeliverySpecial\n12=GenericWarheadSpecial\n13=EMPulseSpecial\n14=HunterSeekerSpecial\n15=DropPodSpecial\n16=BatterySpecial\n17=SonarPulseSpecial\n18=FirestormSpecial\n\
        [NukeSpecial]\nType=Nuke\nRechargeTime=1\nSW.Damage=800\n\
        [IronCurtainSpecial]\nType=IronCurtain\nRechargeTime=1\n\
        [ForceShieldSpecial]\nType=ForceShield\nRechargeTime=1\n\
        [ChronoSphereSpecial]\nType=ChronoSphere\nRechargeTime=1\n\
        [LightningStormSpecial]\nType=LightningStorm\nRechargeTime=1\n\
        [PsychicDominatorSpecial]\nType=PsychicDominator\nRechargeTime=1\n\
        [GeneticMutatorSpecial]\nType=GeneticMutator\nRechargeTime=1\n\
        [PsychicRevealSpecial]\nType=PsychicReveal\nRechargeTime=1\n\
        [SpyPlaneSpecial]\nType=SpyPlane\nRechargeTime=1\n\
        [ParaDropSpecial]\nType=ParaDrop\nRechargeTime=1\nDeliver.Types=E1,E1\n\
        [AmerParaDropSpecial]\nType=AmerParaDrop\nRechargeTime=1\nDeliver.Types=E1,E1,E1\n\
        [UnitDeliverySpecial]\nType=UnitDelivery\nRechargeTime=1\nDeliver.Types=MTNK\n\
        [GenericWarheadSpecial]\nType=GenericWarhead\nRechargeTime=1\nSW.Damage=180\nSW.Warhead=AP\n\
        [EMPulseSpecial]\nType=EMPulse\nRechargeTime=1\n\
        [HunterSeekerSpecial]\nType=HunterSeeker\nRechargeTime=1\n\
        [DropPodSpecial]\nType=DropPod\nRechargeTime=1\nDeliver.Types=E1,E1\n\
        [BatterySpecial]\nType=Battery\nRechargeTime=1\nMoney.Amount=1250\n\
        [SonarPulseSpecial]\nType=SonarPulse\nRechargeTime=1\n\
        [FirestormSpecial]\nType=Firestorm\nRechargeTime=1\n";
    let doc = IniDocument::parse_str(base_ini);
    RulesRegistry::compile(edition, &doc)
}
