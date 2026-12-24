//! Dual-backend production shader sources (`wgpu 30` WGSL + WebGL2 `#version 300 es` GLSL) and
//! explicit bind-group / vertex-layout contracts shared by `ra-desktop` and `web/ra_loader.js`.

use crate::instance::SpriteInstance;
use crate::voxel::VoxelRayInstance;

/// Vertex + Fragment GLSL ES 3.00 pair for WebGL2 zero-overhead fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlslEs300ShaderPair {
    pub vertex: &'static str,
    pub fragment: &'static str,
}

/// Resource kind in a GPU bind group layout contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderResourceKind {
    UniformBuffer,
    Texture2dArrayU32,
    Texture3dU32,
    Texture2dRgba8,
}

/// Bind group slot contract shared across WGSL and GLSL ES 3.00.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderBindingSpec {
    pub group: u32,
    pub binding: u32,
    pub name: &'static str,
    pub kind: ShaderResourceKind,
}

/// Per-instance vertex buffer attribute contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexAttrSpec {
    pub location: u32,
    pub byte_offset: usize,
    pub format: &'static str,
    pub name: &'static str,
}

/// Complete pipeline contract tying Rust `Pod` structs to WGSL and GLSL ES 3.00 shaders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderPipelineContract {
    pub label: &'static str,
    pub instance_stride_bytes: usize,
    pub bindings: &'static [ShaderBindingSpec],
    pub instance_attributes: &'static [VertexAttrSpec],
}

/// Verified bind-group and `16 B` `SpriteInstance` contract for Pass 1 / Pass 2 / Pass 3.
pub const PALETTED_INSTANCED_CONTRACT: ShaderPipelineContract = ShaderPipelineContract {
    label: "ra_paletted_instanced",
    instance_stride_bytes: core::mem::size_of::<SpriteInstance>(),
    bindings: &[
        ShaderBindingSpec {
            group: 0,
            binding: 0,
            name: "u_frame",
            kind: ShaderResourceKind::UniformBuffer,
        },
        ShaderBindingSpec {
            group: 0,
            binding: 1,
            name: "u_atlas_r8",
            kind: ShaderResourceKind::Texture2dArrayU32,
        },
        ShaderBindingSpec {
            group: 0,
            binding: 2,
            name: "u_palette_lut",
            kind: ShaderResourceKind::Texture2dRgba8,
        },
    ],
    instance_attributes: &[
        VertexAttrSpec {
            location: 0,
            byte_offset: 0,
            format: "Sint16x2",
            name: "a_screen_xy",
        },
        VertexAttrSpec {
            location: 1,
            byte_offset: 4,
            format: "Uint16x2",
            name: "a_atlas_uv",
        },
        VertexAttrSpec {
            location: 2,
            byte_offset: 8,
            format: "Uint32",
            name: "a_wh_layer",
        },
        VertexAttrSpec {
            location: 3,
            byte_offset: 12,
            format: "Uint32",
            name: "a_pal_house_shade_flags",
        },
    ],
};

/// Verified bind-group and `32 B` `VoxelRayInstance` contract for Mode B 3D DDA voxel raymarching.
pub const VOXEL_RAYMARCH_CONTRACT: ShaderPipelineContract = ShaderPipelineContract {
    label: "ra_voxel_raymarch",
    instance_stride_bytes: core::mem::size_of::<VoxelRayInstance>(),
    bindings: &[
        ShaderBindingSpec {
            group: 0,
            binding: 0,
            name: "u_voxel_frame",
            kind: ShaderResourceKind::UniformBuffer,
        },
        ShaderBindingSpec {
            group: 0,
            binding: 1,
            name: "u_vxl_volume_rg8",
            kind: ShaderResourceKind::Texture3dU32,
        },
        ShaderBindingSpec {
            group: 0,
            binding: 2,
            name: "u_palette_lut",
            kind: ShaderResourceKind::Texture2dRgba8,
        },
        ShaderBindingSpec {
            group: 0,
            binding: 3,
            name: "u_normal_lut",
            kind: ShaderResourceKind::UniformBuffer,
        },
    ],
    instance_attributes: &[
        VertexAttrSpec {
            location: 0,
            byte_offset: 0,
            format: "Sint16x2",
            name: "a_screen_xy",
        },
        VertexAttrSpec {
            location: 1,
            byte_offset: 4,
            format: "Uint16x2",
            name: "a_screen_wh",
        },
        VertexAttrSpec {
            location: 2,
            byte_offset: 8,
            format: "Uint32",
            name: "a_atlas_origin_packed",
        },
        VertexAttrSpec {
            location: 3,
            byte_offset: 12,
            format: "Uint32",
            name: "a_volume_dims_recoil",
        },
        VertexAttrSpec {
            location: 4,
            byte_offset: 16,
            format: "Uint32",
            name: "a_yaw_pitch_roll_scale",
        },
        VertexAttrSpec {
            location: 5,
            byte_offset: 20,
            format: "Sint8x4",
            name: "a_pivot_offset_xyz_ext",
        },
        VertexAttrSpec {
            location: 6,
            byte_offset: 24,
            format: "Uint32",
            name: "a_pal_house_shade_flags",
        },
        VertexAttrSpec {
            location: 7,
            byte_offset: 28,
            format: "Sint32",
            name: "a_depth_bias_z",
        },
    ],
};

/// Production WGSL shader (`wgpu 30`: DX12 / Vulkan / Metal / WebGPU) for `16 B` `SpriteInstance`
/// sampling `texture_2d_array<u32>` (`R8Uint`) + `texture_2d<f32>` (`PaletteLightingLut`).
pub const PALETTED_INSTANCED_WGSL: &str = r#"
struct FrameUniforms {
    inv_viewport: vec2<f32>,
    time_sec: f32,
    lut_house_stride: u32,
};

@group(0) @binding(0) var<uniform> u_frame: FrameUniforms;
@group(0) @binding(1) var u_atlas_r8: texture_2d_array<u32>;
@group(0) @binding(2) var u_palette_lut: texture_2d<f32>;

struct VsIn {
    @builtin(vertex_index) vid: u32,
    @location(0) screen_xy: vec2<i32>,
    @location(1) atlas_uv: vec2<u32>,
    @location(2) wh_layer: u32,
    @location(3) pal_house_shade_flags: u32,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) texel_xy: vec2<f32>,
    @location(1) local_uv: vec2<f32>,
    @location(2) @interpolate(flat) layer: u32,
    @location(3) @interpolate(flat) pal_row: u32,
    @location(4) @interpolate(flat) flags: u32,
    @location(5) @interpolate(flat) solid_idx: u32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let corner = vec2<f32>(f32(in.vid & 1u), f32((in.vid >> 1u) & 1u));
    let w = f32(in.wh_layer & 0x3FFu);
    let h = f32((in.wh_layer >> 10u) & 0x3FFu);
    let layer = (in.wh_layer >> 20u) & 0xFFFu;

    let px = vec2<f32>(in.screen_xy) + corner * vec2<f32>(w, h);
    let ndc = vec2<f32>(
        px.x * u_frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - px.y * u_frame.inv_viewport.y * 2.0,
    );

    let pal_id = in.pal_house_shade_flags & 0xFFu;
    let house_id = (in.pal_house_shade_flags >> 8u) & 0x1Fu;
    let raw_shade = (in.pal_house_shade_flags >> 13u) & 0x1Fu;
    let flags = (in.pal_house_shade_flags >> 18u) & 0x3FFFu;

    let shade = select(raw_shade, 16u, (flags & 0x0040u) != 0u);
    let stride = max(u_frame.lut_house_stride, 1u);
    let clamped_house = min(house_id, stride - 1u);

    let flip_x = (flags & 0x0080u) != 0u;
    let uv_corner = vec2<f32>(select(corner.x, 1.0 - corner.x, flip_x), corner.y);

    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.texel_xy = vec2<f32>(in.atlas_uv) + uv_corner * vec2<f32>(w, h);
    out.local_uv = corner;
    out.layer = layer;
    out.pal_row = ((pal_id * stride) + clamped_house) * 32u + shade;
    out.flags = flags;
    out.solid_idx = in.atlas_uv.x & 0xFFu;
    return out;
}

fn apply_ra_effects(base_col: vec4<f32>, flags: u32, local_uv: vec2<f32>, time_sec: f32) -> vec4<f32> {
    var col = base_col;
    // Bit 1: Stealth translucent shimmer
    if ((flags & 0x0002u) != 0u) {
        col.a = col.a * 0.35;
    }
    // Bit 2: Chronoshift blue phase
    if ((flags & 0x0004u) != 0u) {
        col = vec4<f32>(col.r * 0.42, col.g * 0.78, min(col.b * 1.65 + 0.12, 1.0), col.a);
    }
    // Bit 3: Iron Curtain crimson sheen
    if ((flags & 0x0008u) != 0u) {
        col = vec4<f32>(min(col.r * 1.65 + 0.14, 1.0), col.g * 0.18, col.b * 0.18, col.a);
    }
    // Bit 4: Psychic mind-control magenta pulse
    if ((flags & 0x0010u) != 0u) {
        let pulse = 0.75 + 0.25 * sin(time_sec * 6.0);
        col = vec4<f32>(
            min(col.r * 1.15 + 0.20 * pulse, 1.0),
            col.g * 0.45,
            min(col.b * 1.35 + 0.22 * pulse, 1.0),
            col.a,
        );
    }
    // Bit 5: Energy shield rim highlight
    if ((flags & 0x0020u) != 0u) {
        let edge = max(abs(local_uv.x - 0.5), abs(local_uv.y - 0.5)) * 2.0;
        let rim = smoothstep(0.62, 1.0, edge);
        col = vec4<f32>(
            mix(col.r, 0.35, rim * 0.55),
            mix(col.g, 0.92, rim * 0.70),
            mix(col.b, 1.0, rim * 0.80),
            col.a,
        );
    }
    // Bit 9: Shroud / fog-of-war transition darken
    if ((flags & 0x0200u) != 0u) {
        col = vec4<f32>(col.rgb * 0.45, col.a);
    }
    return col;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var idx: u32;
    if ((in.flags & 0x0400u) != 0u) {
        idx = in.solid_idx;
    } else {
        idx = textureLoad(u_atlas_r8, vec2<i32>(in.texel_xy), i32(in.layer), 0).r;
    }
    if (idx == 0u) {
        discard;
    }
    // Bit 0: Authentic RA2 50% multiplicative ground shadow
    if ((in.flags & 0x0001u) != 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.5);
    }
    let lut_col = textureLoad(u_palette_lut, vec2<i32>(i32(idx), i32(in.pal_row)), 0);
    return apply_ra_effects(lut_col, in.flags, in.local_uv, u_frame.time_sec);
}
"#;

/// Production WGSL shader (`wgpu 30`: DX12 / Vulkan / Metal / WebGPU) for Mode B real-time
/// 3D Amanatides-Woo DDA voxel raymarching over `texture_3d<u32>` (`RG8UI`: `[palette_idx, normal_idx]`).
pub const VOXEL_RAYMARCH_WGSL: &str = r#"
struct VoxelUniforms {
    inv_viewport: vec2<f32>,
    time_sec: f32,
    lut_house_stride: u32,
    sun_dir: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_voxel_frame: VoxelUniforms;
@group(0) @binding(1) var u_vxl_volume_rg8: texture_3d<u32>;
@group(0) @binding(2) var u_palette_lut: texture_2d<f32>;
@group(0) @binding(3) var<uniform> u_normal_lut: array<vec4<f32>, 256>;

struct VsIn {
    @builtin(vertex_index) vid: u32,
    @location(0) screen_xy: vec2<i32>,
    @location(1) screen_wh: vec2<u32>,
    @location(2) atlas_origin_packed: u32,
    @location(3) volume_dims_recoil: u32,
    @location(4) yaw_pitch_roll_scale: u32,
    @location(5) pivot_offset_xyz_ext: vec4<i32>,
    @location(6) pal_house_shade_flags: u32,
    @location(7) depth_bias_z: i32,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_ray_origin: vec3<f32>,
    @location(1) local_ray_dir: vec3<f32>,
    @location(2) local_uv: vec2<f32>,
    @location(3) @interpolate(flat) atlas_origin: vec3<i32>,
    @location(4) @interpolate(flat) vol_dims: vec3<i32>,
    @location(5) @interpolate(flat) pal_base_row: u32,
    @location(6) @interpolate(flat) flags: u32,
    @location(7) @interpolate(flat) local_sun_dir: vec3<f32>,
};

fn decode_i8(v: u32) -> f32 {
    let b = v & 0xFFu;
    return select(f32(b), f32(b) - 256.0, b >= 128u);
}

fn build_rot_mat(yaw_rad: f32, pitch_rad: f32, roll_rad: f32) -> mat3x3<f32> {
    let sy = sin(yaw_rad);
    let cy = cos(yaw_rad);
    let sp = sin(pitch_rad);
    let cp = cos(pitch_rad);
    let sr = sin(roll_rad);
    let cr = cos(roll_rad);
    // Column-major construction of R = Rz(yaw) * Ry(pitch) * Rx(roll)
    return mat3x3<f32>(
        vec3<f32>(cy * cp, sy * cp, -sp),
        vec3<f32>(cy * sp * sr - sy * cr, sy * sp * sr + cy * cr, cp * sr),
        vec3<f32>(cy * sp * cr + sy * sr, sy * sp * cr - cy * sr, cp * cr),
    );
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let corner = vec2<f32>(f32(in.vid & 1u), f32((in.vid >> 1u) & 1u));
    let wh = vec2<f32>(in.screen_wh);
    let px = vec2<f32>(in.screen_xy) + corner * wh;
    let ndc = vec2<f32>(
        px.x * u_voxel_frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - px.y * u_voxel_frame.inv_viewport.y * 2.0,
    );

    let ox = i32(in.atlas_origin_packed & 0x3FFu);
    let oy = i32((in.atlas_origin_packed >> 10u) & 0x3FFu);
    let oz = i32((in.atlas_origin_packed >> 20u) & 0x3FFu);

    let dx = i32(in.volume_dims_recoil & 0xFFu);
    let dy = i32((in.volume_dims_recoil >> 8u) & 0xFFu);
    let dz = i32((in.volume_dims_recoil >> 16u) & 0xFFu);
    let recoil = decode_i8(in.volume_dims_recoil >> 24u) / 16.0;

    let to_rad = 6.283185307 / 256.0;
    let yaw = f32(in.yaw_pitch_roll_scale & 0xFFu) * to_rad;
    let pitch = decode_i8(in.yaw_pitch_roll_scale >> 8u) * to_rad;
    let roll = decode_i8(in.yaw_pitch_roll_scale >> 16u) * to_rad;
    let scale = max(f32((in.yaw_pitch_roll_scale >> 24u) & 0xFFu), 1.0) / 16.0;

    let rot = build_rot_mat(yaw, pitch, roll);
    let inv_rot = transpose(rot);

    let u = (corner.x - 0.5) * wh.x / scale;
    let v = (corner.y - 0.5) * wh.y / scale;
    let cam_right = vec3<f32>(0.70710677, -0.70710677, 0.0);
    let cam_down = vec3<f32>(0.4082483, 0.4082483, -0.8164966);
    let cam_fwd = vec3<f32>(-0.5773503, -0.5773503, -0.5773503);
    let pivot = vec3<f32>(in.pivot_offset_xyz_ext.xyz);

    let world_origin = cam_right * u + cam_down * v - cam_fwd * 48.0 - pivot;
    let vol_dims_f = vec3<f32>(f32(dx), f32(dy), f32(dz));
    let local_origin = inv_rot * world_origin + vol_dims_f * 0.5 - vec3<f32>(recoil, 0.0, 0.0);
    let local_dir = inv_rot * cam_fwd;

    let pal_id = in.pal_house_shade_flags & 0xFFu;
    let house_id = (in.pal_house_shade_flags >> 8u) & 0x1Fu;
    let flags = (in.pal_house_shade_flags >> 18u) & 0x3FFFu;
    let stride = max(u_voxel_frame.lut_house_stride, 1u);
    let clamped_house = min(house_id, stride - 1u);

    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_ray_origin = local_origin;
    out.local_ray_dir = local_dir;
    out.local_uv = corner;
    out.atlas_origin = vec3<i32>(ox, oy, oz);
    out.vol_dims = vec3<i32>(dx, dy, dz);
    out.pal_base_row = ((pal_id * stride) + clamped_house) * 32u;
    out.flags = flags;
    out.local_sun_dir = normalize(inv_rot * normalize(u_voxel_frame.sun_dir.xyz));
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dims_f = vec3<f32>(in.vol_dims);
    let safe_dir = select(in.local_ray_dir, vec3<f32>(1e-5), abs(in.local_ray_dir) < vec3<f32>(1e-5));
    let inv_dir = 1.0 / safe_dir;
    let t0 = (vec3<f32>(0.0) - in.local_ray_origin) * inv_dir;
    let t1 = (dims_f - in.local_ray_origin) * inv_dir;
    let t_small = min(t0, t1);
    let t_big = max(t0, t1);
    let t_enter = max(max(t_small.x, t_small.y), max(t_small.z, 0.0));
    let t_exit = min(min(t_big.x, t_big.y), t_big.z);
    if (t_exit < t_enter) {
        discard;
    }

    let start = clamp(in.local_ray_origin + safe_dir * (t_enter + 1e-4), vec3<f32>(0.0), dims_f - vec3<f32>(1e-4));
    var cell = vec3<i32>(floor(start));
    let step_i = vec3<i32>(sign(safe_dir));
    let t_delta = abs(inv_dir);
    var t_max = (vec3<f32>(cell) + max(vec3<f32>(step_i), vec3<f32>(0.0)) - start) * inv_dir;

    for (var s: i32 = 0; s < 64; s = s + 1) {
        if (any(cell < vec3<i32>(0)) || any(cell >= in.vol_dims)) {
            break;
        }
        let vox = textureLoad(u_vxl_volume_rg8, in.atlas_origin + cell, 0);
        if (vox.r != 0u) {
            if ((in.flags & 0x0001u) != 0u) {
                return vec4<f32>(0.0, 0.0, 0.0, 0.5);
            }
            let n = u_normal_lut[vox.g & 255u].xyz;
            let ndl = clamp(dot(n, in.local_sun_dir), -1.0, 1.0);
            let shade = u32(clamp(round((ndl * 0.5 + 0.5) * 31.0), 0.0, 31.0));
            var col = textureLoad(u_palette_lut, vec2<i32>(i32(vox.r), i32(in.pal_base_row + shade)), 0);
            if ((in.flags & 0x0002u) != 0u) { col.a = col.a * 0.35; }
            if ((in.flags & 0x0004u) != 0u) {
                col = vec4<f32>(col.r * 0.42, col.g * 0.78, min(col.b * 1.65 + 0.12, 1.0), col.a);
            }
            if ((in.flags & 0x0008u) != 0u) {
                col = vec4<f32>(min(col.r * 1.65 + 0.14, 1.0), col.g * 0.18, col.b * 0.18, col.a);
            }
            if ((in.flags & 0x0010u) != 0u) {
                let pulse = 0.75 + 0.25 * sin(u_voxel_frame.time_sec * 6.0);
                col = vec4<f32>(min(col.r * 1.15 + 0.20 * pulse, 1.0), col.g * 0.45, min(col.b * 1.35 + 0.22 * pulse, 1.0), col.a);
            }
            return col;
        }
        if (t_max.x < t_max.y) {
            if (t_max.x < t_max.z) {
                cell.x = cell.x + step_i.x;
                t_max.x = t_max.x + t_delta.x;
            } else {
                cell.z = cell.z + step_i.z;
                t_max.z = t_max.z + t_delta.z;
            }
        } else {
            if (t_max.y < t_max.z) {
                cell.y = cell.y + step_i.y;
                t_max.y = t_max.y + t_delta.y;
            } else {
                cell.z = cell.z + step_i.z;
                t_max.z = t_max.z + t_delta.z;
            }
        }
    }
    discard;
}
"#;

/// WebGL2 (`#version 300 es`) vertex shader for `16 B` `SpriteInstance` zero-overhead fallback.
pub const PALETTED_INSTANCED_GLSL_ES300_VERT: &str = r#"#version 300 es
precision highp float;
precision highp int;

uniform vec2 u_inv_viewport;
uniform uint u_lut_house_stride;

layout(location = 0) in ivec2 a_screen_xy;
layout(location = 1) in uvec2 a_atlas_uv;
layout(location = 2) in uint a_wh_layer;
layout(location = 3) in uint a_pal_house_shade_flags;

out vec2 v_texel_xy;
out vec2 v_local_uv;
flat out int v_layer;
flat out int v_pal_row;
flat out uint v_flags;
flat out uint v_solid_idx;

void main() {
    uint vid = uint(gl_VertexID);
    vec2 corner = vec2(float(vid & 1u), float((vid >> 1u) & 1u));
    float w = float(a_wh_layer & 0x3FFu);
    float h = float((a_wh_layer >> 10u) & 0x3FFu);
    uint layer = (a_wh_layer >> 20u) & 0xFFFu;

    vec2 px = vec2(a_screen_xy) + corner * vec2(w, h);
    vec2 ndc = vec2(
        px.x * u_inv_viewport.x * 2.0 - 1.0,
        1.0 - px.y * u_inv_viewport.y * 2.0
    );

    uint pal_id = a_pal_house_shade_flags & 0xFFu;
    uint house_id = (a_pal_house_shade_flags >> 8u) & 0x1Fu;
    uint raw_shade = (a_pal_house_shade_flags >> 13u) & 0x1Fu;
    uint flags = (a_pal_house_shade_flags >> 18u) & 0x3FFFu;

    uint shade = ((flags & 0x0040u) != 0u) ? 16u : raw_shade;
    uint stride = max(u_lut_house_stride, 1u);
    uint clamped_house = min(house_id, stride - 1u);

    bool flip_x = (flags & 0x0080u) != 0u;
    vec2 uv_corner = vec2(flip_x ? (1.0 - corner.x) : corner.x, corner.y);

    gl_Position = vec4(ndc, 0.0, 1.0);
    v_texel_xy = vec2(a_atlas_uv) + uv_corner * vec2(w, h);
    v_local_uv = corner;
    v_layer = int(layer);
    v_pal_row = int(((pal_id * stride) + clamped_house) * 32u + shade);
    v_flags = flags;
    v_solid_idx = a_atlas_uv.x & 0xFFu;
}
"#;

/// WebGL2 (`#version 300 es`) fragment shader using `usampler2DArray` + `texelFetch`.
pub const PALETTED_INSTANCED_GLSL_ES300_FRAG: &str = r#"#version 300 es
precision highp float;
precision highp int;
precision highp usampler2DArray;

uniform usampler2DArray u_atlas_r8;
uniform sampler2D u_palette_lut;
uniform float u_time_sec;

in vec2 v_texel_xy;
in vec2 v_local_uv;
flat in int v_layer;
flat in int v_pal_row;
flat in uint v_flags;
flat in uint v_solid_idx;

out vec4 o_color;

void main() {
    uint idx = ((v_flags & 0x0400u) != 0u)
        ? v_solid_idx
        : texelFetch(u_atlas_r8, ivec3(ivec2(v_texel_xy), v_layer), 0).r;
    if (idx == 0u) {
        discard;
    }
    if ((v_flags & 0x0001u) != 0u) {
        o_color = vec4(0.0, 0.0, 0.0, 0.5);
        return;
    }
    vec4 col = texelFetch(u_palette_lut, ivec2(int(idx), v_pal_row), 0);
    if ((v_flags & 0x0002u) != 0u) {
        col.a *= 0.35;
    }
    if ((v_flags & 0x0004u) != 0u) {
        col = vec4(col.r * 0.42, col.g * 0.78, min(col.b * 1.65 + 0.12, 1.0), col.a);
    }
    if ((v_flags & 0x0008u) != 0u) {
        col = vec4(min(col.r * 1.65 + 0.14, 1.0), col.g * 0.18, col.b * 0.18, col.a);
    }
    if ((v_flags & 0x0010u) != 0u) {
        float pulse = 0.75 + 0.25 * sin(u_time_sec * 6.0);
        col = vec4(
            min(col.r * 1.15 + 0.20 * pulse, 1.0),
            col.g * 0.45,
            min(col.b * 1.35 + 0.22 * pulse, 1.0),
            col.a
        );
    }
    if ((v_flags & 0x0020u) != 0u) {
        float edge = max(abs(v_local_uv.x - 0.5), abs(v_local_uv.y - 0.5)) * 2.0;
        float rim = smoothstep(0.62, 1.0, edge);
        col.rgb = mix(col.rgb, vec3(0.35, 0.92, 1.0), rim * 0.70);
    }
    if ((v_flags & 0x0200u) != 0u) {
        col.rgb *= 0.45;
    }
    o_color = col;
}
"#;

/// Combined WebGL2 (`#version 300 es`) shader pair for instanced paletted sprites.
pub const PALETTED_INSTANCED_GLSL_ES300: GlslEs300ShaderPair = GlslEs300ShaderPair {
    vertex: PALETTED_INSTANCED_GLSL_ES300_VERT,
    fragment: PALETTED_INSTANCED_GLSL_ES300_FRAG,
};

/// WebGL2 (`#version 300 es`) vertex shader for `32 B` `VoxelRayInstance` 3D DDA raymarching.
pub const VOXEL_RAYMARCH_GLSL_ES300_VERT: &str = r#"#version 300 es
precision highp float;
precision highp int;

uniform vec2 u_inv_viewport;
uniform uint u_lut_house_stride;
uniform vec3 u_sun_dir;

layout(location = 0) in ivec2 a_screen_xy;
layout(location = 1) in uvec2 a_screen_wh;
layout(location = 2) in uint a_atlas_origin_packed;
layout(location = 3) in uint a_volume_dims_recoil;
layout(location = 4) in uint a_yaw_pitch_roll_scale;
layout(location = 5) in ivec4 a_pivot_offset_xyz_ext;
layout(location = 6) in uint a_pal_house_shade_flags;
layout(location = 7) in int a_depth_bias_z;

out vec3 v_local_ray_origin;
out vec3 v_local_ray_dir;
flat out ivec3 v_atlas_origin;
flat out ivec3 v_vol_dims;
flat out int v_pal_base_row;
flat out uint v_flags;
flat out vec3 v_local_sun_dir;

float decode_i8(uint v) {
    uint b = v & 0xFFu;
    return (b >= 128u) ? (float(b) - 256.0) : float(b);
}

mat3 build_rot_mat(float yaw_rad, float pitch_rad, float roll_rad) {
    float sy = sin(yaw_rad);
    float cy = cos(yaw_rad);
    float sp = sin(pitch_rad);
    float cp = cos(pitch_rad);
    float sr = sin(roll_rad);
    float cr = cos(roll_rad);
    return mat3(
        vec3(cy * cp, sy * cp, -sp),
        vec3(cy * sp * sr - sy * cr, sy * sp * sr + cy * cr, cp * sr),
        vec3(cy * sp * cr + sy * sr, sy * sp * cr - cy * sr, cp * cr)
    );
}

void main() {
    uint vid = uint(gl_VertexID);
    vec2 corner = vec2(float(vid & 1u), float((vid >> 1u) & 1u));
    vec2 wh = vec2(a_screen_wh);
    vec2 px = vec2(a_screen_xy) + corner * wh;
    vec2 ndc = vec2(
        px.x * u_inv_viewport.x * 2.0 - 1.0,
        1.0 - px.y * u_inv_viewport.y * 2.0
    );

    int ox = int(a_atlas_origin_packed & 0x3FFu);
    int oy = int((a_atlas_origin_packed >> 10u) & 0x3FFu);
    int oz = int((a_atlas_origin_packed >> 20u) & 0x3FFu);

    int dx = int(a_volume_dims_recoil & 0xFFu);
    int dy = int((a_volume_dims_recoil >> 8u) & 0xFFu);
    int dz = int((a_volume_dims_recoil >> 16u) & 0xFFu);
    float recoil = decode_i8(a_volume_dims_recoil >> 24u) / 16.0;

    float to_rad = 6.283185307 / 256.0;
    float yaw = float(a_yaw_pitch_roll_scale & 0xFFu) * to_rad;
    float pitch = decode_i8(a_yaw_pitch_roll_scale >> 8u) * to_rad;
    float roll = decode_i8(a_yaw_pitch_roll_scale >> 16u) * to_rad;
    float scale = max(float((a_yaw_pitch_roll_scale >> 24u) & 0xFFu), 1.0) / 16.0;

    mat3 rot = build_rot_mat(yaw, pitch, roll);
    mat3 inv_rot = transpose(rot);

    float u = (corner.x - 0.5) * wh.x / scale;
    float v = (corner.y - 0.5) * wh.y / scale;
    vec3 cam_right = vec3(0.70710677, -0.70710677, 0.0);
    vec3 cam_down = vec3(0.4082483, 0.4082483, -0.8164966);
    vec3 cam_fwd = vec3(-0.5773503, -0.5773503, -0.5773503);
    vec3 pivot = vec3(a_pivot_offset_xyz_ext.xyz);

    vec3 world_origin = cam_right * u + cam_down * v - cam_fwd * 48.0 - pivot;
    vec3 vol_dims_f = vec3(float(dx), float(dy), float(dz));

    uint pal_id = a_pal_house_shade_flags & 0xFFu;
    uint house_id = (a_pal_house_shade_flags >> 8u) & 0x1Fu;
    uint flags = (a_pal_house_shade_flags >> 18u) & 0x3FFFu;
    uint stride = max(u_lut_house_stride, 1u);
    uint clamped_house = min(house_id, stride - 1u);

    gl_Position = vec4(ndc, float(a_depth_bias_z) * 0.0, 1.0);
    v_local_ray_origin = inv_rot * world_origin + vol_dims_f * 0.5 - vec3(recoil, 0.0, 0.0);
    v_local_ray_dir = inv_rot * cam_fwd;
    v_atlas_origin = ivec3(ox, oy, oz);
    v_vol_dims = ivec3(dx, dy, dz);
    v_pal_base_row = int(((pal_id * stride) + clamped_house) * 32u);
    v_flags = flags;
    v_local_sun_dir = normalize(inv_rot * normalize(u_sun_dir));
}
"#;

/// WebGL2 (`#version 300 es`) fragment shader performing 3D Amanatides-Woo DDA via `usampler3D`
/// and `texelFetch`.
pub const VOXEL_RAYMARCH_GLSL_ES300_FRAG: &str = r#"#version 300 es
precision highp float;
precision highp int;
precision highp usampler3D;

uniform usampler3D u_vxl_volume_rg8;
uniform sampler2D u_palette_lut;
uniform vec4 u_normal_lut[256];
uniform float u_time_sec;

in vec3 v_local_ray_origin;
in vec3 v_local_ray_dir;
flat in ivec3 v_atlas_origin;
flat in ivec3 v_vol_dims;
flat in int v_pal_base_row;
flat in uint v_flags;
flat in vec3 v_local_sun_dir;

out vec4 o_color;

void main() {
    vec3 dims_f = vec3(v_vol_dims);
    vec3 safe_dir = vec3(
        abs(v_local_ray_dir.x) < 1e-5 ? 1e-5 : v_local_ray_dir.x,
        abs(v_local_ray_dir.y) < 1e-5 ? 1e-5 : v_local_ray_dir.y,
        abs(v_local_ray_dir.z) < 1e-5 ? 1e-5 : v_local_ray_dir.z
    );
    vec3 inv_dir = 1.0 / safe_dir;
    vec3 t0 = (vec3(0.0) - v_local_ray_origin) * inv_dir;
    vec3 t1 = (dims_f - v_local_ray_origin) * inv_dir;
    vec3 t_small = min(t0, t1);
    vec3 t_big = max(t0, t1);
    float t_enter = max(max(t_small.x, t_small.y), max(t_small.z, 0.0));
    float t_exit = min(min(t_big.x, t_big.y), t_big.z);
    if (t_exit < t_enter) {
        discard;
    }

    vec3 start = clamp(v_local_ray_origin + safe_dir * (t_enter + 1e-4), vec3(0.0), dims_f - vec3(1e-4));
    ivec3 cell = ivec3(floor(start));
    ivec3 step_i = ivec3(sign(safe_dir));
    vec3 t_delta = abs(inv_dir);
    vec3 t_max = (vec3(cell) + max(vec3(step_i), vec3(0.0)) - start) * inv_dir;

    for (int s = 0; s < 64; s++) {
        if (any(lessThan(cell, ivec3(0))) || any(greaterThanEqual(cell, v_vol_dims))) {
            break;
        }
        uvec2 vox = texelFetch(u_vxl_volume_rg8, v_atlas_origin + cell, 0).rg;
        if (vox.r != 0u) {
            if ((v_flags & 0x0001u) != 0u) {
                o_color = vec4(0.0, 0.0, 0.0, 0.5);
                return;
            }
            vec3 n = u_normal_lut[vox.g & 255u].xyz;
            float ndl = clamp(dot(n, v_local_sun_dir), -1.0, 1.0);
            int shade = int(clamp(floor((ndl * 0.5 + 0.5) * 31.0 + 0.5), 0.0, 31.0));
            vec4 col = texelFetch(u_palette_lut, ivec2(int(vox.r), v_pal_base_row + shade), 0);
            if ((v_flags & 0x0002u) != 0u) {
                col.a *= 0.35;
            }
            if ((v_flags & 0x0004u) != 0u) {
                col = vec4(col.r * 0.42, col.g * 0.78, min(col.b * 1.65 + 0.12, 1.0), col.a);
            }
            if ((v_flags & 0x0008u) != 0u) {
                col = vec4(min(col.r * 1.65 + 0.14, 1.0), col.g * 0.18, col.b * 0.18, col.a);
            }
            if ((v_flags & 0x0010u) != 0u) {
                float pulse = 0.75 + 0.25 * sin(u_time_sec * 6.0);
                col = vec4(
                    min(col.r * 1.15 + 0.20 * pulse, 1.0),
                    col.g * 0.45,
                    min(col.b * 1.35 + 0.22 * pulse, 1.0),
                    col.a
                );
            }
            o_color = col;
            return;
        }
        if (t_max.x < t_max.y) {
            if (t_max.x < t_max.z) {
                cell.x += step_i.x;
                t_max.x += t_delta.x;
            } else {
                cell.z += step_i.z;
                t_max.z += t_delta.z;
            }
        } else if (t_max.y < t_max.z) {
            cell.y += step_i.y;
            t_max.y += t_delta.y;
        } else {
            cell.z += step_i.z;
            t_max.z += t_delta.z;
        }
    }
    discard;
}
"#;

/// Combined WebGL2 (`#version 300 es`) shader pair for Mode B 3D DDA voxel raymarching.
pub const VOXEL_RAYMARCH_GLSL_ES300: GlslEs300ShaderPair = GlslEs300ShaderPair {
    vertex: VOXEL_RAYMARCH_GLSL_ES300_VERT,
    fragment: VOXEL_RAYMARCH_GLSL_ES300_FRAG,
};

/// Structural syntax check verifying balanced delimiters in a shader source string.
pub fn has_balanced_delimiters(src: &str) -> bool {
    let mut braces = 0i32;
    let mut parens = 0i32;
    let mut brackets = 0i32;
    for ch in src.chars() {
        match ch {
            '{' => braces += 1,
            '}' => braces -= 1,
            '(' => parens += 1,
            ')' => parens -= 1,
            '[' => brackets += 1,
            ']' => brackets -= 1,
            _ => {}
        }
        if braces < 0 || parens < 0 || brackets < 0 {
            return false;
        }
    }
    braces == 0 && parens == 0 && brackets == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgsl_and_glsl_es300_contracts_and_syntax_markers_match() {
        assert_eq!(PALETTED_INSTANCED_CONTRACT.instance_stride_bytes, 16);
        assert_eq!(VOXEL_RAYMARCH_CONTRACT.instance_stride_bytes, 32);

        for src in [
            PALETTED_INSTANCED_WGSL,
            VOXEL_RAYMARCH_WGSL,
            PALETTED_INSTANCED_GLSL_ES300.vertex,
            PALETTED_INSTANCED_GLSL_ES300.fragment,
            VOXEL_RAYMARCH_GLSL_ES300.vertex,
            VOXEL_RAYMARCH_GLSL_ES300.fragment,
        ] {
            assert!(
                has_balanced_delimiters(src),
                "unbalanced delimiters in shader"
            );
        }

        // WGSL contracts
        assert!(PALETTED_INSTANCED_WGSL.contains("@vertex"));
        assert!(PALETTED_INSTANCED_WGSL.contains("@fragment"));
        assert!(PALETTED_INSTANCED_WGSL.contains("texture_2d_array<u32>"));
        assert!(PALETTED_INSTANCED_WGSL.contains("textureLoad(u_atlas_r8"));

        assert!(VOXEL_RAYMARCH_WGSL.contains("@vertex"));
        assert!(VOXEL_RAYMARCH_WGSL.contains("@fragment"));
        assert!(VOXEL_RAYMARCH_WGSL.contains("texture_3d<u32>"));
        assert!(VOXEL_RAYMARCH_WGSL.contains("textureLoad(u_vxl_volume_rg8"));

        // GLSL ES 3.00 WebGL2 contracts
        assert!(PALETTED_INSTANCED_GLSL_ES300
            .vertex
            .starts_with("#version 300 es"));
        assert!(PALETTED_INSTANCED_GLSL_ES300
            .fragment
            .starts_with("#version 300 es"));
        assert!(PALETTED_INSTANCED_GLSL_ES300
            .fragment
            .contains("usampler2DArray"));
        assert!(PALETTED_INSTANCED_GLSL_ES300
            .fragment
            .contains("texelFetch(u_atlas_r8"));

        assert!(VOXEL_RAYMARCH_GLSL_ES300
            .vertex
            .starts_with("#version 300 es"));
        assert!(VOXEL_RAYMARCH_GLSL_ES300
            .fragment
            .starts_with("#version 300 es"));
        assert!(VOXEL_RAYMARCH_GLSL_ES300.fragment.contains("usampler3D"));
        assert!(VOXEL_RAYMARCH_GLSL_ES300
            .fragment
            .contains("texelFetch(u_vxl_volume_rg8"));
    }
}
