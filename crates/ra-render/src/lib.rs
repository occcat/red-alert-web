//! 3-pass R8 palette-indexed LUT instanced renderer and Dual-Mode VXL pipeline.
//!
//! Enforces `#![forbid(unsafe_code)]`, zero production `unwrap()`/`expect()`, and
//! deterministic cross-platform rendering contracts shared across `wgpu 30` (DX12 / Vulkan /
//! Metal / WebGPU), WebGL2 (`#version 300 es`), and headless software verification.

#![forbid(unsafe_code)]

pub mod atlas;
pub mod batcher;
pub mod error;
pub mod headless;
pub mod instance;
pub mod interp;
pub mod palette;
pub mod radar;
pub mod shaders;
pub mod voxel;

pub use atlas::{
    trim_r8_sprite, AtlasRegion, R8AtlasPacker, R8SpriteInput, TrimmedR8Sprite,
    DEFAULT_ATLAS_PAGE_SIZE, DEFAULT_MAX_ATLAS_PAGES,
};
pub use batcher::{
    CameraViewport, FrameDrawBatch, RenderPass, RenderableItem, SceneBatcher, TerrainChunkGrid,
    TerrainTileSprite, DEPTH_SORT_BUCKETS, TERRAIN_CHUNK_CELLS,
};
pub use error::RenderError;
pub use headless::{HeadlessSoftwareRenderer, LaserBeamCmd, SelectionBoxCmd};
pub use instance::{
    SpriteFlags, SpriteInstance, MAX_ATLAS_LAYER, MAX_HOUSE_ID, MAX_INSTANCE_DIM, MAX_SHADE_LEVEL,
    NEUTRAL_SHADE_LEVEL,
};
pub use interp::{
    interpolate_coord_q16, interpolate_dir256_q16, interpolate_entity_pose, interpolate_i32_q16,
    EntityVisualPose, SimTickRate, SubTickInterpolator, SubTickStepResult, TacticalCamera,
};
pub use palette::{
    generate_house_remap_ramp, AmbientLightingTint, HouseColorPreset, PaletteData,
    PaletteLightingLut, HOUSE_REMAP_END, HOUSE_REMAP_START, PALETTE_ENTRIES, SHADE_LEVEL_COUNT,
};
pub use ra_core::ENGINE_VERSION;
pub use radar::{
    RadarBlip, RadarMinimapSynthesizer, RadarPing, RadarPowerState, RadarSize, RadarTerrainCell,
    RadarViewportBox, RadarVisibility,
};
pub use shaders::{
    has_balanced_delimiters, GlslEs300ShaderPair, ShaderBindingSpec, ShaderPipelineContract,
    ShaderResourceKind, VertexAttrSpec, PALETTED_INSTANCED_CONTRACT, PALETTED_INSTANCED_GLSL_ES300,
    PALETTED_INSTANCED_GLSL_ES300_FRAG, PALETTED_INSTANCED_GLSL_ES300_VERT,
    PALETTED_INSTANCED_WGSL, VOXEL_RAYMARCH_CONTRACT, VOXEL_RAYMARCH_GLSL_ES300,
    VOXEL_RAYMARCH_GLSL_ES300_FRAG, VOXEL_RAYMARCH_GLSL_ES300_VERT, VOXEL_RAYMARCH_WGSL,
};
pub use voxel::{
    bake_voxel_32_directions, bake_voxel_limbs_32_directions, build_normal_lut_vec4,
    build_westwood_normal_table, raymarch_voxel_dda, BakedVoxelAtlas32, BakedVoxelDirection,
    HvaTransform3x4, PackedVoxelHull32, Voxel3dVolumeAtlas, VoxelCell, VoxelNormalMode,
    VoxelRayInstance, VoxelRayParams, VoxelSpanVolume, VoxelVolumeRegion, BAKED_VOXEL_DIRECTIONS,
    DDA_MAX_STEPS, MAX_VOXEL_ATLAS_DIM,
};
