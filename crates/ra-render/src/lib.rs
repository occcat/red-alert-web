//! 3-pass R8 palette-indexed LUT instanced renderer and Dual-Mode VXL pipeline.
//!
//! Enforces `#![forbid(unsafe_code)]`, zero production `unwrap()`/`expect()`, and
//! deterministic cross-platform rendering contracts shared across `wgpu 30` (DX12 / Vulkan /
//! Metal / WebGPU), WebGL2 (`#version 300 es`), and headless software verification.

#![forbid(unsafe_code)]

pub mod atlas;
pub mod batcher;
pub mod error;
pub mod instance;
pub mod palette;

pub use atlas::{
    trim_r8_sprite, AtlasRegion, R8AtlasPacker, R8SpriteInput, TrimmedR8Sprite,
    DEFAULT_ATLAS_PAGE_SIZE, DEFAULT_MAX_ATLAS_PAGES,
};
pub use batcher::{
    CameraViewport, FrameDrawBatch, RenderPass, RenderableItem, SceneBatcher, TerrainChunkGrid,
    TerrainTileSprite, DEPTH_SORT_BUCKETS, TERRAIN_CHUNK_CELLS,
};
pub use error::RenderError;
pub use instance::{
    SpriteFlags, SpriteInstance, MAX_ATLAS_LAYER, MAX_HOUSE_ID, MAX_INSTANCE_DIM, MAX_SHADE_LEVEL,
    NEUTRAL_SHADE_LEVEL,
};
pub use palette::{
    generate_house_remap_ramp, AmbientLightingTint, HouseColorPreset, PaletteData,
    PaletteLightingLut, HOUSE_REMAP_END, HOUSE_REMAP_START, PALETTE_ENTRIES, SHADE_LEVEL_COUNT,
};
pub use ra_core::ENGINE_VERSION;
