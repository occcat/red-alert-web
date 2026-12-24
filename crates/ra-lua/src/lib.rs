//! Sandboxed `piccolo` Lua 5.4 campaign transpiler, hot-reload host, and Mod DSL.
//!
//! Intentionally decoupled from `ra-sim`: communicates through `ra_core::SimWorldBridge`
//! and `Copy` POD blackboards (`EntityBlackboard`, `MissionBlackboard`).

#![forbid(unsafe_code)]

pub mod dsl;
pub mod error;
pub mod preflight;
pub mod sandbox;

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
