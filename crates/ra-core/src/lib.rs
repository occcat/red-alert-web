//! Deterministic `no_std + alloc` engine foundation (populated in Commit 2).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

/// Workspace semantic version marker.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
