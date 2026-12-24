//! Cross-architecture bit-parity verifier, lockstep/rollback harness,
//! 4-edition real asset scanner, campaign Lua golden-trace runner, and
//! headless software rendering verifier.
//!
//! Enforces `#![forbid(unsafe_code)]` and zero production `unwrap`/`expect`.

#![forbid(unsafe_code)]

pub mod campaign;
pub mod lockstep;
pub mod parity;
pub mod render;
pub mod scanner;

pub use campaign::{
    run_campaign_golden, CampaignGoldenConfig, CampaignGoldenReport, RealMissionSummary,
    SyntheticSuiteSummary,
};
pub use lockstep::{
    run_lockstep_verify, LockstepPhaseSummary, LockstepVerifyConfig, LockstepVerifyReport,
};
pub use parity::{run_parity_bench, ParityBenchConfig, ParityBenchReport};
pub use ra_core::ENGINE_VERSION;
pub use render::{run_render_golden, RenderGoldenConfig, RenderGoldenReport};
pub use scanner::{
    run_scan_resources, EditionScanSummary, FormatStat, PairwiseOverlapRatio, ScanResourcesConfig,
    ScanResourcesReport,
};

/// Executes a parsed CLI invocation (`args` excluding `argv[0]`), returning formatted stdout
/// text on success or an error diagnostic on failure.
pub fn run_cli(args: &[String]) -> Result<String, String> {
    let Some(subcmd) = args.first().map(String::as_str) else {
        return Ok(usage_text());
    };
    let rest = &args[1..];
    match subcmd {
        "-h" | "--help" | "help" => Ok(usage_text()),
        "-V" | "--version" => Ok(format!("ra-qa {ENGINE_VERSION}")),
        "parity-bench" => handle_parity_bench(rest),
        "lockstep-verify" => handle_lockstep_verify(rest),
        "scan-resources" => handle_scan_resources(rest),
        "campaign-golden" => handle_campaign_golden(rest),
        "render-golden" => handle_render_golden(rest),
        other => Err(format!("unknown subcommand '{other}'\n\n{}", usage_text())),
    }
}

/// Returns CLI help text describing all available `ra-qa` subcommands.
pub fn usage_text() -> String {
    format!(
        "Red Alert Web QA Harness v{ENGINE_VERSION}\n\
         \n\
         USAGE:\n\
           ra-qa <SUBCOMMAND> [OPTIONS]\n\
         \n\
         SUBCOMMANDS:\n\
           parity-bench     [--units 10000] [--ticks 1000] [--edition mo] [--seed 2026] [--no-repeat] [--json]\n\
           lockstep-verify  [--ticks 500] [--rtt-ms 120] [--seed 4242] [--json]\n\
           scan-resources   --root <DIR> [--json [<OUT>]] [--strict]\n\
           campaign-golden  [--resources <DIR>] [--synthetic] [--json [<OUT>]]\n\
           render-golden    [--width 320] [--height 240] [--json]\n"
    )
}

fn next_arg<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value after '{flag}'"))
}

fn handle_parity_bench(args: &[String]) -> Result<String, String> {
    let mut cfg = ParityBenchConfig::default();
    let mut json = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--units" => {
                let raw = next_arg(args, &mut i, "--units")?;
                cfg.units = raw
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --units '{raw}': {e}"))?;
            }
            "--ticks" => {
                let raw = next_arg(args, &mut i, "--ticks")?;
                cfg.ticks = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --ticks '{raw}': {e}"))?;
            }
            "--edition" => {
                let raw = next_arg(args, &mut i, "--edition")?;
                cfg.edition = ra_core::EditionId::from_slug(raw)
                    .ok_or_else(|| format!("unknown --edition '{raw}' (use ra2|roc|yr|mo)"))?;
            }
            "--seed" => {
                let raw = next_arg(args, &mut i, "--seed")?;
                cfg.seed = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --seed '{raw}': {e}"))?;
            }
            "--no-repeat" => cfg.verify_repeat = false,
            "--json" => json = true,
            other => return Err(format!("unknown parity-bench option '{other}'")),
        }
        i += 1;
    }

    let report = run_parity_bench(&cfg)?;
    if json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize ParityBenchReport: {e}"))
    } else {
        Ok(format!(
            "parity-bench ({}/{} | edition={} | units={} | ticks={})\n  \
             world_blake3={} folded_blake3_64={}\n  \
             median={:.2} us/tick  p95={:.2} us/tick  throughput={:.1} ticks/s\n  \
             lua_hooks={} flow_hits={} flow_misses={} repeat_bit_parity={}",
            report.os,
            report.arch,
            report.edition,
            report.entity_count,
            report.ticks,
            report.world_blake3,
            report.folded_blake3_64,
            report.median_us_per_tick,
            report.p95_us_per_tick,
            report.ticks_per_sec,
            report.lua_hooks_executed,
            report.flow_cache_hits,
            report.flow_cache_misses,
            report.repeat_bit_parity
        ))
    }
}

fn handle_lockstep_verify(args: &[String]) -> Result<String, String> {
    let mut cfg = LockstepVerifyConfig::default();
    let mut json = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--ticks" => {
                let raw = next_arg(args, &mut i, "--ticks")?;
                cfg.ticks = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --ticks '{raw}': {e}"))?;
            }
            "--rtt-ms" => {
                let raw = next_arg(args, &mut i, "--rtt-ms")?;
                cfg.rtt_ms = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --rtt-ms '{raw}': {e}"))?;
            }
            "--seed" => {
                let raw = next_arg(args, &mut i, "--seed")?;
                cfg.seed = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --seed '{raw}': {e}"))?;
            }
            "--json" => json = true,
            other => return Err(format!("unknown lockstep-verify option '{other}'")),
        }
        i += 1;
    }

    let report = run_lockstep_verify(&cfg)?;
    if json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize LockstepVerifyReport: {e}"))
    } else {
        Ok(format!(
            "lockstep-verify (ticks={} | high_rtt={}ms | elapsed={:.1}ms)\n  \
             low-rtt  [{}]: parity={} ticks_checked={} avg_pkt={:.1}B blake3={}\n  \
             high-rtt [{}]: parity={} rollbacks={} resim_ticks={} desync_probe={} blake3={}\n  \
             rarpl    : bytes={} keyframes={} replay_parity={} blake3={}",
            cfg.ticks,
            report.high_rtt_rollback.rtt_ms,
            report.elapsed_ms,
            report.low_rtt_lockstep.mode_name,
            report.low_rtt_lockstep.parity_ok,
            report.low_rtt_lockstep.per_tick_checks_passed,
            report.low_rtt_lockstep.avg_packet_bytes,
            report.low_rtt_lockstep.peer_a_blake3,
            report.high_rtt_rollback.mode_name,
            report.high_rtt_rollback.parity_ok,
            report.high_rtt_rollback.rollbacks,
            report.high_rtt_rollback.resim_ticks,
            report.high_rtt_rollback.desync_probe_caught,
            report.high_rtt_rollback.peer_a_blake3,
            report.rarpl_bytes,
            report.rarpl_keyframes,
            report.rarpl_parity_ok,
            report.rarpl_replay_blake3
        ))
    }
}

fn handle_scan_resources(args: &[String]) -> Result<String, String> {
    let mut root: Option<std::path::PathBuf> = None;
    let mut json_out: Option<std::path::PathBuf> = None;
    let mut print_json = false;
    let mut strict = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                let raw = next_arg(args, &mut i, "--root")?;
                root = Some(std::path::PathBuf::from(raw));
            }
            "--json" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with("--") {
                        i += 1;
                        json_out = Some(std::path::PathBuf::from(next));
                    } else {
                        print_json = true;
                    }
                } else {
                    print_json = true;
                }
            }
            "--strict" => strict = true,
            other => return Err(format!("unknown scan-resources option '{other}'")),
        }
        i += 1;
    }

    let Some(root) = root else {
        return Err(String::from(
            "scan-resources requires '--root <DIR>' pointing to edition folders",
        ));
    };

    let cfg = ScanResourcesConfig {
        root,
        json_out: json_out.clone(),
        strict,
    };
    let report = run_scan_resources(&cfg)?;
    if print_json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize ScanResourcesReport: {e}"))
    } else {
        let mut out = format!(
            "scan-resources (root={} | editions={} | mix={} nested={} poison={} | failures={} | cas_savings={:.1}% | elapsed={:.1}ms)",
            report.root,
            report.editions.len(),
            report.total_mix_files,
            report.total_nested_mix_files,
            report.total_poison_sentinels_quarantined,
            report.total_failures,
            report.cas_dedup.savings_ratio * 100.0,
            report.elapsed_ms
        );
        for ed in &report.editions {
            out.push_str(&format!(
                "\n  [{:<3}] mix={} (classic={} plain={} enc={}) poison={} pal={} shp={} tmp={} vxl={} hva={} csf={}({}) aud={} bag={} map={} rules={} failures={}",
                ed.edition,
                ed.mix_files,
                ed.mix_classic,
                ed.mix_plain,
                ed.mix_encrypted,
                ed.poison_sentinels_quarantined,
                ed.pal.ok,
                ed.shp.ok,
                ed.tmp.ok,
                ed.vxl.ok,
                ed.hva.ok,
                ed.csf.ok,
                ed.csf_strings_decoded,
                ed.aud.ok,
                ed.audio_bag_clips_decoded,
                ed.map.ok,
                ed.rules_ini.ok,
                ed.failure_count
            ));
        }
        if let Some(p) = json_out {
            out.push_str(&format!("\n  json_report={}", p.display()));
        }
        Ok(out)
    }
}

fn handle_campaign_golden(args: &[String]) -> Result<String, String> {
    let mut resources: Option<std::path::PathBuf> = None;
    let mut explicit_synthetic = false;
    let mut json_out: Option<std::path::PathBuf> = None;
    let mut print_json = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--resources" => {
                let raw = next_arg(args, &mut i, "--resources")?;
                resources = Some(std::path::PathBuf::from(raw));
            }
            "--synthetic" => explicit_synthetic = true,
            "--json" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with("--") {
                        i += 1;
                        json_out = Some(std::path::PathBuf::from(next));
                    } else {
                        print_json = true;
                    }
                } else {
                    print_json = true;
                }
            }
            other => return Err(format!("unknown campaign-golden option '{other}'")),
        }
        i += 1;
    }

    let include_synthetic = explicit_synthetic || resources.is_none();
    let cfg = CampaignGoldenConfig {
        resources,
        include_synthetic,
        json_out: json_out.clone(),
    };
    let report = run_campaign_golden(&cfg)?;
    if print_json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize CampaignGoldenReport: {e}"))
    } else {
        let mut out = format!(
            "campaign-golden (synthetic={} | real_missions={} | failures={} | combined_blake3={} | elapsed={:.1}ms)",
            report.synthetic_suites.len(),
            report.real_missions.len(),
            report.total_failures,
            report.combined_golden_blake3,
            report.elapsed_ms
        );
        for suite in &report.synthetic_suites {
            out.push_str(&format!(
                "\n  [suite:{}] ed={} chunks={} triggers={} passed={} blake3={}",
                suite.name,
                suite.edition,
                suite.chunks,
                suite.triggers,
                suite.passed,
                suite.trace_blake3
            ));
        }
        if let Some(p) = json_out {
            out.push_str(&format!("\n  json_report={}", p.display()));
        }
        Ok(out)
    }
}

fn handle_render_golden(args: &[String]) -> Result<String, String> {
    let mut cfg = RenderGoldenConfig::default();
    let mut json = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--width" => {
                let raw = next_arg(args, &mut i, "--width")?;
                cfg.width = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --width '{raw}': {e}"))?;
            }
            "--height" => {
                let raw = next_arg(args, &mut i, "--height")?;
                cfg.height = raw
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --height '{raw}': {e}"))?;
            }
            "--json" => json = true,
            other => return Err(format!("unknown render-golden option '{other}'")),
        }
        i += 1;
    }

    let report = run_render_golden(&cfg)?;
    if json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize RenderGoldenReport: {e}"))
    } else {
        Ok(format!(
            "render-golden ({}x{} | dirs={} | pages={} | repeat_parity={} | distinct={} | elapsed={:.1}ms)\n  \
             daylight_blake3={}\n  \
             night_blake3   ={}\n  \
             radar_on_blake3={}\n  \
             radar_st_blake3={}\n  \
             combined_blake3={}",
            report.width,
            report.height,
            report.baked_voxel_directions,
            report.atlas_pages_used,
            report.repeat_bit_parity,
            report.lighting_and_radar_distinct,
            report.elapsed_ms,
            report.daylight_battle_blake3,
            report.night_ambient_blake3,
            report.radar_online_blake3,
            report.radar_offline_static_blake3,
            report.combined_golden_blake3
        ))
    }
}

#[cfg(test)]
mod cli_tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ra_formats::{build_plain_mix, Palette, ParsedMap};

    use super::*;

    static NEXT_CLI_TMP: AtomicU64 = AtomicU64::new(1);

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn cli_end_to_end_exercises_all_five_subcommands() {
        let help = match run_cli(&args(&["--help"])) {
            Ok(s) => s,
            Err(e) => panic!("--help failed: {e}"),
        };
        assert!(help.contains("parity-bench"));
        assert!(help.contains("lockstep-verify"));
        assert!(help.contains("scan-resources"));
        assert!(help.contains("campaign-golden"));
        assert!(help.contains("render-golden"));

        let parity_json = match run_cli(&args(&[
            "parity-bench",
            "--units",
            "64",
            "--ticks",
            "15",
            "--json",
        ])) {
            Ok(s) => s,
            Err(e) => panic!("parity-bench CLI failed: {e}"),
        };
        let parity_rep: ParityBenchReport = match serde_json::from_str(&parity_json) {
            Ok(r) => r,
            Err(e) => panic!("parse ParityBenchReport JSON failed: {e}"),
        };
        assert!(parity_rep.repeat_bit_parity);

        let lockstep_json = match run_cli(&args(&[
            "lockstep-verify",
            "--ticks",
            "60",
            "--rtt-ms",
            "120",
            "--json",
        ])) {
            Ok(s) => s,
            Err(e) => panic!("lockstep-verify CLI failed: {e}"),
        };
        let lockstep_rep: LockstepVerifyReport = match serde_json::from_str(&lockstep_json) {
            Ok(r) => r,
            Err(e) => panic!("parse LockstepVerifyReport JSON failed: {e}"),
        };
        assert!(lockstep_rep.all_passed);

        let camp_json = match run_cli(&args(&["campaign-golden", "--synthetic", "--json"])) {
            Ok(s) => s,
            Err(e) => panic!("campaign-golden CLI failed: {e}"),
        };
        let camp_rep: CampaignGoldenReport = match serde_json::from_str(&camp_json) {
            Ok(r) => r,
            Err(e) => panic!("parse CampaignGoldenReport JSON failed: {e}"),
        };
        assert!(camp_rep.all_passed);
        assert_eq!(camp_rep.synthetic_suites.len(), 4);

        let render_json = match run_cli(&args(&["render-golden", "--json"])) {
            Ok(s) => s,
            Err(e) => panic!("render-golden CLI failed: {e}"),
        };
        let render_rep: RenderGoldenReport = match serde_json::from_str(&render_json) {
            Ok(r) => r,
            Err(e) => panic!("parse RenderGoldenReport JSON failed: {e}"),
        };
        assert!(render_rep.repeat_bit_parity);

        // End-to-end scan-resources via CLI against synthetic fixture dir.
        let seq = NEXT_CLI_TMP.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("ra_qa_cli_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&root);
        let ra2_dir = root.join("ra2-vanilla");
        if let Err(e) = fs::create_dir_all(&ra2_dir) {
            panic!("mkdir failed: {e}");
        }
        let pal = Palette::synthetic_bytes();
        let map = ParsedMap::build_synthetic(12, 12);
        let mix = build_plain_mix(&[("unittem.pal", &pal), ("all01t.map", &map)], true);
        if let Err(e) = fs::write(ra2_dir.join("local.mix"), &mix) {
            panic!("write local.mix failed: {e}");
        }

        let root_str = root.to_string_lossy().into_owned();
        let scan_json = match run_cli(&args(&[
            "scan-resources",
            "--root",
            &root_str,
            "--strict",
            "--json",
        ])) {
            Ok(s) => s,
            Err(e) => panic!("scan-resources CLI failed: {e}"),
        };
        let scan_rep: ScanResourcesReport = match serde_json::from_str(&scan_json) {
            Ok(r) => r,
            Err(e) => panic!("parse ScanResourcesReport JSON failed: {e}"),
        };
        assert!(scan_rep.zero_failures);
        assert_eq!(scan_rep.total_mix_files, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
