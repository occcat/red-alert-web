//! 64-byte aligned deterministic SoA ECS, 11 inline Westwood/RA2/YR/MO locomotors +
//! `PiggybackStack`, 4-edition economy/combat, native Ares/Phobos mechanics, and
//! `SimWorldBridge` integration.

#![forbid(unsafe_code)]

pub mod aligned;
pub mod combat;
pub mod economy;
pub mod ecs;
pub mod locomotor;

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
pub use locomotor::{
    step_unit_locomotor, step_vector_leptons, CellReservations, LocoId, LocomotorState,
    LocomotorTickOutcome, PiggybackStack,
};
pub use ra_core::ENGINE_VERSION;
