//! Bit-exact `no_std + alloc` deterministic engine foundation for Red Alert Web.
//!
//! Enforces `#![forbid(unsafe_code)]` and zero floating-point simulation logic so
//! `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`,
//! and `wasm32-unknown-unknown` produce identical state hashes on every tick.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod contracts;
pub mod coord;
pub mod fixed;
pub mod hash;
pub mod id;
pub mod rng;
pub mod vfs;

pub use contracts::{
    EntityBlackboard, MissionBlackboard, MissionOutcome, ModCrateDef, ModSuperWeaponDef,
    ModUnitDef, ModWarheadDef, ModWeaponDef, SimAction, SimWorldBridge, TriggerPersistence,
};
pub use coord::{
    screen_px_to_world, world_to_screen_px, CellCoord, CoordStruct, ScreenPx, BRIDGE_HEIGHT,
    CELL_HEIGHT, ISO_LEVEL_PX, ISO_TILE_HEIGHT, ISO_TILE_WIDTH, LEPTONS_PER_CELL, LEVEL_HEIGHT,
};
pub use fixed::{
    atan2_dir256, isqrt_u128, isqrt_u64, lerp_angle_256, lerp_i32, turn_towards_dir256, Dir256,
    COS_LUT_256, I32F32, SIN_LUT_256,
};
pub use hash::{
    blake3_256, classic_td_mix_hash, fnv1a32, fnv1a64, mix_crc32, to_hex_lower, Blake3Hasher,
    Fnv1a64,
};
pub use id::{EditionId, GenerationalId};
pub use rng::{SimRng, VisualRng, WestwoodRng, WESTWOOD_RNG_TABLE_LEN};
pub use vfs::{normalize_vfs_key, sanitize_vfs_path, MemoryVfs, VfsError};

/// Workspace semantic version marker.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Ensures `ra-wasm-rng` symbols are linked on `wasm32-unknown-unknown`.
#[inline(always)]
pub fn init_platform() {
    #[cfg(target_arch = "wasm32")]
    ra_wasm_rng::ensure_linked();
}
