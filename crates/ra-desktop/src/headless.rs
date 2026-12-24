//! Deterministic headless simulation & software-framebuffer verification runner.

use std::time::Instant;

use ra_app::GameApp;
use ra_core::{blake3_256, to_hex_lower};

use crate::cli::{json_escape, DesktopConfig};
use crate::loader::load_local_resources;

/// Structured telemetry produced by [`run_headless_session`].
#[derive(Clone, Debug, PartialEq)]
pub struct HeadlessRunReport {
    pub engine_version: String,
    pub edition: String,
    pub edition_name: String,
    pub mode: String,
    pub ticks_executed: u32,
    pub elapsed_ms: f64,
    pub sim_ticks_per_sec: f64,
    pub world_blake3: String,
    pub folded_blake3_64: String,
    pub frame_blake3: String,
    pub frame_width: u32,
    pub frame_height: u32,
    pub sprite_count: usize,
    pub nonzero_pixels: usize,
    pub unit_count: usize,
    pub enemy_count: usize,
    pub hot_reload_gen: u64,
    pub vfs_files_mounted: usize,
    pub lua_mods_loaded: usize,
    pub packs_mounted: usize,
    pub net_relay: Option<String>,
}

impl HeadlessRunReport {
    /// Formats this report as deterministic compact JSON without external serializer deps.
    pub fn to_json(&self) -> String {
        let relay_json = match &self.net_relay {
            Some(addr) => format!("\"{}\"", json_escape(addr)),
            None => String::from("null"),
        };
        format!(
            concat!(
                "{{\"engine_version\":\"{}\",\"edition\":\"{}\",\"edition_name\":\"{}\",",
                "\"mode\":\"{}\",\"ticks_executed\":{},\"elapsed_ms\":{:.3},",
                "\"sim_ticks_per_sec\":{:.2},\"world_blake3\":\"{}\",",
                "\"folded_blake3_64\":\"{}\",\"frame_blake3\":\"{}\",",
                "\"frame_width\":{},\"frame_height\":{},\"sprite_count\":{},",
                "\"nonzero_pixels\":{},\"unit_count\":{},\"enemy_count\":{},",
                "\"hot_reload_gen\":{},\"vfs_files_mounted\":{},\"lua_mods_loaded\":{},",
                "\"packs_mounted\":{},\"net_relay\":{}}}"
            ),
            json_escape(&self.engine_version),
            json_escape(&self.edition),
            json_escape(&self.edition_name),
            json_escape(&self.mode),
            self.ticks_executed,
            self.elapsed_ms,
            self.sim_ticks_per_sec,
            self.world_blake3,
            self.folded_blake3_64,
            self.frame_blake3,
            self.frame_width,
            self.frame_height,
            self.sprite_count,
            self.nonzero_pixels,
            self.unit_count,
            self.enemy_count,
            self.hot_reload_gen,
            self.vfs_files_mounted,
            self.lua_mods_loaded,
            self.packs_mounted,
            relay_json,
        )
    }
}

/// Boots [`GameApp`], mounts configured resources/packs/mods, runs `N` deterministic ticks,
/// renders a verification frame, and returns [`HeadlessRunReport`].
pub fn run_headless_session(config: &DesktopConfig) -> Result<HeadlessRunReport, String> {
    let mut app = GameApp::new(config.edition, config.width, config.height);
    if config.no_audio {
        app.audio.set_muted(true);
    }
    let loaded = load_local_resources(&mut app, config)?;

    let mode = if let Some(mission_idx) = config.campaign {
        app.start_campaign(mission_idx);
        format!("campaign:{mission_idx}")
    } else {
        app.start_skirmish(0, 0);
        String::from("skirmish")
    };

    let ticks = config.headless_ticks.unwrap_or(60);
    let t0 = Instant::now();
    for _ in 0..ticks {
        app.step_one_tick();
    }
    let elapsed_s = t0.elapsed().as_secs_f64();
    let elapsed_ms = elapsed_s * 1000.0;
    let sim_ticks_per_sec = if elapsed_s > 0.0 {
        f64::from(ticks) / elapsed_s
    } else {
        0.0
    };

    let rgba = app.render_frame_rgba8(65_535);
    let frame_blake3 = to_hex_lower(&blake3_256(rgba));
    let nonzero_pixels = rgba
        .chunks_exact(4)
        .filter(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
        .count();

    let world_blake3 = app.world_hash_hex().to_owned();
    let folded_blake3_64 = format!("{:016x}", app.world.folded_blake3_64());

    Ok(HeadlessRunReport {
        engine_version: ra_core::ENGINE_VERSION.to_owned(),
        edition: app.edition.slug().to_owned(),
        edition_name: app.edition.display_name().to_owned(),
        mode,
        ticks_executed: ticks,
        elapsed_ms,
        sim_ticks_per_sec,
        world_blake3,
        folded_blake3_64,
        frame_blake3,
        frame_width: app.visuals.width,
        frame_height: app.visuals.height,
        sprite_count: app.sprite_instances().len(),
        nonzero_pixels,
        unit_count: app.world.house_unit_count(0),
        enemy_count: app.world.house_unit_count(1),
        hot_reload_gen: app.hot_reload.generation(),
        vfs_files_mounted: loaded.vfs_files_mounted,
        lua_mods_loaded: loaded.lua_mods_loaded,
        packs_mounted: loaded.packs_mounted,
        net_relay: config.net_relay.clone(),
    })
}
