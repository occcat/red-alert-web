//! Sandboxed `piccolo` Lua 5.4 campaign transpiler, hot-reload host, and Mod DSL.
//!
//! Intentionally decoupled from `ra-sim`: communicates through `ra_core::SimWorldBridge`
//! and `Copy` POD blackboards (`EntityBlackboard`, `MissionBlackboard`).

#![forbid(unsafe_code)]

pub use ra_core::ENGINE_VERSION;
