//! Cross-platform tick-boundary Lua 5.4 hot-reload queue + OS-conditional `notify 9`
//! live directory watcher (`ReadDirectoryChangesW` on Windows, `macos_kqueue` on macOS,
//! `inotify` on Linux) for `mods/**/*.lua`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

#[cfg(feature = "gui")]
use std::path::PathBuf;
#[cfg(feature = "gui")]
use std::sync::Arc;

#[cfg(feature = "gui")]
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use ra_app::GameApp;

use crate::loader::to_posix_relative;

/// Thread-safe deduplicated queue holding updated `.lua` scripts waiting for tick-boundary reload.
#[derive(Default)]
pub struct LuaReloadQueue {
    pending: Mutex<BTreeMap<String, String>>,
}

impl LuaReloadQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueues a Lua script update keyed by its logical POSIX script name.
    pub fn push_script(&self, logical_name: impl Into<String>, source: impl Into<String>) {
        if let Ok(mut map) = self.pending.lock() {
            map.insert(logical_name.into(), source.into());
        }
    }

    /// Reads a `.lua` file from disk relative to `root_dir` and enqueues it for hot reload.
    ///
    /// Returns `Ok(true)` if enqueued, `Ok(false)` if the file is not a regular `.lua` file.
    pub fn push_file_from_disk(&self, root_dir: &Path, file_path: &Path) -> Result<bool, String> {
        let is_lua = file_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lua"));
        if !is_lua || !file_path.is_file() {
            return Ok(false);
        }
        let logical = to_posix_relative(root_dir, file_path).unwrap_or_else(|_| {
            file_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| String::from("mod.lua"))
        });
        let source = fs::read_to_string(file_path).map_err(|e| {
            format!(
                "failed to read updated Lua script {}: {e}",
                file_path.display()
            )
        })?;
        self.push_script(logical, source);
        Ok(true)
    }

    /// Number of distinct Lua scripts currently queued for tick-boundary reload.
    pub fn pending_count(&self) -> usize {
        self.pending.lock().map_or(0, |m| m.len())
    }

    /// Drains all pending scripts and applies them transactionally into `GameApp::eval_lua_mod`.
    pub fn drain_into_app(&self, app: &mut GameApp) -> Vec<Result<String, String>> {
        let batch = match self.pending.lock() {
            Ok(mut map) => core::mem::take(&mut *map),
            Err(_) => return Vec::new(),
        };
        let mut results = Vec::with_capacity(batch.len());
        for (name, source) in batch {
            match app.eval_lua_mod(&name, &source) {
                Ok(_) => results.push(Ok(name)),
                Err(err) => results.push(Err(format!("{name}: {err}"))),
            }
        }
        results
    }
}

/// Live OS-native file watcher for `mods/**/*.lua` backed by `notify 9`.
#[cfg(feature = "gui")]
pub struct ModHotWatcher {
    _watcher: RecommendedWatcher,
    queue: Arc<LuaReloadQueue>,
    watched_root: PathBuf,
}

#[cfg(feature = "gui")]
impl ModHotWatcher {
    /// Starts recursively watching `mods_dir` for `.lua` create/modify events.
    pub fn start(mods_dir: &Path) -> Result<Self, String> {
        if !mods_dir.is_dir() {
            return Err(format!(
                "cannot watch non-existent mods directory: {}",
                mods_dir.display()
            ));
        }
        let canonical_root = fs::canonicalize(mods_dir).unwrap_or_else(|_| mods_dir.to_path_buf());
        let queue = Arc::new(LuaReloadQueue::new());
        let queue_cb = Arc::clone(&queue);
        let root_cb = canonical_root.clone();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else {
                return;
            };
            let relevant = matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_));
            if !relevant {
                return;
            }
            for path in &event.paths {
                let _ = queue_cb.push_file_from_disk(&root_cb, path);
            }
        })
        .map_err(|e| format!("failed to initialize notify watcher: {e}"))?;

        watcher
            .watch(&canonical_root, RecursiveMode::Recursive)
            .map_err(|e| {
                format!(
                    "failed to watch mods directory {}: {e}",
                    canonical_root.display()
                )
            })?;

        Ok(Self {
            _watcher: watcher,
            queue,
            watched_root: canonical_root,
        })
    }

    /// Returns the watched root directory path.
    pub fn watched_root(&self) -> &Path {
        &self.watched_root
    }

    /// Returns the number of modified `.lua` scripts waiting for tick-boundary reload.
    pub fn pending_count(&self) -> usize {
        self.queue.pending_count()
    }

    /// Exposes the underlying thread-safe reload queue (also useful for programmatic injection).
    pub fn queue(&self) -> &Arc<LuaReloadQueue> {
        &self.queue
    }

    /// Applies any pending `.lua` script changes cleanly at the simulation tick boundary.
    pub fn drain_into_app(&self, app: &mut GameApp) -> Vec<Result<String, String>> {
        self.queue.drain_into_app(app)
    }
}
