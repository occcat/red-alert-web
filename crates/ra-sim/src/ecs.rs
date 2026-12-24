//! Cold/hot split 64-byte aligned deterministic SoA ECS columns (`UnitHotSoA`,
//! `UnitColdSoA`, `VisualInterpSoA`) with generational slot recycling.

use ra_core::{Blake3Hasher, CoordStruct, Dir256, EntityBlackboard, GenerationalId};
use ra_ini::TechnoCategory;

use crate::aligned::AlignedCol;

/// Entity status flag bits stored in the lower 24 bits of `UnitHotSoA::flags_loco`.
pub const UNIT_FLAG_ALIVE: u32 = 1 << 0;
pub const UNIT_FLAG_ON_BRIDGE: u32 = 1 << 1;
pub const UNIT_FLAG_PRONE: u32 = 1 << 2;
pub const UNIT_FLAG_CLOAKED: u32 = 1 << 3;
pub const UNIT_FLAG_SUBMERGED: u32 = 1 << 4;
pub const UNIT_FLAG_AIRBORNE: u32 = 1 << 5;
pub const UNIT_FLAG_BUILDING: u32 = 1 << 6;
pub const UNIT_FLAG_IRON_CURTAIN: u32 = 1 << 7;
pub const UNIT_FLAG_FORCE_SHIELD: u32 = 1 << 8;
pub const UNIT_FLAG_EMP_DISABLED: u32 = 1 << 9;
pub const UNIT_FLAG_CHRONO_FROZEN: u32 = 1 << 10;
pub const UNIT_FLAG_HARVESTER: u32 = 1 << 11;
pub const UNIT_FLAG_MIND_CONTROLLED: u32 = 1 << 12;
pub const UNIT_FLAG_DEPLOYED: u32 = 1 << 13;
pub const UNIT_FLAG_GARRISONED: u32 = 1 << 14;
pub const UNIT_FLAG_CRUSHER: u32 = 1 << 15;
pub const UNIT_FLAG_SENSORS: u32 = 1 << 16;
pub const UNIT_FLAG_OPEN_TOPPED: u32 = 1 << 17;
pub const UNIT_FLAG_IMMUNE_PSIONICS: u32 = 1 << 18;
pub const UNIT_FLAG_REPAIRING: u32 = 1 << 19;

const FLAGS_MASK: u32 = 0x00FF_FFFF;
const LOCO_SHIFT: u32 = 24;
const LOCO_MASK: u32 = 0x0F << LOCO_SHIFT;
const CAT_SHIFT: u32 = 28;
const CAT_MASK: u32 = 0x0F << CAT_SHIFT;

/// Packs 24 status bits, a 4-bit locomotor ID (`0..15`), and a 4-bit [`TechnoCategory`] into `u32`.
#[inline(always)]
pub const fn pack_flags_loco(flags: u32, loco_id: u8, category: TechnoCategory) -> u32 {
    let cat_bits = match category {
        TechnoCategory::Infantry => 0u32,
        TechnoCategory::Vehicle => 1u32,
        TechnoCategory::Aircraft => 2u32,
        TechnoCategory::Building => 3u32,
    };
    (flags & FLAGS_MASK) | (((loco_id as u32) & 0x0F) << LOCO_SHIFT) | (cat_bits << CAT_SHIFT)
}

#[inline(always)]
pub const fn unpack_flags(packed: u32) -> u32 {
    packed & FLAGS_MASK
}

#[inline(always)]
pub const fn unpack_loco_id(packed: u32) -> u8 {
    ((packed & LOCO_MASK) >> LOCO_SHIFT) as u8
}

#[inline(always)]
pub const fn unpack_category(packed: u32) -> TechnoCategory {
    match (packed & CAT_MASK) >> CAT_SHIFT {
        0 => TechnoCategory::Infantry,
        1 => TechnoCategory::Vehicle,
        2 => TechnoCategory::Aircraft,
        _ => TechnoCategory::Building,
    }
}

#[inline(always)]
pub const fn with_loco_id(packed: u32, loco_id: u8) -> u32 {
    (packed & !LOCO_MASK) | (((loco_id as u32) & 0x0F) << LOCO_SHIFT)
}

/// Discrete unit AI/order mission state stored compactly as `u8` in `UnitColdSoA`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MissionState {
    #[default]
    Idle = 0,
    Guard = 1,
    AreaGuard = 2,
    Move = 3,
    AttackMove = 4,
    Attack = 5,
    Harvest = 6,
    ReturnOre = 7,
    Unload = 8,
    Deploy = 9,
    Enter = 10,
    Patrol = 11,
    Hunt = 12,
    Sleep = 13,
    Captured = 14,
}

impl MissionState {
    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Guard,
            2 => Self::AreaGuard,
            3 => Self::Move,
            4 => Self::AttackMove,
            5 => Self::Attack,
            6 => Self::Harvest,
            7 => Self::ReturnOre,
            8 => Self::Unload,
            9 => Self::Deploy,
            10 => Self::Enter,
            11 => Self::Patrol,
            12 => Self::Hunt,
            13 => Self::Sleep,
            14 => Self::Captured,
            _ => Self::Idle,
        }
    }
}

/// Westwood 3-tier unit veterancy progression (`Rookie -> Veteran -> Elite`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VeterancyRank {
    #[default]
    Rookie = 0,
    Veteran = 1,
    Elite = 2,
}

impl VeterancyRank {
    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Veteran,
            2.. => Self::Elite,
            _ => Self::Rookie,
        }
    }
}

/// 64-byte aligned hot SoA columns traversed tightly every simulation tick.
#[repr(C, align(64))]
#[derive(Clone, Debug, Default)]
pub struct UnitHotSoA {
    pub generation: AlignedCol<u32>,
    pub pos_x: AlignedCol<i32>,
    pub pos_y: AlignedCol<i32>,
    pub pos_z: AlignedCol<i32>,
    pub hp: AlignedCol<i32>,
    /// Packed `GenerationalId::to_u64()` (`GenerationalId::INVALID.to_u64()` when no target).
    pub target_id: AlignedCol<u64>,
    pub range_leptons: AlignedCol<i32>,
    pub cooldown: AlignedCol<u16>,
    pub speed_leptons: AlignedCol<u16>,
    /// Interned `ra_ini::ArmorTypeId.0` supporting 11 vanilla or 200+ Mental Omega armors.
    pub armor_type: AlignedCol<u16>,
    pub body_facing: AlignedCol<u8>,
    pub turret_facing: AlignedCol<u8>,
    pub house_id: AlignedCol<u8>,
    /// Packed 24-bit flags + 4-bit locomotor ID + 4-bit `TechnoCategory`.
    pub flags_loco: AlignedCol<u32>,
}

impl UnitHotSoA {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            generation: AlignedCol::with_capacity(cap),
            pos_x: AlignedCol::with_capacity(cap),
            pos_y: AlignedCol::with_capacity(cap),
            pos_z: AlignedCol::with_capacity(cap),
            hp: AlignedCol::with_capacity(cap),
            target_id: AlignedCol::with_capacity(cap),
            range_leptons: AlignedCol::with_capacity(cap),
            cooldown: AlignedCol::with_capacity(cap),
            speed_leptons: AlignedCol::with_capacity(cap),
            armor_type: AlignedCol::with_capacity(cap),
            body_facing: AlignedCol::with_capacity(cap),
            turret_facing: AlignedCol::with_capacity(cap),
            house_id: AlignedCol::with_capacity(cap),
            flags_loco: AlignedCol::with_capacity(cap),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.generation.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.generation.is_empty()
    }

    #[inline]
    pub fn is_alive(&self, idx: usize) -> bool {
        self.flags_loco
            .get(idx)
            .is_some_and(|&f| (f & UNIT_FLAG_ALIVE) != 0)
    }

    #[inline]
    pub fn id_at(&self, idx: usize) -> GenerationalId {
        match self.generation.get(idx) {
            Some(&generation) if generation != 0 => GenerationalId::new(idx as u32, generation),
            _ => GenerationalId::INVALID,
        }
    }

    #[inline]
    pub fn resolve_index(&self, id: GenerationalId) -> Option<usize> {
        if !id.is_valid() {
            return None;
        }
        let idx = id.index as usize;
        if self.generation.get(idx).copied() == Some(id.generation) && self.is_alive(idx) {
            Some(idx)
        } else {
            None
        }
    }

    #[inline]
    pub fn coord_at(&self, idx: usize) -> CoordStruct {
        CoordStruct::new(self.pos_x[idx], self.pos_y[idx], self.pos_z[idx])
    }

    #[inline]
    pub fn set_coord(&mut self, idx: usize, coord: CoordStruct) {
        self.pos_x[idx] = coord.x;
        self.pos_y[idx] = coord.y;
        self.pos_z[idx] = coord.z;
    }

    #[inline]
    pub fn has_flag(&self, idx: usize, flag: u32) -> bool {
        (self.flags_loco[idx] & flag) != 0
    }

    #[inline]
    pub fn set_flag(&mut self, idx: usize, flag: u32, enabled: bool) {
        if enabled {
            self.flags_loco[idx] |= flag & FLAGS_MASK;
        } else {
            self.flags_loco[idx] &= !(flag & FLAGS_MASK);
        }
    }

    #[inline]
    pub fn category_at(&self, idx: usize) -> TechnoCategory {
        unpack_category(self.flags_loco[idx])
    }

    #[inline]
    pub fn loco_id_at(&self, idx: usize) -> u8 {
        unpack_loco_id(self.flags_loco[idx])
    }

    #[inline]
    pub fn set_loco_id(&mut self, idx: usize, loco_id: u8) {
        self.flags_loco[idx] = with_loco_id(self.flags_loco[idx], loco_id);
    }

    /// Feeds every hot deterministic column directly into a [`Blake3Hasher`].
    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.len() as u64).to_le_bytes());
        hasher.update(self.generation.as_bytes());
        hasher.update(self.pos_x.as_bytes());
        hasher.update(self.pos_y.as_bytes());
        hasher.update(self.pos_z.as_bytes());
        hasher.update(self.hp.as_bytes());
        hasher.update(self.target_id.as_bytes());
        hasher.update(self.range_leptons.as_bytes());
        hasher.update(self.cooldown.as_bytes());
        hasher.update(self.speed_leptons.as_bytes());
        hasher.update(self.armor_type.as_bytes());
        hasher.update(self.body_facing.as_bytes());
        hasher.update(self.turret_facing.as_bytes());
        hasher.update(self.house_id.as_bytes());
        hasher.update(self.flags_loco.as_bytes());
    }
}

/// Cold per-entity SoA columns (all flat `Copy` POD `Vec`s for ~48 us `SimWorld::clone()`).
#[repr(C, align(64))]
#[derive(Clone, Debug, Default)]
pub struct UnitColdSoA {
    /// Interned techno type index into `SimWorld`'s `type_names` table.
    pub type_id: Vec<u16>,
    pub max_hp: Vec<i32>,
    /// `VeterancyRank as u8` (`0` = Rookie, `1` = Veteran, `2` = Elite).
    pub veterancy: Vec<u8>,
    pub xp: Vec<u32>,
    /// Interned campaign tag index (`0` = none).
    pub tag_id: Vec<u16>,
    /// `MissionState as u8`.
    pub mission_state: Vec<u8>,
    /// Original house ID prior to mind control (`capture` release restores this house).
    pub original_house: Vec<u8>,
    /// Active infantry sub-cell (`0..5`), `255` for non-infantry.
    pub sub_cell: Vec<u8>,
    /// Active movement destination in leptons.
    pub move_dest_x: Vec<i32>,
    pub move_dest_y: Vec<i32>,
    pub move_dest_on_bridge: Vec<u8>,
    pub has_move_order: Vec<u8>,
    /// Army flow-field group hint (`0` = single-unit A* micro when <= 16 cells, `> 0` = Flow-Field).
    pub group_id: Vec<u8>,
    /// Building footprint width & height in cells (`1x1` for mobile units).
    pub foundation_w: Vec<u8>,
    pub foundation_h: Vec<u8>,
    /// Remaining temporary invulnerability ticks (Iron Curtain / Force Shield).
    pub invuln_ticks: Vec<u16>,
    /// Remaining weapon burst count in current salvo.
    pub burst_remaining: Vec<u8>,
    /// Rollback-safe 72-byte POD Lua/campaign blackboard per entity.
    pub blackboard: Vec<EntityBlackboard>,
}

impl UnitColdSoA {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            type_id: Vec::with_capacity(cap),
            max_hp: Vec::with_capacity(cap),
            veterancy: Vec::with_capacity(cap),
            xp: Vec::with_capacity(cap),
            tag_id: Vec::with_capacity(cap),
            mission_state: Vec::with_capacity(cap),
            original_house: Vec::with_capacity(cap),
            sub_cell: Vec::with_capacity(cap),
            move_dest_x: Vec::with_capacity(cap),
            move_dest_y: Vec::with_capacity(cap),
            move_dest_on_bridge: Vec::with_capacity(cap),
            has_move_order: Vec::with_capacity(cap),
            group_id: Vec::with_capacity(cap),
            foundation_w: Vec::with_capacity(cap),
            foundation_h: Vec::with_capacity(cap),
            invuln_ticks: Vec::with_capacity(cap),
            burst_remaining: Vec::with_capacity(cap),
            blackboard: Vec::with_capacity(cap),
        }
    }

    /// Feeds every cold deterministic column directly into a [`Blake3Hasher`].
    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(bytemuck::cast_slice(&self.type_id));
        hasher.update(bytemuck::cast_slice(&self.max_hp));
        hasher.update(&self.veterancy);
        hasher.update(bytemuck::cast_slice(&self.xp));
        hasher.update(bytemuck::cast_slice(&self.tag_id));
        hasher.update(&self.mission_state);
        hasher.update(&self.original_house);
        hasher.update(&self.sub_cell);
        hasher.update(bytemuck::cast_slice(&self.move_dest_x));
        hasher.update(bytemuck::cast_slice(&self.move_dest_y));
        hasher.update(&self.move_dest_on_bridge);
        hasher.update(&self.has_move_order);
        hasher.update(&self.group_id);
        hasher.update(&self.foundation_w);
        hasher.update(&self.foundation_h);
        hasher.update(bytemuck::cast_slice(&self.invuln_ticks));
        hasher.update(&self.burst_remaining);
        hasher.update(bytemuck::cast_slice(&self.blackboard));
    }
}

/// Strictly cosmetic previous-tick visual interpolation snapshots (**excluded from `world_blake3`**).
#[derive(Clone, Debug, Default)]
pub struct VisualInterpSoA {
    pub prev_pos_x: Vec<i32>,
    pub prev_pos_y: Vec<i32>,
    pub prev_pos_z: Vec<i32>,
    pub prev_body_facing: Vec<u8>,
    pub prev_turret_facing: Vec<u8>,
}

impl VisualInterpSoA {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            prev_pos_x: Vec::with_capacity(cap),
            prev_pos_y: Vec::with_capacity(cap),
            prev_pos_z: Vec::with_capacity(cap),
            prev_body_facing: Vec::with_capacity(cap),
            prev_turret_facing: Vec::with_capacity(cap),
        }
    }

    pub fn push_initial(&mut self, coord: CoordStruct, body: Dir256, turret: Dir256) {
        self.prev_pos_x.push(coord.x);
        self.prev_pos_y.push(coord.y);
        self.prev_pos_z.push(coord.z);
        self.prev_body_facing.push(body.raw());
        self.prev_turret_facing.push(turret.raw());
    }

    pub fn set_at(&mut self, idx: usize, coord: CoordStruct, body: Dir256, turret: Dir256) {
        if idx < self.prev_pos_x.len() {
            self.prev_pos_x[idx] = coord.x;
            self.prev_pos_y[idx] = coord.y;
            self.prev_pos_z[idx] = coord.z;
            self.prev_body_facing[idx] = body.raw();
            self.prev_turret_facing[idx] = turret.raw();
        }
    }

    /// Captures all current hot positions/facings before a tick's movement step executes.
    pub fn capture_from_hot(&mut self, hot: &UnitHotSoA) {
        let n = hot.len();
        self.prev_pos_x.resize(n, 0);
        self.prev_pos_y.resize(n, 0);
        self.prev_pos_z.resize(n, 0);
        self.prev_body_facing.resize(n, 0);
        self.prev_turret_facing.resize(n, 0);

        self.prev_pos_x.copy_from_slice(hot.pos_x.as_slice());
        self.prev_pos_y.copy_from_slice(hot.pos_y.as_slice());
        self.prev_pos_z.copy_from_slice(hot.pos_z.as_slice());
        self.prev_body_facing
            .copy_from_slice(hot.body_facing.as_slice());
        self.prev_turret_facing
            .copy_from_slice(hot.turret_facing.as_slice());
    }
}
