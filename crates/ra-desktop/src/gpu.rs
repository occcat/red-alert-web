//! Hardware `wgpu 30` (DX12 / Vulkan / Metal) renderer implementing the `ra-render`
//! `PALETTED_INSTANCED_WGSL` pipeline (`R8Uint` `Texture2DArray` + `RGBA8` `PaletteLightingLut`)
//! plus a `128×128` isometric diamond radar overlay pass and offscreen `--gpu-smoke` verifier.

use std::sync::mpsc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use ra_app::GameApp;
use ra_core::{blake3_256, to_hex_lower};
use ra_render::{SpriteInstance, PALETTED_INSTANCED_WGSL};

use crate::cli::{json_escape, DesktopConfig, GpuBackendPref};
use crate::loader::load_local_resources;

/// Uniform payload matching `FrameUniforms` inside `ra_render::PALETTED_INSTANCED_WGSL`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct FrameUniforms {
    inv_viewport: [f32; 2],
    time_sec: f32,
    lut_house_stride: u32,
}

/// Uniform payload for the top-right `128×128` tactical radar overlay pass.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct RadarUniforms {
    inv_viewport: [f32; 2],
    rect_xy: [f32; 2],
    rect_wh: [f32; 2],
    tex_dim: u32,
    border_px: u32,
}

/// Lightweight WGSL shader compositing `GameApp::radar_rgba8()` in the top-right HUD corner
/// via `textureLoad` (requiring zero extra sampler bindings).
const RADAR_OVERLAY_WGSL: &str = r#"
struct RadarUniforms {
    inv_viewport: vec2<f32>,
    rect_xy: vec2<f32>,
    rect_wh: vec2<f32>,
    tex_dim: u32,
    border_px: u32,
};

@group(0) @binding(0) var<uniform> u_radar: RadarUniforms;
@group(0) @binding(1) var u_radar_tex: texture_2d<f32>;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_px: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let corner = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u));
    let px = u_radar.rect_xy + corner * u_radar.rect_wh;
    let ndc = vec2<f32>(
        px.x * u_radar.inv_viewport.x * 2.0 - 1.0,
        1.0 - px.y * u_radar.inv_viewport.y * 2.0,
    );
    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_px = corner * u_radar.rect_wh;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let b = f32(u_radar.border_px);
    if (in.local_px.x < b
        || in.local_px.y < b
        || in.local_px.x >= u_radar.rect_wh.x - b
        || in.local_px.y >= u_radar.rect_wh.y - b)
    {
        return vec4<f32>(0.22, 0.74, 0.96, 0.92);
    }
    let max_coord = i32(max(u_radar.tex_dim, 1u) - 1u);
    let tc = clamp(vec2<i32>(in.local_px), vec2<i32>(0, 0), vec2<i32>(max_coord, max_coord));
    return textureLoad(u_radar_tex, tc, 0);
}
"#;

/// Structured hardware GPU verification report produced by [`run_gpu_smoke`].
#[derive(Clone, Debug, PartialEq)]
pub struct GpuSmokeReport {
    pub engine_version: String,
    pub adapter_name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub edition: String,
    pub width: u32,
    pub height: u32,
    pub ticks_executed: u32,
    pub sprite_count: usize,
    pub nonzero_pixels: usize,
    pub radar_nonzero_pixels: usize,
    pub frame_blake3: String,
    pub world_blake3: String,
    pub render_ms: f64,
    pub wgsl_compiled: bool,
}

impl GpuSmokeReport {
    /// Formats this GPU smoke report as compact deterministic JSON.
    pub fn to_json(&self) -> String {
        format!(
            concat!(
                "{{\"engine_version\":\"{}\",\"adapter_name\":\"{}\",\"backend\":\"{}\",",
                "\"device_type\":\"{}\",\"driver\":\"{}\",\"driver_info\":\"{}\",",
                "\"vendor_id\":{},\"device_id\":{},\"edition\":\"{}\",\"width\":{},\"height\":{},",
                "\"ticks_executed\":{},\"sprite_count\":{},\"nonzero_pixels\":{},",
                "\"radar_nonzero_pixels\":{},\"frame_blake3\":\"{}\",\"world_blake3\":\"{}\",",
                "\"render_ms\":{:.3},\"wgsl_compiled\":{}}}"
            ),
            json_escape(&self.engine_version),
            json_escape(&self.adapter_name),
            json_escape(&self.backend),
            json_escape(&self.device_type),
            json_escape(&self.driver),
            json_escape(&self.driver_info),
            self.vendor_id,
            self.device_id,
            json_escape(&self.edition),
            self.width,
            self.height,
            self.ticks_executed,
            self.sprite_count,
            self.nonzero_pixels,
            self.radar_nonzero_pixels,
            self.frame_blake3,
            self.world_blake3,
            self.render_ms,
            self.wgsl_compiled,
        )
    }
}

/// Converts [`GpuBackendPref`] into the concrete `wgpu::Backends` bitmask.
pub const fn backends_from_pref(pref: GpuBackendPref) -> wgpu::Backends {
    match pref {
        GpuBackendPref::Auto => wgpu::Backends::DX12
            .union(wgpu::Backends::VULKAN)
            .union(wgpu::Backends::METAL),
        GpuBackendPref::Dx12 => wgpu::Backends::DX12,
        GpuBackendPref::Vulkan => wgpu::Backends::VULKAN,
        GpuBackendPref::Metal => wgpu::Backends::METAL,
    }
}

/// Returns the screen-space `(x, y, size)` rectangle of the top-right tactical radar overlay.
pub const fn radar_overlay_rect(viewport_w: u32, radar_dim: u32) -> (u32, u32, u32) {
    let margin = 16u32;
    let x = viewport_w.saturating_sub(radar_dim.saturating_add(margin));
    (x, margin, radar_dim)
}

/// Native `wgpu 30` instanced paletted sprite + radar overlay renderer.
pub struct WgpuRenderer {
    sprite_pipeline: wgpu::RenderPipeline,
    sprite_bgl: wgpu::BindGroupLayout,
    sprite_uniform_buf: wgpu::Buffer,
    atlas_texture: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    atlas_page_size: u32,
    atlas_layers: u32,
    lut_texture: wgpu::Texture,
    lut_view: wgpu::TextureView,
    lut_height: u32,
    sprite_bind_group: wgpu::BindGroup,
    instance_buf: wgpu::Buffer,
    instance_capacity: usize,

    radar_pipeline: wgpu::RenderPipeline,
    radar_uniform_buf: wgpu::Buffer,
    radar_texture: wgpu::Texture,
    radar_bind_group: wgpu::BindGroup,
    radar_dim: u32,
}

impl WgpuRenderer {
    /// Compiles `PALETTED_INSTANCED_WGSL` and `RADAR_OVERLAY_WGSL` and initializes GPU textures.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        app: &GameApp,
    ) -> Self {
        let sprite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ra_paletted_instanced_wgsl"),
            source: wgpu::ShaderSource::Wgsl(PALETTED_INSTANCED_WGSL.into()),
        });

        let sprite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ra_sprite_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let sprite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ra_sprite_pipeline_layout"),
                bind_group_layouts: &[Some(&sprite_bgl)],
                immediate_size: 0,
            });

        let instance_attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Sint16x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint16x2,
                offset: 4,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: 8,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: 12,
                shader_location: 3,
            },
        ];

        let sprite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ra_paletted_instanced_pipeline"),
            layout: Some(&sprite_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &sprite_shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: core::mem::size_of::<SpriteInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attrs,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &sprite_shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let sprite_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ra_frame_uniforms"),
            size: core::mem::size_of::<FrameUniforms>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let atlas_page_size = u32::from(app.visuals.atlas.page_size()).max(16);
        let atlas_layers = (app.visuals.atlas.page_count() as u32).max(1);
        let (atlas_texture, atlas_view) =
            create_atlas_texture(device, atlas_page_size, atlas_layers);

        let lut_height = app.visuals.lut.texture_height().max(1);
        let (lut_texture, lut_view) = create_lut_texture(device, lut_height);

        let sprite_bind_group = create_sprite_bind_group(
            device,
            &sprite_bgl,
            &sprite_uniform_buf,
            &atlas_view,
            &lut_view,
        );

        let initial_cap = 4096usize;
        let instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ra_sprite_instances"),
            size: (initial_cap * core::mem::size_of::<SpriteInstance>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Radar overlay pipeline.
        let radar_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ra_radar_overlay_wgsl"),
            source: wgpu::ShaderSource::Wgsl(RADAR_OVERLAY_WGSL.into()),
        });
        let radar_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ra_radar_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let radar_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ra_radar_pipeline_layout"),
                bind_group_layouts: &[Some(&radar_bgl)],
                immediate_size: 0,
            });
        let radar_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ra_radar_overlay_pipeline"),
            layout: Some(&radar_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &radar_shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &radar_shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let radar_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ra_radar_uniforms"),
            size: core::mem::size_of::<RadarUniforms>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let radar_dim = u32::from(app.visuals.radar.width()).max(1);
        let radar_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ra_radar_rgba8_tex"),
            size: wgpu::Extent3d {
                width: radar_dim,
                height: radar_dim,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let radar_view = radar_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let radar_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ra_radar_bg"),
            layout: &radar_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: radar_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&radar_view),
                },
            ],
        });

        let mut renderer = Self {
            sprite_pipeline,
            sprite_bgl,
            sprite_uniform_buf,
            atlas_texture,
            atlas_view,
            atlas_page_size,
            atlas_layers,
            lut_texture,
            lut_view,
            lut_height,
            sprite_bind_group,
            instance_buf,
            instance_capacity: initial_cap,
            radar_pipeline,
            radar_uniform_buf,
            radar_texture,
            radar_bind_group,
            radar_dim,
        };
        renderer.upload_atlas_and_lut(device, queue, app);
        renderer
    }

    /// Uploads current `R8Uint` atlas pages and `RGBA8` `PaletteLightingLut` into GPU memory.
    pub fn upload_atlas_and_lut(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        app: &GameApp,
    ) {
        let req_page_size = u32::from(app.visuals.atlas.page_size()).max(16);
        let req_layers = (app.visuals.atlas.page_count() as u32).max(1);
        let req_lut_h = app.visuals.lut.texture_height().max(1);

        let mut rebind = false;
        if req_page_size != self.atlas_page_size || req_layers != self.atlas_layers {
            let (tex, view) = create_atlas_texture(device, req_page_size, req_layers);
            self.atlas_texture = tex;
            self.atlas_view = view;
            self.atlas_page_size = req_page_size;
            self.atlas_layers = req_layers;
            rebind = true;
        }
        if req_lut_h != self.lut_height {
            let (tex, view) = create_lut_texture(device, req_lut_h);
            self.lut_texture = tex;
            self.lut_view = view;
            self.lut_height = req_lut_h;
            rebind = true;
        }
        if rebind {
            self.sprite_bind_group = create_sprite_bind_group(
                device,
                &self.sprite_bgl,
                &self.sprite_uniform_buf,
                &self.atlas_view,
                &self.lut_view,
            );
        }

        // Upload every resident R8Uint page into the 2D texture array.
        for layer in 0..app.visuals.atlas.page_count() {
            if let Some(pixels) = app.visuals.atlas.page_pixels(layer as u16) {
                let expected = (self.atlas_page_size as usize) * (self.atlas_page_size as usize);
                if pixels.len() == expected {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.atlas_texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: layer as u32,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        pixels,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(self.atlas_page_size),
                            rows_per_image: Some(self.atlas_page_size),
                        },
                        wgpu::Extent3d {
                            width: self.atlas_page_size,
                            height: self.atlas_page_size,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        }

        // Upload 256 x lut_height RGBA8 PaletteLightingLut.
        let lut_bytes = app.visuals.lut.rgba8_bytes();
        let expected_lut = 256usize * (self.lut_height as usize) * 4;
        if lut_bytes.len() == expected_lut {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.lut_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                lut_bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256 * 4),
                    rows_per_image: Some(self.lut_height),
                },
                wgpu::Extent3d {
                    width: 256,
                    height: self.lut_height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    /// Uploads frame uniforms, `SpriteInstance` vertex buffer, and radar minimap, then encodes
    /// the instanced sprite + radar overlay render pass into `encoder`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        viewport_w: u32,
        viewport_h: u32,
        app: &GameApp,
        time_sec: f32,
    ) {
        let vw = viewport_w.max(1);
        let vh = viewport_h.max(1);

        let uniforms = FrameUniforms {
            inv_viewport: [1.0 / vw as f32, 1.0 / vh as f32],
            time_sec,
            lut_house_stride: app.visuals.lut.house_slots().max(1),
        };
        queue.write_buffer(&self.sprite_uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let instances = app.sprite_instances();
        if instances.len() > self.instance_capacity {
            let new_cap = instances.len().next_power_of_two().max(1024);
            self.instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ra_sprite_instances"),
                size: (new_cap * core::mem::size_of::<SpriteInstance>()) as wgpu::BufferAddress,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.instance_capacity = new_cap;
        }
        if !instances.is_empty() {
            queue.write_buffer(&self.instance_buf, 0, bytemuck::cast_slice(instances));
        }

        // Upload 128x128 isometric radar texture + uniform placement.
        let radar_rgba = app.radar_rgba8();
        let expected_radar = (self.radar_dim as usize) * (self.radar_dim as usize) * 4;
        let draw_radar = radar_rgba.len() == expected_radar && vw >= self.radar_dim + 32;
        if draw_radar {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.radar_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                radar_rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.radar_dim * 4),
                    rows_per_image: Some(self.radar_dim),
                },
                wgpu::Extent3d {
                    width: self.radar_dim,
                    height: self.radar_dim,
                    depth_or_array_layers: 1,
                },
            );
            let (rx, ry, rdim) = radar_overlay_rect(vw, self.radar_dim);
            let radar_u = RadarUniforms {
                inv_viewport: [1.0 / vw as f32, 1.0 / vh as f32],
                rect_xy: [rx as f32, ry as f32],
                rect_wh: [rdim as f32, rdim as f32],
                tex_dim: self.radar_dim,
                border_px: 2,
            };
            queue.write_buffer(&self.radar_uniform_buf, 0, bytemuck::bytes_of(&radar_u));
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ra_main_render_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.039,
                        g: 0.055,
                        b: 0.078,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if !instances.is_empty() {
            pass.set_pipeline(&self.sprite_pipeline);
            pass.set_bind_group(0, &self.sprite_bind_group, &[]);
            pass.set_vertex_buffer(0, self.instance_buf.slice(..));
            pass.draw(0..4, 0..(instances.len() as u32));
        }

        if draw_radar {
            pass.set_pipeline(&self.radar_pipeline);
            pass.set_bind_group(0, &self.radar_bind_group, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}

fn create_atlas_texture(
    device: &wgpu::Device,
    page_size: u32,
    layers: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ra_atlas_r8_array"),
        size: wgpu::Extent3d {
            width: page_size,
            height: page_size,
            depth_or_array_layers: layers.max(1),
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor {
        label: Some("ra_atlas_r8_array_view"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    (tex, view)
}

fn create_lut_texture(device: &wgpu::Device, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ra_palette_lut_rgba8"),
        size: wgpu::Extent3d {
            width: 256,
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn create_sprite_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    atlas_view: &wgpu::TextureView,
    lut_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ra_sprite_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(lut_view),
            },
        ],
    })
}

/// Runs a real hardware `wgpu 30` offscreen render + staging buffer pixel readback test
/// verifying WGSL shader compilation, `R8Uint` texture array + LUT binding, and live battle output.
pub fn run_gpu_smoke(config: &DesktopConfig) -> Result<GpuSmokeReport, String> {
    let width = config.width.clamp(160, 2560);
    let height = config.height.clamp(120, 1440);
    let ticks = config.headless_ticks.unwrap_or(30);

    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends_from_pref(config.backend);
    let instance = wgpu::Instance::new(desc);

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| {
        format!(
            "failed to acquire wgpu hardware adapter for backend '{}': {e}",
            config.backend.as_str()
        )
    })?;

    let info = adapter.get_info();

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ra_desktop_gpu_smoke_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }))
    .map_err(|e| format!("failed to create wgpu device on '{}': {e}", info.name))?;

    // Initialize GameApp and step deterministic ticks so battlefield & radar are populated.
    let mut app = GameApp::new(config.edition, width, height);
    if config.no_audio {
        app.audio.set_muted(true);
    }
    let _ = load_local_resources(&mut app, config)?;
    if let Some(mission_idx) = config.campaign {
        app.start_campaign(mission_idx);
    } else {
        app.start_skirmish(0, 0);
    }
    for _ in 0..ticks {
        app.step_one_tick();
    }
    let _ = app.render_frame_rgba8(65_535);

    let t_render = Instant::now();
    let target_format = wgpu::TextureFormat::Rgba8Unorm;
    let mut renderer = WgpuRenderer::new(&device, &queue, target_format, &app);

    let offscreen = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ra_gpu_smoke_offscreen"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let offscreen_view = offscreen.create_view(&wgpu::TextureViewDescriptor::default());

    let unpadded_bpr = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let staging_size = u64::from(padded_bpr) * u64::from(height);

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ra_gpu_smoke_readback"),
        size: staging_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("ra_gpu_smoke_encoder"),
    });
    renderer.encode_frame(
        &device,
        &queue,
        &mut encoder,
        &offscreen_view,
        width,
        height,
        &app,
        (app.world.tick as f32) / 30.0,
    );
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &offscreen,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    queue.submit(core::iter::once(encoder.finish()));

    let slice = staging.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("wgpu device poll failed: {e:?}"))?;
    rx.recv()
        .map_err(|e| format!("staging readback channel closed: {e}"))?
        .map_err(|e| format!("staging buffer map failed: {e:?}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("failed to acquire mapped pixel range: {e:?}"))?;
    let mut pixels = Vec::with_capacity((unpadded_bpr as usize) * (height as usize));
    for row in 0..(height as usize) {
        let start = row * (padded_bpr as usize);
        let end = start + (unpadded_bpr as usize);
        pixels.extend_from_slice(&mapped[start..end]);
    }
    drop(mapped);
    staging.unmap();

    let render_ms = t_render.elapsed().as_secs_f64() * 1000.0;
    let frame_blake3 = to_hex_lower(&blake3_256(&pixels));

    // Count pixels that differ from the background clear color (10, 14, 20).
    let nonzero_pixels = pixels
        .chunks_exact(4)
        .filter(|px| {
            let dr = i32::from(px[0]) - 10;
            let dg = i32::from(px[1]) - 14;
            let db = i32::from(px[2]) - 20;
            dr.abs() > 2 || dg.abs() > 2 || db.abs() > 2
        })
        .count();

    if nonzero_pixels == 0 {
        return Err(format!(
            "GPU smoke rendered blank frame on '{}' ({:?})",
            info.name, info.backend
        ));
    }

    let radar_nonzero_pixels = app
        .radar_rgba8()
        .chunks_exact(4)
        .filter(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
        .count();

    let world_blake3 = app.world_hash_hex().to_owned();

    Ok(GpuSmokeReport {
        engine_version: ra_core::ENGINE_VERSION.to_owned(),
        adapter_name: info.name,
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
        driver: info.driver,
        driver_info: info.driver_info,
        vendor_id: info.vendor,
        device_id: info.device,
        edition: app.edition.slug().to_owned(),
        width,
        height,
        ticks_executed: ticks,
        sprite_count: app.sprite_instances().len(),
        nonzero_pixels,
        radar_nonzero_pixels,
        frame_blake3,
        world_blake3,
        render_ms,
        wgsl_compiled: true,
    })
}
