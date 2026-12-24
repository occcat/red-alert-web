//! Structured error types for sandboxed Lua compilation, pre-flight auditing, and execution.

use std::fmt;

/// Error returned by `LuaSandbox`, `preflight_validate_untrusted_lua`, or campaign scheduling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxError {
    /// Lua 5.4 syntax or bytecode compilation failure.
    Syntax(String),
    /// Deterministic Lua runtime error raised by user/campaign code.
    Runtime(String),
    /// Attempted write to a frozen proxy table (`_ENV`/`_G`/`ra`/`math`/`string`/`table`/`ctx`)
    /// or non-deterministic mutation.
    DeterminismViolation(String),
    /// Hook, trigger, or load script exceeded its stepped fuel allocation.
    FuelExhausted { fuel_used: i32 },
    /// Lua GC heap exceeded `SandboxConfig::max_memory_bytes` or `string.rep` cap.
    MemoryLimitExceeded { mem_bytes: usize },
    /// Layer-4 remote pack Lua pre-flight audit rejected untrusted bytes.
    PreflightRejected { path: String, reason: String },
    /// Referenced mission ID is not loaded in the sandbox registry.
    UnknownMission(String),
    /// Referenced pure-Lua unit/infantry/building ID is not loaded.
    UnknownUnit(String),
    /// Referenced pure-Lua crate ID is not loaded.
    UnknownCrate(String),
    /// Referenced pure-Lua superweapon ID is not loaded.
    UnknownSuperWeapon(String),
    /// Script yielded outside a host-initiated synchronous bridge callback.
    UnexpectedYield,
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(msg) => write!(f, "Lua syntax error: {msg}"),
            Self::Runtime(msg) => write!(f, "Lua runtime error: {msg}"),
            Self::DeterminismViolation(msg) => write!(f, "DETERMINISM_VIOLATION: {msg}"),
            Self::FuelExhausted { fuel_used } => {
                write!(f, "Lua execution exhausted fuel budget ({fuel_used})")
            }
            Self::MemoryLimitExceeded { mem_bytes } => {
                write!(f, "Lua GC heap limit exceeded ({mem_bytes} bytes)")
            }
            Self::PreflightRejected { path, reason } => {
                write!(f, "Lua preflight rejected '{path}': {reason}")
            }
            Self::UnknownMission(id) => write!(f, "unknown Lua mission '{id}'"),
            Self::UnknownUnit(id) => write!(f, "unknown Lua unit '{id}'"),
            Self::UnknownCrate(id) => write!(f, "unknown Lua crate '{id}'"),
            Self::UnknownSuperWeapon(id) => write!(f, "unknown Lua superweapon '{id}'"),
            Self::UnexpectedYield => write!(f, "unexpected Lua coroutine yield"),
        }
    }
}

impl std::error::Error for SandboxError {}
