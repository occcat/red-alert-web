//! Deterministic zero-import `getrandom` shim crate (populated in Commit 2).

#![no_std]

/// Marker function called by dependents so the linker retains `wasm32` custom symbols.
#[inline(always)]
pub fn ensure_linked() {}
