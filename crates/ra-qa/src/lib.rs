//! Cross-architecture bit-parity verifier, lockstep/rollback harness,
//! 4-edition real asset scanner, campaign Lua golden-trace runner, and
//! headless software rendering verifier.
//!
//! Enforces `#![forbid(unsafe_code)]` and zero production `unwrap`/`expect`.

#![forbid(unsafe_code)]

pub mod lockstep;
pub mod parity;
pub mod scanner;

pub use lockstep::{
    run_lockstep_verify, LockstepPhaseSummary, LockstepVerifyConfig, LockstepVerifyReport,
};
pub use parity::{run_parity_bench, ParityBenchConfig, ParityBenchReport};
pub use ra_core::ENGINE_VERSION;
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
           scan-resources   --root <DIR> [--json [<OUT>]] [--strict]\n"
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
