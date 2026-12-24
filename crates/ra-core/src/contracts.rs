//! Shared `Copy` POD blackboards, Mod DSL data contracts, campaign actions, and the
//! `SimWorldBridge` trait that cleanly decouples `ra-lua` from `ra-sim`.

use alloc::string::String;
use alloc::vec::Vec;

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

use crate::coord::CoordStruct;
use crate::id::{EditionId, GenerationalId};

/// Rollback-safe, tick-boundary hot-reload-safe per-entity POD blackboard (`72` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable, Serialize, Deserialize)]
pub struct EntityBlackboard {
    /// 16 deterministic signed 32-bit script slots (`64` bytes).
    pub ints: [i32; 16],
    /// 64 deterministic bit flags (`8` bytes).
    pub flags: u64,
}

const _: () = assert!(core::mem::size_of::<EntityBlackboard>() == 72);

impl EntityBlackboard {
    pub const SLOT_COUNT: usize = 16;

    #[inline]
    pub const fn new() -> Self {
        Self {
            ints: [0; 16],
            flags: 0,
        }
    }

    #[inline]
    pub const fn get_int(&self, slot: usize) -> i32 {
        if slot < Self::SLOT_COUNT {
            self.ints[slot]
        } else {
            0
        }
    }

    #[inline]
    pub fn set_int(&mut self, slot: usize, value: i32) {
        if slot < Self::SLOT_COUNT {
            self.ints[slot] = value;
        }
    }

    #[inline]
    pub const fn get_flag(&self, bit: u8) -> bool {
        if bit < 64 {
            ((self.flags >> bit) & 1) != 0
        } else {
            false
        }
    }

    #[inline]
    pub fn set_flag(&mut self, bit: u8, enabled: bool) {
        if bit < 64 {
            if enabled {
                self.flags |= 1u64 << bit;
            } else {
                self.flags &= !(1u64 << bit);
            }
        }
    }
}

/// Mission victory / defeat state stored inside `MissionBlackboard`.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MissionOutcome {
    #[default]
    InProgress = 0,
    Victory = 1,
    Defeat = 2,
}

impl MissionOutcome {
    #[inline]
    pub const fn from_i32(raw: i32) -> Self {
        match raw {
            1 => Self::Victory,
            2 => Self::Defeat,
            _ => Self::InProgress,
        }
    }
}

/// Rollback-safe campaign POD blackboard exceeding RA2/YR/MO limits (`512` LocalVars,
/// `256` GlobalVars, mission timer, outcome, and 16 custom script slots).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct MissionBlackboard {
    /// Per-map local variables (exceeds YR/MO's 100-variable ceiling).
    pub local_vars: [i32; 512],
    /// Cross-trigger global variables (exceeds YR's 50-variable ceiling).
    pub global_vars: [i32; 256],
    /// Remaining countdown ticks when `mission_timer_active != 0`.
    pub mission_timer_ticks: i32,
    /// Non-zero when the HUD mission countdown timer is active.
    pub mission_timer_active: u32,
    /// Encoded `MissionOutcome` (`0` = InProgress, `1` = Victory, `2` = Defeat).
    pub outcome: i32,
    /// Active trigger count / telemetry marker.
    pub active_triggers: u32,
    /// 16 custom Lua mission script slots preserved across hot reloads.
    pub custom_slots: [i32; 16],
}

impl Default for MissionBlackboard {
    fn default() -> Self {
        Self::new()
    }
}

impl MissionBlackboard {
    pub const LOCAL_VAR_COUNT: usize = 512;
    pub const GLOBAL_VAR_COUNT: usize = 256;
    pub const CUSTOM_SLOT_COUNT: usize = 16;

    pub const fn new() -> Self {
        Self {
            local_vars: [0; 512],
            global_vars: [0; 256],
            mission_timer_ticks: 0,
            mission_timer_active: 0,
            outcome: MissionOutcome::InProgress as i32,
            active_triggers: 0,
            custom_slots: [0; 16],
        }
    }

    #[inline]
    pub const fn get_local(&self, idx: usize) -> i32 {
        if idx < Self::LOCAL_VAR_COUNT {
            self.local_vars[idx]
        } else {
            0
        }
    }

    #[inline]
    pub fn set_local(&mut self, idx: usize, val: i32) {
        if idx < Self::LOCAL_VAR_COUNT {
            self.local_vars[idx] = val;
        }
    }

    #[inline]
    pub const fn get_global(&self, idx: usize) -> i32 {
        if idx < Self::GLOBAL_VAR_COUNT {
            self.global_vars[idx]
        } else {
            0
        }
    }

    #[inline]
    pub fn set_global(&mut self, idx: usize, val: i32) {
        if idx < Self::GLOBAL_VAR_COUNT {
            self.global_vars[idx] = val;
        }
    }

    #[inline]
    pub const fn outcome(&self) -> MissionOutcome {
        MissionOutcome::from_i32(self.outcome)
    }

    #[inline]
    pub fn set_outcome(&mut self, outcome: MissionOutcome) {
        self.outcome = outcome as i32;
    }

    #[inline]
    pub const fn get_custom(&self, slot: usize) -> i32 {
        if slot < Self::CUSTOM_SLOT_COUNT {
            self.custom_slots[slot]
        } else {
            0
        }
    }

    #[inline]
    pub fn set_custom(&mut self, slot: usize, val: i32) {
        if slot < Self::CUSTOM_SLOT_COUNT {
            self.custom_slots[slot] = val;
        }
    }
}

/// Westwood `TagClass` / `TriggerClass` persistence mode (`0` / `1` / `2`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TriggerPersistence {
    /// Fires once when any attached object/cell triggers, then disables (`0`).
    Volatile = 0,
    /// Fires once all attached objects/cells satisfy the event, then disables (`1`).
    SemiPersistent = 1,
    /// Repeats every time the event fires (`2`).
    Persistent = 2,
}

/// Pure-Lua declarative unit/infantry/building definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModUnitDef {
    pub id: String,
    pub display_name: String,
    pub cost: i32,
    pub strength: i32,
    pub speed: i32,
    pub armor: String,
    pub locomotor: String,
    pub primary_weapon: Option<String>,
    pub secondary_weapon: Option<String>,
    pub art_image: Option<String>,
    pub shield_strength: i32,
}

/// Pure-Lua declarative weapon definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModWeaponDef {
    pub id: String,
    pub damage: i32,
    pub range_leptons: i32,
    pub rof_ticks: u16,
    pub warhead: String,
    pub projectile: String,
    pub burst: u8,
}

/// Pure-Lua declarative warhead definition with named armor-versus multipliers (permille).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModWarheadDef {
    pub id: String,
    pub cell_spread_leptons: i32,
    pub verses_permille: Vec<(String, u16)>,
    pub emp_ticks: u16,
    pub mind_control: bool,
}

/// Pure-Lua declarative crate / pickup item definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModCrateDef {
    pub id: String,
    pub display_name: String,
    pub weight: u16,
    pub art_image: Option<String>,
}

/// Pure-Lua declarative superweapon definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModSuperWeaponDef {
    pub id: String,
    pub display_name: String,
    pub sw_type: String,
    pub recharge_ticks: u32,
    pub cameo_image: Option<String>,
}

/// Deterministic action enqueued by `ra-lua` campaign/mod scripts for `ra-sim` to commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SimAction {
    SpawnUnit {
        unit_id: String,
        house: u8,
        coord: CoordStruct,
    },
    DestroyEntity {
        entity: GenerationalId,
    },
    SetEntityVar {
        entity: GenerationalId,
        slot: u8,
        value: i32,
    },
    SetLocalVar {
        index: u16,
        value: i32,
    },
    SetGlobalVar {
        index: u16,
        value: i32,
    },
    PlayEva {
        speech_id: String,
    },
    ShowSubtitle {
        csf_key: String,
        duration_ticks: u16,
    },
    PanCamera {
        coord: CoordStruct,
    },
    StartMissionTimer {
        ticks: i32,
    },
    StopMissionTimer,
    SetMissionOutcome {
        outcome: MissionOutcome,
    },
    FireSuperWeapon {
        sw_id: String,
        house: u8,
        target: CoordStruct,
    },
    ReinforceTeam {
        team_id: String,
        waypoint: u16,
    },
    ChronoshiftUnits {
        units: Vec<GenerationalId>,
        dest: CoordStruct,
    },
    ApplyAttachEffect {
        entity: GenerationalId,
        effect_id: String,
        duration_ticks: u16,
    },
    CustomCommand {
        tag: String,
        payload: Vec<i32>,
    },
}

/// Decoupled zero-`unsafe` bridge implemented by `ra-sim` and consumed by `ra-lua`.
pub trait SimWorldBridge {
    fn current_tick(&self) -> u32;
    fn edition(&self) -> EditionId;

    fn entity_exists(&self, id: GenerationalId) -> bool;
    fn entity_position(&self, id: GenerationalId) -> Option<CoordStruct>;
    fn entity_house(&self, id: GenerationalId) -> Option<u8>;
    fn entity_hp(&self, id: GenerationalId) -> Option<(i32, i32)>;

    fn entity_blackboard(&self, id: GenerationalId) -> Option<&EntityBlackboard>;
    fn entity_blackboard_mut(&mut self, id: GenerationalId) -> Option<&mut EntityBlackboard>;

    fn mission_blackboard(&self) -> &MissionBlackboard;
    fn mission_blackboard_mut(&mut self) -> &mut MissionBlackboard;

    fn enqueue_action(&mut self, action: SimAction);

    fn register_mod_unit(&mut self, def: ModUnitDef);
    fn register_mod_weapon(&mut self, def: ModWeaponDef);
    fn register_mod_warhead(&mut self, def: ModWarheadDef);
    fn register_mod_crate(&mut self, def: ModCrateDef);
    fn register_mod_superweapon(&mut self, def: ModSuperWeaponDef);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_and_mission_blackboards_pod_invariants() {
        assert_eq!(core::mem::size_of::<EntityBlackboard>(), 72);
        let mut eb = EntityBlackboard::new();
        eb.set_int(0, 123);
        eb.set_int(15, -456);
        eb.set_int(99, 777); // out-of-bounds no-op
        eb.set_flag(3, true);
        eb.set_flag(63, true);
        assert_eq!(eb.get_int(0), 123);
        assert_eq!(eb.get_int(15), -456);
        assert_eq!(eb.get_int(99), 0);
        assert!(eb.get_flag(3));
        assert!(eb.get_flag(63));
        eb.set_flag(3, false);
        assert!(!eb.get_flag(3));
        assert_eq!(bytemuck::bytes_of(&eb).len(), 72);

        let mut mb = MissionBlackboard::new();
        mb.set_local(0, 1);
        mb.set_local(511, 99);
        mb.set_global(255, -7);
        mb.set_custom(15, 42);
        mb.set_outcome(MissionOutcome::Victory);
        assert_eq!(mb.get_local(0), 1);
        assert_eq!(mb.get_local(511), 99);
        assert_eq!(mb.get_local(512), 0);
        assert_eq!(mb.get_global(255), -7);
        assert_eq!(mb.get_custom(15), 42);
        assert_eq!(mb.outcome(), MissionOutcome::Victory);
    }
}
