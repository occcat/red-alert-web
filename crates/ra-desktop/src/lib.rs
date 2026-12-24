//! 64-bit native Windows/macOS/Linux desktop client for Red Alert Web.
//!
//! Compiles cleanly both in lightweight headless mode (default) and with full native GPU/Audio/Watch
//! support (`--features gui`: `wgpu 30` DX12/Vulkan/Metal + `winit 0.30` + `cpal 0.18` + `notify 9`).

#![forbid(unsafe_code)]

pub mod audio_out;
pub mod cli;
#[cfg(feature = "gui")]
pub mod gpu;
pub mod headless;
pub mod hot_watcher;
pub mod loader;
#[cfg(feature = "gui")]
pub mod window;

#[cfg(feature = "gui")]
pub use audio_out::NativeAudioOutput;
pub use audio_out::{
    resample_stereo_linear, StereoRingBuffer, DEFAULT_RING_CAPACITY_SAMPLES, MIXER_SAMPLE_RATE_HZ,
};
pub use cli::{json_escape, parse_cli_args, usage_text, DesktopConfig, GpuBackendPref};
#[cfg(feature = "gui")]
pub use gpu::{
    backends_from_pref, radar_overlay_rect, run_gpu_smoke, GpuSmokeReport, WgpuRenderer,
};
pub use headless::{run_headless_session, HeadlessRunReport};
pub use hot_watcher::LuaReloadQueue;
#[cfg(feature = "gui")]
pub use hot_watcher::ModHotWatcher;
pub use loader::{
    collect_sorted_files, load_local_resources, load_lua_mods_dir, mount_pack_from_path,
    to_posix_relative, LoadedResourcesReport,
};
pub use ra_core::ENGINE_VERSION;
#[cfg(feature = "gui")]
pub use window::run_native_window;

/// Top-level execution router invoked by `main.rs`.
pub fn run_from_config(config: &DesktopConfig) -> Result<(), String> {
    if config.show_help {
        println!("{}", usage_text());
        return Ok(());
    }

    if config.gpu_smoke {
        #[cfg(feature = "gui")]
        {
            let report = gpu::run_gpu_smoke(config)?;
            if config.json {
                println!("{}", report.to_json());
            } else {
                println!(
                    "Red Alert Web GPU Smoke [{} | {}] edition={} {}x{} sprites={} nonzero={} render={:.2}ms frame_blake3={}",
                    report.adapter_name,
                    report.backend,
                    report.edition,
                    report.width,
                    report.height,
                    report.sprite_count,
                    report.nonzero_pixels,
                    report.render_ms,
                    report.frame_blake3
                );
            }
            return Ok(());
        }
        #[cfg(not(feature = "gui"))]
        {
            return Err(String::from(
                "--gpu-smoke requires building ra-desktop with `--features gui`",
            ));
        }
    }

    if config.headless_ticks.is_some() {
        return run_and_print_headless(config);
    }

    #[cfg(feature = "gui")]
    {
        if !config.json {
            return window::run_native_window(config);
        }
    }

    run_and_print_headless(config)
}

fn run_and_print_headless(config: &DesktopConfig) -> Result<(), String> {
    let report = run_headless_session(config)?;
    if config.json {
        println!("{}", report.to_json());
    } else {
        println!(
            "Red Alert Web v{} [{} | {}] ticks={} elapsed={:.2}ms ({:.1} ticks/s) sprites={} world_blake3={}",
            report.engine_version,
            report.edition,
            report.mode,
            report.ticks_executed,
            report.elapsed_ms,
            report.sim_ticks_per_sec,
            report.sprite_count,
            report.world_blake3
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ra_app::GameApp;
    use ra_cas::{
        blake3_hex, sha256_hex, AssetCodec, PackAssetEntry, PackManifest, PACK_MANIFEST_SCHEMA,
    };
    use ra_core::EditionId;

    use super::*;

    static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("ra_desktop_test_{tag}_{}_{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            if let Err(e) = fs::create_dir_all(&dir) {
                panic!("failed to create test temp dir {}: {e}", dir.display());
            }
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cli_parser_supports_all_flags_and_rejects_invalid() {
        let parsed = parse_cli_args([
            "--edition",
            "mo",
            "--resources",
            "resources",
            "--mount-pack",
            "packs/demo",
            "--mount-pack",
            "packs/extra/pack.json",
            "--mods-dir",
            "mods",
            "--campaign",
            "2",
            "--headless-ticks",
            "90",
            "--gpu-smoke",
            "--backend",
            "vulkan",
            "--width",
            "1024",
            "--height",
            "640",
            "--no-audio",
            "--net-relay",
            "ws://127.0.0.1:8787",
            "--json",
        ]);
        let Ok(cfg) = parsed else {
            panic!("expected valid CLI arguments");
        };
        assert_eq!(cfg.edition, EditionId::Mo);
        assert_eq!(cfg.resources_dir, Some(PathBuf::from("resources")));
        assert_eq!(cfg.mount_packs.len(), 2);
        assert_eq!(cfg.mods_dir, Some(PathBuf::from("mods")));
        assert!(!cfg.skirmish);
        assert_eq!(cfg.campaign, Some(2));
        assert_eq!(cfg.headless_ticks, Some(90));
        assert!(cfg.gpu_smoke);
        assert_eq!(cfg.backend, GpuBackendPref::Vulkan);
        assert_eq!(cfg.width, 1024);
        assert_eq!(cfg.height, 640);
        assert!(cfg.no_audio);
        assert_eq!(cfg.net_relay.as_deref(), Some("ws://127.0.0.1:8787"));
        assert!(cfg.json);

        assert!(parse_cli_args(["--edition", "invalid"]).is_err());
        assert!(parse_cli_args(["--backend", "opengl"]).is_err());
        assert!(parse_cli_args(["--headless-ticks"]).is_err());
        assert!(parse_cli_args(["--unknown-flag"]).is_err());
        assert_eq!(json_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
        assert!(usage_text().contains("--gpu-smoke"));
    }

    #[test]
    fn four_editions_headless_simulation_is_bit_deterministic() {
        for edition in [EditionId::Ra2, EditionId::Roc, EditionId::Yr, EditionId::Mo] {
            let cfg = DesktopConfig {
                edition,
                headless_ticks: Some(45),
                width: 640,
                height: 360,
                no_audio: true,
                json: true,
                ..DesktopConfig::default()
            };
            let Ok(r1) = run_headless_session(&cfg) else {
                panic!("first headless run failed for {}", edition.slug());
            };
            let Ok(r2) = run_headless_session(&cfg) else {
                panic!("second headless run failed for {}", edition.slug());
            };
            assert_eq!(r1.edition, edition.slug());
            assert_eq!(r1.ticks_executed, 45);
            assert_eq!(r1.world_blake3, r2.world_blake3);
            assert_eq!(r1.folded_blake3_64, r2.folded_blake3_64);
            assert_eq!(r1.frame_blake3, r2.frame_blake3);
            assert_eq!(r1.world_blake3.len(), 64);
            assert!(r1.sprite_count > 0);
            assert!(r1.nonzero_pixels > 0);
            let json = r1.to_json();
            assert!(json.contains(&format!("\"edition\":\"{}\"", edition.slug())));
            assert!(json.contains("\"world_blake3\":\""));
        }
    }

    #[test]
    fn resources_mods_hot_reload_and_cas_pack_mount_work_end_to_end() {
        let tmp = TempDirGuard::new("loader");
        let res_dir = tmp.0.join("resources").join("republic-of-china");
        let mods_dir = tmp.0.join("mods");
        let pack_dir = tmp.0.join("pack_demo");
        let blobs_dir = pack_dir.join("blobs");
        assert!(fs::create_dir_all(&res_dir).is_ok());
        assert!(fs::create_dir_all(&mods_dir).is_ok());
        assert!(fs::create_dir_all(&blobs_dir).is_ok());

        // 1. Write local resource INI overlay
        assert!(fs::write(res_dir.join("overlay.ini"), b"[General]\nName=RoCTest\n").is_ok());

        // 2. Write Lua 5.4 mod script registering a custom unit via `ra.define_unit`
        let mod_v1 = r#"
ra.define_unit({
    id = "CHINAHOVER",
    display_name = "Dragon Hover Tank",
    cost = 1400,
    strength = 550,
    speed = 8,
    armor = "heavy",
    primary_weapon = "120mm",
    art_image = "HTNK",
})
"#;
        let mod_path = mods_dir.join("dragon.lua");
        assert!(fs::write(&mod_path, mod_v1).is_ok());

        // 3. Build a valid 4-layer CAS pack (`pack.json` + `blobs/<sha256>`)
        let pack_lua = br#"
ra.define_unit({
    id = "PACKTANK",
    display_name = "CAS Verified Tank",
    cost = 1600,
    strength = 600,
    speed = 7,
    armor = "heavy",
    primary_weapon = "120mm",
    art_image = "MTNK",
})
"#;
        let sha = sha256_hex(pack_lua);
        let b3 = blake3_hex(pack_lua);
        assert!(fs::write(blobs_dir.join(&sha), pack_lua).is_ok());
        let mut manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: String::from("test-pack"),
            version: String::from("1.0.0"),
            priority: 10,
            assets: vec![PackAssetEntry {
                logical_path: String::from("mods/pack_tank.lua"),
                codec: AssetCodec::Lua,
                sha256: sha,
                blake3: Some(b3),
                raw_sha256: None,
                compressed_bytes: pack_lua.len() as u64,
                raw_bytes: pack_lua.len() as u64,
            }],
            root_sha256: String::new(),
            ed25519_sig: None,
        };
        let Ok(root) = manifest.compute_root_sha256() else {
            panic!("compute_root_sha256 failed");
        };
        manifest.root_sha256 = root;
        let Ok(manifest_json) = manifest.to_json_pretty() else {
            panic!("to_json_pretty failed");
        };
        assert!(fs::write(pack_dir.join("pack.json"), &manifest_json).is_ok());

        // Run loader + headless session
        let cfg = DesktopConfig {
            edition: EditionId::Roc,
            resources_dir: Some(tmp.0.join("resources")),
            mount_packs: vec![pack_dir],
            mods_dir: Some(mods_dir.clone()),
            headless_ticks: Some(20),
            width: 640,
            height: 360,
            no_audio: true,
            ..DesktopConfig::default()
        };
        let mut app = GameApp::new(cfg.edition, cfg.width, cfg.height);
        let loaded = match load_local_resources(&mut app, &cfg) {
            Ok(report) => report,
            Err(err) => panic!("load_local_resources failed: {err}"),
        };
        assert_eq!(loaded.vfs_files_mounted, 2); // overlay.ini + 1 pack asset
        assert_eq!(loaded.packs_mounted, 1);
        assert_eq!(loaded.lua_mods_loaded, 1);
        assert!(app.sandbox.registry().units.contains_key("CHINAHOVER"));
        assert!(app.sandbox.registry().units.contains_key("PACKTANK"));

        // Layer-1 CAS security rejects path traversal manifests
        let evil_json = manifest_json.replace("mods/pack_tank.lua", "../escape.lua");
        assert!(app.mount_pack_json(evil_json.as_bytes()).is_err());

        // 4. Verify tick-boundary Lua hot-reload queue updates cost live
        let mod_v2 = mod_v1.replace("cost = 1400", "cost = 1250");
        assert!(fs::write(&mod_path, mod_v2).is_ok());
        let queue = LuaReloadQueue::new();
        let Ok(enqueued) = queue.push_file_from_disk(&mods_dir, &mod_path) else {
            panic!("push_file_from_disk failed");
        };
        assert!(enqueued);
        assert_eq!(queue.pending_count(), 1);
        let outcomes = queue.drain_into_app(&mut app);
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].is_ok());
        assert_eq!(
            app.sandbox
                .registry()
                .units
                .get("CHINAHOVER")
                .map(|u| u.cost),
            Some(1250)
        );
    }

    #[test]
    fn desktop_loader_recursively_unpacks_nested_mix_into_edition_pack() {
        let tmp = TempDirGuard::new("mix_loader");
        let res_dir = tmp.0.join("resources").join("red-alert-2");
        assert!(fs::create_dir_all(&res_dir).is_ok());

        let pal = vec![20u8; 768];
        let shp = ra_formats::ShpFile::build_synthetic(60, 48, 1);
        let inner_mix =
            ra_formats::build_plain_mix(&[("isotem.pal", &pal), ("gtnkicon.shp", &shp)], true);
        let outer_mix = ra_formats::build_plain_mix(&[("local.mix", &inner_mix)], true);
        assert!(fs::write(res_dir.join("ra2.mix"), &outer_mix).is_ok());

        let cfg = DesktopConfig {
            edition: EditionId::Ra2,
            resources_dir: Some(tmp.0.join("resources")),
            width: 320,
            height: 200,
            no_audio: true,
            ..DesktopConfig::default()
        };
        let mut app = GameApp::new(cfg.edition, cfg.width, cfg.height);
        let Ok(report) = load_local_resources(&mut app, &cfg) else {
            panic!("load_local_resources failed on nested MIX");
        };
        assert_eq!(report.vfs_files_mounted, 2);
        assert!(app.vfs.contains("isotem.pal"));
        assert!(app.vfs.contains("gtnkicon.shp"));
    }

    #[test]
    fn stereo_ring_buffer_and_resampler_preserve_channels_and_bounds() {
        let ring = StereoRingBuffer::new(1024);
        let stereo_in = [0.25f32, -0.25, 0.5, -0.5, 1.0, -1.0, 0.0, 0.0];
        ring.push_interleaved(&stereo_in);
        assert_eq!(ring.buffered_frames(), 4);

        let mut out_f32 = [0.0f32; 8];
        ring.pop_into_f32(&mut out_f32, 2);
        assert_eq!(out_f32, stereo_in);
        assert_eq!(ring.buffered_frames(), 0);

        ring.push_interleaved(&[1.0, -1.0]);
        let mut out_i16 = [0i16; 2];
        ring.pop_into_i16(&mut out_i16, 2);
        assert_eq!(out_i16, [32_767, -32_767]);

        ring.push_interleaved(&[1.0, -1.0]);
        let mut out_u16 = [0u16; 2];
        ring.pop_into_u16(&mut out_u16, 2);
        assert_eq!(out_u16, [65_535, 0]);

        let src_44k = vec![0.5f32; 441 * 2];
        let resampled_48k = resample_stereo_linear(&src_44k, 44_100, 48_000);
        assert_eq!(resampled_48k.len(), 480 * 2);
        assert!((resampled_48k[0] - 0.5).abs() < 1e-5);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn gpu_smoke_compiles_wgsl_and_renders_live_battle_frame() {
        let cfg = DesktopConfig {
            edition: EditionId::Mo,
            headless_ticks: Some(24),
            gpu_smoke: true,
            backend: GpuBackendPref::Auto,
            width: 640,
            height: 360,
            no_audio: true,
            json: true,
            ..DesktopConfig::default()
        };
        let Ok(report) = run_gpu_smoke(&cfg) else {
            panic!("expected hardware wgpu offscreen smoke test to succeed");
        };
        assert!(report.wgsl_compiled);
        assert!(!report.adapter_name.is_empty());
        assert_eq!(report.edition, "mo");
        assert!(report.sprite_count > 0);
        assert!(report.nonzero_pixels > 100);
        assert!(report.radar_nonzero_pixels > 0);
        assert_eq!(report.frame_blake3.len(), 64);
        assert_eq!(report.world_blake3.len(), 64);
        let json = report.to_json();
        assert!(json.contains("\"wgsl_compiled\":true"));
    }

    #[cfg(feature = "gui")]
    #[test]
    fn notify_hot_watcher_starts_and_applies_mod_script() {
        let tmp = TempDirGuard::new("watcher");
        let Ok(watcher) = ModHotWatcher::start(&tmp.0) else {
            panic!("ModHotWatcher::start failed");
        };
        assert!(watcher.watched_root().is_dir());

        let script = tmp.0.join("live_reload.lua");
        let code = r#"
ra.define_unit({
    id = "WATCHUNIT",
    display_name = "Watched Mod Unit",
    cost = 900,
    strength = 300,
    speed = 9,
    armor = "light",
    primary_weapon = "Vulcan",
    art_image = "MTNK",
})
"#;
        assert!(fs::write(&script, code).is_ok());

        // Trigger deterministic queue ingest (in case OS notification coalesces asynchronously)
        let _ = watcher
            .queue()
            .push_file_from_disk(watcher.watched_root(), &script);

        let mut app = GameApp::new(EditionId::Ra2, 640, 360);
        let outcomes = watcher.drain_into_app(&mut app);
        assert!(!outcomes.is_empty());
        assert!(outcomes.iter().all(Result::is_ok));
        assert!(app.sandbox.registry().units.contains_key("WATCHUNIT"));
    }
}
