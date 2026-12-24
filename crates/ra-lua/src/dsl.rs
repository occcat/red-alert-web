//! Pure-Lua Mod DSL definitions, campaign metadata, and committed module registry.
//!
//! Uses `ra_core` data contracts (`ModUnitDef`, `ModWeaponDef`, `ModWarheadDef`, `ModCrateDef`,
//! `ModSuperWeaponDef`, `TriggerPersistence`) directly so `ra-lua` integrates into `ra-sim`
//! through `SimWorldBridge` with zero duplicate data models.

use std::collections::BTreeMap;

use ra_core::{
    CellCoord, ModCrateDef, ModSuperWeaponDef, ModUnitDef, ModWarheadDef, ModWeaponDef,
    SimWorldBridge, TriggerPersistence,
};

/// Lifecycle hooks supported on units, infantry, and buildings defined via `ra.define_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitHookKind {
    OnSpawn,
    OnTick,
    OnFire,
    OnDamage,
    OnDeploy,
}

/// Lifecycle hooks supported on crates defined via `ra.define_crate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrateHookKind {
    OnPickup,
}

/// Lifecycle hooks supported on superweapons defined via `ra.define_superweapon`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SuperWeaponHookKind {
    OnReady,
    OnActivate,
}

/// Event-subscription bucket hints extracted from transpiled campaign triggers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriggerSubscriptions {
    /// Subscribes to `TimerBucket` (event 13 elapsed time or event 14 mission timer expired).
    pub timer: bool,
    /// Minimum elapsed ticks for event 13 (`None` if no elapsed event).
    pub elapsed_ticks_threshold: Option<u32>,
    /// Subscribes to `LocalVarBucket` for these local variable indices.
    pub local_vars: Vec<u16>,
    /// Subscribes to `GlobalVarBucket` for these global variable indices.
    pub global_vars: Vec<u16>,
    /// Subscribes to `ObjectDestroyedBucket` (events 4/7/48).
    pub object_destroyed: bool,
    /// Subscribes to `CellEnteredBucket` (events 1/24/25).
    pub cell_entered: bool,
    /// Subscribes to `HouseTechnoBucket` (events 19/20/21/22/57/60/61/62/71..=86).
    pub house_technos: Vec<String>,
    /// Subscribes to `AnyEventBucket` (event 8 or custom polling events).
    pub any_event: bool,
}

/// Metadata for a single transpiled `[Tags]` entry inside a Lua campaign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuaTagDef {
    pub id: String,
    pub name: String,
    pub persistence: TriggerPersistence,
    pub trigger_id: String,
    pub attached_count: u32,
}

/// Metadata for a single transpiled `[Triggers]` entry inside a Lua campaign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuaTriggerMeta {
    pub id: String,
    pub name: String,
    pub house: String,
    pub disabled: bool,
    pub linked_trigger: Option<String>,
    pub subscriptions: TriggerSubscriptions,
}

/// Single step in a transpiled `[ScriptTypes]` AI squad script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LuaScriptStep {
    pub opcode: u32,
    pub param: i32,
}

/// Metadata for a transpiled `[TeamTypes]` squad template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuaTeamDef {
    pub id: String,
    pub name: String,
    pub house: String,
    pub task_force_id: String,
    pub script_id: String,
    pub waypoint: u16,
    pub droppod: bool,
}

/// Complete transpiled campaign mission definition registered via `ra.register_mission`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuaMissionDef {
    pub id: String,
    pub name: String,
    pub player: String,
    pub waypoints: BTreeMap<u16, CellCoord>,
    pub initial_local_vars: BTreeMap<u16, i32>,
    pub task_forces: BTreeMap<String, Vec<(u32, String)>>,
    pub scripts: BTreeMap<String, Vec<LuaScriptStep>>,
    pub teams: BTreeMap<String, LuaTeamDef>,
    pub tags: BTreeMap<String, LuaTagDef>,
    pub triggers: BTreeMap<String, LuaTriggerMeta>,
}

/// Registry holding all committed Lua missions and pure-Lua Mod DSL definitions.
#[derive(Clone, Debug, Default)]
pub struct LuaModRegistry {
    pub missions: BTreeMap<String, LuaMissionDef>,
    pub units: BTreeMap<String, ModUnitDef>,
    pub weapons: BTreeMap<String, ModWeaponDef>,
    pub warheads: BTreeMap<String, ModWarheadDef>,
    pub crates: BTreeMap<String, ModCrateDef>,
    pub superweapons: BTreeMap<String, ModSuperWeaponDef>,
}

impl LuaModRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pushes all currently committed Mod DSL definitions into `world` via [`SimWorldBridge`].
    pub fn sync_defs_to_world(&self, world: &mut dyn SimWorldBridge) {
        for def in self.warheads.values() {
            world.register_mod_warhead(def.clone());
        }
        for def in self.weapons.values() {
            world.register_mod_weapon(def.clone());
        }
        for def in self.units.values() {
            world.register_mod_unit(def.clone());
        }
        for def in self.crates.values() {
            world.register_mod_crate(def.clone());
        }
        for def in self.superweapons.values() {
            world.register_mod_superweapon(def.clone());
        }
    }
}
