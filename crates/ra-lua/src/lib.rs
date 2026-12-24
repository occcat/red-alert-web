//! Sandboxed `piccolo` Lua 5.4 campaign transpiler, hot-reload host, and Mod DSL.
//!
//! Intentionally decoupled from `ra-sim`: communicates through `ra_core::SimWorldBridge`
//! and `Copy` POD blackboards (`EntityBlackboard`, `MissionBlackboard`).

#![forbid(unsafe_code)]

pub mod dsl;
pub mod error;
pub mod preflight;
pub mod sandbox;
pub mod scheduler;
pub mod transpiler;

pub use dsl::{
    CrateHookKind, LuaMissionDef, LuaModRegistry, LuaScriptStep, LuaTagDef, LuaTeamDef,
    LuaTriggerMeta, SuperWeaponHookKind, TriggerSubscriptions, UnitHookKind,
};
pub use error::SandboxError;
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
