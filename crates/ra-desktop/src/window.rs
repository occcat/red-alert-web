//! Native 64-bit `winit 0.30` + `wgpu 30` (DX12 / Vulkan / Metal) windowed desktop shell
//! supporting 120/240Hz `SubTickInterpolator` pacing, live `Alt+1..4` 4-edition hot-switching,
//! Westwood marquee/right-click/radar controls, control groups `0..9`, and `F1`/`F2`/`F10` debug keys.

use std::sync::Arc;
use std::time::Instant;

use ra_app::GameApp;
use ra_core::EditionId;
use ra_render::{SimTickRate, SubTickInterpolator};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::audio_out::NativeAudioOutput;
use crate::cli::DesktopConfig;
use crate::gpu::{backends_from_pref, radar_overlay_rect, WgpuRenderer};
use crate::hot_watcher::ModHotWatcher;
use crate::loader::load_local_resources;

struct GpuSurfaceState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    renderer: WgpuRenderer,
    adapter_name: String,
    backend_label: String,
}

struct DesktopWindowApp {
    config: DesktopConfig,
    app: GameApp,
    gpu: Option<GpuSurfaceState>,
    audio_out: Option<NativeAudioOutput>,
    hot_watcher: Option<ModHotWatcher>,
    interp: SubTickInterpolator,
    start_time: Instant,
    last_frame: Instant,
    modifiers: ModifiersState,
    cursor_px: [i32; 2],
    init_error: Option<String>,
}

impl DesktopWindowApp {
    fn new(config: DesktopConfig) -> Result<Self, String> {
        let mut app = GameApp::new(config.edition, config.width, config.height);
        if config.no_audio {
            app.audio.set_muted(true);
        }
        let _ = load_local_resources(&mut app, &config)?;
        if let Some(mission_idx) = config.campaign {
            app.start_campaign(mission_idx);
        } else {
            app.start_skirmish(0, 0);
        }
        let _ = app.render_frame_rgba8(65_535);
        let audio_out = NativeAudioOutput::try_open(!config.no_audio).ok().flatten();
        let hot_watcher = config
            .mods_dir
            .as_deref()
            .and_then(|dir| ModHotWatcher::start(dir).ok());
        let now = Instant::now();
        Ok(Self {
            config,
            app,
            gpu: None,
            audio_out,
            hot_watcher,
            interp: SubTickInterpolator::new(SimTickRate::Hz30),
            start_time: now,
            last_frame: now,
            modifiers: ModifiersState::empty(),
            cursor_px: [0, 0],
            init_error: None,
        })
    }

    fn init_gpu(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let title = window_title(&self.app, "Initializing...");
        let attrs = WindowAttributes::default()
            .with_title(title)
            .with_inner_size(LogicalSize::new(self.config.width, self.config.height));
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| format!("failed to create native window: {e}"))?,
        );

        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(
            event_loop.owned_display_handle(),
        ));
        desc.backends = backends_from_pref(self.config.backend);
        let instance = wgpu::Instance::new(desc);

        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|e| format!("failed to create wgpu window surface: {e}"))?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("failed to select hardware GPU adapter: {e}"))?;

        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ra_desktop_window_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| format!("failed to create wgpu device on '{}': {e}", info.name))?;

        let phys = window.inner_size();
        let w = phys.width.max(1);
        let h = phys.height.max(1);
        let mut surface_config = surface
            .get_default_config(&adapter, w, h)
            .ok_or_else(|| String::from("surface incompatible with selected GPU adapter"))?;
        surface_config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &surface_config);

        self.app.visuals.width = w.clamp(160, 2560);
        self.app.visuals.height = h.clamp(120, 1440);
        self.app
            .visuals
            .camera
            .set_viewport_size(w as i32, h as i32);

        let renderer = WgpuRenderer::new(&device, &queue, surface_config.format, &self.app);
        let backend_label = format!("{:?}", info.backend);
        window.set_title(&window_title(
            &self.app,
            &format!("{} ({})", info.name, backend_label),
        ));
        window.request_redraw();

        self.gpu = Some(GpuSurfaceState {
            window,
            surface,
            device,
            queue,
            surface_config,
            renderer,
            adapter_name: info.name,
            backend_label,
        });
        Ok(())
    }

    fn mods_bits(&self) -> u32 {
        let mut bits = 0u32;
        if self.modifiers.shift_key() {
            bits |= 1;
        }
        if self.modifiers.control_key() {
            bits |= 2;
        }
        if self.modifiers.alt_key() {
            bits |= 4;
        }
        bits
    }

    fn handle_edition_hot_switch(&mut self, edition: EditionId) {
        self.app.switch_edition(edition);
        let _ = self.app.render_frame_rgba8(65_535);
        if let Some(ref mut gpu) = self.gpu {
            gpu.renderer
                .upload_atlas_and_lut(&gpu.device, &gpu.queue, &self.app);
            gpu.window.set_title(&window_title(
                &self.app,
                &format!("{} ({})", gpu.adapter_name, gpu.backend_label),
            ));
        }
    }

    fn handle_key_event(&mut self, event: &KeyEvent, event_loop: &ActiveEventLoop) {
        let pressed = event.state == ElementState::Pressed;
        let PhysicalKey::Code(code) = event.physical_key else {
            return;
        };

        // Alt+1..4 hot-switches live between all 4 Red Alert editions!
        if pressed && self.modifiers.alt_key() {
            let target = match code {
                KeyCode::Digit1 => Some(EditionId::Ra2),
                KeyCode::Digit2 => Some(EditionId::Roc),
                KeyCode::Digit3 => Some(EditionId::Yr),
                KeyCode::Digit4 => Some(EditionId::Mo),
                _ => None,
            };
            if let Some(ed) = target {
                self.handle_edition_hot_switch(ed);
                return;
            }
        }

        if pressed && code == KeyCode::Escape {
            event_loop.exit();
            return;
        }

        if let Some(vk) = map_keycode_to_vk(code) {
            self.app.handle_key(vk, pressed, self.mods_bits());
        }
    }

    fn render_present_frame(&mut self) {
        let now = Instant::now();
        let dt_us = now
            .duration_since(self.last_frame)
            .as_micros()
            .min(u128::from(u32::MAX)) as u32;
        self.last_frame = now;

        // Keep fixed-timestep rate synchronized with GameApp speed.
        let desired_hz = self.app.game_speed_hz.clamp(10, 60);
        let desired_rate = match desired_hz {
            15 => SimTickRate::Hz15,
            20 => SimTickRate::Hz20,
            30 => SimTickRate::Hz30,
            60 => SimTickRate::Hz60,
            other => SimTickRate::CustomHz(other),
        };
        if self.interp.tick_duration_us() != desired_rate.tick_duration_us() {
            self.interp.set_tick_rate(desired_rate);
        }

        // Drain live `notify 9` Lua hot-reload changes strictly at tick boundaries.
        if let Some(ref watcher) = self.hot_watcher {
            if watcher.pending_count() > 0 {
                let _ = watcher.drain_into_app(&mut self.app);
            }
        }

        let step = self.interp.advance_frame_us(dt_us);
        if !self.app.paused {
            for _ in 0..step.ticks_to_advance.min(8) {
                self.app.step_one_tick();
            }
        }

        // Feed low-latency cpal stereo audio output from the 64-channel spatial mixer.
        if let Some(ref audio) = self.audio_out {
            audio.pump_from_app(&mut self.app);
        }

        let alpha = if self.app.paused {
            65_535
        } else {
            step.alpha_q16
        };
        let _ = self.app.render_frame_rgba8(alpha);

        let time_sec = now.duration_since(self.start_time).as_secs_f32();

        let Some(ref mut gpu) = self.gpu else {
            return;
        };

        if self.app.visuals.atlas.has_dirty_pages() || self.app.visuals.lut.is_dirty() {
            gpu.renderer
                .upload_atlas_and_lut(&gpu.device, &gpu.queue, &self.app);
            let _ = self.app.visuals.atlas.take_dirty_pages();
            self.app.visuals.lut.clear_dirty();
        }

        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                gpu.surface.configure(&gpu.device, &gpu.surface_config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                return;
            }
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ra_window_frame_encoder"),
            });
        gpu.renderer.encode_frame(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &view,
            gpu.surface_config.width,
            gpu.surface_config.height,
            &self.app,
            time_sec,
        );
        gpu.queue.submit(core::iter::once(encoder.finish()));
        gpu.queue.present(frame);
        gpu.window.request_redraw();
    }
}

impl ApplicationHandler for DesktopWindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() {
            if let Err(err) = self.init_gpu(event_loop) {
                self.init_error = Some(err);
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    if let Some(ref mut gpu) = self.gpu {
                        gpu.surface_config.width = size.width;
                        gpu.surface_config.height = size.height;
                        gpu.surface.configure(&gpu.device, &gpu.surface_config);
                    }
                    self.app.visuals.width = size.width.clamp(160, 2560);
                    self.app.visuals.height = size.height.clamp(120, 1440);
                    self.app
                        .visuals
                        .camera
                        .set_viewport_size(size.width as i32, size.height as i32);
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let x = position.x.round() as i32;
                let y = position.y.round() as i32;
                self.cursor_px = [x, y];
                self.app.handle_pointer(0, 0, x, y, self.mods_bits());
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let btn = match button {
                    MouseButton::Left => 0u32,
                    MouseButton::Middle => 1u32,
                    MouseButton::Right => 2u32,
                    _ => return,
                };
                let [x, y] = self.cursor_px;
                let mods = self.mods_bits();

                // Left-click inside top-right radar box pans camera immediately.
                if state == ElementState::Pressed && btn == 0 {
                    if let Some(ref gpu) = self.gpu {
                        let radar_dim = u32::from(self.app.visuals.radar.width());
                        let (rx, ry, rdim) =
                            radar_overlay_rect(gpu.surface_config.width, radar_dim);
                        let ux = x.max(0) as u32;
                        let uy = y.max(0) as u32;
                        if ux >= rx && ux < rx + rdim && uy >= ry && uy < ry + rdim {
                            self.app
                                .handle_pointer(4, 0, (ux - rx) as i32, (uy - ry) as i32, mods);
                            return;
                        }
                    }
                }

                let kind = if state == ElementState::Pressed { 1 } else { 2 };
                self.app.handle_pointer(kind, btn, x, y, mods);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -(y * 40.0).round() as i32,
                    MouseScrollDelta::PixelDelta(pos) => -pos.y.round() as i32,
                };
                self.app.handle_pointer(3, 0, 0, dy, self.mods_bits());
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key_event(&event, event_loop);
            }
            WindowEvent::RedrawRequested => {
                self.render_present_frame();
            }
            _ => {}
        }
    }
}

fn window_title(app: &GameApp, gpu_info: &str) -> String {
    format!(
        "Red Alert Web v{} | {} [Alt+1..4 切版本] | {}",
        ra_core::ENGINE_VERSION,
        app.edition.display_name(),
        gpu_info
    )
}

fn map_keycode_to_vk(code: KeyCode) -> Option<u32> {
    match code {
        KeyCode::ArrowLeft => Some(37),
        KeyCode::ArrowUp => Some(38),
        KeyCode::ArrowRight => Some(39),
        KeyCode::ArrowDown => Some(40),
        KeyCode::Digit0 => Some(48),
        KeyCode::Digit1 => Some(49),
        KeyCode::Digit2 => Some(50),
        KeyCode::Digit3 => Some(51),
        KeyCode::Digit4 => Some(52),
        KeyCode::Digit5 => Some(53),
        KeyCode::Digit6 => Some(54),
        KeyCode::Digit7 => Some(55),
        KeyCode::Digit8 => Some(56),
        KeyCode::Digit9 => Some(57),
        KeyCode::KeyA => Some(65),
        KeyCode::KeyD => Some(68),
        KeyCode::KeyH => Some(72),
        KeyCode::KeyS => Some(83),
        KeyCode::KeyW => Some(87),
        KeyCode::F1 | KeyCode::Space => Some(112),
        KeyCode::F2 => Some(113),
        KeyCode::F10 => Some(121),
        _ => None,
    }
}

/// Launches the interactive 64-bit native `winit 0.30` + `wgpu 30` desktop window.
pub fn run_native_window(config: &DesktopConfig) -> Result<(), String> {
    let event_loop =
        EventLoop::new().map_err(|e| format!("failed to initialize winit EventLoop: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut runner = DesktopWindowApp::new(config.clone())?;
    event_loop
        .run_app(&mut runner)
        .map_err(|e| format!("native window event loop error: {e}"))?;

    if let Some(err) = runner.init_error {
        return Err(err);
    }
    Ok(())
}
