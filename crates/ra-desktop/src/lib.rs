//! 64-bit native Windows/macOS/Linux desktop client for Red Alert Web.
//!
//! Compiles cleanly both in lightweight headless mode (default) and with full native GPU/Audio/Watch
//! support (`--features gui`: `wgpu 30` DX12/Vulkan/Metal + `winit 0.30` + `cpal 0.18` + `notify 9`).

#![forbid(unsafe_code)]

pub mod cli;
pub mod headless;
pub mod loader;

pub use cli::{json_escape, parse_cli_args, usage_text, DesktopConfig, GpuBackendPref};
pub use headless::{run_headless_session, HeadlessRunReport};
pub use loader::{
    collect_sorted_files, load_local_resources, load_lua_mods_dir, mount_pack_from_path,
    to_posix_relative, LoadedResourcesReport,
};
pub use ra_core::ENGINE_VERSION;

/// Top-level execution router invoked by `main.rs`.
pub fn run_from_config(config: &DesktopConfig) -> Result<(), String> {
    if config.show_help {
        println!("{}", usage_text());
        return Ok(());
    }

    if config.gpu_smoke {
        return Err(String::from(
            "--gpu-smoke requires building ra-desktop with `--features gui`",
        ));
    }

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
