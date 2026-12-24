//! All 11 inline Westwood/RA2/YR/MO locomotor state machines + `PiggybackStack`
//! (`Drive`, `Walk`, `Hover`, `Fly`, `Jumpjet`, `Ship`, `Rocket`, `Mech`, `Tunnel`,
//! `Teleport`, `DropPod`) with compact rollback-fast cell/sub-cell reservations.
//!
//! Zero heap allocation per unit, zero floating-point arithmetic, 100% deterministic.

use std::collections::BTreeMap;

use ra_core::{
    atan2_dir256, isqrt_u64, turn_towards_dir256, Blake3Hasher, CellCoord, CoordStruct, Dir256,
    GenerationalId, BRIDGE_HEIGHT, I32F32, LEPTONS_PER_CELL, LEVEL_HEIGHT,
};
use ra_ini::LocomotorKind as IniLocomotorKind;
use ra_path::{
    chebyshev_distance, MovementZone, PassabilityGrid, PathNode, PathfindingEngine, SubCell,
    SUBCELL_ALL_MASK,
};

use crate::ecs::{
    UnitColdSoA, UnitHotSoA, UNIT_FLAG_AIRBORNE, UNIT_FLAG_CHRONO_FROZEN, UNIT_FLAG_CLOAKED,
    UNIT_FLAG_CRUSHER, UNIT_FLAG_EMP_DISABLED, UNIT_FLAG_ON_BRIDGE, UNIT_FLAG_PRONE,
    UNIT_FLAG_SUBMERGED,
};

/// Compact 4-bit locomotor tag packed into `UnitHotSoA::flags_loco`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LocoId {
    #[default]
    None = 0,
    Drive = 1,
    Walk = 2,
    Hover = 3,
    Fly = 4,
    Jumpjet = 5,
    Ship = 6,
    Rocket = 7,
    Mech = 8,
    Tunnel = 9,
    Teleport = 10,
    DropPod = 11,
}

impl LocoId {
    pub const fn from_ini(kind: &IniLocomotorKind) -> Self {
        match kind {
            IniLocomotorKind::None => Self::None,
            IniLocomotorKind::Drive => Self::Drive,
            IniLocomotorKind::Walk => Self::Walk,
            IniLocomotorKind::Hover => Self::Hover,
            IniLocomotorKind::Fly => Self::Fly,
            IniLocomotorKind::Jumpjet => Self::Jumpjet,
            IniLocomotorKind::Ship => Self::Ship,
            IniLocomotorKind::Rocket => Self::Rocket,
            IniLocomotorKind::Mech => Self::Mech,
            IniLocomotorKind::Tunnel => Self::Tunnel,
            IniLocomotorKind::Teleport => Self::Teleport,
            IniLocomotorKind::DropPod => Self::DropPod,
            IniLocomotorKind::Custom(_) => Self::Drive,
        }
    }

    pub const fn movement_zone(self, crusher: bool, amphibious: bool) -> MovementZone {
        match self {
            Self::None => MovementZone::Ground,
            Self::Drive | Self::Mech => {
                if amphibious {
                    MovementZone::Amphibious
                } else if crusher {
                    MovementZone::Crusher
                } else {
                    MovementZone::Ground
                }
            }
            Self::Walk => {
                if amphibious {
                    MovementZone::Amphibious
                } else {
                    MovementZone::Infantry
                }
            }
            Self::Hover => MovementZone::Hover,
            Self::Fly | Self::Jumpjet | Self::Rocket | Self::DropPod | Self::Teleport => {
                MovementZone::Air
            }
            Self::Ship => MovementZone::Water,
            Self::Tunnel => MovementZone::Subterranean,
        }
    }
}

/// Inline `Copy` state machine for all 11 Westwood locomotors + immobile buildings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocomotorState {
    #[default]
    None,
    Drive {
        turn_rate: u8,
        stuck_ticks: u16,
        next_cell: CellCoord,
        next_on_bridge: bool,
        has_step: bool,
    },
    Walk {
        sub_cell: u8,
        prone: bool,
        prone_timer: u16,
    },
    Hover {
        bob_phase: u8,
        hover_height: i32,
        turn_rate: u8,
    },
    Fly {
        cruise_z: i32,
        banking: i8,
        airport_id: u64,
        ammo: u8,
        max_ammo: u8,
        returning_to_dock: bool,
    },
    Jumpjet {
        cruise_z: i32,
        climb_rate: i32,
        wobble_phase: u8,
        airborne: bool,
    },
    Ship {
        turn_rate: u8,
        can_submerge: bool,
        submerged: bool,
        surface_timer: u16,
    },
    Rocket {
        cruise_z: i32,
        target_x: i32,
        target_y: i32,
        /// `0` = ascending, `1` = cruising, `2` = diving, `3` = impacted.
        phase: u8,
        fuel_ticks: u16,
    },
    Mech {
        turn_rate: u8,
        stride_phase: u8,
        stuck_ticks: u16,
        next_cell: CellCoord,
        next_on_bridge: bool,
        has_step: bool,
    },
    Tunnel {
        /// `0` = surface, `1` = burrowing down, `2` = underground transit, `3` = emerging.
        phase: u8,
        depth_z: i32,
        dest_x: i32,
        dest_y: i32,
    },
    Teleport {
        freeze_ticks: u16,
        cooldown_ticks: u16,
        warp_dest_x: i32,
        warp_dest_y: i32,
        pending_warp: bool,
    },
    DropPod {
        descent_speed: i32,
        landing_x: i32,
        landing_y: i32,
    },
}

impl LocomotorState {
    /// Constructs a default locomotor state for `id` with configurable turn rate (`rot`).
    pub const fn for_kind(id: LocoId, rot: u8) -> Self {
        let turn = if rot == 0 { 12 } else { rot };
        match id {
            LocoId::None => Self::None,
            LocoId::Drive => Self::Drive {
                turn_rate: turn,
                stuck_ticks: 0,
                next_cell: CellCoord::ZERO,
                next_on_bridge: false,
                has_step: false,
            },
            LocoId::Walk => Self::Walk {
                sub_cell: 0,
                prone: false,
                prone_timer: 0,
            },
            LocoId::Hover => Self::Hover {
                bob_phase: 0,
                hover_height: 64,
                turn_rate: turn,
            },
            LocoId::Fly => Self::Fly {
                cruise_z: 4 * LEVEL_HEIGHT,
                banking: 0,
                airport_id: GenerationalId::INVALID.to_u64(),
                ammo: 4,
                max_ammo: 4,
                returning_to_dock: false,
            },
            LocoId::Jumpjet => Self::Jumpjet {
                cruise_z: 3 * LEVEL_HEIGHT,
                climb_rate: 16,
                wobble_phase: 0,
                airborne: false,
            },
            LocoId::Ship => Self::Ship {
                turn_rate: turn,
                can_submerge: false,
                submerged: false,
                surface_timer: 0,
            },
            LocoId::Rocket => Self::Rocket {
                cruise_z: 5 * LEVEL_HEIGHT,
                target_x: 0,
                target_y: 0,
                phase: 0,
                fuel_ticks: 240,
            },
            LocoId::Mech => Self::Mech {
                turn_rate: turn,
                stride_phase: 0,
                stuck_ticks: 0,
                next_cell: CellCoord::ZERO,
                next_on_bridge: false,
                has_step: false,
            },
            LocoId::Tunnel => Self::Tunnel {
                phase: 0,
                depth_z: 0,
                dest_x: 0,
                dest_y: 0,
            },
            LocoId::Teleport => Self::Teleport {
                freeze_ticks: 0,
                cooldown_ticks: 0,
                warp_dest_x: 0,
                warp_dest_y: 0,
                pending_warp: false,
            },
            LocoId::DropPod => Self::DropPod {
                descent_speed: 32,
                landing_x: 0,
                landing_y: 0,
            },
        }
    }

    #[inline]
    pub const fn id(&self) -> LocoId {
        match self {
            Self::None => LocoId::None,
            Self::Drive { .. } => LocoId::Drive,
            Self::Walk { .. } => LocoId::Walk,
            Self::Hover { .. } => LocoId::Hover,
            Self::Fly { .. } => LocoId::Fly,
            Self::Jumpjet { .. } => LocoId::Jumpjet,
            Self::Ship { .. } => LocoId::Ship,
            Self::Rocket { .. } => LocoId::Rocket,
            Self::Mech { .. } => LocoId::Mech,
            Self::Tunnel { .. } => LocoId::Tunnel,
            Self::Teleport { .. } => LocoId::Teleport,
            Self::DropPod { .. } => LocoId::DropPod,
        }
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&[self.id() as u8]);
        match *self {
            Self::None => {}
            Self::Drive {
                turn_rate,
                stuck_ticks,
                next_cell,
                next_on_bridge,
                has_step,
            } => {
                hasher.update(&[turn_rate, u8::from(next_on_bridge), u8::from(has_step)]);
                hasher.update(&stuck_ticks.to_le_bytes());
                hasher.update(&next_cell.x.to_le_bytes());
                hasher.update(&next_cell.y.to_le_bytes());
            }
            Self::Walk {
                sub_cell,
                prone,
                prone_timer,
            } => {
                hasher.update(&[sub_cell, u8::from(prone)]);
                hasher.update(&prone_timer.to_le_bytes());
            }
            Self::Hover {
                bob_phase,
                hover_height,
                turn_rate,
            } => {
                hasher.update(&[bob_phase, turn_rate]);
                hasher.update(&hover_height.to_le_bytes());
            }
            Self::Fly {
                cruise_z,
                banking,
                airport_id,
                ammo,
                max_ammo,
                returning_to_dock,
            } => {
                hasher.update(&cruise_z.to_le_bytes());
                hasher.update(&[banking as u8, ammo, max_ammo, u8::from(returning_to_dock)]);
                hasher.update(&airport_id.to_le_bytes());
            }
            Self::Jumpjet {
                cruise_z,
                climb_rate,
                wobble_phase,
                airborne,
            } => {
                hasher.update(&cruise_z.to_le_bytes());
                hasher.update(&climb_rate.to_le_bytes());
                hasher.update(&[wobble_phase, u8::from(airborne)]);
            }
            Self::Ship {
                turn_rate,
                can_submerge,
                submerged,
                surface_timer,
            } => {
                hasher.update(&[turn_rate, u8::from(can_submerge), u8::from(submerged)]);
                hasher.update(&surface_timer.to_le_bytes());
            }
            Self::Rocket {
                cruise_z,
                target_x,
                target_y,
                phase,
                fuel_ticks,
            } => {
                hasher.update(&cruise_z.to_le_bytes());
                hasher.update(&target_x.to_le_bytes());
                hasher.update(&target_y.to_le_bytes());
                hasher.update(&[phase]);
                hasher.update(&fuel_ticks.to_le_bytes());
            }
            Self::Mech {
                turn_rate,
                stride_phase,
                stuck_ticks,
                next_cell,
                next_on_bridge,
                has_step,
            } => {
                hasher.update(&[
                    turn_rate,
                    stride_phase,
                    u8::from(next_on_bridge),
                    u8::from(has_step),
                ]);
                hasher.update(&stuck_ticks.to_le_bytes());
                hasher.update(&next_cell.x.to_le_bytes());
                hasher.update(&next_cell.y.to_le_bytes());
            }
            Self::Tunnel {
                phase,
                depth_z,
                dest_x,
                dest_y,
            } => {
                hasher.update(&[phase]);
                hasher.update(&depth_z.to_le_bytes());
                hasher.update(&dest_x.to_le_bytes());
                hasher.update(&dest_y.to_le_bytes());
            }
            Self::Teleport {
                freeze_ticks,
                cooldown_ticks,
                warp_dest_x,
                warp_dest_y,
                pending_warp,
            } => {
                hasher.update(&freeze_ticks.to_le_bytes());
                hasher.update(&cooldown_ticks.to_le_bytes());
                hasher.update(&warp_dest_x.to_le_bytes());
                hasher.update(&warp_dest_y.to_le_bytes());
                hasher.update(&[u8::from(pending_warp)]);
            }
            Self::DropPod {
                descent_speed,
                landing_x,
                landing_y,
            } => {
                hasher.update(&descent_speed.to_le_bytes());
                hasher.update(&landing_x.to_le_bytes());
                hasher.update(&landing_y.to_le_bytes());
            }
        }
    }
}

/// Fixed-capacity inline Westwood `IPiggyback` locomotor override stack (zero heap alloc!).
///
/// Allows temporary overrides such as `DropPod` orbital descent or `Teleport` chronoshift
/// to wrap a unit's underlying `Drive`/`Walk`/`Mech` locomotor and restore it cleanly on exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PiggybackStack {
    pub active: LocomotorState,
    saved: [LocomotorState; 2],
    depth: u8,
}

impl Default for PiggybackStack {
    fn default() -> Self {
        Self::new(LocomotorState::None)
    }
}

impl PiggybackStack {
    #[inline]
    pub const fn new(base: LocomotorState) -> Self {
        Self {
            active: base,
            saved: [LocomotorState::None; 2],
            depth: 0,
        }
    }

    #[inline]
    pub const fn is_piggybacking(&self) -> bool {
        self.depth > 0
    }

    #[inline]
    pub const fn depth(&self) -> u8 {
        self.depth
    }

    /// Pushes `override_loco` on top of the current locomotor (`false` if stack full).
    pub fn push_piggyback(&mut self, override_loco: LocomotorState) -> bool {
        if (self.depth as usize) >= self.saved.len() {
            return false;
        }
        self.saved[self.depth as usize] = self.active;
        self.depth += 1;
        self.active = override_loco;
        true
    }

    /// Ends the current piggyback override and restores the underlying locomotor.
    pub fn end_piggyback(&mut self) -> bool {
        if self.depth == 0 {
            return false;
        }
        self.depth -= 1;
        self.active = self.saved[self.depth as usize];
        self.saved[self.depth as usize] = LocomotorState::None;
        true
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        self.active.hash_into(hasher);
        hasher.update(&[self.depth]);
        for i in 0..(self.depth as usize) {
            self.saved[i].hash_into(hasher);
        }
    }
}

/// Compact rollback-fast dynamic cell & 5-subcell occupancy table (`O(N_units)` memory).
///
/// Tracks per-entity ownership in flat `Copy` `Vec`s indexed by `entity.index` so `SimWorld::clone()`
/// stays a single contiguous `memcpy` while preventing ghost reservation leaks on movement or death.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellReservations {
    /// `(packed_cell_u16, on_bridge)` -> reserving vehicle `GenerationalId`.
    vehicles: BTreeMap<(u16, bool), GenerationalId>,
    /// Flat `O(1)` reverse index by `entity.index`: `(generation, packed_cell, on_bridge)` (`generation == 0` = empty).
    vehicle_owner_cell: Vec<(u32, u16, bool)>,
    /// `(packed_cell_u16, on_bridge)` -> `(mask_5bit, [owner; 5])`.
    infantry: BTreeMap<(u16, bool), (u8, [GenerationalId; 5])>,
    /// Flat `O(1)` reverse index by `entity.index`: `(generation, packed_cell, on_bridge, subcell)` (`generation == 0` = empty).
    infantry_owner_slot: Vec<(u32, u16, bool, u8)>,
}

impl CellReservations {
    #[inline]
    fn pack(cell: CellCoord) -> u16 {
        (((cell.y as u16) & 0xFF) << 8) | ((cell.x as u16) & 0xFF)
    }

    #[inline]
    fn set_vehicle_slot(
        &mut self,
        entity: GenerationalId,
        key: (u16, bool),
    ) -> Option<(u16, bool)> {
        let slot = entity.index as usize;
        if slot >= self.vehicle_owner_cell.len() {
            self.vehicle_owner_cell.resize(slot + 1, (0, 0, false));
        }
        let prev = self.vehicle_owner_cell[slot];
        self.vehicle_owner_cell[slot] = (entity.generation, key.0, key.1);
        if prev.0 == entity.generation {
            Some((prev.1, prev.2))
        } else {
            None
        }
    }

    #[inline]
    fn take_vehicle_slot(&mut self, entity: GenerationalId) -> Option<(u16, bool)> {
        let slot = entity.index as usize;
        let entry = self.vehicle_owner_cell.get_mut(slot)?;
        if entry.0 == entity.generation {
            let prev = (entry.1, entry.2);
            *entry = (0, 0, false);
            Some(prev)
        } else {
            None
        }
    }

    #[inline]
    fn set_infantry_slot(
        &mut self,
        entity: GenerationalId,
        slot_val: (u16, bool, u8),
    ) -> Option<(u16, bool, u8)> {
        let slot = entity.index as usize;
        if slot >= self.infantry_owner_slot.len() {
            self.infantry_owner_slot.resize(slot + 1, (0, 0, false, 0));
        }
        let prev = self.infantry_owner_slot[slot];
        self.infantry_owner_slot[slot] = (entity.generation, slot_val.0, slot_val.1, slot_val.2);
        if prev.0 == entity.generation {
            Some((prev.1, prev.2, prev.3))
        } else {
            None
        }
    }

    #[inline]
    fn take_infantry_slot(&mut self, entity: GenerationalId) -> Option<(u16, bool, u8)> {
        let slot = entity.index as usize;
        let entry = self.infantry_owner_slot.get_mut(slot)?;
        if entry.0 == entity.generation {
            let prev = (entry.1, entry.2, entry.3);
            *entry = (0, 0, false, 0);
            Some(prev)
        } else {
            None
        }
    }

    pub fn try_reserve_vehicle(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        entity: GenerationalId,
    ) -> bool {
        let key = (Self::pack(cell), on_bridge);
        if let Some(&owner) = self.vehicles.get(&key) {
            if owner == entity {
                let _ = self.set_vehicle_slot(entity, key);
                return true;
            }
            return false;
        }
        // Atomically transfer reservation from any previously held cell to avoid ghost locks.
        if let Some(prev_key) = self.set_vehicle_slot(entity, key) {
            if prev_key != key && self.vehicles.get(&prev_key) == Some(&entity) {
                self.vehicles.remove(&prev_key);
            }
        }
        self.vehicles.insert(key, entity);
        true
    }

    pub fn release_vehicle(&mut self, cell: CellCoord, on_bridge: bool, entity: GenerationalId) {
        let key = (Self::pack(cell), on_bridge);
        if self.vehicles.get(&key) == Some(&entity) {
            self.vehicles.remove(&key);
        }
        let slot = entity.index as usize;
        if let Some(entry) = self.vehicle_owner_cell.get_mut(slot) {
            if entry.0 == entity.generation && (entry.1, entry.2) == key {
                *entry = (0, 0, false);
            }
        }
    }

    pub fn vehicle_owner(&self, cell: CellCoord, on_bridge: bool) -> Option<GenerationalId> {
        self.vehicles.get(&(Self::pack(cell), on_bridge)).copied()
    }

    pub fn is_infantry_cell_full(
        &self,
        cell: CellCoord,
        on_bridge: bool,
        entity: GenerationalId,
    ) -> bool {
        let key = (Self::pack(cell), on_bridge);
        let Some(&(mask, owners)) = self.infantry.get(&key) else {
            return false;
        };
        if (mask & SUBCELL_ALL_MASK) != SUBCELL_ALL_MASK {
            return false;
        }
        !owners.contains(&entity)
    }

    fn release_subcell_by_key(
        &mut self,
        key: (u16, bool),
        subcell: SubCell,
        entity: GenerationalId,
    ) {
        let remove = if let Some(entry) = self.infantry.get_mut(&key) {
            if (entry.0 & subcell.bit()) != 0 && entry.1[subcell as usize] == entity {
                entry.0 &= !subcell.bit();
                entry.1[subcell as usize] = GenerationalId::INVALID;
            }
            entry.0 == 0
        } else {
            false
        };
        if remove {
            self.infantry.remove(&key);
        }
    }

    pub fn try_reserve_subcell(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        preferred: Option<SubCell>,
        entity: GenerationalId,
    ) -> Option<SubCell> {
        let key = (Self::pack(cell), on_bridge);
        let chosen = {
            let entry = self
                .infantry
                .entry(key)
                .or_insert((0u8, [GenerationalId::INVALID; 5]));

            let mut existing = None;
            for sc in SubCell::ALL {
                if (entry.0 & sc.bit()) != 0 && entry.1[sc as usize] == entity {
                    existing = Some(sc);
                    break;
                }
            }
            if let Some(sc) = existing {
                sc
            } else if let Some(pref) = preferred.filter(|p| (entry.0 & p.bit()) == 0) {
                entry.0 |= pref.bit();
                entry.1[pref as usize] = entity;
                pref
            } else {
                let free = (!entry.0) & SUBCELL_ALL_MASK;
                if free == 0 {
                    return None;
                }
                let sc = SubCell::from_index(free.trailing_zeros() as u8)?;
                entry.0 |= sc.bit();
                entry.1[sc as usize] = entity;
                sc
            }
        };

        let new_slot = (key.0, key.1, chosen as u8);
        if let Some((old_pack, old_br, old_sc_raw)) = self.set_infantry_slot(entity, new_slot) {
            if (old_pack, old_br) != key {
                if let Some(old_sc) = SubCell::from_index(old_sc_raw) {
                    self.release_subcell_by_key((old_pack, old_br), old_sc, entity);
                }
            }
        }
        Some(chosen)
    }

    pub fn release_subcell(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        subcell: SubCell,
        entity: GenerationalId,
    ) {
        let key = (Self::pack(cell), on_bridge);
        self.release_subcell_by_key(key, subcell, entity);
        let slot = entity.index as usize;
        if let Some(entry) = self.infantry_owner_slot.get_mut(slot) {
            if entry.0 == entity.generation
                && entry.1 == key.0
                && entry.2 == key.1
                && entry.3 == subcell as u8
            {
                *entry = (0, 0, false, 0);
            }
        }
    }

    /// Removes all vehicle or infantry reservations held by `entity` anywhere on the map.
    pub fn release_all_for_entity(&mut self, cell: CellCoord, entity: GenerationalId) {
        if let Some(prev_key) = self.take_vehicle_slot(entity) {
            if self.vehicles.get(&prev_key) == Some(&entity) {
                self.vehicles.remove(&prev_key);
            }
        }
        if let Some((old_pack, old_br, old_sc_raw)) = self.take_infantry_slot(entity) {
            if let Some(old_sc) = SubCell::from_index(old_sc_raw) {
                self.release_subcell_by_key((old_pack, old_br), old_sc, entity);
            }
        }
        for on_bridge in [false, true] {
            self.release_vehicle(cell, on_bridge, entity);
            for sc in SubCell::ALL {
                self.release_subcell(cell, on_bridge, sc, entity);
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.vehicles.len() as u32).to_le_bytes());
        for (&(cell, br), &id) in &self.vehicles {
            hasher.update(&cell.to_le_bytes());
            hasher.update(&[u8::from(br)]);
            hasher.update(&id.to_u64().to_le_bytes());
        }
        hasher.update(&(self.infantry.len() as u32).to_le_bytes());
        for (&(cell, br), &(mask, owners)) in &self.infantry {
            hasher.update(&cell.to_le_bytes());
            hasher.update(&[u8::from(br), mask]);
            for id in owners {
                hasher.update(&id.to_u64().to_le_bytes());
            }
        }
    }
}

/// Event outcome returned by stepping one entity's locomotor for one deterministic tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocomotorTickOutcome {
    pub reached_destination: bool,
    pub rocket_impacted: bool,
    pub ended_piggyback: bool,
    pub docked_at_airport: bool,
}

/// Deterministic integer step along `(dx, dy)` capped by `max_step` leptons.
#[inline]
pub fn step_vector_leptons(dx: i32, dy: i32, max_step: i32) -> (i32, i32, bool) {
    if max_step <= 0 {
        return (0, 0, dx == 0 && dy == 0);
    }
    let d2 = (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64);
    let max2 = (max_step as i64) * (max_step as i64);
    if d2 <= max2 {
        return (dx, dy, true);
    }
    let dist = isqrt_u64(d2 as u64).max(1) as i64;
    let sx = ((dx as i64) * (max_step as i64) / dist) as i32;
    let sy = ((dy as i64) * (max_step as i64) / dist) as i32;
    (sx, sy, false)
}

/// Attempts a short-range `avoid_occupied = true` A* lane-switch/detour step for congested
/// vehicles or mechs at narrow bridge approaches and occupied goal perimeters.
#[allow(clippy::too_many_arguments)]
fn find_vehicle_detour_step(
    grid: &PassabilityGrid,
    pathfinder: &mut PathfindingEngine,
    reservations: &CellReservations,
    entity_id: GenerationalId,
    cur_cell: CellCoord,
    cur_on_bridge: bool,
    dest_cell: CellCoord,
    dest_bridge: bool,
    zone: MovementZone,
) -> (Option<PathNode>, bool) {
    let (detour_goal, detour_bridge) = if chebyshev_distance(cur_cell, dest_cell) <= 8 {
        (dest_cell, dest_bridge)
    } else if let Some(wp) = pathfinder.trace_flow_waypoint(
        grid,
        cur_cell,
        cur_on_bridge,
        dest_cell,
        dest_bridge,
        zone,
        6,
    ) {
        (wp.cell, wp.on_bridge)
    } else {
        (dest_cell, dest_bridge)
    };

    let detour = pathfinder.astar.find_path_with_occupancy(
        grid,
        cur_cell,
        cur_on_bridge,
        detour_goal,
        detour_bridge,
        zone,
        true,
        256,
        |c, b| {
            grid.is_vehicle_or_building_occupied(c, b)
                || reservations
                    .vehicle_owner(c, b)
                    .is_some_and(|owner| owner != entity_id)
        },
    );
    (detour.steps.first().copied(), detour.reached_goal)
}

/// Attempts a short-range `avoid_occupied = true` A* lane-switch step when all 5 infantry
/// sub-cells of the next cell are temporarily full.
#[allow(clippy::too_many_arguments)]
fn find_infantry_detour_step(
    grid: &PassabilityGrid,
    pathfinder: &mut PathfindingEngine,
    reservations: &CellReservations,
    entity_id: GenerationalId,
    cur_cell: CellCoord,
    cur_on_bridge: bool,
    dest_cell: CellCoord,
    dest_bridge: bool,
) -> Option<PathNode> {
    let (detour_goal, detour_bridge) = if chebyshev_distance(cur_cell, dest_cell) <= 8 {
        (dest_cell, dest_bridge)
    } else if let Some(wp) = pathfinder.trace_flow_waypoint(
        grid,
        cur_cell,
        cur_on_bridge,
        dest_cell,
        dest_bridge,
        MovementZone::Infantry,
        6,
    ) {
        (wp.cell, wp.on_bridge)
    } else {
        (dest_cell, dest_bridge)
    };

    let detour = pathfinder.astar.find_path_with_occupancy(
        grid,
        cur_cell,
        cur_on_bridge,
        detour_goal,
        detour_bridge,
        MovementZone::Infantry,
        true,
        256,
        |c, b| reservations.is_infantry_cell_full(c, b, entity_id),
    );
    detour.steps.first().copied()
}

/// Advances entity `idx`'s active [`LocomotorState`] (inside its [`PiggybackStack`]) by 1 tick
/// using purely integer/fixed-point arithmetic and `ra-path` dual-layer steering.
#[allow(clippy::too_many_arguments)]
pub fn step_unit_locomotor(
    idx: usize,
    speed_mult_permille: i32,
    hot: &mut UnitHotSoA,
    cold: &mut UnitColdSoA,
    stack: &mut PiggybackStack,
    grid: &PassabilityGrid,
    pathfinder: &mut PathfindingEngine,
    reservations: &mut CellReservations,
) -> LocomotorTickOutcome {
    let mut outcome = LocomotorTickOutcome::default();
    if !hot.is_alive(idx) {
        return outcome;
    }

    // EMP disables all non-DropPod locomotion; Chrono Freeze pauses movement until timer expires.
    if hot.has_flag(idx, UNIT_FLAG_EMP_DISABLED)
        && !matches!(stack.active, LocomotorState::DropPod { .. })
    {
        return outcome;
    }

    let entity_id = hot.id_at(idx);
    let base_speed = i32::from(hot.speed_leptons[idx]);
    let eff_speed =
        ((base_speed * speed_mult_permille.max(0)) / 1000).max(if base_speed > 0 { 1 } else { 0 });
    let has_order = cold.has_move_order[idx] != 0;
    let dest_x = cold.move_dest_x[idx];
    let dest_y = cold.move_dest_y[idx];
    let dest_bridge = cold.move_dest_on_bridge[idx] != 0;
    let group_size = if cold.group_id[idx] > 0 { 8 } else { 1 };
    let crusher = hot.has_flag(idx, UNIT_FLAG_CRUSHER);
    let cur_x = hot.pos_x[idx];
    let cur_y = hot.pos_y[idx];
    let cur_z = hot.pos_z[idx];
    let cur_cell = CoordStruct::new(cur_x, cur_y, cur_z).to_cell();
    let cur_on_bridge = hot.has_flag(idx, UNIT_FLAG_ON_BRIDGE);

    match &mut stack.active {
        LocomotorState::None => {}

        LocomotorState::Drive {
            turn_rate,
            stuck_ticks,
            next_cell,
            next_on_bridge,
            has_step,
        } => {
            if !has_order || eff_speed <= 0 {
                *has_step = false;
                *stuck_ticks = 0;
                return outcome;
            }
            let dest_cell = CoordStruct::new(dest_x, dest_y, 0).to_cell();
            if cur_cell == dest_cell && cur_on_bridge == dest_bridge {
                let (sx, sy, arrived) =
                    step_vector_leptons(dest_x - cur_x, dest_y - cur_y, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                if arrived {
                    cold.has_move_order[idx] = 0;
                    *has_step = false;
                    *stuck_ticks = 0;
                    outcome.reached_destination = true;
                }
                return outcome;
            }

            let zone = LocoId::Drive.movement_zone(crusher, false);
            if !*has_step {
                if let Some(step) = pathfinder.steer_unit(
                    grid,
                    cur_cell,
                    cur_on_bridge,
                    dest_cell,
                    dest_bridge,
                    zone,
                    group_size,
                    false,
                ) {
                    if reservations.try_reserve_vehicle(
                        step.next_cell,
                        step.next_on_bridge,
                        entity_id,
                    ) {
                        *next_cell = step.next_cell;
                        *next_on_bridge = step.next_on_bridge;
                        *has_step = true;
                        *stuck_ticks = 0;
                    } else {
                        *stuck_ticks = stuck_ticks.saturating_add(1);
                        if *stuck_ticks >= 6 && (*stuck_ticks).is_multiple_of(6) {
                            let (detour_first, detour_reached) = find_vehicle_detour_step(
                                grid,
                                pathfinder,
                                reservations,
                                entity_id,
                                cur_cell,
                                cur_on_bridge,
                                dest_cell,
                                dest_bridge,
                                zone,
                            );
                            if let Some(alt) = detour_first {
                                if reservations.try_reserve_vehicle(
                                    alt.cell,
                                    alt.on_bridge,
                                    entity_id,
                                ) {
                                    *next_cell = alt.cell;
                                    *next_on_bridge = alt.on_bridge;
                                    *has_step = true;
                                    *stuck_ticks = 0;
                                }
                            }
                            if !*has_step {
                                let near_goal = (detour_reached && detour_first.is_none())
                                    || chebyshev_distance(cur_cell, dest_cell) <= 2
                                    || pathfinder.is_at_flow_goal(
                                        grid,
                                        step.next_cell,
                                        step.next_on_bridge,
                                        dest_cell,
                                        dest_bridge,
                                        zone,
                                    );
                                if near_goal && *stuck_ticks >= 18 {
                                    cold.has_move_order[idx] = 0;
                                    *stuck_ticks = 0;
                                    outcome.reached_destination = true;
                                }
                            }
                        }
                        if !*has_step {
                            return outcome;
                        }
                    }
                } else {
                    let at_perimeter = pathfinder.is_at_flow_goal(
                        grid,
                        cur_cell,
                        cur_on_bridge,
                        dest_cell,
                        dest_bridge,
                        zone,
                    );
                    cold.has_move_order[idx] = 0;
                    *has_step = false;
                    *stuck_ticks = 0;
                    outcome.reached_destination = at_perimeter;
                    return outcome;
                }
            }

            let target_center = next_cell.to_lepton_center(if *next_on_bridge {
                BRIDGE_HEIGHT
            } else {
                i32::from(grid.elevation_at(*next_cell)) * LEVEL_HEIGHT
            });
            let dx = target_center.x - cur_x;
            let dy = target_center.y - cur_y;
            let desired = atan2_dir256(dx, dy);
            let cur_dir = Dir256::new(hot.body_facing[idx]);
            let next_dir = turn_towards_dir256(cur_dir, desired, (*turn_rate).max(4));
            hot.body_facing[idx] = next_dir.raw();

            // Westwood 32-facing turn-before-full-throttle: move once aligned within ~45 degrees (32/256).
            if next_dir.shortest_delta(desired).unsigned_abs() <= 32 {
                let (sx, sy, arrived_cell) = step_vector_leptons(dx, dy, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                hot.pos_z[idx] = target_center.z;
                let new_cell =
                    CoordStruct::new(hot.pos_x[idx], hot.pos_y[idx], hot.pos_z[idx]).to_cell();
                if new_cell == *next_cell || arrived_cell {
                    hot.set_flag(idx, UNIT_FLAG_ON_BRIDGE, *next_on_bridge);
                }
                if arrived_cell {
                    *has_step = false;
                }
            }
        }

        LocomotorState::Walk {
            sub_cell,
            prone,
            prone_timer,
        } => {
            if *prone_timer > 0 {
                *prone_timer -= 1;
                if *prone_timer == 0 {
                    *prone = false;
                }
            }
            hot.set_flag(idx, UNIT_FLAG_PRONE, *prone);
            if !has_order || eff_speed <= 0 {
                return outcome;
            }
            let walk_speed = if *prone {
                (eff_speed / 2).max(1)
            } else {
                eff_speed
            };
            let dest_cell = CoordStruct::new(dest_x, dest_y, 0).to_cell();
            let zone = MovementZone::Infantry;

            if cur_cell == dest_cell && cur_on_bridge == dest_bridge {
                let sc = SubCell::from_index(*sub_cell).unwrap_or(SubCell::Center);
                let (ox, oy) = sc.lepton_offset();
                let center = cur_cell.to_lepton_center(0);
                let (sx, sy, arrived) =
                    step_vector_leptons(center.x + ox - cur_x, center.y + oy - cur_y, walk_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                if arrived {
                    cold.has_move_order[idx] = 0;
                    outcome.reached_destination = true;
                }
                return outcome;
            }

            if let Some(step) = pathfinder.steer_unit(
                grid,
                cur_cell,
                cur_on_bridge,
                dest_cell,
                dest_bridge,
                zone,
                group_size,
                false,
            ) {
                let old_sc = SubCell::from_index(*sub_cell);
                let reserved = if let Some(new_sc) = reservations.try_reserve_subcell(
                    step.next_cell,
                    step.next_on_bridge,
                    old_sc,
                    entity_id,
                ) {
                    Some((step.next_cell, step.next_on_bridge, new_sc))
                } else if let Some(alt) = find_infantry_detour_step(
                    grid,
                    pathfinder,
                    reservations,
                    entity_id,
                    cur_cell,
                    cur_on_bridge,
                    dest_cell,
                    dest_bridge,
                ) {
                    reservations
                        .try_reserve_subcell(alt.cell, alt.on_bridge, old_sc, entity_id)
                        .map(|new_sc| (alt.cell, alt.on_bridge, new_sc))
                } else {
                    None
                };

                if let Some((target_cell, target_on_bridge, new_sc)) = reserved {
                    let (ox, oy) = new_sc.lepton_offset();
                    let target_z = if target_on_bridge {
                        BRIDGE_HEIGHT
                    } else {
                        i32::from(grid.elevation_at(target_cell)) * LEVEL_HEIGHT
                    };
                    let center = target_cell.to_lepton_center(target_z);
                    let dx = center.x + ox - cur_x;
                    let dy = center.y + oy - cur_y;
                    let dir = atan2_dir256(dx, dy);
                    hot.body_facing[idx] = dir.raw();
                    hot.turret_facing[idx] = dir.raw();
                    let (sx, sy, arrived) = step_vector_leptons(dx, dy, walk_speed);
                    hot.pos_x[idx] = cur_x + sx;
                    hot.pos_y[idx] = cur_y + sy;
                    hot.pos_z[idx] = target_z;
                    let new_cell =
                        CoordStruct::new(hot.pos_x[idx], hot.pos_y[idx], hot.pos_z[idx]).to_cell();
                    if new_cell == target_cell || arrived {
                        *sub_cell = new_sc as u8;
                        cold.sub_cell[idx] = new_sc as u8;
                        hot.set_flag(idx, UNIT_FLAG_ON_BRIDGE, target_on_bridge);
                    }
                }
            } else {
                let at_perimeter = pathfinder.is_at_flow_goal(
                    grid,
                    cur_cell,
                    cur_on_bridge,
                    dest_cell,
                    dest_bridge,
                    zone,
                );
                cold.has_move_order[idx] = 0;
                outcome.reached_destination = at_perimeter;
            }
        }

        LocomotorState::Hover {
            bob_phase,
            hover_height,
            turn_rate,
        } => {
            *bob_phase = bob_phase.wrapping_add(8);
            let bob = I32F32::sin_dir256(Dir256::new(*bob_phase)).mul_int(12);
            let base_z = if cur_on_bridge {
                BRIDGE_HEIGHT
            } else {
                i32::from(grid.elevation_at(cur_cell)) * LEVEL_HEIGHT
            };
            hot.pos_z[idx] = base_z + *hover_height + bob;

            if !has_order || eff_speed <= 0 {
                return outcome;
            }
            let dest_cell = CoordStruct::new(dest_x, dest_y, 0).to_cell();
            if cur_cell == dest_cell {
                let (sx, sy, arrived) =
                    step_vector_leptons(dest_x - cur_x, dest_y - cur_y, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                if arrived {
                    cold.has_move_order[idx] = 0;
                    outcome.reached_destination = true;
                }
                return outcome;
            }

            if let Some(step) = pathfinder.steer_unit(
                grid,
                cur_cell,
                cur_on_bridge,
                dest_cell,
                dest_bridge,
                MovementZone::Hover,
                group_size,
                false,
            ) {
                let center = step.next_cell.to_lepton_center(0);
                let dx = center.x - cur_x;
                let dy = center.y - cur_y;
                let desired = atan2_dir256(dx, dy);
                let next_dir = turn_towards_dir256(
                    Dir256::new(hot.body_facing[idx]),
                    desired,
                    (*turn_rate).max(6),
                );
                hot.body_facing[idx] = next_dir.raw();
                let (sx, sy, arrived) = step_vector_leptons(dx, dy, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                let new_cell =
                    CoordStruct::new(hot.pos_x[idx], hot.pos_y[idx], hot.pos_z[idx]).to_cell();
                if new_cell == step.next_cell || arrived {
                    hot.set_flag(idx, UNIT_FLAG_ON_BRIDGE, step.next_on_bridge);
                }
            } else {
                let at_perimeter = pathfinder.is_at_flow_goal(
                    grid,
                    cur_cell,
                    cur_on_bridge,
                    dest_cell,
                    dest_bridge,
                    MovementZone::Hover,
                );
                cold.has_move_order[idx] = 0;
                outcome.reached_destination = at_perimeter;
            }
        }

        LocomotorState::Fly {
            cruise_z,
            banking,
            ammo,
            max_ammo,
            returning_to_dock,
            ..
        } => {
            if *ammo == 0 {
                *returning_to_dock = true;
            }
            if !has_order && !*returning_to_dock {
                if cur_z > 0 {
                    hot.pos_z[idx] = (cur_z - 16).max(0);
                    hot.set_flag(idx, UNIT_FLAG_AIRBORNE, hot.pos_z[idx] > 0);
                } else if *ammo < *max_ammo {
                    *ammo = *max_ammo;
                    outcome.docked_at_airport = true;
                }
                *banking = 0;
                return outcome;
            }
            // Climb to cruise altitude while flying towards destination
            if cur_z < *cruise_z {
                hot.pos_z[idx] = (cur_z + 24).min(*cruise_z);
            }
            hot.set_flag(idx, UNIT_FLAG_AIRBORNE, true);
            let dx = dest_x - cur_x;
            let dy = dest_y - cur_y;
            let desired = atan2_dir256(dx, dy);
            let cur_dir = Dir256::new(hot.body_facing[idx]);
            let delta = cur_dir.shortest_delta(desired);
            *banking = delta.clamp(-32, 32);
            let next_dir = turn_towards_dir256(cur_dir, desired, 14);
            hot.body_facing[idx] = next_dir.raw();
            hot.turret_facing[idx] = next_dir.raw();

            let (sx, sy, arrived) = step_vector_leptons(dx, dy, eff_speed.max(1));
            hot.pos_x[idx] = cur_x + sx;
            hot.pos_y[idx] = cur_y + sy;
            if arrived {
                cold.has_move_order[idx] = 0;
                if *returning_to_dock {
                    hot.pos_z[idx] = 0;
                    hot.set_flag(idx, UNIT_FLAG_AIRBORNE, false);
                    *ammo = *max_ammo;
                    *returning_to_dock = false;
                    outcome.docked_at_airport = true;
                }
                outcome.reached_destination = true;
            }
        }

        LocomotorState::Jumpjet {
            cruise_z,
            climb_rate,
            wobble_phase,
            airborne,
        } => {
            *wobble_phase = wobble_phase.wrapping_add(10);
            let wobble = I32F32::sin_dir256(Dir256::new(*wobble_phase)).mul_int(10);
            if has_order || *airborne {
                *airborne = true;
                hot.set_flag(idx, UNIT_FLAG_AIRBORNE, true);
                let target_z = *cruise_z + wobble;
                if cur_z < target_z {
                    hot.pos_z[idx] = (cur_z + (*climb_rate).max(8)).min(target_z);
                } else if cur_z > target_z {
                    hot.pos_z[idx] = (cur_z - (*climb_rate).max(8)).max(target_z);
                }
                if has_order {
                    let dx = dest_x - cur_x;
                    let dy = dest_y - cur_y;
                    let dir = atan2_dir256(dx, dy);
                    hot.body_facing[idx] =
                        turn_towards_dir256(Dir256::new(hot.body_facing[idx]), dir, 16).raw();
                    hot.turret_facing[idx] = hot.body_facing[idx];
                    let (sx, sy, arrived) = step_vector_leptons(dx, dy, eff_speed.max(1));
                    hot.pos_x[idx] = cur_x + sx;
                    hot.pos_y[idx] = cur_y + sy;
                    if arrived {
                        cold.has_move_order[idx] = 0;
                        outcome.reached_destination = true;
                    }
                }
            }
        }

        LocomotorState::Ship {
            turn_rate,
            can_submerge,
            submerged,
            surface_timer,
        } => {
            if *surface_timer > 0 {
                *surface_timer -= 1;
                *submerged = false;
            } else if *can_submerge {
                *submerged = true;
            }
            hot.set_flag(idx, UNIT_FLAG_SUBMERGED, *submerged);
            if *can_submerge {
                hot.set_flag(idx, UNIT_FLAG_CLOAKED, *submerged);
            }
            // Ships always sail on ground/water layer (`on_bridge = false`), passing under bridges!
            hot.set_flag(idx, UNIT_FLAG_ON_BRIDGE, false);

            if !has_order || eff_speed <= 0 {
                return outcome;
            }
            let dest_cell = CoordStruct::new(dest_x, dest_y, 0).to_cell();
            if cur_cell == dest_cell {
                let (sx, sy, arrived) =
                    step_vector_leptons(dest_x - cur_x, dest_y - cur_y, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                if arrived {
                    cold.has_move_order[idx] = 0;
                    outcome.reached_destination = true;
                }
                return outcome;
            }
            if let Some(step) = pathfinder.steer_unit(
                grid,
                cur_cell,
                false,
                dest_cell,
                false,
                MovementZone::Water,
                group_size,
                false,
            ) {
                let center = step.next_cell.to_lepton_center(0);
                let dx = center.x - cur_x;
                let dy = center.y - cur_y;
                let desired = atan2_dir256(dx, dy);
                let next_dir = turn_towards_dir256(
                    Dir256::new(hot.body_facing[idx]),
                    desired,
                    (*turn_rate).max(4),
                );
                hot.body_facing[idx] = next_dir.raw();
                let (sx, sy, _) = step_vector_leptons(dx, dy, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                hot.pos_z[idx] = 0;
            } else {
                let at_perimeter = pathfinder.is_at_flow_goal(
                    grid,
                    cur_cell,
                    false,
                    dest_cell,
                    false,
                    MovementZone::Water,
                );
                cold.has_move_order[idx] = 0;
                outcome.reached_destination = at_perimeter;
            }
        }

        LocomotorState::Rocket {
            cruise_z,
            target_x,
            target_y,
            phase,
            fuel_ticks,
        } => {
            hot.set_flag(idx, UNIT_FLAG_AIRBORNE, true);
            if *fuel_ticks == 0 {
                *phase = 3;
                outcome.rocket_impacted = true;
                return outcome;
            }
            *fuel_ticks -= 1;
            let tx = if has_order { dest_x } else { *target_x };
            let ty = if has_order { dest_y } else { *target_y };
            *target_x = tx;
            *target_y = ty;
            let dx = tx - cur_x;
            let dy = ty - cur_y;
            let horiz_dist_sq = (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64);

            match *phase {
                0 => {
                    // Vertical launch ascent
                    hot.pos_z[idx] = (cur_z + 48).min(*cruise_z);
                    if hot.pos_z[idx] >= *cruise_z {
                        *phase = 1;
                    }
                }
                1 => {
                    // Horizontal cruise toward target
                    hot.body_facing[idx] = atan2_dir256(dx, dy).raw();
                    let (sx, sy, near) = step_vector_leptons(dx, dy, eff_speed.max(32));
                    hot.pos_x[idx] = cur_x + sx;
                    hot.pos_y[idx] = cur_y + sy;
                    if near || horiz_dist_sq <= (2 * LEPTONS_PER_CELL as i64).pow(2) {
                        *phase = 2;
                    }
                }
                2 => {
                    // Terminal dive onto target
                    hot.body_facing[idx] = atan2_dir256(dx, dy).raw();
                    let (sx, sy, arrived) = step_vector_leptons(dx, dy, eff_speed.max(40));
                    hot.pos_x[idx] = cur_x + sx;
                    hot.pos_y[idx] = cur_y + sy;
                    hot.pos_z[idx] = (cur_z - 64).max(0);
                    if arrived && hot.pos_z[idx] == 0 {
                        *phase = 3;
                        cold.has_move_order[idx] = 0;
                        outcome.rocket_impacted = true;
                        outcome.reached_destination = true;
                    }
                }
                _ => {
                    outcome.rocket_impacted = true;
                }
            }
        }

        LocomotorState::Mech {
            turn_rate,
            stride_phase,
            stuck_ticks,
            next_cell,
            next_on_bridge,
            has_step,
        } => {
            if !has_order || eff_speed <= 0 {
                *has_step = false;
                *stuck_ticks = 0;
                return outcome;
            }
            let dest_cell = CoordStruct::new(dest_x, dest_y, 0).to_cell();
            if cur_cell == dest_cell && cur_on_bridge == dest_bridge {
                let (sx, sy, arrived) =
                    step_vector_leptons(dest_x - cur_x, dest_y - cur_y, eff_speed);
                hot.pos_x[idx] = cur_x + sx;
                hot.pos_y[idx] = cur_y + sy;
                *stride_phase = stride_phase.wrapping_add(16);
                if arrived {
                    cold.has_move_order[idx] = 0;
                    *has_step = false;
                    *stuck_ticks = 0;
                    outcome.reached_destination = true;
                }
                return outcome;
            }

            let zone = LocoId::Mech.movement_zone(crusher, false);
            if !*has_step {
                if let Some(step) = pathfinder.steer_unit(
                    grid,
                    cur_cell,
                    cur_on_bridge,
                    dest_cell,
                    dest_bridge,
                    zone,
                    group_size,
                    false,
                ) {
                    if reservations.try_reserve_vehicle(
                        step.next_cell,
                        step.next_on_bridge,
                        entity_id,
                    ) {
                        *next_cell = step.next_cell;
                        *next_on_bridge = step.next_on_bridge;
                        *has_step = true;
                        *stuck_ticks = 0;
                    } else {
                        *stuck_ticks = stuck_ticks.saturating_add(1);
                        if *stuck_ticks >= 6 && (*stuck_ticks).is_multiple_of(6) {
                            let (detour_first, detour_reached) = find_vehicle_detour_step(
                                grid,
                                pathfinder,
                                reservations,
                                entity_id,
                                cur_cell,
                                cur_on_bridge,
                                dest_cell,
                                dest_bridge,
                                zone,
                            );
                            if let Some(alt) = detour_first {
                                if reservations.try_reserve_vehicle(
                                    alt.cell,
                                    alt.on_bridge,
                                    entity_id,
                                ) {
                                    *next_cell = alt.cell;
                                    *next_on_bridge = alt.on_bridge;
                                    *has_step = true;
                                    *stuck_ticks = 0;
                                }
                            }
                            if !*has_step {
                                let near_goal = (detour_reached && detour_first.is_none())
                                    || chebyshev_distance(cur_cell, dest_cell) <= 2
                                    || pathfinder.is_at_flow_goal(
                                        grid,
                                        step.next_cell,
                                        step.next_on_bridge,
                                        dest_cell,
                                        dest_bridge,
                                        zone,
                                    );
                                if near_goal && *stuck_ticks >= 18 {
                                    cold.has_move_order[idx] = 0;
                                    *stuck_ticks = 0;
                                    outcome.reached_destination = true;
                                }
                            }
                        }
                        if !*has_step {
                            return outcome;
                        }
                    }
                } else {
                    let at_perimeter = pathfinder.is_at_flow_goal(
                        grid,
                        cur_cell,
                        cur_on_bridge,
                        dest_cell,
                        dest_bridge,
                        zone,
                    );
                    cold.has_move_order[idx] = 0;
                    *has_step = false;
                    *stuck_ticks = 0;
                    outcome.reached_destination = at_perimeter;
                    return outcome;
                }
            }

            let target_center = next_cell.to_lepton_center(if *next_on_bridge {
                BRIDGE_HEIGHT
            } else {
                i32::from(grid.elevation_at(*next_cell)) * LEVEL_HEIGHT
            });
            let dx = target_center.x - cur_x;
            let dy = target_center.y - cur_y;
            let desired = atan2_dir256(dx, dy);
            let next_dir = turn_towards_dir256(
                Dir256::new(hot.body_facing[idx]),
                desired,
                (*turn_rate).max(6),
            );
            hot.body_facing[idx] = next_dir.raw();
            let (sx, sy, arrived) = step_vector_leptons(dx, dy, eff_speed);
            hot.pos_x[idx] = cur_x + sx;
            hot.pos_y[idx] = cur_y + sy;
            hot.pos_z[idx] = target_center.z;
            *stride_phase = stride_phase.wrapping_add(16);
            let new_cell =
                CoordStruct::new(hot.pos_x[idx], hot.pos_y[idx], hot.pos_z[idx]).to_cell();
            if new_cell == *next_cell || arrived {
                hot.set_flag(idx, UNIT_FLAG_ON_BRIDGE, *next_on_bridge);
            }
            if arrived {
                *has_step = false;
            }
        }

        LocomotorState::Tunnel {
            phase,
            depth_z,
            dest_x: t_dx,
            dest_y: t_dy,
        } => {
            if *phase == 0 {
                if !has_order {
                    return outcome;
                }
                *t_dx = dest_x;
                *t_dy = dest_y;
                *phase = 1;
            }
            match *phase {
                1 => {
                    // Burrowing downward
                    *depth_z -= 32;
                    hot.pos_z[idx] = *depth_z;
                    hot.set_flag(idx, UNIT_FLAG_SUBMERGED, true);
                    hot.set_flag(idx, UNIT_FLAG_CLOAKED, true);
                    if *depth_z <= -256 {
                        *phase = 2;
                    }
                }
                2 => {
                    // Subterranean transit directly under walls/buildings
                    let dx = *t_dx - cur_x;
                    let dy = *t_dy - cur_y;
                    hot.body_facing[idx] = atan2_dir256(dx, dy).raw();
                    let (sx, sy, arrived) = step_vector_leptons(dx, dy, eff_speed.max(16));
                    hot.pos_x[idx] = cur_x + sx;
                    hot.pos_y[idx] = cur_y + sy;
                    if arrived {
                        *phase = 3;
                    }
                }
                3 => {
                    // Emerging back to ground level
                    *depth_z = (*depth_z + 32).min(0);
                    hot.pos_z[idx] = *depth_z;
                    if *depth_z >= 0 {
                        *phase = 0;
                        hot.set_flag(idx, UNIT_FLAG_SUBMERGED, false);
                        hot.set_flag(idx, UNIT_FLAG_CLOAKED, false);
                        cold.has_move_order[idx] = 0;
                        outcome.reached_destination = true;
                    }
                }
                _ => *phase = 0,
            }
        }

        LocomotorState::Teleport {
            freeze_ticks,
            cooldown_ticks,
            warp_dest_x,
            warp_dest_y,
            pending_warp,
        } => {
            if *cooldown_ticks > 0 {
                *cooldown_ticks -= 1;
            }
            if *freeze_ticks > 0 {
                *freeze_ticks -= 1;
                hot.set_flag(idx, UNIT_FLAG_CHRONO_FROZEN, *freeze_ticks > 0);
                if *freeze_ticks == 0 && stack.is_piggybacking() {
                    stack.end_piggyback();
                    hot.set_loco_id(idx, stack.active.id() as u8);
                    outcome.ended_piggyback = true;
                }
                return outcome;
            }

            let do_warp = *pending_warp || has_order;
            if do_warp && *cooldown_ticks == 0 {
                let tx = if *pending_warp { *warp_dest_x } else { dest_x };
                let ty = if *pending_warp { *warp_dest_y } else { dest_y };
                let dist =
                    CoordStruct::new(cur_x, cur_y, 0).distance_2d(CoordStruct::new(tx, ty, 0));
                let dest_cell = CoordStruct::new(tx, ty, 0).to_cell();
                let target_z = i32::from(grid.elevation_at(dest_cell)) * LEVEL_HEIGHT;

                reservations.release_all_for_entity(cur_cell, entity_id);
                hot.pos_x[idx] = tx;
                hot.pos_y[idx] = ty;
                hot.pos_z[idx] = target_z;
                hot.set_flag(idx, UNIT_FLAG_ON_BRIDGE, false);

                // Chrono delay proportional to jump distance (Westwood Chrono Legionnaire rule).
                let freeze = ((dist / 128).clamp(8, 120)) as u16;
                *freeze_ticks = freeze;
                *cooldown_ticks = freeze.saturating_add(15);
                *pending_warp = false;
                cold.has_move_order[idx] = 0;
                hot.set_flag(idx, UNIT_FLAG_CHRONO_FROZEN, true);
                outcome.reached_destination = true;
            }
        }

        LocomotorState::DropPod {
            descent_speed,
            landing_x,
            landing_y,
        } => {
            hot.set_flag(idx, UNIT_FLAG_AIRBORNE, true);
            let step_z = (*descent_speed).max(16);
            let next_z = (cur_z - step_z).max(0);
            let (sx, sy, _) = step_vector_leptons(*landing_x - cur_x, *landing_y - cur_y, step_z);
            hot.pos_x[idx] = cur_x + sx;
            hot.pos_y[idx] = cur_y + sy;
            hot.pos_z[idx] = next_z;
            if next_z == 0 {
                hot.pos_x[idx] = *landing_x;
                hot.pos_y[idx] = *landing_y;
                hot.set_flag(idx, UNIT_FLAG_AIRBORNE, false);
                cold.has_move_order[idx] = 0;
                if stack.end_piggyback() {
                    hot.set_loco_id(idx, stack.active.id() as u8);
                    outcome.ended_piggyback = true;
                }
                outcome.reached_destination = true;
            }
        }
    }

    outcome
}
