//! Layer-4 untrusted Lua pre-flight auditor integrating `ra-lua` with `ra-cas::security`.
//!
//! Rejects precompiled binary Lua bytecode (`\x1bLua`), NUL bytes, oversized payloads,
//! forbidden capability/non-determinism tokens, and syntax errors inside an isolated
//! `piccolo 0.3.3` compilation pass before any untrusted script touches the live VM.

use piccolo::{Closure, Lua, Table};
use ra_cas::{CasError, CasResult, LuaPreflightValidator};

use crate::error::SandboxError;

/// Default maximum source byte length accepted for a single untrusted Lua module (`1 MiB`).
pub const DEFAULT_MAX_PREFLIGHT_SOURCE_BYTES: usize = 1024 * 1024;
/// Default maximum GC heap bytes allowed while compiling a single untrusted module (`2 MiB`).
pub const DEFAULT_MAX_PREFLIGHT_MEMORY_BYTES: usize = 2 * 1024 * 1024;

const FORBIDDEN_UNTRUSTED_TOKENS: [&str; 17] = [
    "os.",
    "io.",
    "package.",
    "debug.",
    "dofile",
    "loadfile",
    "loadstring",
    "require",
    "setfenv",
    "getfenv",
    "collectgarbage",
    "rawset",
    "setmetatable",
    "math.random",
    "math.randomseed",
    "rawget(_G",
    "_G[",
];

/// Validates untrusted UTF-8 Lua source text (bytecode guard, token audit, and isolated
/// `piccolo 0.3.3` syntax/memory compile check).
pub fn preflight_validate_untrusted_lua(source: &str) -> Result<(), SandboxError> {
    preflight_validate_untrusted_lua_bytes("<inline.lua>", source.as_bytes())
}

/// Validates untrusted Lua module bytes for a logical VFS path.
pub fn preflight_validate_untrusted_lua_bytes(
    logical_path: &str,
    source: &[u8],
) -> Result<(), SandboxError> {
    preflight_validate_with_limits(
        logical_path,
        source,
        DEFAULT_MAX_PREFLIGHT_SOURCE_BYTES,
        DEFAULT_MAX_PREFLIGHT_MEMORY_BYTES,
    )
}

/// Validates untrusted Lua module bytes with explicit source-size and compile-memory limits.
pub fn preflight_validate_with_limits(
    logical_path: &str,
    source: &[u8],
    max_source_bytes: usize,
    max_compile_memory_bytes: usize,
) -> Result<(), SandboxError> {
    #[cfg(target_arch = "wasm32")]
    ra_wasm_rng::ensure_linked();

    if source.len() > max_source_bytes {
        return Err(SandboxError::PreflightRejected {
            path: logical_path.to_owned(),
            reason: format!(
                "source length {} exceeds preflight cap {} bytes",
                source.len(),
                max_source_bytes
            ),
        });
    }
    if source.starts_with(b"\x1bLua") {
        return Err(SandboxError::PreflightRejected {
            path: logical_path.to_owned(),
            reason: "precompiled Lua bytecode is forbidden".to_owned(),
        });
    }
    if source.contains(&0) {
        return Err(SandboxError::PreflightRejected {
            path: logical_path.to_owned(),
            reason: "NUL byte is forbidden in Lua source".to_owned(),
        });
    }
    let text = std::str::from_utf8(source).map_err(|e| SandboxError::PreflightRejected {
        path: logical_path.to_owned(),
        reason: format!("invalid UTF-8 Lua source: {e}"),
    })?;
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);

    for token in FORBIDDEN_UNTRUSTED_TOKENS {
        if contains_lua_token(stripped, token) {
            return Err(SandboxError::PreflightRejected {
                path: logical_path.to_owned(),
                reason: format!("forbidden sandbox escape or non-deterministic token '{token}'"),
            });
        }
    }

    // Isolated piccolo 0.3.3 compile check (does NOT execute untrusted code).
    let mut probe_lua = Lua::core();
    let compile_res = probe_lua.try_enter(|ctx| {
        let empty_env = Table::new(&ctx);
        Closure::load_with_env(ctx, Some(logical_path), stripped.as_bytes(), empty_env)?;
        Ok(())
    });
    if let Err(err) = compile_res {
        return Err(SandboxError::PreflightRejected {
            path: logical_path.to_owned(),
            reason: format!("Lua 5.4 syntax/compile error: {err}"),
        });
    }
    let mem = probe_lua.total_memory();
    if mem > max_compile_memory_bytes {
        return Err(SandboxError::PreflightRejected {
            path: logical_path.to_owned(),
            reason: format!(
                "compiled chunk memory {mem} exceeds preflight cap {max_compile_memory_bytes}"
            ),
        });
    }

    Ok(())
}

/// Checks whether `source` contains `token` outside simple identifier substrings.
fn contains_lua_token(source: &str, token: &str) -> bool {
    let bytes = source.as_bytes();
    let t_bytes = token.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = source[start..].find(token) {
        let idx = start + rel;
        let left_ok = idx == 0 || !is_ident_char(bytes[idx - 1]);
        let right_idx = idx + t_bytes.len();
        let right_ok = right_idx >= bytes.len()
            || !is_ident_char(t_bytes[t_bytes.len() - 1])
            || !is_ident_char(bytes[right_idx]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

#[inline]
fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `ra-cas` Layer-4 [`LuaPreflightValidator`] implementation backed by `piccolo 0.3.3`.
#[derive(Clone, Copy, Debug)]
pub struct PiccoloLuaPreflight {
    pub max_source_bytes: usize,
    pub max_compile_memory_bytes: usize,
}

impl Default for PiccoloLuaPreflight {
    fn default() -> Self {
        Self {
            max_source_bytes: DEFAULT_MAX_PREFLIGHT_SOURCE_BYTES,
            max_compile_memory_bytes: DEFAULT_MAX_PREFLIGHT_MEMORY_BYTES,
        }
    }
}

impl LuaPreflightValidator for PiccoloLuaPreflight {
    fn validate_lua(&self, logical_path: &str, source: &[u8]) -> CasResult<()> {
        preflight_validate_with_limits(
            logical_path,
            source,
            self.max_source_bytes,
            self.max_compile_memory_bytes,
        )
        .map_err(|err| CasError::LuaPreflightRejected {
            path: logical_path.to_owned(),
            reason: err.to_string(),
        })
    }
}
