//! Local resource directory, CAS remote pack (`pack.json` + `blobs/`), and Lua 5.4 mod
//! directory loader mounting host files safely into `GameApp`'s `MemoryVfs` & `LuaSandbox`.

use std::fs;
use std::path::{Path, PathBuf};

use ra_app::GameApp;

use crate::cli::DesktopConfig;

/// Maximum single file size loaded from a local resource overlay (`64 MiB`).
const MAX_LOCAL_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Allowed asset file extensions mounted automatically from `--resources`.
const RESOURCE_EXTENSIONS: [&str; 13] = [
    "ini", "pal", "shp", "tmp", "vxl", "hva", "csf", "pcx", "aud", "wav", "mix", "map", "yrm",
];

/// Summary of local resources, mod packs, and Lua scripts mounted at startup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadedResourcesReport {
    pub vfs_files_mounted: usize,
    pub lua_mods_loaded: usize,
    pub packs_mounted: usize,
    pub warnings: Vec<String>,
}

/// Loads `--resources`, `--mount-pack`, and `--mods-dir` into `app` deterministically.
pub fn load_local_resources(
    app: &mut GameApp,
    config: &DesktopConfig,
) -> Result<LoadedResourcesReport, String> {
    let mut report = LoadedResourcesReport::default();

    // 1. Mount local resource directory overlays (scanning active edition subdir first if present).
    if let Some(ref res_root) = config.resources_dir {
        if !res_root.is_dir() {
            return Err(format!(
                "resources directory does not exist: {}",
                res_root.display()
            ));
        }
        let edition_sub = res_root.join(config.edition.dir_name());
        let scan_dir = if edition_sub.is_dir() {
            edition_sub
        } else {
            res_root.clone()
        };
        let files = collect_sorted_files(&scan_dir)?;
        for file_path in files {
            let ext = file_path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if !RESOURCE_EXTENSIONS.contains(&ext.as_str()) {
                continue;
            }
            let Ok(meta) = fs::metadata(&file_path) else {
                continue;
            };
            if meta.len() > MAX_LOCAL_FILE_BYTES {
                report.warnings.push(format!(
                    "skipped oversized resource (>64 MiB): {}",
                    file_path.display()
                ));
                continue;
            }
            let rel = to_posix_relative(&scan_dir, &file_path)?;
            let bytes = fs::read(&file_path)
                .map_err(|e| format!("failed to read {}: {e}", file_path.display()))?;
            match app.vfs_write(&rel, &bytes) {
                Ok(()) => report.vfs_files_mounted += 1,
                Err(e) => report
                    .warnings
                    .push(format!("skipped unsafe VFS path '{rel}': {e}")),
            }
        }
        if report.vfs_files_mounted > 0 {
            let _ = app.vfs_reload_assets();
        }
    }

    // 2. Verify & mount each `--mount-pack <DIR|JSON>` through all 4 CAS security layers.
    for pack_arg in &config.mount_packs {
        let count = mount_pack_from_path(app, pack_arg)?;
        report.packs_mounted += 1;
        report.vfs_files_mounted += count;
    }

    // 3. Load and hot-evaluate all `**/*.lua` scripts inside `--mods-dir`.
    if let Some(ref mods_dir) = config.mods_dir {
        if !mods_dir.is_dir() {
            return Err(format!(
                "mods directory does not exist: {}",
                mods_dir.display()
            ));
        }
        let loaded = load_lua_mods_dir(app, mods_dir)?;
        report.lua_mods_loaded += loaded;
    }

    Ok(report)
}

/// Mounts a single CAS pack from either a pack directory (`pack.json` + `blobs/`) or a JSON file.
pub fn mount_pack_from_path(app: &mut GameApp, path: &Path) -> Result<usize, String> {
    let (manifest_path, blobs_dir) = if path.is_dir() {
        (path.join("pack.json"), Some(path.join("blobs")))
    } else if path.is_file() {
        let sibling_blobs = path.parent().map(|p| p.join("blobs"));
        (path.to_path_buf(), sibling_blobs)
    } else {
        return Err(format!("pack path does not exist: {}", path.display()));
    };

    if let Some(ref bdir) = blobs_dir {
        if bdir.is_dir() {
            let blob_files = collect_sorted_files(bdir)?;
            for bf in blob_files {
                let rel = to_posix_relative(bdir, &bf)?;
                let vfs_key = format!("blobs/{rel}");
                let bytes = fs::read(&bf)
                    .map_err(|e| format!("failed to read pack blob {}: {e}", bf.display()))?;
                app.vfs_write(&vfs_key, &bytes)?;
            }
        }
    }

    let manifest_bytes = fs::read(&manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
    app.mount_pack_json(&manifest_bytes)
}

/// Recursively evaluates all `.lua` files in `mods_dir` in deterministic sorted order.
pub fn load_lua_mods_dir(app: &mut GameApp, mods_dir: &Path) -> Result<usize, String> {
    let files = collect_sorted_files(mods_dir)?;
    let mut loaded = 0usize;
    for fp in files {
        let is_lua = fp
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lua"));
        if !is_lua {
            continue;
        }
        let rel = to_posix_relative(mods_dir, &fp)?;
        let src = fs::read_to_string(&fp)
            .map_err(|e| format!("failed to read Lua mod {}: {e}", fp.display()))?;
        app.eval_lua_mod(&rel, &src)?;
        loaded += 1;
    }
    Ok(loaded)
}

/// Collects all regular files recursively under `root` sorted lexicographically for determinism.
pub fn collect_sorted_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    collect_recursive(root, &mut out)?;
    out.sort();
    Ok(out)
}

fn collect_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to list directory {}: {e}", dir.display()))?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read dir entry: {e}"))?;
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'))
        {
            continue;
        }
        children.push(path);
    }
    children.sort();
    for path in children {
        if path.is_dir() {
            collect_recursive(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Converts `child` under `base` into a clean relative POSIX path (`/` separators).
pub fn to_posix_relative(base: &Path, child: &Path) -> Result<String, String> {
    let rel = child.strip_prefix(base).map_err(|e| {
        format!(
            "path {} not inside {}: {e}",
            child.display(),
            base.display()
        )
    })?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        parts.push(s.into_owned());
    }
    Ok(parts.join("/"))
}
