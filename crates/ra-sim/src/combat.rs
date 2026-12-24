//! Spatial-bitset target acquisition, 64B-aligned `ProjectileSoA` (hitscan, parabolic
//! ballistic artillery, homing missiles), `ArmorRegistry` permille damage matrix,
//! `CellSpread` splash falloff, and Rookie->Veteran->Elite promotion.

use ra_core::{Blake3Hasher, CoordStruct, GenerationalId};
use ra_ini::{ArmorRegistry, ArmorTypeId, TechnoCategory, WarheadRules};
use ra_path::{
    SpatialEntry, TARGET_AIR, TARGET_BUILDING, TARGET_GROUND, TARGET_NAVAL, TARGET_STEALTHED,
};

use crate::aligned::AlignedCol;
use crate::ecs::{
    UnitColdSoA, UnitHotSoA, VeterancyRank, UNIT_FLAG_AIRBORNE, UNIT_FLAG_BUILDING,
    UNIT_FLAG_CLOAKED, UNIT_FLAG_FORCE_SHIELD, UNIT_FLAG_IRON_CURTAIN, UNIT_FLAG_PRONE,
    UNIT_FLAG_SUBMERGED,
};
use crate::locomotor::{step_vector_leptons, LocoId};

/// Trajectory model for active projectiles inside [`ProjectileSoA`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProjectileKind {
    #[default]
    Hitscan = 0,
    Ballistic = 1,
    Missile = 2,
}

impl ProjectileKind {
    pub fn from_projectile_name(name: &str, is_laser: bool, is_electric_bolt: bool) -> Self {
        if is_laser || is_electric_bolt {
            return Self::Hitscan;
        }
        let low = name.to_ascii_lowercase();
        if low.contains("aa")
            || low.contains("heat")
            || low.contains("missile")
            || low.contains("torp")
        {
            Self::Missile
        } else if low.contains("lob")
            || low.contains("art")
            || low.contains("arc")
            || low.contains("mortar")
            || low.contains("cannon")
        {
            Self::Ballistic
        } else {
            Self::Hitscan
        }
    }
}

/// 64-byte cache-line-aligned SoA for in-flight ballistic and homing projectiles.
#[repr(C, align(64))]
#[derive(Clone, Debug, Default)]
pub struct ProjectileSoA {
    pub pos_x: AlignedCol<i32>,
    pub pos_y: AlignedCol<i32>,
    pub pos_z: AlignedCol<i32>,
    pub vel_x: AlignedCol<i32>,
    pub vel_y: AlignedCol<i32>,
    pub vel_z: AlignedCol<i32>,
    pub target_x: AlignedCol<i32>,
    pub target_y: AlignedCol<i32>,
    pub target_z: AlignedCol<i32>,
    pub target_id: AlignedCol<u64>,
    pub source_id: AlignedCol<u64>,
    pub damage: AlignedCol<i32>,
    pub spread_leptons: AlignedCol<i32>,
    pub speed_leptons: AlignedCol<u16>,
    pub ttl: AlignedCol<u16>,
    pub warhead_idx: AlignedCol<u16>,
    pub kind: AlignedCol<u8>,
    pub owner_house: AlignedCol<u8>,
    pub alive: AlignedCol<u8>,
}

/// Spawn descriptor for one in-flight projectile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectileSpawn {
    pub origin: CoordStruct,
    pub target_coord: CoordStruct,
    pub target_id: GenerationalId,
    pub source_id: GenerationalId,
    pub damage: i32,
    pub spread_leptons: i32,
    pub speed_leptons: u16,
    pub warhead_idx: u16,
    pub kind: ProjectileKind,
    pub owner_house: u8,
}

/// Detonation event emitted when a hitscan weapon fires or a projectile impacts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImpactEvent {
    pub coord: CoordStruct,
    pub target_id: GenerationalId,
    pub source_id: GenerationalId,
    pub owner_house: u8,
    pub damage: i32,
    pub warhead_idx: u16,
    pub spread_leptons: i32,
}

impl ProjectileSoA {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            pos_x: AlignedCol::with_capacity(cap),
            pos_y: AlignedCol::with_capacity(cap),
            pos_z: AlignedCol::with_capacity(cap),
            vel_x: AlignedCol::with_capacity(cap),
            vel_y: AlignedCol::with_capacity(cap),
            vel_z: AlignedCol::with_capacity(cap),
            target_x: AlignedCol::with_capacity(cap),
            target_y: AlignedCol::with_capacity(cap),
            target_z: AlignedCol::with_capacity(cap),
            target_id: AlignedCol::with_capacity(cap),
            source_id: AlignedCol::with_capacity(cap),
            damage: AlignedCol::with_capacity(cap),
            spread_leptons: AlignedCol::with_capacity(cap),
            speed_leptons: AlignedCol::with_capacity(cap),
            ttl: AlignedCol::with_capacity(cap),
            warhead_idx: AlignedCol::with_capacity(cap),
            kind: AlignedCol::with_capacity(cap),
            owner_house: AlignedCol::with_capacity(cap),
            alive: AlignedCol::with_capacity(cap),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.pos_x.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pos_x.is_empty()
    }

    pub fn active_count(&self) -> usize {
        self.alive.as_slice().iter().filter(|&&a| a != 0).count()
    }

    /// Spawns a new ballistic or homing missile projectile into a recycled or fresh slot.
    pub fn spawn(&mut self, desc: ProjectileSpawn) -> usize {
        let speed = i32::from(desc.speed_leptons.max(32));
        let dist = desc.origin.distance_2d(desc.target_coord) as i32;
        let flight_ticks = ((dist / speed).clamp(1, 90)) as u16;
        let (vx, vy, _) = step_vector_leptons(
            desc.target_coord.x - desc.origin.x,
            desc.target_coord.y - desc.origin.y,
            speed,
        );
        // Parabolic upward launch velocity for ballistic artillery (`z(t) = z0 + vz*t - g*t^2/2`).
        let vz = if desc.kind == ProjectileKind::Ballistic {
            i32::from(flight_ticks) * 6
        } else {
            (desc.target_coord.z - desc.origin.z) / i32::from(flight_ticks).max(1)
        };

        if let Some(slot) = self.alive.as_slice().iter().position(|&a| a == 0) {
            self.pos_x[slot] = desc.origin.x;
            self.pos_y[slot] = desc.origin.y;
            self.pos_z[slot] = desc.origin.z;
            self.vel_x[slot] = vx;
            self.vel_y[slot] = vy;
            self.vel_z[slot] = vz;
            self.target_x[slot] = desc.target_coord.x;
            self.target_y[slot] = desc.target_coord.y;
            self.target_z[slot] = desc.target_coord.z;
            self.target_id[slot] = desc.target_id.to_u64();
            self.source_id[slot] = desc.source_id.to_u64();
            self.damage[slot] = desc.damage;
            self.spread_leptons[slot] = desc.spread_leptons;
            self.speed_leptons[slot] = desc.speed_leptons.max(32);
            self.ttl[slot] = flight_ticks;
            self.warhead_idx[slot] = desc.warhead_idx;
            self.kind[slot] = desc.kind as u8;
            self.owner_house[slot] = desc.owner_house;
            self.alive[slot] = 1;
            return slot;
        }

        let slot = self.len();
        self.pos_x.push(desc.origin.x);
        self.pos_y.push(desc.origin.y);
        self.pos_z.push(desc.origin.z);
        self.vel_x.push(vx);
        self.vel_y.push(vy);
        self.vel_z.push(vz);
        self.target_x.push(desc.target_coord.x);
        self.target_y.push(desc.target_coord.y);
        self.target_z.push(desc.target_coord.z);
        self.target_id.push(desc.target_id.to_u64());
        self.source_id.push(desc.source_id.to_u64());
        self.damage.push(desc.damage);
        self.spread_leptons.push(desc.spread_leptons);
        self.speed_leptons.push(desc.speed_leptons.max(32));
        self.ttl.push(flight_ticks);
        self.warhead_idx.push(desc.warhead_idx);
        self.kind.push(desc.kind as u8);
        self.owner_house.push(desc.owner_house);
        self.alive.push(1);
        slot
    }

    /// Advances all live projectiles by 1 deterministic integer tick and appends impacts to `impacts`.
    pub fn step_all(&mut self, hot: &UnitHotSoA, impacts: &mut Vec<ImpactEvent>) {
        let n = self.len();
        for i in 0..n {
            if self.alive[i] == 0 {
                continue;
            }
            let kind = self.kind[i];
            // Homing missiles track live moving target positions.
            if kind == ProjectileKind::Missile as u8 {
                let tid = GenerationalId::from_u64(self.target_id[i]);
                if let Some(tidx) = hot.resolve_index(tid) {
                    self.target_x[i] = hot.pos_x[tidx];
                    self.target_y[i] = hot.pos_y[tidx];
                    self.target_z[i] = hot.pos_z[tidx];
                }
                let dx = self.target_x[i] - self.pos_x[i];
                let dy = self.target_y[i] - self.pos_y[i];
                let (sx, sy, arrived) =
                    step_vector_leptons(dx, dy, i32::from(self.speed_leptons[i]));
                self.pos_x[i] += sx;
                self.pos_y[i] += sy;
                let dz = self.target_z[i] - self.pos_z[i];
                self.pos_z[i] += dz.clamp(-48, 48);
                if arrived || self.ttl[i] <= 1 {
                    self.alive[i] = 0;
                    impacts.push(ImpactEvent {
                        coord: CoordStruct::new(
                            self.target_x[i],
                            self.target_y[i],
                            self.target_z[i],
                        ),
                        target_id: GenerationalId::from_u64(self.target_id[i]),
                        source_id: GenerationalId::from_u64(self.source_id[i]),
                        owner_house: self.owner_house[i],
                        damage: self.damage[i],
                        warhead_idx: self.warhead_idx[i],
                        spread_leptons: self.spread_leptons[i],
                    });
                } else {
                    self.ttl[i] -= 1;
                }
            } else {
                // Ballistic parabolic arc (`g = 12 leptons / tick^2`).
                self.pos_x[i] += self.vel_x[i];
                self.pos_y[i] += self.vel_y[i];
                self.pos_z[i] = (self.pos_z[i] + self.vel_z[i]).max(0);
                self.vel_z[i] -= 12;

                if self.ttl[i] <= 1 {
                    self.alive[i] = 0;
                    impacts.push(ImpactEvent {
                        coord: CoordStruct::new(
                            self.target_x[i],
                            self.target_y[i],
                            self.target_z[i],
                        ),
                        target_id: GenerationalId::from_u64(self.target_id[i]),
                        source_id: GenerationalId::from_u64(self.source_id[i]),
                        owner_house: self.owner_house[i],
                        damage: self.damage[i],
                        warhead_idx: self.warhead_idx[i],
                        spread_leptons: self.spread_leptons[i],
                    });
                } else {
                    self.ttl[i] -= 1;
                }
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.len() as u64).to_le_bytes());
        hasher.update(self.pos_x.as_bytes());
        hasher.update(self.pos_y.as_bytes());
        hasher.update(self.pos_z.as_bytes());
        hasher.update(self.vel_x.as_bytes());
        hasher.update(self.vel_y.as_bytes());
        hasher.update(self.vel_z.as_bytes());
        hasher.update(self.target_x.as_bytes());
        hasher.update(self.target_y.as_bytes());
        hasher.update(self.target_z.as_bytes());
        hasher.update(self.target_id.as_bytes());
        hasher.update(self.source_id.as_bytes());
        hasher.update(self.damage.as_bytes());
        hasher.update(self.spread_leptons.as_bytes());
        hasher.update(self.ttl.as_bytes());
        hasher.update(self.warhead_idx.as_bytes());
        hasher.update(self.kind.as_bytes());
        hasher.update(self.owner_house.as_bytes());
        hasher.update(self.alive.as_bytes());
    }
}

/// Builds contiguous [`SpatialEntry`] descriptors from `UnitHotSoA` for `ra-path::SpatialBitsetIndex`.
pub fn build_spatial_entries(hot: &UnitHotSoA, out: &mut Vec<SpatialEntry>) {
    out.clear();
    let n = hot.len();
    out.reserve(n);
    for i in 0..n {
        if !hot.is_alive(i) {
            continue;
        }
        let mut target_flags = 0u16;
        if hot.has_flag(i, UNIT_FLAG_BUILDING) {
            target_flags |= TARGET_BUILDING;
        } else if hot.has_flag(i, UNIT_FLAG_AIRBORNE) {
            target_flags |= TARGET_AIR;
        } else if hot.loco_id_at(i) == LocoId::Ship as u8 {
            target_flags |= TARGET_NAVAL;
        } else {
            target_flags |= TARGET_GROUND;
        }
        if hot.has_flag(i, UNIT_FLAG_CLOAKED) || hot.has_flag(i, UNIT_FLAG_SUBMERGED) {
            target_flags |= TARGET_STEALTHED;
        }
        let threat_value = match hot.category_at(i) {
            TechnoCategory::Vehicle => 120,
            TechnoCategory::Aircraft => 130,
            TechnoCategory::Infantry => 90,
            TechnoCategory::Building => {
                if hot.range_leptons[i] > 0 {
                    150
                } else {
                    60
                }
            }
        };
        out.push(SpatialEntry {
            id: hot.id_at(i),
            coord: hot.coord_at(i),
            house: hot.house_id[i],
            threat_value,
            target_flags,
            alive: true,
        });
    }
}

/// Pure-integer warhead + armor + veterancy + AttachEffect + splash falloff damage calculation.
#[allow(clippy::too_many_arguments)]
pub fn compute_warhead_damage(
    base_damage: i32,
    warhead: Option<&WarheadRules>,
    armors: &ArmorRegistry,
    target_armor: ArmorTypeId,
    target_flags: u32,
    attacker_vet: VeterancyRank,
    target_vet: VeterancyRank,
    attacker_firepower_permille: i32,
    target_armor_permille: i32,
    distance_leptons: u32,
    spread_leptons: i32,
) -> i32 {
    if base_damage == 0 {
        return 0;
    }
    if (target_flags & (UNIT_FLAG_IRON_CURTAIN | UNIT_FLAG_FORCE_SHIELD)) != 0 {
        return 0;
    }

    let versus_pm = match warhead {
        Some(wh) => i64::from(wh.versus.multiplier_permille(target_armor, armors)),
        None => 1000,
    };
    if versus_pm == 0 {
        return 0;
    }

    // Distance splash falloff: 1000 at epicenter linearly interpolating down to `percent_at_max`.
    let splash_pm: i64 = if spread_leptons > 0 && distance_leptons > 0 {
        let spread = spread_leptons as u32;
        if distance_leptons > spread {
            return 0;
        }
        let min_pm = warhead.map_or(500, |w| i64::from(w.percent_at_max_permille));
        let keep = i64::from(spread - distance_leptons);
        min_pm + ((1000 - min_pm) * keep) / i64::from(spread)
    } else {
        1000
    };

    let prone_pm: i64 = if (target_flags & UNIT_FLAG_PRONE) != 0 {
        warhead.map_or(500, |w| i64::from(w.prone_damage_permille.min(1000)))
    } else {
        1000
    };

    let atk_vet_pm: i64 = match attacker_vet {
        VeterancyRank::Rookie => 1000,
        VeterancyRank::Veteran => 1200,
        VeterancyRank::Elite => 1500,
    };
    // Higher armor multiplier reduces incoming damage (`1000 / armor_mult`).
    let def_vet_div: i64 = match target_vet {
        VeterancyRank::Rookie => 1000,
        VeterancyRank::Veteran => 1200,
        VeterancyRank::Elite => 1500,
    };

    let fp_pm = i64::from(attacker_firepower_permille.clamp(100, 5000));
    let arm_div = i64::from(target_armor_permille.clamp(100, 5000));

    let mut dmg = i64::from(base_damage);
    dmg = (dmg * versus_pm) / 1000;
    dmg = (dmg * splash_pm) / 1000;
    dmg = (dmg * prone_pm) / 1000;
    dmg = (dmg * atk_vet_pm) / 1000;
    dmg = (dmg * fp_pm) / 1000;
    dmg = (dmg * 1000) / def_vet_div;
    dmg = (dmg * 1000) / arm_div;

    if base_damage > 0 {
        dmg.max(1) as i32
    } else {
        // Negative damage = repair/healing weapon (Engineer/IFV repair)
        dmg as i32
    }
}

/// Grants kill XP to `killer_idx` and promotes `Rookie -> Veteran -> Elite` deterministically.
///
/// Returns `Some(new_rank)` if the killer promoted on this kill.
pub fn award_kill_xp(
    killer_idx: usize,
    victim_cost: i32,
    killer_cost: i32,
    veteran_ratio_permille: i32,
    hot: &mut UnitHotSoA,
    cold: &mut UnitColdSoA,
) -> Option<VeterancyRank> {
    if !hot.is_alive(killer_idx) {
        return None;
    }
    let gain = victim_cost.max(50) as u32;
    cold.xp[killer_idx] = cold.xp[killer_idx].saturating_add(gain);

    let threshold = ((i64::from(killer_cost.max(100)) * i64::from(veteran_ratio_permille.max(500)))
        / 1000)
        .max(100) as u32;
    let cur_rank = VeterancyRank::from_u8(cold.veterancy[killer_idx]);
    let new_rank = if cold.xp[killer_idx] >= threshold.saturating_mul(2) {
        VeterancyRank::Elite
    } else if cold.xp[killer_idx] >= threshold {
        VeterancyRank::Veteran
    } else {
        VeterancyRank::Rookie
    };

    if new_rank > cur_rank {
        cold.veterancy[killer_idx] = new_rank as u8;
        // Promotion grants a 25% max HP boost and heals proportionally.
        let bonus_hp = (cold.max_hp[killer_idx] / 4).max(25);
        cold.max_hp[killer_idx] = cold.max_hp[killer_idx].saturating_add(bonus_hp);
        hot.hp[killer_idx] = (hot.hp[killer_idx] + bonus_hp).min(cold.max_hp[killer_idx]);
        Some(new_rank)
    } else {
        None
    }
}
