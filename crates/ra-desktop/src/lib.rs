//! 64-bit native Windows/macOS/Linux desktop client for Red Alert Web.
//!
//! Compiles cleanly both in lightweight headless mode (default) and with full native GPU/Audio/Watch
//! support (`--features gui`: `wgpu 30` DX12/Vulkan/Metal + `winit 0.30` + `cpal 0.18` + `notify 9`).

#![forbid(unsafe_code)]

pub mod cli;
#[cfg(feature = "gui")]
pub mod gpu;
pub mod headless;
pub mod loader;
#[cfg(feature = "gui")]
pub mod window;

pub use cli::{json_escape, parse_cli_args, usage_text, DesktopConfig, GpuBackendPref};
#[cfg(feature = "gui")]
pub use gpu::{backends_from_pref, radar_overlay_rect, run_gpu_smoke, GpuSmokeReport, WgpuRenderer};
pub use headless::{run_headless_session, HeadlessRunReport};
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
