//! Frame-boundary zero-downtime Lua hot-reload manager.
//!
//! Queues modified Lua modules from desktop file watchers (`notify 9`) or Web
//! `Module.evalLuaMod`, pre-validates & compiles each script transactionally at deterministic
//! tick boundaries, swaps live hooks/triggers atomically, and preserves 100% of live
//! `GenerationalId`s, `EntityBlackboard`s, `MissionBlackboard`, and fired tag tombstones.

use std::collections::VecDeque;
use std::sync::Mutex;

use ra_core::SimWorldBridge;

use crate::error::SandboxError;
use crate::preflight::preflight_validate_untrusted_lua_bytes;
use crate::sandbox::LuaSandbox;
use crate::scheduler::TriggerBucketScheduler;

/// One pending hot-reload request queued from disk or web console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingScriptReload {
    pub module_name: String,
    pub source: String,
}

/// Telemetry & transactional result emitted after draining a tick-boundary reload batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HotReloadReport {
    pub generation: u64,
    pub applied_ids: Vec<String>,
    pub failed: Vec<(String, SandboxError)>,
    pub new_triggers_initialized: usize,
    pub rebuilt_buckets: bool,
}

impl HotReloadReport {
    #[inline]
    pub fn any_applied(&self) -> bool {
        !self.applied_ids.is_empty()
    }
}

/// Thread-safe tick-boundary transactional hot-reload coordinator.
pub struct HotReloadManager {
    queue: Mutex<VecDeque<PendingScriptReload>>,
    generation: u64,
    run_preflight: bool,
}

impl Default for HotReloadManager {
    fn default() -> Self {
        Self::new()
    }
}

impl HotReloadManager {
    pub fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            generation: 0,
            run_preflight: true,
        }
    }

    /// Configures whether Layer-4 untrusted Lua pre-flight auditing runs before compilation
    /// (enabled by default).
    pub fn set_run_preflight(&mut self, enabled: bool) {
        self.run_preflight = enabled;
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pending_count(&self) -> usize {
        self.queue.lock().map_or(0, |q| q.len())
    }

    /// Enqueues a modified Lua module to be applied atomically at the next tick boundary.
    pub fn queue_reload(&self, module_name: impl Into<String>, source: impl Into<String>) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(PendingScriptReload {
                module_name: module_name.into(),
                source: source.into(),
            });
        }
    }

    /// Atomically drains pending script reloads at the frame boundary:
    /// - Runs Layer-4 pre-flight validation (when enabled) and transactional compilation inside
    ///   `sandbox.load_script`; malformed or malicious scripts roll back without affecting live
    ///   closures or blackboards.
    /// - Syncs updated Mod DSL definitions (`ModUnitDef`, `ModWeaponDef`, `ModWarheadDef`,
    ///   `ModCrateDef`, `ModSuperWeaponDef`) into `world`.
    /// - Preserves 100% of live `GenerationalId`s, `EntityBlackboard`s, `MissionBlackboard`, and
    ///   `TriggerBucketScheduler` fired tag tombstones, reconciling only newly added triggers.
    pub fn apply_at_tick_boundary(
        &mut self,
        sandbox: &mut LuaSandbox,
        world: &mut dyn SimWorldBridge,
        scheduler: Option<&mut TriggerBucketScheduler>,
    ) -> HotReloadReport {
        let mut batch = VecDeque::new();
        if let Ok(mut q) = self.queue.lock() {
            core::mem::swap(&mut *q, &mut batch);
        }

        let mut report = HotReloadReport {
            generation: self.generation,
            ..HotReloadReport::default()
        };
        if batch.is_empty() {
            return report;
        }

        for item in batch {
            if self.run_preflight {
                if let Err(err) = preflight_validate_untrusted_lua_bytes(
                    &item.module_name,
                    item.source.as_bytes(),
                ) {
                    report.failed.push((item.module_name, err));
                    continue;
                }
            }
            match sandbox.load_script(&item.module_name, &item.source) {
                Ok(ids) => report.applied_ids.extend(ids),
                Err(err) => report.failed.push((item.module_name, err)),
            }
        }

        if !report.applied_ids.is_empty() {
            self.generation = self.generation.wrapping_add(1);
            report.generation = self.generation;
            sandbox.registry().sync_defs_to_world(world);

            if let Some(sched) = scheduler {
                if let Ok(new_count) =
                    sched.reconcile_after_hot_reload(sandbox, world.current_tick())
                {
                    report.new_triggers_initialized = new_count;
                    report.rebuilt_buckets = true;
                }
            }
        }

        report
    }
}
