//! Dual-Mode `.VXL` / `.HVA` GPU voxel pipeline:
//!
//! - **Mode A (`bake_voxel_32_directions`)**: Pure-Rust deterministic isometric software baker
//!   projecting any `RG8` (`[palette_idx, normal_idx]`) 3D voxel volume + 256-entry Westwood normal
//!   table + directional sun light vector into 32 crisp `R8` directional hull sprites and ground
//!   shadow masks for 0-extra-draw-call instancing via `R8AtlasPacker`.
//! - **Mode B (`Voxel3dVolumeAtlas` + `VoxelRayInstance` 32 B `Pod`)**: Packs dynamic rotating
//!   turrets, `.HVA` recoiling barrels, slope-tilted hulls, and banking Kirov/aircraft into
//!   `RG8UI` 3D volume slices (`r = palette_idx, g = normal_idx`) for real-time 3D Amanatides-Woo
//!   DDA GPU raymarching (with a pure-Rust reference DDA sampler for headless testing).

use bytemuck::{Pod, Zeroable};
use ra_core::{Dir256, COS_LUT_256, SIN_LUT_256};

use crate::atlas::{AtlasRegion, R8AtlasPacker};
use crate::error::RenderError;
use crate::instance::{SpriteFlags, MAX_HOUSE_ID, MAX_SHADE_LEVEL};

/// Number of pre-baked directional hull sprites (matches `Dir256::to_facing_32()`).
pub const BAKED_VOXEL_DIRECTIONS: usize = 32;
/// Maximum 10-bit coordinate inside a `Voxel3dVolumeAtlas` (`0..=1023`).
pub const MAX_VOXEL_ATLAS_DIM: u16 = 1023;
/// Maximum Amanatides-Woo DDA stepping iterations per ray.
pub const DDA_MAX_STEPS: usize = 96;

/// Authentic Westwood 36-entry Tiberian Sun voxel normal table.
const TS_36_NORMALS: [[f32; 3]; 36] = [
    [0.671214, 0.198492, -0.714194],
    [0.269643, 0.584394, -0.765360],
    [-0.040546, 0.096988, -0.994459],
    [-0.572428, -0.091914, -0.814787],
    [-0.171401, -0.572710, -0.801639],
    [0.362557, -0.302999, -0.881331],
    [0.810347, -0.348972, -0.470698],
    [0.103962, 0.938672, -0.328767],
    [-0.324047, 0.587669, -0.741376],
    [-0.800865, 0.340461, -0.492647],
    [-0.665498, -0.590147, -0.456989],
    [0.314767, -0.803002, -0.506073],
    [0.972629, 0.151076, -0.176550],
    [0.680291, 0.684236, -0.262727],
    [-0.520079, 0.827777, -0.210483],
    [-0.961644, -0.179001, -0.207847],
    [-0.262714, -0.937451, -0.228401],
    [0.219707, -0.971301, 0.091125],
    [0.923808, -0.229975, 0.306087],
    [-0.082489, 0.970660, 0.225866],
    [-0.591798, 0.696790, 0.405289],
    [-0.925296, 0.366601, 0.097111],
    [-0.705051, -0.687775, 0.172828],
    [0.732400, -0.680367, -0.026305],
    [0.855162, 0.374582, 0.358311],
    [0.473006, 0.836480, 0.276705],
    [-0.097617, 0.654112, 0.750072],
    [-0.904124, -0.153725, 0.398658],
    [-0.211916, -0.858090, 0.467732],
    [0.500227, -0.674408, 0.543091],
    [0.584539, -0.110249, 0.803841],
    [0.437373, 0.454644, 0.775889],
    [-0.042441, 0.083318, 0.995619],
    [-0.596251, 0.220132, 0.772028],
    [-0.506455, -0.396977, 0.765449],
    [0.070569, -0.478474, 0.875262],
];

/// Westwood normal encoding table selector stored in `.VXL` limb footers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VoxelNormalMode {
    /// Tiberian Sun 36-normal lookup table (footer normal_mode == 2).
    TiberianSun36 = 0,
    /// Red Alert 2 / Yuri's Revenge 244-normal lookup table (footer normal_mode == 4).
    #[default]
    RedAlert2_244 = 1,
    /// Caller-supplied custom 256-entry normal table.
    CustomTable = 2,
}

impl VoxelNormalMode {
    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0x03 {
            0 => Self::TiberianSun36,
            1 => Self::RedAlert2_244,
            _ => Self::CustomTable,
        }
    }
}

/// Builds a 256-entry unit normal lookup table for CPU baking and GPU uniform upload.
pub fn build_westwood_normal_table(mode: VoxelNormalMode) -> [[f32; 3]; 256] {
    let mut table = [[0.0f32, 0.0, 1.0]; 256];
    match mode {
        VoxelNormalMode::TiberianSun36 => {
            for (i, dst) in table.iter_mut().enumerate() {
                *dst = TS_36_NORMALS[i % TS_36_NORMALS.len()];
            }
        }
        VoxelNormalMode::RedAlert2_244 | VoxelNormalMode::CustomTable => {
            // Deterministic Fibonacci-sphere unit normals for indices 0..244 (244..256 default +Z).
            const GOLDEN_ANGLE: f32 = 2.399_963_2;
            for (i, dst) in table.iter_mut().enumerate().take(244) {
                let fi = i as f32;
                let z = 1.0 - (2.0 * fi + 1.0) / 244.0;
                let r = (1.0 - z * z).max(0.0).sqrt();
                let phi = fi * GOLDEN_ANGLE;
                *dst = [r * phi.cos(), r * phi.sin(), z];
            }
        }
    }
    table
}

/// Converts a 256-entry `[f32; 3]` normal table into std140-aligned `[[f32; 4]; 256]` for GPU UBOs.
pub fn build_normal_lut_vec4(mode: VoxelNormalMode) -> [[f32; 4]; 256] {
    let raw = build_westwood_normal_table(mode);
    core::array::from_fn(|i| [raw[i][0], raw[i][1], raw[i][2], 0.0])
}

/// Single sparse voxel sample inside a `.VXL` limb.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoxelCell {
    pub x: u8,
    pub y: u8,
    pub z: u8,
    pub color: u8,
    pub normal: u8,
}

/// Row-major `3×4` `.HVA` limb affine animation matrix (`[r00,r01,r02,tx, r10,r11,r12,ty, r20,r21,r22,tz]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HvaTransform3x4 {
    pub matrix: [f32; 12],
}

impl Default for HvaTransform3x4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl HvaTransform3x4 {
    pub const IDENTITY: Self = Self {
        matrix: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
    };

    #[inline]
    pub const fn translation(tx: f32, ty: f32, tz: f32) -> Self {
        Self {
            matrix: [1.0, 0.0, 0.0, tx, 0.0, 1.0, 0.0, ty, 0.0, 0.0, 1.0, tz],
        }
    }

    #[inline]
    pub fn transform_point(self, p: [f32; 3]) -> [f32; 3] {
        let m = self.matrix;
        [
            m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
            m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
            m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
        ]
    }

    #[inline]
    pub fn transform_normal(self, n: [f32; 3]) -> [f32; 3] {
        let m = self.matrix;
        let x = m[0] * n[0] + m[1] * n[1] + m[2] * n[2];
        let y = m[4] * n[0] + m[5] * n[1] + m[6] * n[2];
        let z = m[8] * n[0] + m[9] * n[1] + m[10] * n[2];
        let len = (x * x + y * y + z * z).sqrt();
        if len > 1e-6 {
            [x / len, y / len, z / len]
        } else {
            [0.0, 0.0, 1.0]
        }
    }
}

/// Decoupled `RG8` (`[palette_idx, normal_idx]`) 3D voxel volume accepted by both Mode A and Mode B.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoxelSpanVolume {
    dims: [u8; 3],
    normal_mode: VoxelNormalMode,
    /// Dense `z * sy * sx * 2 + y * sx * 2 + x * 2` (`r = palette_idx, g = normal_idx`).
    rg8_data: Vec<u8>,
}

impl VoxelSpanVolume {
    /// Validates and wraps a dense `RG8` 3D voxel buffer (`dims[0] * dims[1] * dims[2] * 2` bytes).
    pub fn from_dense_rg8(
        dims: [u8; 3],
        normal_mode: VoxelNormalMode,
        rg8_data: Vec<u8>,
    ) -> Result<Self, RenderError> {
        let expected = (dims[0] as usize)
            .saturating_mul(dims[1] as usize)
            .saturating_mul(dims[2] as usize)
            .saturating_mul(2);
        if expected == 0 || rg8_data.len() != expected {
            return Err(RenderError::InvalidVoxelVolume {
                dims,
                actual_len: rg8_data.len(),
                expected_len: expected,
            });
        }
        Ok(Self {
            dims,
            normal_mode,
            rg8_data,
        })
    }

    /// Constructs a dense `RG8` volume from sparse `VoxelCell` entries (out-of-bounds cells ignored).
    pub fn from_voxels(
        dims: [u8; 3],
        normal_mode: VoxelNormalMode,
        voxels: &[VoxelCell],
    ) -> Result<Self, RenderError> {
        let total = (dims[0] as usize)
            .saturating_mul(dims[1] as usize)
            .saturating_mul(dims[2] as usize)
            .saturating_mul(2);
        if total == 0 {
            return Err(RenderError::InvalidVoxelVolume {
                dims,
                actual_len: 0,
                expected_len: 2,
            });
        }
        let mut rg8_data = vec![0u8; total];
        let sx = dims[0] as usize;
        let sy = dims[1] as usize;
        for &v in voxels {
            if v.x < dims[0] && v.y < dims[1] && v.z < dims[2] {
                let off = ((v.z as usize * sy + v.y as usize) * sx + v.x as usize) * 2;
                rg8_data[off] = v.color;
                rg8_data[off + 1] = v.normal;
            }
        }
        Ok(Self {
            dims,
            normal_mode,
            rg8_data,
        })
    }

    /// Builds a deterministic synthetic RA2 tank hull (`20×14×8`) with house-remap stripes (`16..=31`).
    pub fn synthetic_tank_hull() -> Self {
        let dims = [20u8, 14, 8];
        let mut voxels = Vec::new();
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                for x in 0..dims[0] {
                    let is_shell = x == 0
                        || x + 1 == dims[0]
                        || y == 0
                        || y + 1 == dims[1]
                        || z == 0
                        || z + 1 == dims[2];
                    if !is_shell {
                        continue;
                    }
                    let color = if (3..=5).contains(&y) || (8..=10).contains(&y) {
                        16 + ((x + z) % 12)
                    } else {
                        48 + (z * 3)
                    };
                    let normal = ((x as usize * 7 + y as usize * 11 + z as usize * 17) % 244) as u8;
                    voxels.push(VoxelCell {
                        x,
                        y,
                        z,
                        color,
                        normal,
                    });
                }
            }
        }
        Self {
            dims,
            normal_mode: VoxelNormalMode::RedAlert2_244,
            rg8_data: Self::pack_voxels_unchecked(dims, &voxels),
        }
    }

    /// Builds a deterministic synthetic tank turret + dual cannon barrel (`16×10×7`).
    pub fn synthetic_tank_turret() -> Self {
        let dims = [16u8, 10, 7];
        let mut voxels = Vec::new();
        // Turret housing (x in 0..9, y in 1..9, z in 0..7)
        for z in 0..dims[2] {
            for y in 1..9 {
                for x in 0..9 {
                    let color = if z >= 5 { 18 } else { 52 + z };
                    let normal = ((x as usize * 5 + y as usize * 13 + z as usize * 19) % 244) as u8;
                    voxels.push(VoxelCell {
                        x,
                        y,
                        z,
                        color,
                        normal,
                    });
                }
            }
        }
        // Dual Apocalypse-style barrels extending along +X (x in 9..16)
        for x in 9..dims[0] {
            for &y in &[3u8, 6] {
                for z in 3..5 {
                    voxels.push(VoxelCell {
                        x,
                        y,
                        z,
                        color: 64,
                        normal: 20,
                    });
                }
            }
        }
        Self {
            dims,
            normal_mode: VoxelNormalMode::RedAlert2_244,
            rg8_data: Self::pack_voxels_unchecked(dims, &voxels),
        }
    }

    fn pack_voxels_unchecked(dims: [u8; 3], voxels: &[VoxelCell]) -> Vec<u8> {
        let sx = dims[0] as usize;
        let sy = dims[1] as usize;
        let sz = dims[2] as usize;
        let mut rg8 = vec![0u8; sx * sy * sz * 2];
        for &v in voxels {
            if v.x < dims[0] && v.y < dims[1] && v.z < dims[2] {
                let off = ((v.z as usize * sy + v.y as usize) * sx + v.x as usize) * 2;
                rg8[off] = v.color;
                rg8[off + 1] = v.normal;
            }
        }
        rg8
    }

    #[inline]
    pub fn dims(&self) -> [u8; 3] {
        self.dims
    }

    #[inline]
    pub fn normal_mode(&self) -> VoxelNormalMode {
        self.normal_mode
    }

    #[inline]
    pub fn rg8_data(&self) -> &[u8] {
        &self.rg8_data
    }

    #[inline]
    pub fn sample_rg8(&self, x: u8, y: u8, z: u8) -> [u8; 2] {
        if x >= self.dims[0] || y >= self.dims[1] || z >= self.dims[2] {
            return [0, 0];
        }
        let sx = self.dims[0] as usize;
        let sy = self.dims[1] as usize;
        let off = ((z as usize * sy + y as usize) * sx + x as usize) * 2;
        [self.rg8_data[off], self.rg8_data[off + 1]]
    }

    pub fn non_empty_count(&self) -> usize {
        self.rg8_data.chunks_exact(2).filter(|c| c[0] != 0).count()
    }
}

/// One pre-baked directional hull sprite + ground shadow silhouette produced by Mode A.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakedVoxelDirection {
    /// Direction index `0..32` (`Dir256::to_facing_32()`).
    pub direction: u8,
    /// Tight-trimmed body width in pixels.
    pub width: u16,
    /// Tight-trimmed body height in pixels.
    pub height: u16,
    /// Draw offset X relative to the unit's screen center anchor.
    pub offset_x: i16,
    /// Draw offset Y relative to the unit's screen center anchor.
    pub offset_y: i16,
    /// Tight-trimmed `R8` palette-indexed body pixels (`width * height`).
    pub r8_pixels: Vec<u8>,
    /// Per-pixel directional lighting shade (`0..=31`, aligned with `r8_pixels`).
    pub shade_pixels: Vec<u8>,
    /// Representative mean shade level (`0..=31`) for single-channel `R8` instancing.
    pub average_shade: u8,
    /// Tight-trimmed ground shadow mask width in pixels.
    pub shadow_width: u16,
    /// Tight-trimmed ground shadow mask height in pixels.
    pub shadow_height: u16,
    /// Ground shadow offset X relative to the unit's screen center anchor.
    pub shadow_offset_x: i16,
    /// Ground shadow offset Y relative to the unit's screen center anchor.
    pub shadow_offset_y: i16,
    /// Tight-trimmed binary ground shadow mask (`0` = transparent, `1` = shadow pixel).
    pub shadow_mask: Vec<u8>,
}

/// Packed `R8AtlasPacker` handles for all 32 pre-baked hull directions + shadows (0 extra draw calls!).
#[derive(Clone, Copy, Debug)]
pub struct PackedVoxelHull32 {
    pub body_regions: [AtlasRegion; BAKED_VOXEL_DIRECTIONS],
    pub shadow_regions: [AtlasRegion; BAKED_VOXEL_DIRECTIONS],
    pub average_shades: [u8; BAKED_VOXEL_DIRECTIONS],
}

impl PackedVoxelHull32 {
    #[inline]
    pub const fn for_dir256(&self, dir: Dir256) -> (AtlasRegion, AtlasRegion, u8) {
        let idx = (dir.to_facing_32() as usize) & 31;
        (
            self.body_regions[idx],
            self.shadow_regions[idx],
            self.average_shades[idx],
        )
    }
}

/// Complete 32-direction Mode A baked voxel hull & shadow atlas.
#[derive(Clone, Debug)]
pub struct BakedVoxelAtlas32 {
    pub tile_px: u16,
    pub directions: Vec<BakedVoxelDirection>,
}

impl BakedVoxelAtlas32 {
    #[inline]
    pub fn for_dir256(&self, dir: Dir256) -> &BakedVoxelDirection {
        let idx = (dir.to_facing_32() as usize) % self.directions.len().max(1);
        &self.directions[idx]
    }

    /// Uploads all 32 baked hull directions and shadow masks directly into an `R8AtlasPacker`.
    pub fn pack_into_r8_atlas(
        &self,
        packer: &mut R8AtlasPacker,
        frame_index: u64,
    ) -> Result<PackedVoxelHull32, RenderError> {
        let mut body_regions = [AtlasRegion::EMPTY; BAKED_VOXEL_DIRECTIONS];
        let mut shadow_regions = [AtlasRegion::EMPTY; BAKED_VOXEL_DIRECTIONS];
        let mut average_shades = [16u8; BAKED_VOXEL_DIRECTIONS];

        for (i, dir) in self
            .directions
            .iter()
            .enumerate()
            .take(BAKED_VOXEL_DIRECTIONS)
        {
            body_regions[i] = packer.pack_raw(
                dir.width,
                dir.height,
                dir.offset_x,
                dir.offset_y,
                &dir.r8_pixels,
                frame_index,
            )?;
            shadow_regions[i] = packer.pack_raw(
                dir.shadow_width,
                dir.shadow_height,
                dir.shadow_offset_x,
                dir.shadow_offset_y,
                &dir.shadow_mask,
                frame_index,
            )?;
            average_shades[i] = dir.average_shade;
        }

        Ok(PackedVoxelHull32 {
            body_regions,
            shadow_regions,
            average_shades,
        })
    }
}

/// Mode A deterministic pure-Rust isometric voxel baker for a single `VoxelSpanVolume`.
///
/// Projects `volume` across all 32 discrete Westwood headings (`Dir256` steps of `8`) using
/// fixed-point `SIN_LUT_256`/`COS_LUT_256` trigonometric tables, `normal_table`, and `sun_dir`
/// into tight-trimmed `R8` sprites and ground shadow masks.
pub fn bake_voxel_32_directions(
    volume: &VoxelSpanVolume,
    normal_table: &[[f32; 3]; 256],
    sun_dir: [f32; 3],
    tile_px: u16,
) -> Result<BakedVoxelAtlas32, RenderError> {
    bake_voxel_limbs_32_directions(
        &[(volume, HvaTransform3x4::IDENTITY)],
        normal_table,
        sun_dir,
        tile_px,
    )
}

/// Mode A deterministic pure-Rust isometric voxel baker for multi-limb `.VXL` + `.HVA` assemblies.
pub fn bake_voxel_limbs_32_directions(
    limbs: &[(&VoxelSpanVolume, HvaTransform3x4)],
    normal_table: &[[f32; 3]; 256],
    sun_dir: [f32; 3],
    tile_px: u16,
) -> Result<BakedVoxelAtlas32, RenderError> {
    if !(8..=512).contains(&tile_px) {
        return Err(RenderError::InvalidSurfaceDimensions {
            width: tile_px as u32,
            height: tile_px as u32,
        });
    }

    // Normalize sun vector and convert to deterministic Q14 fixed-point (`16384 = 1.0`).
    let sun_len =
        (sun_dir[0] * sun_dir[0] + sun_dir[1] * sun_dir[1] + sun_dir[2] * sun_dir[2]).sqrt();
    let sun_unit = if sun_len > 1e-6 {
        [
            sun_dir[0] / sun_len,
            sun_dir[1] / sun_len,
            sun_dir[2] / sun_len,
        ]
    } else {
        [0.577_350_3, -0.577_350_3, 0.577_350_3]
    };
    let sun_q14 = [
        (sun_unit[0] * 16384.0).round() as i32,
        (sun_unit[1] * 16384.0).round() as i32,
        (sun_unit[2] * 16384.0).round() as i32,
    ];
    let shadow_sun_z = sun_q14[2].max(4096);

    let normals_q14: [[i32; 3]; 256] = core::array::from_fn(|i| {
        let n = normal_table[i];
        [
            (n[0] * 16384.0).round() as i32,
            (n[1] * 16384.0).round() as i32,
            (n[2] * 16384.0).round() as i32,
        ]
    });

    // Isometric 2:1 projection constants in Q14 (`16384 = 1.0`).
    const ISO_X_Q14: i64 = 11585; // 1 / sqrt(2)
    const ISO_Y_Q14: i64 = 5793; // 0.5 / sqrt(2)
    const ISO_Z_Q14: i64 = 14189; // sqrt(3) / 2

    let tile = tile_px as usize;
    let half_px = (tile_px as i32) / 2;
    let half_q4 = (half_px as i64) << 4;

    let mut zbuf = vec![i64::MIN; tile * tile];
    let mut r8_buf = vec![0u8; tile * tile];
    let mut shade_buf = vec![0u8; tile * tile];
    let mut shadow_buf = vec![0u8; tile * tile];
    let mut directions = Vec::with_capacity(BAKED_VOXEL_DIRECTIONS);

    // Pre-transform sparse voxels across all limbs into shared model Q4 coordinates once.
    struct PreVoxel {
        x_q4: i64,
        y_q4: i64,
        z_q4: i64,
        color: u8,
        normal_q14: [i32; 3],
    }

    let mut pre_voxels = Vec::new();
    let mut min_z_q4 = i64::MAX;

    for &(vol, xform) in limbs {
        let [sx, sy, sz] = vol.dims();
        let cx = sx as f32 * 0.5;
        let cy = sy as f32 * 0.5;
        let cz = sz as f32 * 0.5;
        let sx_u = sx as usize;
        let sy_u = sy as usize;
        let data = vol.rg8_data();

        for z in 0..sz {
            for y in 0..sy {
                for x in 0..sx {
                    let off = ((z as usize * sy_u + y as usize) * sx_u + x as usize) * 2;
                    let color = data[off];
                    if color == 0 {
                        continue;
                    }
                    let normal_idx = data[off + 1];
                    let p = xform.transform_point([x as f32 - cx, y as f32 - cy, z as f32 - cz]);
                    let x_q4 = (p[0] * 16.0).round() as i64;
                    let y_q4 = (p[1] * 16.0).round() as i64;
                    let z_q4 = (p[2] * 16.0).round() as i64;
                    min_z_q4 = min_z_q4.min(z_q4);

                    let n_q14 = if xform == HvaTransform3x4::IDENTITY {
                        normals_q14[normal_idx as usize]
                    } else {
                        let tn = xform.transform_normal(normal_table[normal_idx as usize]);
                        [
                            (tn[0] * 16384.0).round() as i32,
                            (tn[1] * 16384.0).round() as i32,
                            (tn[2] * 16384.0).round() as i32,
                        ]
                    };

                    pre_voxels.push(PreVoxel {
                        x_q4,
                        y_q4,
                        z_q4,
                        color,
                        normal_q14: n_q14,
                    });
                }
            }
        }
    }
    if min_z_q4 == i64::MAX {
        min_z_q4 = 0;
    }

    for dir_idx in 0..BAKED_VOXEL_DIRECTIONS {
        zbuf.fill(i64::MIN);
        r8_buf.fill(0);
        shade_buf.fill(0);
        shadow_buf.fill(0);

        let dir256 = (dir_idx * 8) & 255;
        let sin_q14 = SIN_LUT_256[dir256].to_raw() >> 18;
        let cos_q14 = COS_LUT_256[dir256].to_raw() >> 18;

        for v in &pre_voxels {
            let rx = (v.x_q4 * cos_q14 - v.y_q4 * sin_q14) >> 14;
            let ry = (v.x_q4 * sin_q14 + v.y_q4 * cos_q14) >> 14;
            let rz = v.z_q4;

            // Body isometric projection
            let sx = ((half_q4 + (((rx - ry) * ISO_X_Q14) >> 14) + 8) >> 4) as i32;
            let sy =
                ((half_q4 + ((((rx + ry) * ISO_Y_Q14) - (rz * ISO_Z_Q14)) >> 14) + 8) >> 4) as i32;
            let depth = rx + ry + ((rz * 3) >> 1);

            if sx >= 0 && sx < tile_px as i32 && sy >= 0 && sy < tile_px as i32 {
                let p = (sy as usize) * tile + (sx as usize);
                if depth >= zbuf[p] {
                    zbuf[p] = depth;
                    let nx = v.normal_q14[0] as i64;
                    let ny = v.normal_q14[1] as i64;
                    let nz = v.normal_q14[2] as i64;
                    let nrx = (nx * cos_q14 - ny * sin_q14) >> 14;
                    let nry = (nx * sin_q14 + ny * cos_q14) >> 14;
                    let ndl_q14 = ((nrx * sun_q14[0] as i64
                        + nry * sun_q14[1] as i64
                        + nz * sun_q14[2] as i64)
                        >> 14)
                        .clamp(-16384, 16384);
                    let shade = (((ndl_q14 + 16384) * 31 + 16384) / 32768).clamp(0, 31) as u8;
                    r8_buf[p] = v.color;
                    shade_buf[p] = shade;
                }
            }

            // Projected ground shadow onto `z = min_z_q4`
            let dz = (rz - min_z_q4).max(0);
            let sh_x = rx - (dz * sun_q14[0] as i64) / (shadow_sun_z as i64);
            let sh_y = ry - (dz * sun_q14[1] as i64) / (shadow_sun_z as i64);
            let sh_sx = ((half_q4 + (((sh_x - sh_y) * ISO_X_Q14) >> 14) + 8) >> 4) as i32;
            let sh_sy =
                ((half_q4 + ((((sh_x + sh_y) * ISO_Y_Q14) - (min_z_q4 * ISO_Z_Q14)) >> 14) + 8)
                    >> 4) as i32;
            if sh_sx >= 0 && sh_sx < tile_px as i32 && sh_sy >= 0 && sh_sy < tile_px as i32 {
                shadow_buf[(sh_sy as usize) * tile + (sh_sx as usize)] = 1;
            }
        }

        let (bw, bh, bx, by, r8_pixels, shade_pixels, avg_shade) =
            trim_baked_pair(&r8_buf, &shade_buf, tile, half_px);
        let (sw, sh, sx_off, sy_off, shadow_mask) = trim_baked_mask(&shadow_buf, tile, half_px);

        directions.push(BakedVoxelDirection {
            direction: dir_idx as u8,
            width: bw,
            height: bh,
            offset_x: bx,
            offset_y: by,
            r8_pixels,
            shade_pixels,
            average_shade: avg_shade,
            shadow_width: sw,
            shadow_height: sh,
            shadow_offset_x: sx_off,
            shadow_offset_y: sy_off,
            shadow_mask,
        });
    }

    Ok(BakedVoxelAtlas32 {
        tile_px,
        directions,
    })
}

fn trim_baked_pair(
    r8: &[u8],
    shade: &[u8],
    tile: usize,
    half_px: i32,
) -> (u16, u16, i16, i16, Vec<u8>, Vec<u8>, u8) {
    let mut min_x = tile;
    let mut min_y = tile;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut shade_sum = 0u64;
    let mut count = 0u64;

    for y in 0..tile {
        for x in 0..tile {
            let p = y * tile + x;
            if r8[p] != 0 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                shade_sum += shade[p] as u64;
                count += 1;
            }
        }
    }

    if count == 0 {
        return (0, 0, 0, 0, Vec::new(), Vec::new(), 16);
    }

    let w = max_x - min_x + 1;
    let h = max_y - min_y + 1;
    let mut out_r8 = Vec::with_capacity(w * h);
    let mut out_shade = Vec::with_capacity(w * h);
    for y in min_y..=max_y {
        let start = y * tile + min_x;
        out_r8.extend_from_slice(&r8[start..start + w]);
        out_shade.extend_from_slice(&shade[start..start + w]);
    }
    let avg_shade = ((shade_sum + count / 2) / count).min(31) as u8;
    (
        w as u16,
        h as u16,
        (min_x as i32 - half_px) as i16,
        (min_y as i32 - half_px) as i16,
        out_r8,
        out_shade,
        avg_shade,
    )
}

fn trim_baked_mask(mask: &[u8], tile: usize, half_px: i32) -> (u16, u16, i16, i16, Vec<u8>) {
    let mut min_x = tile;
    let mut min_y = tile;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut any = false;

    for y in 0..tile {
        for x in 0..tile {
            if mask[y * tile + x] != 0 {
                any = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if !any {
        return (0, 0, 0, 0, Vec::new());
    }
    let w = max_x - min_x + 1;
    let h = max_y - min_y + 1;
    let mut out = Vec::with_capacity(w * h);
    for y in min_y..=max_y {
        let start = y * tile + min_x;
        out.extend_from_slice(&mask[start..start + w]);
    }
    (
        w as u16,
        h as u16,
        (min_x as i32 - half_px) as i16,
        (min_y as i32 - half_px) as i16,
        out,
    )
}

/// Allocated 3D sub-volume inside a `Voxel3dVolumeAtlas` (`RG8UI` 3D texture).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoxelVolumeRegion {
    pub origin: [u16; 3],
    pub dims: [u8; 3],
    pub normal_mode: VoxelNormalMode,
}

/// Compact 32-byte GPU instance record for Mode B real-time 3D Amanatides-Woo DDA voxel raymarching.
///
/// Encodes billboard rect, 3D `RG8UI` atlas origin/dimensions, `.HVA` barrel recoil and local
/// pivot offset, continuous `yaw` (`Dir256`), `pitch` (terrain slope tilt), `roll` (Kirov/aircraft
/// bank), scale, palette/house/shade/flags (identical bit packing to `SpriteInstance`), and depth.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct VoxelRayInstance {
    /// Camera-relative top-left screen coordinates `(x, y)` of the raymarch billboard quad.
    pub screen_xy: [i16; 2],
    /// Billboard pixel dimensions `(width, height)`.
    pub screen_wh: [u16; 2],
    /// Packed `origin_x(10b) | origin_y(10b) << 10 | origin_z(10b) << 20 | normal_mode(2b) << 30`.
    pub atlas_origin_packed: u32,
    /// Packed `dim_x(8b) | dim_y(8b) << 8 | dim_z(8b) << 16 | recoil_q4(i8 as u8) << 24`.
    pub volume_dims_recoil: u32,
    /// Packed `yaw(u8 Dir256) | pitch(i8) << 8 | roll(i8) << 16 | scale_q4(u8, 16=1.0x) << 24`.
    pub yaw_pitch_roll_scale: u32,
    /// `.HVA` limb pivot offset `[tx, ty, tz]` in voxel units + `ext_flags`.
    pub pivot_offset_xyz_ext: [i8; 4],
    /// Identical contract to `SpriteInstance`: `pal(8b) | house(5b) | shade(5b) | flags(14b)`.
    pub pal_house_shade_flags: u32,
    /// Isometric depth key / elevation bias for sorting & depth placement.
    pub depth_bias_z: i32,
}

const _: () = assert!(core::mem::size_of::<VoxelRayInstance>() == 32);
const _: () = assert!(core::mem::align_of::<VoxelRayInstance>() == 4);

/// High-level input descriptor for constructing a 32-byte `VoxelRayInstance`.
#[derive(Clone, Copy, Debug)]
pub struct VoxelRayParams {
    pub screen_xy: [i16; 2],
    pub screen_wh: [u16; 2],
    pub region: VoxelVolumeRegion,
    /// Barrel recoil shift along local `-X` in quarter-voxel Q4 units (`-128..=127`, `16 = 1 voxel`).
    pub recoil_q4: i8,
    /// Continuous 256-step heading (`Dir256`).
    pub yaw: Dir256,
    /// Slope pitch angle in 256-step units (`-128..=127`, `64 = +90 deg`).
    pub pitch: i8,
    /// Aircraft/Kirov banking roll in 256-step units (`-128..=127`).
    pub roll: i8,
    /// Voxel-to-screen scale in Q4 (`16 = 1.0x`, `24 = 1.5x`).
    pub scale_q4: u8,
    /// `.HVA` local limb pivot offset `[tx, ty, tz]` in voxels.
    pub pivot_offset: [i8; 3],
    pub palette_id: u8,
    pub house_id: u8,
    pub shade_level: u8,
    pub flags: SpriteFlags,
    pub depth_bias_z: i32,
}

impl VoxelRayInstance {
    #[inline]
    pub const fn pack(p: VoxelRayParams) -> Self {
        let ox = (p.region.origin[0] & MAX_VOXEL_ATLAS_DIM) as u32;
        let oy = (p.region.origin[1] & MAX_VOXEL_ATLAS_DIM) as u32;
        let oz = (p.region.origin[2] & MAX_VOXEL_ATLAS_DIM) as u32;
        let nm = (p.region.normal_mode as u32) & 0x03;
        let atlas_origin_packed = ox | (oy << 10) | (oz << 20) | (nm << 30);

        let volume_dims_recoil = (p.region.dims[0] as u32)
            | ((p.region.dims[1] as u32) << 8)
            | ((p.region.dims[2] as u32) << 16)
            | (((p.recoil_q4 as u8) as u32) << 24);

        let yaw_pitch_roll_scale = (p.yaw.raw() as u32)
            | (((p.pitch as u8) as u32) << 8)
            | (((p.roll as u8) as u32) << 16)
            | ((p.scale_q4 as u32) << 24);

        let pal = p.palette_id as u32;
        let house = (p.house_id & MAX_HOUSE_ID) as u32;
        let shade = (p.shade_level & MAX_SHADE_LEVEL) as u32;
        let fl = (p.flags.bits() & SpriteFlags::BIT_MASK) as u32;
        let pal_house_shade_flags = pal | (house << 8) | (shade << 13) | (fl << 18);

        Self {
            screen_xy: p.screen_xy,
            screen_wh: p.screen_wh,
            atlas_origin_packed,
            volume_dims_recoil,
            yaw_pitch_roll_scale,
            pivot_offset_xyz_ext: [p.pivot_offset[0], p.pivot_offset[1], p.pivot_offset[2], 0],
            pal_house_shade_flags,
            depth_bias_z: p.depth_bias_z,
        }
    }

    #[inline]
    pub const fn origin_xyz(self) -> [u16; 3] {
        [
            (self.atlas_origin_packed & 0x3FF) as u16,
            ((self.atlas_origin_packed >> 10) & 0x3FF) as u16,
            ((self.atlas_origin_packed >> 20) & 0x3FF) as u16,
        ]
    }

    #[inline]
    pub const fn normal_mode(self) -> VoxelNormalMode {
        VoxelNormalMode::from_bits((self.atlas_origin_packed >> 30) as u8)
    }

    #[inline]
    pub const fn volume_dims(self) -> [u8; 3] {
        [
            (self.volume_dims_recoil & 0xFF) as u8,
            ((self.volume_dims_recoil >> 8) & 0xFF) as u8,
            ((self.volume_dims_recoil >> 16) & 0xFF) as u8,
        ]
    }

    #[inline]
    pub const fn recoil_q4(self) -> i8 {
        ((self.volume_dims_recoil >> 24) & 0xFF) as u8 as i8
    }

    #[inline]
    pub const fn yaw(self) -> Dir256 {
        Dir256::new((self.yaw_pitch_roll_scale & 0xFF) as u8)
    }

    #[inline]
    pub const fn pitch(self) -> i8 {
        ((self.yaw_pitch_roll_scale >> 8) & 0xFF) as u8 as i8
    }

    #[inline]
    pub const fn roll(self) -> i8 {
        ((self.yaw_pitch_roll_scale >> 16) & 0xFF) as u8 as i8
    }

    #[inline]
    pub const fn scale_q4(self) -> u8 {
        ((self.yaw_pitch_roll_scale >> 24) & 0xFF) as u8
    }

    #[inline]
    pub const fn pivot_offset(self) -> [i8; 3] {
        [
            self.pivot_offset_xyz_ext[0],
            self.pivot_offset_xyz_ext[1],
            self.pivot_offset_xyz_ext[2],
        ]
    }

    #[inline]
    pub const fn palette_id(self) -> u8 {
        (self.pal_house_shade_flags & 0xFF) as u8
    }

    #[inline]
    pub const fn house_id(self) -> u8 {
        ((self.pal_house_shade_flags >> 8) & 0x1F) as u8
    }

    #[inline]
    pub const fn shade_level(self) -> u8 {
        ((self.pal_house_shade_flags >> 13) & 0x1F) as u8
    }

    #[inline]
    pub const fn flags(self) -> SpriteFlags {
        SpriteFlags::from_bits_truncate(((self.pal_house_shade_flags >> 18) & 0x3FFF) as u16)
    }
}

/// Mode B 3D `RG8UI` texture atlas (`r = palette_idx, g = normal_idx`, `2 B/voxel`) packing
/// dynamic rotating turrets, recoiling barrels, and tilting aircraft limbs into 3D volume slices.
#[derive(Clone, Debug)]
pub struct Voxel3dVolumeAtlas {
    dims: [u16; 3],
    rg8_texels: Vec<u8>,
    cur_x: u16,
    cur_y: u16,
    cur_z: u16,
    row_h: u16,
    slab_d: u16,
    volume_count: usize,
    dirty: bool,
}

impl Voxel3dVolumeAtlas {
    /// Creates an empty `width × height × depth` `RG8UI` 3D volume atlas (`2 B/voxel`).
    pub fn new(width: u16, height: u16, depth: u16) -> Result<Self, RenderError> {
        let valid_range = 8..=MAX_VOXEL_ATLAS_DIM;
        if !valid_range.contains(&width)
            || !valid_range.contains(&height)
            || !valid_range.contains(&depth)
        {
            return Err(RenderError::InvalidSurfaceDimensions {
                width: width as u32,
                height: height as u32,
            });
        }
        let total = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(depth as usize)
            .saturating_mul(2);
        Ok(Self {
            dims: [width, height, depth],
            rg8_texels: vec![0u8; total],
            cur_x: 0,
            cur_y: 0,
            cur_z: 0,
            row_h: 0,
            slab_d: 0,
            volume_count: 0,
            dirty: true,
        })
    }

    /// Packs a `VoxelSpanVolume` into the 3D atlas with a 1-voxel border guard against DDA bleed.
    pub fn pack_volume(
        &mut self,
        volume: &VoxelSpanVolume,
    ) -> Result<VoxelVolumeRegion, RenderError> {
        let [vx, vy, vz] = volume.dims();
        let pad_x = (vx as u16).saturating_add(1);
        let pad_y = (vy as u16).saturating_add(1);
        let pad_z = (vz as u16).saturating_add(1);

        if pad_x > self.dims[0] || pad_y > self.dims[1] || pad_z > self.dims[2] {
            return Err(RenderError::VoxelAtlasFull {
                dims: volume.dims(),
            });
        }

        if self.cur_x.saturating_add(pad_x) > self.dims[0] {
            self.cur_x = 0;
            self.cur_y = self.cur_y.saturating_add(self.row_h);
            self.row_h = 0;
        }
        if self.cur_y.saturating_add(pad_y) > self.dims[1] {
            self.cur_x = 0;
            self.cur_y = 0;
            self.cur_z = self.cur_z.saturating_add(self.slab_d);
            self.row_h = 0;
            self.slab_d = 0;
        }
        if self.cur_z.saturating_add(pad_z) > self.dims[2] {
            return Err(RenderError::VoxelAtlasFull {
                dims: volume.dims(),
            });
        }

        let ox = self.cur_x;
        let oy = self.cur_y;
        let oz = self.cur_z;

        let aw = self.dims[0] as usize;
        let ah = self.dims[1] as usize;
        let vw = vx as usize;
        let vh = vy as usize;
        let src = volume.rg8_data();

        for z in 0..(vz as usize) {
            for y in 0..vh {
                let dst_row = (((oz as usize + z) * ah + (oy as usize + y)) * aw + ox as usize) * 2;
                let src_row = (z * vh + y) * vw * 2;
                self.rg8_texels[dst_row..dst_row + vw * 2]
                    .copy_from_slice(&src[src_row..src_row + vw * 2]);
            }
        }

        self.cur_x = self.cur_x.saturating_add(pad_x);
        self.row_h = self.row_h.max(pad_y);
        self.slab_d = self.slab_d.max(pad_z);
        self.volume_count += 1;
        self.dirty = true;

        Ok(VoxelVolumeRegion {
            origin: [ox, oy, oz],
            dims: [vx, vy, vz],
            normal_mode: volume.normal_mode(),
        })
    }

    #[inline]
    pub fn dims(&self) -> [u16; 3] {
        self.dims
    }

    #[inline]
    pub fn rg8_bytes(&self) -> &[u8] {
        &self.rg8_texels
    }

    #[inline]
    pub fn vram_bytes(&self) -> usize {
        self.rg8_texels.len()
    }

    #[inline]
    pub fn volume_count(&self) -> usize {
        self.volume_count
    }

    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[inline]
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Samples `[palette_idx, normal_idx]` at 3D atlas texel `(x, y, z)`; `[0, 0]` if out of bounds.
    #[inline]
    pub fn sample_rg8(&self, x: u16, y: u16, z: u16) -> [u8; 2] {
        if x >= self.dims[0] || y >= self.dims[1] || z >= self.dims[2] {
            return [0, 0];
        }
        let aw = self.dims[0] as usize;
        let ah = self.dims[1] as usize;
        let off = ((z as usize * ah + y as usize) * aw + x as usize) * 2;
        [self.rg8_texels[off], self.rg8_texels[off + 1]]
    }
}

/// Builds the 3×3 Euler rotation matrix (`R = Rz(yaw) * Ry(pitch) * Rx(roll)`) matching the GPU
/// `VOXEL_RAYMARCH_WGSL` and `VOXEL_RAYMARCH_GLSL_ES300` vertex shaders.
#[inline]
fn rotation_matrix_yaw_pitch_roll(yaw: Dir256, pitch: i8, roll: i8) -> [[f32; 3]; 3] {
    let to_rad = core::f32::consts::TAU / 256.0;
    let (sy, cy) = (yaw.raw() as f32 * to_rad).sin_cos();
    let (sp, cp) = (pitch as f32 * to_rad).sin_cos();
    let (sr, cr) = (roll as f32 * to_rad).sin_cos();

    [
        [cy * cp, cy * sp * sr - sy * cr, cy * sp * cr + sy * sr],
        [sy * cp, sy * sp * sr + cy * cr, sy * sp * cr - cy * sr],
        [-sp, cp * sr, cp * cr],
    ]
}

#[inline]
fn mat3_mul_vec(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

#[inline]
fn mat3_transpose_mul_vec(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

/// Pure-Rust Amanatides-Woo 3D DDA raymarcher matching `VOXEL_RAYMARCH_WGSL` and
/// `VOXEL_RAYMARCH_GLSL_ES300` for headless verification and reference rendering.
///
/// Given a billboard local pixel `(local_x, local_y)` inside `0..screen_wh`, returns
/// `Some((palette_idx, shade_level_0_31))` on the first non-empty voxel hit, or `None` on miss.
pub fn raymarch_voxel_dda(
    atlas: &Voxel3dVolumeAtlas,
    instance: &VoxelRayInstance,
    local_x: f32,
    local_y: f32,
    normal_table: &[[f32; 3]; 256],
    sun_dir: [f32; 3],
) -> Option<(u8, u8)> {
    let dims_u8 = instance.volume_dims();
    if dims_u8[0] == 0 || dims_u8[1] == 0 || dims_u8[2] == 0 {
        return None;
    }
    let dims = [dims_u8[0] as f32, dims_u8[1] as f32, dims_u8[2] as f32];
    let origin_atlas = instance.origin_xyz();
    let scale = (instance.scale_q4().max(1) as f32) / 16.0;

    // Orthographic isometric camera basis (2:1 RA2 diamond + elevated camera ray).
    let half_w = instance.screen_wh[0] as f32 * 0.5;
    let half_h = instance.screen_wh[1] as f32 * 0.5;
    let u = (local_x + 0.5 - half_w) / scale;
    let v = (local_y + 0.5 - half_h) / scale;

    // Camera right (+screen X), camera down (+screen Y), and camera forward ray direction.
    const CAM_RIGHT: [f32; 3] = [0.707_106_77, -0.707_106_77, 0.0];
    const CAM_DOWN: [f32; 3] = [0.408_248_3, 0.408_248_3, -0.816_496_6];
    const CAM_FWD: [f32; 3] = [-0.577_350_3, -0.577_350_3, -0.577_350_3];

    let pivot = instance.pivot_offset();
    let world_origin = [
        CAM_RIGHT[0] * u + CAM_DOWN[0] * v - CAM_FWD[0] * 48.0 - pivot[0] as f32,
        CAM_RIGHT[1] * u + CAM_DOWN[1] * v - CAM_FWD[1] * 48.0 - pivot[1] as f32,
        CAM_RIGHT[2] * u + CAM_DOWN[2] * v - CAM_FWD[2] * 48.0 - pivot[2] as f32,
    ];

    let rot = rotation_matrix_yaw_pitch_roll(instance.yaw(), instance.pitch(), instance.roll());
    let local_dir = mat3_transpose_mul_vec(rot, CAM_FWD);
    let mut local_origin = mat3_transpose_mul_vec(rot, world_origin);

    // Apply `.HVA` recoil along local X and center into `[0, dims]` voxel coordinates.
    let recoil = (instance.recoil_q4() as f32) / 16.0;
    local_origin[0] += dims[0] * 0.5 - recoil;
    local_origin[1] += dims[1] * 0.5;
    local_origin[2] += dims[2] * 0.5;

    // Ray-AABB slab intersection against `[0, dims]`.
    let mut t_min = 0.0f32;
    let mut t_max = f32::INFINITY;
    for axis in 0..3 {
        let d = local_dir[axis];
        if d.abs() < 1e-6 {
            if local_origin[axis] < 0.0 || local_origin[axis] >= dims[axis] {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut t0 = (0.0 - local_origin[axis]) * inv;
            let mut t1 = (dims[axis] - local_origin[axis]) * inv;
            if t0 > t1 {
                core::mem::swap(&mut t0, &mut t1);
            }
            t_min = t_min.max(t0);
            t_max = t_max.min(t1);
            if t_max < t_min {
                return None;
            }
        }
    }

    let start_t = (t_min + 1e-4).max(0.0);
    let start = [
        (local_origin[0] + local_dir[0] * start_t).clamp(0.0, dims[0] - 1e-4),
        (local_origin[1] + local_dir[1] * start_t).clamp(0.0, dims[1] - 1e-4),
        (local_origin[2] + local_dir[2] * start_t).clamp(0.0, dims[2] - 1e-4),
    ];

    let mut cell = [
        start[0].floor() as i32,
        start[1].floor() as i32,
        start[2].floor() as i32,
    ];
    let step = [
        if local_dir[0] >= 0.0 { 1 } else { -1 },
        if local_dir[1] >= 0.0 { 1 } else { -1 },
        if local_dir[2] >= 0.0 { 1 } else { -1 },
    ];
    let t_delta = [
        if local_dir[0].abs() < 1e-6 {
            f32::INFINITY
        } else {
            (1.0 / local_dir[0]).abs()
        },
        if local_dir[1].abs() < 1e-6 {
            f32::INFINITY
        } else {
            (1.0 / local_dir[1]).abs()
        },
        if local_dir[2].abs() < 1e-6 {
            f32::INFINITY
        } else {
            (1.0 / local_dir[2]).abs()
        },
    ];
    let mut next_t = [
        if local_dir[0].abs() < 1e-6 {
            f32::INFINITY
        } else {
            let boundary = cell[0] as f32 + if step[0] > 0 { 1.0 } else { 0.0 };
            (boundary - start[0]) / local_dir[0]
        },
        if local_dir[1].abs() < 1e-6 {
            f32::INFINITY
        } else {
            let boundary = cell[1] as f32 + if step[1] > 0 { 1.0 } else { 0.0 };
            (boundary - start[1]) / local_dir[1]
        },
        if local_dir[2].abs() < 1e-6 {
            f32::INFINITY
        } else {
            let boundary = cell[2] as f32 + if step[2] > 0 { 1.0 } else { 0.0 };
            (boundary - start[2]) / local_dir[2]
        },
    ];

    let sun_len =
        (sun_dir[0] * sun_dir[0] + sun_dir[1] * sun_dir[1] + sun_dir[2] * sun_dir[2]).sqrt();
    let sun_u = if sun_len > 1e-6 {
        [
            sun_dir[0] / sun_len,
            sun_dir[1] / sun_len,
            sun_dir[2] / sun_len,
        ]
    } else {
        [0.577_350_3, -0.577_350_3, 0.577_350_3]
    };

    for _ in 0..DDA_MAX_STEPS {
        if cell[0] < 0
            || cell[1] < 0
            || cell[2] < 0
            || cell[0] >= dims_u8[0] as i32
            || cell[1] >= dims_u8[1] as i32
            || cell[2] >= dims_u8[2] as i32
        {
            break;
        }
        let sample = atlas.sample_rg8(
            origin_atlas[0] + cell[0] as u16,
            origin_atlas[1] + cell[1] as u16,
            origin_atlas[2] + cell[2] as u16,
        );
        if sample[0] != 0 {
            let local_n = normal_table[sample[1] as usize];
            let world_n = mat3_mul_vec(rot, local_n);
            let ndl = (world_n[0] * sun_u[0] + world_n[1] * sun_u[1] + world_n[2] * sun_u[2])
                .clamp(-1.0, 1.0);
            let shade = (((ndl * 0.5 + 0.5) * 31.0).round()).clamp(0.0, 31.0) as u8;
            return Some((sample[0], shade));
        }

        if next_t[0] < next_t[1] {
            if next_t[0] < next_t[2] {
                cell[0] += step[0];
                next_t[0] += t_delta[0];
            } else {
                cell[2] += step[2];
                next_t[2] += t_delta[2];
            }
        } else if next_t[1] < next_t[2] {
            cell[1] += step[1];
            next_t[1] += t_delta[1];
        } else {
            cell[2] += step[2];
            next_t[2] += t_delta[2];
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_voxel_32_directions_is_deterministic_and_packs_into_r8_atlas() {
        let hull = VoxelSpanVolume::synthetic_tank_hull();
        let normals = build_westwood_normal_table(VoxelNormalMode::RedAlert2_244);
        let sun = [0.577, -0.577, 0.577];

        let Ok(baked_a) = bake_voxel_32_directions(&hull, &normals, sun, 48) else {
            panic!("bake A failed");
        };
        let Ok(baked_b) = bake_voxel_32_directions(&hull, &normals, sun, 48) else {
            panic!("bake B failed");
        };
        assert_eq!(baked_a.directions.len(), 32);
        assert_eq!(baked_a.directions, baked_b.directions);

        for dir in &baked_a.directions {
            assert!(dir.width > 4 && dir.height > 4);
            assert!(dir.r8_pixels.iter().any(|&p| p != 0));
            assert!(dir.shadow_width > 4 && dir.shadow_height > 4);
            assert!(dir.shadow_mask.contains(&1));
            assert!(dir.average_shade <= 31);
        }

        let Ok(mut packer) = R8AtlasPacker::new(512, 4) else {
            panic!("atlas init failed");
        };
        let Ok(packed) = baked_a.pack_into_r8_atlas(&mut packer, 1) else {
            panic!("pack baked hull failed");
        };
        let (body_reg, shadow_reg, shade) = packed.for_dir256(Dir256::new(64));
        assert!(!body_reg.is_empty());
        assert!(!shadow_reg.is_empty());
        assert!(shade <= 31);
    }

    #[test]
    fn voxel_ray_instance_32b_layout_and_3d_dda_raymarch() {
        assert_eq!(core::mem::size_of::<VoxelRayInstance>(), 32);

        let turret = VoxelSpanVolume::synthetic_tank_turret();
        let Ok(mut vol_atlas) = Voxel3dVolumeAtlas::new(64, 64, 32) else {
            panic!("3D atlas init failed");
        };
        let Ok(region) = vol_atlas.pack_volume(&turret) else {
            panic!("3D volume pack failed");
        };
        assert_eq!(vol_atlas.volume_count(), 1);
        assert_eq!(region.dims, [16, 10, 7]);

        let inst = VoxelRayInstance::pack(VoxelRayParams {
            screen_xy: [120, 80],
            screen_wh: [40, 40],
            region,
            recoil_q4: -12,
            yaw: Dir256::new(48),
            pitch: 6,
            roll: -4,
            scale_q4: 20,
            pivot_offset: [0, 0, 2],
            palette_id: 1,
            house_id: 9,
            shade_level: 16,
            flags: SpriteFlags::SHIELD_RIM,
            depth_bias_z: 4096,
        });

        assert_eq!(inst.origin_xyz(), region.origin);
        assert_eq!(inst.volume_dims(), [16, 10, 7]);
        assert_eq!(inst.recoil_q4(), -12);
        assert_eq!(inst.yaw(), Dir256::new(48));
        assert_eq!(inst.pitch(), 6);
        assert_eq!(inst.roll(), -4);
        assert_eq!(inst.scale_q4(), 20);
        assert_eq!(inst.pivot_offset(), [0, 0, 2]);
        assert_eq!(inst.palette_id(), 1);
        assert_eq!(inst.house_id(), 9);
        assert_eq!(inst.flags(), SpriteFlags::SHIELD_RIM);

        let bytes = bytemuck::bytes_of(&inst);
        assert_eq!(bytes.len(), 32);

        let normals = build_westwood_normal_table(VoxelNormalMode::RedAlert2_244);
        let sun = [0.577, -0.577, 0.577];
        let mut hit_count = 0usize;
        for py in 0..40 {
            for px in 0..40 {
                if let Some((color, shade)) =
                    raymarch_voxel_dda(&vol_atlas, &inst, px as f32, py as f32, &normals, sun)
                {
                    assert!(color != 0);
                    assert!(shade <= 31);
                    hit_count += 1;
                }
            }
        }
        assert!(
            hit_count > 60,
            "expected substantial turret voxel hits, got {hit_count}"
        );
    }
}
