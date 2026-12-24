//! Four-edition real & synthetic asset scanner (`ra-qa scan-resources`) covering
//! Classic / Plain / Encrypted `.MIX` (including Mental Omega `0xFFFFFFFF` poison
//! quarantine), `.PAL`, `.SHP`, `.TMP`, `.VXL`/`.HVA`, `.CSF`, `.AUD`/`audio.idx`+`.bag`,
//! `.MAP` (LZO1X + Format80/LCW), `RulesRegistry`, `MissionIr`, and BLAKE3 CAS dedup analytics.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ra_cas::{
    blake3_hex, compute_dedup_report, sha256_hex, BlobCodec, CasDedupReport, EditionAssetEntry,
    EditionManifest,
};
use ra_core::EditionId;
use ra_formats::{
    decode_aud, AudioIdx, CsfFile, HvaFile, MixArchive, MixFormat, Palette, ParsedMap, ShpFile,
    TmpFile, VxlFile,
};
use ra_ini::{IniDocument, MissionIr, RulesRegistry};
use serde::{Deserialize, Serialize};

const MAX_MIX_DEPTH: usize = 4;
const MAX_RECORDED_FAILURES: usize = 64;
const MAX_BAG_SAMPLES_PER_PAIR: usize = 64;

const EXTRA_MIX_DICTIONARY: &[&str] = &[
    "expand02.mix",
    "expandmo99.mix",
    "rulesmo.ini",
    "artmo.ini",
    "ra2mo.csf",
    "clear01.tmp",
    "foehn.vxl",
    "foehn.hva",
    "eva.aud",
    "roc01.map",
    "yuri01.yrm",
    "mo_foehn01.map",
];

/// Configuration for `ra-qa scan-resources`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanResourcesConfig {
    pub root: PathBuf,
    pub json_out: Option<PathBuf>,
    pub strict: bool,
}

/// Success/failure counter for one asset decoder category.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatStat {
    pub ok: usize,
    pub failed: usize,
}

impl FormatStat {
    fn record_ok(&mut self) {
        self.ok += 1;
    }

    fn record_err(&mut self, failures: &mut Vec<String>, label: String) {
        self.failed += 1;
        if failures.len() < MAX_RECORDED_FAILURES {
            failures.push(label);
        }
    }
}

/// Recursive asset scan summary for one edition directory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditionScanSummary {
    pub edition: String,
    pub dir_name: String,
    pub loose_files: usize,
    pub mix_files: usize,
    pub nested_mix_files: usize,
    pub mix_classic: usize,
    pub mix_plain: usize,
    pub mix_encrypted: usize,
    pub mix_entries_total: usize,
    pub mix_resolved_names: usize,
    pub poison_sentinels_quarantined: usize,
    pub pal: FormatStat,
    pub shp: FormatStat,
    pub tmp: FormatStat,
    pub vxl: FormatStat,
    pub hva: FormatStat,
    pub csf: FormatStat,
    pub csf_strings_decoded: usize,
    pub aud: FormatStat,
    pub audio_idx_bag: FormatStat,
    pub audio_bag_clips_decoded: usize,
    pub map: FormatStat,
    pub map_iso_cells_decoded: usize,
    pub rules_ini: FormatStat,
    pub rules_technos_compiled: usize,
    pub mission_ir: FormatStat,
    pub mission_triggers_total: usize,
    pub failure_count: usize,
    pub failures: Vec<String>,
}

impl EditionScanSummary {
    fn new(edition: EditionId, dir_name: String) -> Self {
        Self {
            edition: edition.slug().to_owned(),
            dir_name,
            loose_files: 0,
            mix_files: 0,
            nested_mix_files: 0,
            mix_classic: 0,
            mix_plain: 0,
            mix_encrypted: 0,
            mix_entries_total: 0,
            mix_resolved_names: 0,
            poison_sentinels_quarantined: 0,
            pal: FormatStat::default(),
            shp: FormatStat::default(),
            tmp: FormatStat::default(),
            vxl: FormatStat::default(),
            hva: FormatStat::default(),
            csf: FormatStat::default(),
            csf_strings_decoded: 0,
            aud: FormatStat::default(),
            audio_idx_bag: FormatStat::default(),
            audio_bag_clips_decoded: 0,
            map: FormatStat::default(),
            map_iso_cells_decoded: 0,
            rules_ini: FormatStat::default(),
            rules_technos_compiled: 0,
            mission_ir: FormatStat::default(),
            mission_triggers_total: 0,
            failure_count: 0,
            failures: Vec::new(),
        }
    }

    fn record_generic_failure(&mut self, msg: String) {
        self.failure_count += 1;
        if self.failures.len() < MAX_RECORDED_FAILURES {
            self.failures.push(msg);
        }
    }
}

/// Pairwise cross-edition content overlap metrics including normalized ratios.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairwiseOverlapRatio {
    pub edition_a: String,
    pub edition_b: String,
    pub shared_blobs: usize,
    pub shared_raw_bytes: u64,
    pub min_edition_byte_overlap_ratio: f64,
    pub jaccard_blob_ratio: f64,
}

/// Full multi-edition scan and BLAKE3 CAS deduplication report.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanResourcesReport {
    pub root: String,
    pub editions: Vec<EditionScanSummary>,
    pub total_mix_files: usize,
    pub total_nested_mix_files: usize,
    pub total_poison_sentinels_quarantined: usize,
    pub total_failures: usize,
    pub zero_failures: bool,
    pub cas_dedup: CasDedupReport,
    pub pairwise_overlap_ratios: Vec<PairwiseOverlapRatio>,
    pub elapsed_ms: f64,
}

fn edition_from_dir_name(name: &str) -> Option<EditionId> {
    match name.to_ascii_lowercase().as_str() {
        "ra2-vanilla" | "ra2" => Some(EditionId::Ra2),
        "republic-of-china" | "roc" => Some(EditionId::Roc),
        "yuris-revenge" | "yr" => Some(EditionId::Yr),
        "mental-omega" | "mo" => Some(EditionId::Mo),
        _ => None,
    }
}

fn edition_version_label(edition: EditionId) -> &'static str {
    match edition {
        EditionId::Ra2 => "1.006",
        EditionId::Roc => "1.00",
        EditionId::Yr => "1.001",
        EditionId::Mo => "3.3.6",
    }
}

fn sanitize_logical_key(raw: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for seg in raw.replace('\\', "/").split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        let cleaned: String = seg
            .chars()
            .map(|c| {
                if c == ':' || (c as u32) < 0x20 || (c as u32) == 0x7f {
                    '_'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect();
        if !cleaned.is_empty() && cleaned != "." && cleaned != ".." {
            parts.push(cleaned);
        }
    }
    if parts.is_empty() {
        String::from("unnamed.bin")
    } else {
        parts.join("/")
    }
}

fn record_manifest_blob(
    manifest: &mut EditionManifest,
    logical_path: &str,
    source: &str,
    media_kind: &str,
    bytes: &[u8],
) {
    let clean_path = sanitize_logical_key(logical_path);
    let entry = EditionAssetEntry {
        logical_path: clean_path,
        blake3: blake3_hex(bytes),
        sha256: sha256_hex(bytes),
        raw_bytes: bytes.len() as u64,
        stored_bytes: bytes.len() as u64,
        codec: BlobCodec::Raw,
        source: source.to_owned(),
        media_kind: media_kind.to_owned(),
    };
    let _ = manifest.insert_entry(entry);
}

fn lower_ext(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

fn is_rules_ini_name(name: &str) -> bool {
    let lower = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(name)
        .to_ascii_lowercase();
    lower == "rules.ini" || lower == "rulesmd.ini" || lower == "rulesmo.ini"
}

fn inspect_audio_idx_bag_pair(
    summary: &mut EditionScanSummary,
    label: &str,
    idx_bytes: &[u8],
    bag_bytes: &[u8],
) {
    match AudioIdx::parse(idx_bytes) {
        Ok(idx) => {
            let total = idx.entries.len();
            if total == 0 {
                summary.audio_idx_bag.record_ok();
                return;
            }
            let stride = (total / MAX_BAG_SAMPLES_PER_PAIR).max(1);
            let mut decoded_ok = 0usize;
            for (pos, entry) in idx.entries.iter().enumerate() {
                let end = (entry.offset as usize).saturating_add(entry.size as usize);
                if end > bag_bytes.len() {
                    summary.failure_count += 1;
                    summary.audio_idx_bag.record_err(
                        &mut summary.failures,
                        format!("{label} entry '{}' out of bounds", entry.name),
                    );
                    return;
                }
                if pos % stride == 0 && decoded_ok < MAX_BAG_SAMPLES_PER_PAIR {
                    match AudioIdx::decode_bag_entry(entry, bag_bytes) {
                        Ok(pcm) if !pcm.samples.is_empty() => decoded_ok += 1,
                        Ok(_) => {
                            summary.failure_count += 1;
                            summary.audio_idx_bag.record_err(
                                &mut summary.failures,
                                format!("{label} entry '{}' decoded 0 PCM samples", entry.name),
                            );
                            return;
                        }
                        Err(e) => {
                            summary.failure_count += 1;
                            summary.audio_idx_bag.record_err(
                                &mut summary.failures,
                                format!("{label} entry '{}' decode error: {e}", entry.name),
                            );
                            return;
                        }
                    }
                }
            }
            summary.audio_idx_bag.record_ok();
            summary.audio_bag_clips_decoded += decoded_ok;
        }
        Err(e) => {
            summary.failure_count += 1;
            summary
                .audio_idx_bag
                .record_err(&mut summary.failures, format!("{label} parse error: {e}"));
        }
    }
}

fn inspect_asset_payload(
    edition: EditionId,
    summary: &mut EditionScanSummary,
    label: &str,
    name: &str,
    bytes: &[u8],
) -> &'static str {
    let ext = lower_ext(name);
    match ext.as_deref() {
        Some("pal") => {
            match Palette::parse(bytes) {
                Ok(_) => summary.pal.record_ok(),
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .pal
                        .record_err(&mut summary.failures, format!("PAL {label}: {e}"));
                }
            }
            "pal"
        }
        Some("shp") => {
            match ShpFile::parse(bytes) {
                Ok(_) => summary.shp.record_ok(),
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .shp
                        .record_err(&mut summary.failures, format!("SHP {label}: {e}"));
                }
            }
            "shp"
        }
        Some("tmp") => {
            match TmpFile::parse(bytes) {
                Ok(_) => summary.tmp.record_ok(),
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .tmp
                        .record_err(&mut summary.failures, format!("TMP {label}: {e}"));
                }
            }
            "tmp"
        }
        Some("vxl") => {
            match VxlFile::parse(bytes) {
                Ok(_) => summary.vxl.record_ok(),
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .vxl
                        .record_err(&mut summary.failures, format!("VXL {label}: {e}"));
                }
            }
            "vxl"
        }
        Some("hva") => {
            match HvaFile::parse(bytes) {
                Ok(_) => summary.hva.record_ok(),
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .hva
                        .record_err(&mut summary.failures, format!("HVA {label}: {e}"));
                }
            }
            "hva"
        }
        Some("csf") => {
            match CsfFile::parse(bytes) {
                Ok(csf) => {
                    summary.csf.record_ok();
                    summary.csf_strings_decoded += csf.entries.len();
                }
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .csf
                        .record_err(&mut summary.failures, format!("CSF {label}: {e}"));
                }
            }
            "csf"
        }
        Some("aud") => {
            match decode_aud(bytes) {
                Ok(_) => summary.aud.record_ok(),
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .aud
                        .record_err(&mut summary.failures, format!("AUD {label}: {e}"));
                }
            }
            "aud"
        }
        Some("map" | "mpr" | "mmx" | "yro" | "yrm") => {
            match ParsedMap::parse(bytes) {
                Ok(parsed) => {
                    summary.map.record_ok();
                    summary.map_iso_cells_decoded += parsed.iso_cells.len();
                }
                Err(e) => {
                    summary.failure_count += 1;
                    summary
                        .map
                        .record_err(&mut summary.failures, format!("MAP {label}: {e}"));
                }
            }
            let text = String::from_utf8_lossy(bytes);
            let doc = IniDocument::parse_str(&text);
            let ir = MissionIr::compile(&doc);
            summary.mission_ir.record_ok();
            summary.mission_triggers_total += ir.triggers.len();
            "map"
        }
        Some("ini") => {
            if is_rules_ini_name(name) {
                let text = String::from_utf8_lossy(bytes);
                let doc = IniDocument::parse_str(&text);
                let rules = RulesRegistry::compile(edition, &doc);
                summary.rules_ini.record_ok();
                summary.rules_technos_compiled += rules.technos.len();
            }
            "ini"
        }
        Some("idx" | "bag") => "audio-bank",
        _ => "other",
    }
}

fn scan_mix_bytes(
    edition: EditionId,
    summary: &mut EditionScanSummary,
    manifest: &mut EditionManifest,
    logical_prefix: &str,
    data: &[u8],
    depth: usize,
) -> bool {
    let archive = match MixArchive::parse_with_dictionary(data, EXTRA_MIX_DICTIONARY) {
        Ok(a) => a,
        Err(e) => {
            summary.record_generic_failure(format!("MIX {logical_prefix}: {e}"));
            return false;
        }
    };

    summary.mix_files += 1;
    if depth > 0 {
        summary.nested_mix_files += 1;
    }
    match archive.format {
        MixFormat::Classic => summary.mix_classic += 1,
        MixFormat::ExtendedPlain => summary.mix_plain += 1,
        MixFormat::ExtendedEncrypted => summary.mix_encrypted += 1,
    }
    summary.mix_entries_total += archive.entries.len();
    summary.mix_resolved_names += archive.resolved_name_count();
    summary.poison_sentinels_quarantined += archive.skipped_poison_entries;

    // Pair audio.idx/audio.bag & audiomd.idx/audiomd.bag inside this MIX if present.
    for (idx_name, bag_name) in [("audio.idx", "audio.bag"), ("audiomd.idx", "audiomd.bag")] {
        if let (Some(idx_b), Some(bag_b)) = (archive.get(idx_name), archive.get(bag_name)) {
            let pair_label = format!("{logical_prefix}/{idx_name}+{bag_name}");
            inspect_audio_idx_bag_pair(summary, &pair_label, idx_b, bag_b);
        }
    }

    for (idx, entry) in archive.entries.iter().enumerate() {
        let Some(payload) = archive.entry_bytes_by_index(idx) else {
            summary.record_generic_failure(format!(
                "MIX {logical_prefix} entry #{idx} (0x{:08x}) slice unavailable",
                entry.id
            ));
            continue;
        };

        let entry_name = entry
            .name
            .clone()
            .unwrap_or_else(|| format!("{:08x}.bin", entry.id));
        let child_logical = format!("{logical_prefix}/{entry_name}");

        if lower_ext(&entry_name).as_deref() == Some("mix") && depth < MAX_MIX_DEPTH {
            let expanded = scan_mix_bytes(
                edition,
                summary,
                manifest,
                &child_logical,
                payload,
                depth + 1,
            );
            if !expanded {
                record_manifest_blob(manifest, &child_logical, logical_prefix, "mix", payload);
            }
            continue;
        }

        let media_kind =
            inspect_asset_payload(edition, summary, &child_logical, &entry_name, payload);
        record_manifest_blob(
            manifest,
            &child_logical,
            logical_prefix,
            media_kind,
            payload,
        );
    }

    !archive.entries.is_empty()
}

fn walk_edition_dir(
    edition: EditionId,
    edition_root: &Path,
    dir: &Path,
    summary: &mut EditionScanSummary,
    manifest: &mut EditionManifest,
) -> Result<(), String> {
    let entries_iter =
        fs::read_dir(dir).map_err(|e| format!("failed to read '{}': {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for item in entries_iter {
        let entry =
            item.map_err(|e| format!("read_dir entry error in '{}': {e}", dir.display()))?;
        paths.push(entry.path());
    }
    paths.sort();

    // Pre-index loose audio.idx/bag pairs in this directory.
    let mut loose_idx_bag: BTreeMap<String, PathBuf> = BTreeMap::new();
    for p in &paths {
        if p.is_file() {
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                let lower = fname.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "audio.idx" | "audio.bag" | "audiomd.idx" | "audiomd.bag"
                ) {
                    loose_idx_bag.insert(lower, p.clone());
                }
            }
        }
    }
    for (idx_k, bag_k) in [("audio.idx", "audio.bag"), ("audiomd.idx", "audiomd.bag")] {
        if let (Some(idx_p), Some(bag_p)) = (loose_idx_bag.get(idx_k), loose_idx_bag.get(bag_k)) {
            match (fs::read(idx_p), fs::read(bag_p)) {
                (Ok(idx_b), Ok(bag_b)) => {
                    let rel = idx_p
                        .strip_prefix(edition_root)
                        .unwrap_or(idx_p)
                        .to_string_lossy();
                    inspect_audio_idx_bag_pair(summary, &format!("{rel}+{bag_k}"), &idx_b, &bag_b);
                }
                (Err(e), _) | (_, Err(e)) => {
                    summary.record_generic_failure(format!(
                        "failed reading {idx_k}+{bag_k} in '{}': {e}",
                        dir.display()
                    ));
                }
            }
        }
    }

    for path in paths {
        if path.is_dir() {
            walk_edition_dir(edition, edition_root, &path, summary, manifest)?;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        summary.loose_files += 1;
        let rel = path
            .strip_prefix(edition_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unnamed");
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                summary.record_generic_failure(format!("read '{rel}': {e}"));
                continue;
            }
        };

        if lower_ext(file_name).as_deref() == Some("mix") {
            let expanded = scan_mix_bytes(edition, summary, manifest, &rel, &bytes, 0);
            if !expanded {
                record_manifest_blob(manifest, &rel, "loose", "mix", &bytes);
            }
        } else {
            let media_kind = inspect_asset_payload(edition, summary, &rel, file_name, &bytes);
            record_manifest_blob(manifest, &rel, "loose", media_kind, &bytes);
        }
    }

    Ok(())
}

/// Recursively scans all discovered RA2/RoC/YR/MO edition directories under `cfg.root`,
/// verifying binary formats, INI/Mission IR compilation, poison sentinel quarantine,
/// and BLAKE3 CAS deduplication & pairwise overlap ratios.
pub fn run_scan_resources(cfg: &ScanResourcesConfig) -> Result<ScanResourcesReport, String> {
    if !cfg.root.is_dir() {
        return Err(format!(
            "resource root '{}' does not exist or is not a directory",
            cfg.root.display()
        ));
    }

    let start = Instant::now();
    let entries_iter = fs::read_dir(&cfg.root)
        .map_err(|e| format!("failed to read root '{}': {e}", cfg.root.display()))?;
    let mut edition_dirs: Vec<(EditionId, String, PathBuf)> = Vec::new();
    for item in entries_iter {
        let entry = item.map_err(|e| format!("read_dir error: {e}"))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if let Some(edition) = edition_from_dir_name(name) {
                edition_dirs.push((edition, name.to_owned(), path));
            }
        }
    }
    edition_dirs.sort_by_key(|(ed, _, _)| *ed);

    if edition_dirs.is_empty() {
        return Err(format!(
            "no supported edition directories (ra2-vanilla, republic-of-china, yuris-revenge, mental-omega) found under '{}'",
            cfg.root.display()
        ));
    }

    let mut summaries = Vec::with_capacity(edition_dirs.len());
    let mut manifests = Vec::with_capacity(edition_dirs.len());

    for (edition, dir_name, path) in edition_dirs {
        let mut summary = EditionScanSummary::new(edition, dir_name);
        let mut manifest = EditionManifest::new(edition, edition_version_label(edition));
        walk_edition_dir(edition, &path, &path, &mut summary, &mut manifest)?;
        summaries.push(summary);
        manifests.push(manifest);
    }

    let cas_dedup = compute_dedup_report(&manifests);
    let mut edition_lookup: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for ed in &cas_dedup.editions {
        edition_lookup.insert(ed.edition.as_str(), (ed.unique_blobs, ed.unique_raw_bytes));
    }

    let mut pairwise_overlap_ratios = Vec::with_capacity(cas_dedup.pairwise_overlaps.len());
    for pair in &cas_dedup.pairwise_overlaps {
        let (blobs_a, bytes_a) = edition_lookup
            .get(pair.edition_a.as_str())
            .copied()
            .unwrap_or((0, 0));
        let (blobs_b, bytes_b) = edition_lookup
            .get(pair.edition_b.as_str())
            .copied()
            .unwrap_or((0, 0));
        let min_bytes = bytes_a.min(bytes_b);
        let min_edition_byte_overlap_ratio = if min_bytes > 0 {
            pair.shared_raw_bytes as f64 / min_bytes as f64
        } else {
            0.0
        };
        let union_blobs = (blobs_a + blobs_b).saturating_sub(pair.shared_blobs);
        let jaccard_blob_ratio = if union_blobs > 0 {
            pair.shared_blobs as f64 / union_blobs as f64
        } else {
            0.0
        };
        pairwise_overlap_ratios.push(PairwiseOverlapRatio {
            edition_a: pair.edition_a.clone(),
            edition_b: pair.edition_b.clone(),
            shared_blobs: pair.shared_blobs,
            shared_raw_bytes: pair.shared_raw_bytes,
            min_edition_byte_overlap_ratio,
            jaccard_blob_ratio,
        });
    }

    let total_mix_files: usize = summaries.iter().map(|s| s.mix_files).sum();
    let total_nested_mix_files: usize = summaries.iter().map(|s| s.nested_mix_files).sum();
    let total_poison_sentinels_quarantined: usize = summaries
        .iter()
        .map(|s| s.poison_sentinels_quarantined)
        .sum();
    let total_failures: usize = summaries.iter().map(|s| s.failure_count).sum();
    let zero_failures = total_failures == 0;

    let report = ScanResourcesReport {
        root: cfg.root.to_string_lossy().into_owned(),
        editions: summaries,
        total_mix_files,
        total_nested_mix_files,
        total_poison_sentinels_quarantined,
        total_failures,
        zero_failures,
        cas_dedup,
        pairwise_overlap_ratios,
        elapsed_ms: start.elapsed().as_secs_f64() * 1_000.0,
    };

    if let Some(out_path) = &cfg.json_out {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to create parent dir for '{}': {e}",
                        out_path.display()
                    )
                })?;
            }
        }
        let json = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize ScanResourcesReport: {e}"))?;
        fs::write(out_path, json)
            .map_err(|e| format!("failed to write '{}': {e}", out_path.display()))?;
    }

    if cfg.strict && !report.zero_failures {
        return Err(format!(
            "scan-resources strict mode failed with {} asset decode failure(s)",
            report.total_failures
        ));
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use ra_formats::audio::build_synthetic_aud;
    use ra_formats::{
        build_classic_mix, build_encrypted_mix, build_plain_mix, hash_filename_crc32,
    };

    use super::*;

    static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);

    fn make_temp_root(tag: &str) -> PathBuf {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ra_qa_scan_{tag}_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn build_poisoned_mo_mix(valid_name: &str, payload: &[u8]) -> Vec<u8> {
        let valid_id = hash_filename_crc32(valid_name);
        let poison_id = hash_filename_crc32("local mix database.dat");
        let mut mix = Vec::new();
        mix.extend_from_slice(&0u32.to_le_bytes());
        mix.extend_from_slice(&2u16.to_le_bytes());
        mix.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        mix.extend_from_slice(&valid_id.to_le_bytes());
        mix.extend_from_slice(&0u32.to_le_bytes());
        mix.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        mix.extend_from_slice(&poison_id.to_le_bytes());
        mix.extend_from_slice(&u32::MAX.to_le_bytes());
        mix.extend_from_slice(&u32::MAX.to_le_bytes());
        mix.extend_from_slice(payload);
        mix
    }

    #[test]
    fn scan_resources_exercises_four_editions_all_formats_poison_quarantine_and_cas_dedup() {
        let root = make_temp_root("four_editions");
        let ra2_dir = root.join("ra2-vanilla");
        let roc_dir = root.join("republic-of-china");
        let yr_dir = root.join("yuris-revenge");
        let mo_dir = root.join("mental-omega");

        for d in [&ra2_dir, &roc_dir, &yr_dir, &mo_dir] {
            if let Err(e) = fs::create_dir_all(d) {
                panic!("create_dir_all failed: {e}");
            }
        }

        // Shared synthetic Westwood binary assets across editions for real BLAKE3 dedup verification.
        let pal = Palette::synthetic_bytes();
        let shp = ShpFile::build_synthetic(48, 48, 4);
        let tmp = TmpFile::build_synthetic(2, 2);
        let vxl = VxlFile::build_synthetic_tank();
        let hva = HvaFile::build_synthetic(&["HULL", "TURRET"], 4);
        let aud = build_synthetic_aud(22_050, 2, 128);
        let (audio_idx, audio_bag) = AudioIdx::build_synthetic_pair(6);
        let map_ra2 = ParsedMap::build_synthetic(16, 16);
        let map_mo = ParsedMap::build_synthetic(20, 20);
        let csf_ra2 = CsfFile::build(
            8,
            &[
                ("Name:MTNK", "Grizzly Battle Tank", None),
                ("Name:APOC", "天启坦克", Some("vapo_sel")),
            ],
        );
        let csf_roc = CsfFile::build(8, &[("Name:PLA", "解放军战士", None)]);
        let csf_yr = CsfFile::build(8, &[("Name:BFRT", "Battle Fortress", None)]);
        let csf_mo = CsfFile::build(8, &[("Name:FOEHN", "焚风先锋战车", None)]);

        let rules_ra2 = b"[Sides]\nGDI=Americans\nNod=Russians\n\
                          [Countries]\n0=Americans\n1=Russians\n\
                          [VehicleTypes]\n0=MTNK\n\
                          [MTNK]\nName=Grizzly\nOwner=Americans\nCost=700\nStrength=300\nArmor=heavy\nSpeed=7\n";
        let rules_roc = b"[Sides]\nGDI=Americans\nNod=Confederation\n\
                          [Countries]\n0=Americans\n1=Confederation\n\
                          [InfantryTypes]\n0=PLA\n\
                          [PLA]\nName=PLA\nOwner=Confederation\nCost=150\nStrength=200\nArmor=flak\nSpeed=5\n";
        let rules_yr = b"[Sides]\nGDI=Americans\nNod=Russians\nThirdSide=YuriCountry\n\
                         [Countries]\n0=Americans\n1=YuriCountry\n\
                         [VehicleTypes]\n0=BFRT\n\
                         [BFRT]\nName=Battle Fortress\nOwner=Americans\nCost=2000\nStrength=900\nOpenTopped=yes\n";
        let rules_mo = b"[Sides]\nGDI=Americans\nFourthSide=Guild1\n\
                         [Countries]\n0=Guild1\n\
                         [VehicleTypes]\n0=FOEHNTNK\n\
                         [FOEHNTNK]\nName=Foehn Tank\nOwner=Guild1\nCost=1200\nStrength=450\n";

        // 1. RA2: Encrypted outer MIX wrapping nested Plain local.mix!
        let local_mix = build_plain_mix(
            &[
                ("unittem.pal", &pal),
                ("gi.shp", &shp),
                ("clear01.tmp", &tmp),
                ("mtnk.vxl", &vxl),
                ("mtnk.hva", &hva),
                ("eva.aud", &aud),
                ("audio.idx", &audio_idx),
                ("audio.bag", &audio_bag),
                ("ra2.csf", &csf_ra2),
                ("rules.ini", rules_ra2),
                ("all01t.map", &map_ra2),
            ],
            true,
        );
        let mut kb = [0u8; 80];
        for (i, b) in kb.iter_mut().enumerate() {
            *b = ((i * 29 + 7) & 0xff) as u8;
        }
        let ra2_enc_mix = match build_encrypted_mix(&[("local.mix", &local_mix)], &kb) {
            Ok(m) => m,
            Err(e) => panic!("build_encrypted_mix failed: {e}"),
        };

        // 2. RoC: Classic unflagged expand02.mix + shared local.mix
        let roc_classic_mix = build_classic_mix(
            &[
                ("rules.ini", rules_roc),
                ("ra2.csf", &csf_roc),
                ("roc01.map", &map_ra2),
            ],
            true,
        );

        // 3. YR: Plain ra2md.mix sharing base assets + YR-specific rules/csf/yrm
        let yr_mix = build_plain_mix(
            &[
                ("unittem.pal", &pal),
                ("gi.shp", &shp),
                ("clear01.tmp", &tmp),
                ("mtnk.vxl", &vxl),
                ("mtnk.hva", &hva),
                ("ra2md.csf", &csf_yr),
                ("rulesmd.ini", rules_yr),
                ("yuri01.yrm", &map_ra2),
                ("audiomd.idx", &audio_idx),
                ("audiomd.bag", &audio_bag),
            ],
            true,
        );

        // 4. MO: Plain MIX with injected 0xFFFFFFFF anti-XCC poison sentinel + loose assets
        let mo_poison_mix = build_poisoned_mo_mix("rulesmo.ini", rules_mo);

        let writes: Vec<(PathBuf, &[u8])> = vec![
            (ra2_dir.join("ra2.mix"), &ra2_enc_mix),
            (roc_dir.join("local.mix"), &local_mix),
            (roc_dir.join("expand02.mix"), &roc_classic_mix),
            (yr_dir.join("ra2md.mix"), &yr_mix),
            (mo_dir.join("expandmo99.mix"), &mo_poison_mix),
            (mo_dir.join("unittem.pal"), &pal),
            (mo_dir.join("clear01.tmp"), &tmp),
            (mo_dir.join("foehn.vxl"), &vxl),
            (mo_dir.join("foehn.hva"), &hva),
            (mo_dir.join("ra2mo.csf"), &csf_mo),
            (mo_dir.join("mo_foehn01.map"), &map_mo),
        ];
        for (p, data) in writes {
            if let Err(e) = fs::write(&p, data) {
                panic!("write '{}' failed: {e}", p.display());
            }
        }

        let json_out = root.join("scan_report.json");
        let cfg = ScanResourcesConfig {
            root: root.clone(),
            json_out: Some(json_out.clone()),
            strict: true,
        };
        let report = match run_scan_resources(&cfg) {
            Ok(r) => r,
            Err(e) => panic!("run_scan_resources failed: {e}"),
        };

        assert!(report.zero_failures);
        assert_eq!(report.total_failures, 0);
        assert_eq!(report.editions.len(), 4);
        assert_eq!(report.total_mix_files, 6);
        assert_eq!(report.total_nested_mix_files, 1);
        assert_eq!(report.total_poison_sentinels_quarantined, 1);
        assert!(report.cas_dedup.saved_bytes > 0);
        assert!(report.cas_dedup.savings_ratio > 0.45);
        assert_eq!(report.pairwise_overlap_ratios.len(), 6);
        assert!(json_out.is_file());

        // Verify per-edition mix format coverage (Encrypted, Classic, Plain, Poisoned)
        assert_eq!(report.editions[0].mix_encrypted, 1);
        assert_eq!(report.editions[0].mix_plain, 1);
        assert_eq!(report.editions[1].mix_classic, 1);
        assert_eq!(report.editions[3].poison_sentinels_quarantined, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
