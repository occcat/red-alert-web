//! Event-subscribed 7-bucket campaign trigger scheduler with exact Westwood persistence
//! (`Volatile(0)` / `SemiPersistent(1)` / `Persistent(2)`), linked trigger chains, and
//! mid-tick variable cascade propagation.

use std::collections::{BTreeMap, BTreeSet};

use ra_core::{SimWorldBridge, TriggerPersistence};

use crate::error::SandboxError;
use crate::sandbox::{CampaignBridgeContext, LuaSandbox};

/// Maximum linked trigger chain depth guarded against cyclic INI links.
pub const MAX_LINKED_TRIGGER_DEPTH: usize = 16;
/// Maximum mid-tick LocalVar/GlobalVar cascade waves per simulation tick.
pub const MAX_VAR_CASCADE_WAVES: usize = 8;

/// Pre-indexed bucket sizes for telemetry and performance assertions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BucketIndexStats {
    pub timer_tags: usize,
    pub local_var_keys: usize,
    pub global_var_keys: usize,
    pub object_destroyed_tags: usize,
    pub cell_entered_tags: usize,
    pub house_techno_keys: usize,
    pub any_event_tags: usize,
}

/// Per-tick dispatch telemetry returned by [`TriggerBucketScheduler::step_tick`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TickDispatchStats {
    pub candidates_evaluated: usize,
    pub triggers_fired: usize,
    pub cascade_waves: usize,
}

/// Pre-indexed Rust event-subscription bucket scheduler eliminating O(3,000) per-tick Lua polling.
///
/// Buckets:
/// 1. `TimerBucket` (`timer_bucket`)
/// 2. `LocalVarBucket` (`local_var_bucket`)
/// 3. `GlobalVarBucket` (`global_var_bucket`)
/// 4. `ObjectDestroyedBucket` (`object_destroyed_bucket`)
/// 5. `CellEnteredBucket` (`cell_entered_bucket`)
/// 6. `HouseTechnoBucket` (`house_techno_bucket`)
/// 7. `AnyEventBucket` (`any_event_bucket`)
#[derive(Clone, Debug, Default)]
pub struct TriggerBucketScheduler {
    mission_id: String,
    runtime: CampaignBridgeContext,
    /// Tombstones of Volatile / SemiPersistent tags that already fired.
    tag_fired_dead: BTreeSet<String>,
    /// Remaining attached objects required for `TriggerPersistence::SemiPersistent (1)` tags.
    tag_attached_remaining: BTreeMap<String, u32>,

    // --- 7 Rust Event-Subscription Buckets ---
    timer_bucket: Vec<String>,
    local_var_bucket: BTreeMap<u16, Vec<String>>,
    global_var_bucket: BTreeMap<u16, Vec<String>>,
    object_destroyed_bucket: BTreeMap<String, Vec<String>>,
    cell_entered_bucket: BTreeMap<String, Vec<String>>,
    house_techno_bucket: BTreeMap<String, Vec<String>>,
    any_event_bucket: Vec<String>,

    // --- Per-Tick Dirty Signals ---
    dirty_destroyed_tags: BTreeSet<String>,
    dirty_entered_tags: BTreeSet<String>,
    dirty_house_technos: BTreeSet<String>,
    dirty_local_vars: BTreeSet<u16>,
    dirty_global_vars: BTreeSet<u16>,
    dirty_custom_tags: BTreeSet<String>,
}

impl TriggerBucketScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn mission_id(&self) -> &str {
        &self.mission_id
    }

    #[inline]
    pub fn runtime(&self) -> &CampaignBridgeContext {
        &self.runtime
    }

    #[inline]
    pub fn is_tag_fired_dead(&self, tag_id: &str) -> bool {
        self.tag_fired_dead.contains(tag_id)
    }

    #[inline]
    pub fn attached_remaining(&self, tag_id: &str) -> u32 {
        self.tag_attached_remaining
            .get(tag_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn bucket_stats(&self) -> BucketIndexStats {
        BucketIndexStats {
            timer_tags: self.timer_bucket.len(),
            local_var_keys: self.local_var_bucket.len(),
            global_var_keys: self.global_var_bucket.len(),
            object_destroyed_tags: self.object_destroyed_bucket.len(),
            cell_entered_tags: self.cell_entered_bucket.len(),
            house_techno_keys: self.house_techno_bucket.len(),
            any_event_tags: self.any_event_bucket.len(),
        }
    }

    /// Attaches a loaded mission from `sandbox`, initializes `MissionBlackboard` initial local
    /// vars, trigger states, and `SemiPersistent` attachment counters, and pre-indexes all 7 buckets.
    pub fn attach_mission(
        &mut self,
        sandbox: &LuaSandbox,
        mission_id: &str,
        world: &mut dyn SimWorldBridge,
    ) -> Result<BucketIndexStats, SandboxError> {
        let Some(mission) = sandbox.registry().missions.get(mission_id) else {
            return Err(SandboxError::UnknownMission(mission_id.to_owned()));
        };

        self.mission_id = mission_id.to_owned();
        self.tag_fired_dead.clear();
        self.tag_attached_remaining.clear();
        self.dirty_destroyed_tags.clear();
        self.dirty_entered_tags.clear();
        self.dirty_house_technos.clear();
        self.dirty_local_vars.clear();
        self.dirty_global_vars.clear();
        self.dirty_custom_tags.clear();

        self.runtime = CampaignBridgeContext {
            mission_id: mission_id.to_owned(),
            waypoints: mission.waypoints.clone(),
            ..CampaignBridgeContext::default()
        };

        let start_tick = world.current_tick();
        for (&idx, &val) in &mission.initial_local_vars {
            world
                .mission_blackboard_mut()
                .set_local(usize::from(idx), val);
            if val != 0 {
                self.dirty_local_vars.insert(idx);
            }
        }
        for (tid, trig) in &mission.triggers {
            self.runtime
                .trigger_disabled
                .insert(tid.clone(), trig.disabled);
            self.runtime
                .trigger_elapsed_start
                .insert(tid.clone(), start_tick);
        }
        for (tag_id, tag) in &mission.tags {
            let count = tag.attached_count.max(1);
            self.tag_attached_remaining.insert(tag_id.clone(), count);
        }

        world.mission_blackboard_mut().active_triggers = mission.triggers.len() as u32;
        self.rebuild_buckets_from_mission(sandbox)?;
        Ok(self.bucket_stats())
    }

    /// Re-indexes all 7 subscription buckets after a frame-boundary hot-reload while preserving
    /// 100% of `tag_fired_dead` tombstones, `tag_attached_remaining` counters, and existing
    /// trigger enabled/elapsed states. Returns count of newly initialized trigger IDs.
    pub fn reconcile_after_hot_reload(
        &mut self,
        sandbox: &LuaSandbox,
        current_tick: u32,
    ) -> Result<usize, SandboxError> {
        if self.mission_id.is_empty() {
            return Ok(0);
        }
        let Some(mission) = sandbox.registry().missions.get(&self.mission_id) else {
            return Ok(0);
        };

        let mut new_triggers = 0usize;
        for (tid, trig) in &mission.triggers {
            if !self.runtime.trigger_disabled.contains_key(tid) {
                self.runtime
                    .trigger_disabled
                    .insert(tid.clone(), trig.disabled);
                self.runtime
                    .trigger_elapsed_start
                    .insert(tid.clone(), current_tick);
                new_triggers += 1;
            }
        }
        for (tag_id, tag) in &mission.tags {
            self.tag_attached_remaining
                .entry(tag_id.clone())
                .or_insert_with(|| tag.attached_count.max(1));
        }
        for (&wp_id, &cell) in &mission.waypoints {
            self.runtime.waypoints.entry(wp_id).or_insert(cell);
        }

        self.rebuild_buckets_from_mission(sandbox)?;
        Ok(new_triggers)
    }

    // --- Signal Ingestion API (called by `ra-sim` / tests when simulation events occur) ---

    /// Signals that an object attached to `tag_id` was destroyed (updates `SemiPersistent` count).
    pub fn notify_object_destroyed(&mut self, tag_id: &str) {
        let count = self
            .runtime
            .destroyed_counts
            .entry(tag_id.to_owned())
            .or_insert(0);
        *count = count.saturating_add(1);
        if let Some(rem) = self.tag_attached_remaining.get_mut(tag_id) {
            *rem = rem.saturating_sub(1);
        }
        self.dirty_destroyed_tags.insert(tag_id.to_owned());
    }

    /// Signals that a unit belonging to `house` entered a cell/building tagged with `tag_id`.
    pub fn notify_cell_entered(&mut self, tag_id: &str, house: &str) {
        self.runtime
            .entered_by
            .entry(tag_id.to_owned())
            .or_default()
            .insert(house.to_owned());
        self.dirty_entered_tags.insert(tag_id.to_owned());
    }

    /// Signals that a tagged entity crossed horizontal line `line_y`.
    pub fn notify_crossed_h_line(&mut self, tag_id: &str, line_y: i32) {
        self.runtime
            .crossed_h_lines
            .entry(tag_id.to_owned())
            .or_default()
            .insert(line_y);
        self.dirty_entered_tags.insert(tag_id.to_owned());
    }

    /// Signals that a tagged entity crossed vertical line `line_x`.
    pub fn notify_crossed_v_line(&mut self, tag_id: &str, line_x: i32) {
        self.runtime
            .crossed_v_lines
            .entry(tag_id.to_owned())
            .or_default()
            .insert(line_x);
        self.dirty_entered_tags.insert(tag_id.to_owned());
    }

    /// Signals that `house`'s live count of `techno_id` changed.
    pub fn notify_house_techno_count(&mut self, house: &str, techno_id: &str, count: u32) {
        self.runtime
            .house_techno_counts
            .insert((house.to_owned(), techno_id.to_owned()), count);
        self.dirty_house_technos
            .insert(format!("{house}:{techno_id}"));
    }

    /// Sets a mission LocalVar externally and marks `LocalVarBucket[idx]` dirty.
    pub fn notify_local_var_changed(
        &mut self,
        world: &mut dyn SimWorldBridge,
        idx: u16,
        value: i32,
    ) {
        world
            .mission_blackboard_mut()
            .set_local(usize::from(idx), value);
        self.dirty_local_vars.insert(idx);
    }

    /// Sets a mission GlobalVar externally and marks `GlobalVarBucket[idx]` dirty.
    pub fn notify_global_var_changed(
        &mut self,
        world: &mut dyn SimWorldBridge,
        idx: u16,
        value: i32,
    ) {
        world
            .mission_blackboard_mut()
            .set_global(usize::from(idx), value);
        self.dirty_global_vars.insert(idx);
    }

    /// Signals an Ares/Phobos custom event `(tag_id, event_id, param1)` as satisfied.
    pub fn notify_custom_event(&mut self, tag_id: &str, event_id: u32, param1: &str) {
        self.runtime
            .custom_event_flags
            .insert((tag_id.to_owned(), event_id, param1.to_owned()));
        self.dirty_custom_tags.insert(tag_id.to_owned());
    }

    /// Advances campaign triggers by 1 simulation tick, invoking Lua closures ONLY for dirty
    /// subscribed buckets and propagating mid-tick LocalVar/GlobalVar cascades.
    pub fn step_tick(
        &mut self,
        sandbox: &mut LuaSandbox,
        world: &mut dyn SimWorldBridge,
    ) -> Result<TickDispatchStats, SandboxError> {
        if !sandbox.registry().missions.contains_key(&self.mission_id) {
            return Err(SandboxError::UnknownMission(self.mission_id.clone()));
        }

        // 1. Advance HUD countdown timer in MissionBlackboard.
        {
            let mb = world.mission_blackboard_mut();
            if mb.mission_timer_active != 0 && mb.mission_timer_ticks > 0 {
                mb.mission_timer_ticks -= 1;
                if mb.mission_timer_ticks == 0 {
                    self.runtime.timer_expired = true;
                }
            }
        }

        let mut stats = TickDispatchStats::default();
        self.runtime.reset_tick_dirty_vars();

        // 2. Collect initial dirty candidate tags across all 7 Rust buckets.
        let initial_candidates = self.collect_initial_candidates(sandbox, world.current_tick());
        self.evaluate_candidate_wave(sandbox, world, &initial_candidates, &mut stats)?;

        // 3. Drain Action 12 `force_trigger` queue.
        self.drain_forced_triggers(sandbox, world, &mut stats)?;

        // 4. Mid-tick variable cascade propagation (LocalVar / GlobalVar set by fired actions).
        for _wave in 0..MAX_VAR_CASCADE_WAVES {
            if self.runtime.changed_local_vars.is_empty()
                && self.runtime.changed_global_vars.is_empty()
            {
                break;
            }
            let mut next_candidates = BTreeSet::new();
            for &lv in &self.runtime.changed_local_vars {
                if let Some(tags) = self.local_var_bucket.get(&lv) {
                    for tag in tags {
                        if !self.tag_fired_dead.contains(tag) {
                            next_candidates.insert(tag.clone());
                        }
                    }
                }
            }
            for &gv in &self.runtime.changed_global_vars {
                if let Some(tags) = self.global_var_bucket.get(&gv) {
                    for tag in tags {
                        if !self.tag_fired_dead.contains(tag) {
                            next_candidates.insert(tag.clone());
                        }
                    }
                }
            }
            self.runtime.reset_tick_dirty_vars();
            if next_candidates.is_empty() {
                break;
            }
            stats.cascade_waves += 1;
            self.evaluate_candidate_wave(sandbox, world, &next_candidates, &mut stats)?;
            self.drain_forced_triggers(sandbox, world, &mut stats)?;
        }

        // Clear per-tick external dirty signal sets.
        self.dirty_destroyed_tags.clear();
        self.dirty_entered_tags.clear();
        self.dirty_house_technos.clear();
        self.dirty_local_vars.clear();
        self.dirty_global_vars.clear();
        self.dirty_custom_tags.clear();

        Ok(stats)
    }

    fn rebuild_buckets_from_mission(&mut self, sandbox: &LuaSandbox) -> Result<(), SandboxError> {
        let Some(mission) = sandbox.registry().missions.get(&self.mission_id) else {
            return Err(SandboxError::UnknownMission(self.mission_id.clone()));
        };

        self.timer_bucket.clear();
        self.local_var_bucket.clear();
        self.global_var_bucket.clear();
        self.object_destroyed_bucket.clear();
        self.cell_entered_bucket.clear();
        self.house_techno_bucket.clear();
        self.any_event_bucket.clear();

        for (tag_id, tag) in &mission.tags {
            let Some(trig) = mission.triggers.get(&tag.trigger_id) else {
                continue;
            };
            let s = &trig.subscriptions;
            if s.timer {
                self.timer_bucket.push(tag_id.clone());
            }
            for &lv in &s.local_vars {
                self.local_var_bucket
                    .entry(lv)
                    .or_default()
                    .push(tag_id.clone());
            }
            for &gv in &s.global_vars {
                self.global_var_bucket
                    .entry(gv)
                    .or_default()
                    .push(tag_id.clone());
            }
            if s.object_destroyed {
                self.object_destroyed_bucket
                    .entry(tag_id.clone())
                    .or_default()
                    .push(tag_id.clone());
            }
            if s.cell_entered {
                self.cell_entered_bucket
                    .entry(tag_id.clone())
                    .or_default()
                    .push(tag_id.clone());
            }
            for ht in &s.house_technos {
                self.house_techno_bucket
                    .entry(ht.clone())
                    .or_default()
                    .push(tag_id.clone());
            }
            if s.any_event {
                self.any_event_bucket.push(tag_id.clone());
            }
        }

        Ok(())
    }

    fn collect_initial_candidates(
        &self,
        sandbox: &LuaSandbox,
        current_tick: u32,
    ) -> BTreeSet<String> {
        let mut candidates = BTreeSet::new();
        let Some(mission) = sandbox.registry().missions.get(&self.mission_id) else {
            return candidates;
        };

        // 1. TimerBucket: only wake elapsed triggers whose threshold is due, or timer-expired triggers.
        for tag_id in &self.timer_bucket {
            if self.tag_fired_dead.contains(tag_id) {
                continue;
            }
            let Some(tag) = mission.tags.get(tag_id) else {
                continue;
            };
            let Some(trig) = mission.triggers.get(&tag.trigger_id) else {
                continue;
            };
            let due = if let Some(threshold) = trig.subscriptions.elapsed_ticks_threshold {
                let start = self
                    .runtime
                    .trigger_elapsed_start
                    .get(&trig.id)
                    .copied()
                    .unwrap_or(0);
                current_tick.saturating_sub(start) >= threshold
            } else {
                self.runtime.timer_expired
            };
            if due {
                candidates.insert(tag_id.clone());
            }
        }

        // 2. LocalVarBucket
        for &lv in &self.dirty_local_vars {
            if let Some(tags) = self.local_var_bucket.get(&lv) {
                for t in tags {
                    if !self.tag_fired_dead.contains(t) {
                        candidates.insert(t.clone());
                    }
                }
            }
        }

        // 3. GlobalVarBucket
        for &gv in &self.dirty_global_vars {
            if let Some(tags) = self.global_var_bucket.get(&gv) {
                for t in tags {
                    if !self.tag_fired_dead.contains(t) {
                        candidates.insert(t.clone());
                    }
                }
            }
        }

        // 4. ObjectDestroyedBucket
        for tag_id in &self.dirty_destroyed_tags {
            if let Some(tags) = self.object_destroyed_bucket.get(tag_id) {
                for t in tags {
                    if !self.tag_fired_dead.contains(t) {
                        candidates.insert(t.clone());
                    }
                }
            }
        }

        // 5. CellEnteredBucket
        for tag_id in &self.dirty_entered_tags {
            if let Some(tags) = self.cell_entered_bucket.get(tag_id) {
                for t in tags {
                    if !self.tag_fired_dead.contains(t) {
                        candidates.insert(t.clone());
                    }
                }
            }
        }

        // 6. HouseTechnoBucket
        for key in &self.dirty_house_technos {
            if let Some(tags) = self.house_techno_bucket.get(key) {
                for t in tags {
                    if !self.tag_fired_dead.contains(t) {
                        candidates.insert(t.clone());
                    }
                }
            }
        }

        // 7. AnyEventBucket + dirty custom events
        for tag_id in &self.any_event_bucket {
            if !self.tag_fired_dead.contains(tag_id) {
                candidates.insert(tag_id.clone());
            }
        }
        for tag_id in &self.dirty_custom_tags {
            if !self.tag_fired_dead.contains(tag_id) && mission.tags.contains_key(tag_id) {
                candidates.insert(tag_id.clone());
            }
        }

        candidates
    }

    fn evaluate_candidate_wave(
        &mut self,
        sandbox: &mut LuaSandbox,
        world: &mut dyn SimWorldBridge,
        candidates: &BTreeSet<String>,
        stats: &mut TickDispatchStats,
    ) -> Result<(), SandboxError> {
        for tag_id in candidates {
            if self.tag_fired_dead.contains(tag_id) {
                continue;
            }
            let meta = {
                let Some(mission) = sandbox.registry().missions.get(&self.mission_id) else {
                    continue;
                };
                let Some(tag) = mission.tags.get(tag_id) else {
                    continue;
                };
                let Some(trig) = mission.triggers.get(&tag.trigger_id) else {
                    continue;
                };
                (
                    tag.persistence,
                    tag.attached_count,
                    trig.id.clone(),
                    trig.disabled,
                    trig.subscriptions.elapsed_ticks_threshold.is_some(),
                )
            };
            let (persistence, attached_count, trig_id, default_disabled, has_elapsed) = meta;
            if *self
                .runtime
                .trigger_disabled
                .get(&trig_id)
                .unwrap_or(&default_disabled)
            {
                continue;
            }

            let req_count = match persistence {
                TriggerPersistence::SemiPersistent => attached_count.max(1),
                TriggerPersistence::Volatile | TriggerPersistence::Persistent => 1,
            };

            stats.candidates_evaluated += 1;
            let met = sandbox.eval_trigger_check(
                &self.mission_id,
                &trig_id,
                tag_id,
                req_count,
                world,
                &mut self.runtime,
            )?;

            if !met {
                continue;
            }

            // Additional SemiPersistent guard when triggered by non-destroyed events:
            // requires all attached objects/cells (`attached_remaining == 0`) or `destroyed_count >= req_count`.
            if persistence == TriggerPersistence::SemiPersistent {
                let destroyed = self
                    .runtime
                    .destroyed_counts
                    .get(tag_id)
                    .copied()
                    .unwrap_or(0);
                let rem = self
                    .tag_attached_remaining
                    .get(tag_id)
                    .copied()
                    .unwrap_or(0);
                if destroyed < req_count && rem > 0 {
                    self.tag_attached_remaining
                        .insert(tag_id.clone(), rem.saturating_sub(1));
                    if rem - 1 > 0 {
                        continue;
                    }
                }
            }

            self.fire_trigger_chain(sandbox, &trig_id, world, stats)?;

            match persistence {
                TriggerPersistence::Volatile | TriggerPersistence::SemiPersistent => {
                    self.tag_fired_dead.insert(tag_id.clone());
                    self.runtime.trigger_disabled.insert(trig_id, true);
                }
                TriggerPersistence::Persistent => {
                    if has_elapsed {
                        self.runtime
                            .trigger_elapsed_start
                            .insert(trig_id, world.current_tick());
                    }
                    self.runtime.entered_by.remove(tag_id);
                    self.runtime.crossed_h_lines.remove(tag_id);
                    self.runtime.crossed_v_lines.remove(tag_id);
                }
            }
        }
        Ok(())
    }

    fn drain_forced_triggers(
        &mut self,
        sandbox: &mut LuaSandbox,
        world: &mut dyn SimWorldBridge,
        stats: &mut TickDispatchStats,
    ) -> Result<(), SandboxError> {
        let mut drained = 0usize;
        while let Some(forced_tid) = self.runtime.pending_forced_triggers.pop() {
            if drained >= MAX_LINKED_TRIGGER_DEPTH {
                break;
            }
            drained += 1;
            self.fire_trigger_chain(sandbox, &forced_tid, world, stats)?;
        }
        Ok(())
    }

    fn fire_trigger_chain(
        &mut self,
        sandbox: &mut LuaSandbox,
        start_trig_id: &str,
        world: &mut dyn SimWorldBridge,
        stats: &mut TickDispatchStats,
    ) -> Result<(), SandboxError> {
        let mut current = Some(start_trig_id.to_owned());
        let mut depth = 0usize;
        while let Some(tid) = current {
            if depth >= MAX_LINKED_TRIGGER_DEPTH {
                break;
            }
            depth += 1;
            let next_linked = sandbox
                .registry()
                .missions
                .get(&self.mission_id)
                .and_then(|m| m.triggers.get(&tid))
                .and_then(|t| t.linked_trigger.clone());

            sandbox.run_trigger_actions(&self.mission_id, &tid, world, &mut self.runtime)?;
            stats.triggers_fired += 1;
            current = next_linked;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ra_core::{MissionOutcome, SimAction};
    use ra_ini::MissionIr;

    use super::*;
    use crate::sandbox::test_world::MockSimWorld;
    use crate::transpiler::CampaignTranspiler;

    #[test]
    fn bucket_scheduler_enforces_persistence_linked_triggers_and_mid_tick_var_cascade() {
        let map_ini = "\
            [Basic]\n\
            Name=Campaign Cascade & Persistence Test\n\
            Player=Americans\n\
            [Map]\n\
            Size=0,0,64,64\n\
            LocalSize=2,2,60,60\n\
            Theater=TEMPERATE\n\
            [Waypoints]\n\
            0=12015\n\
            [Tags]\n\
            ; Volatile (0): sets LocalVar 0 at elapsed 2s (30 ticks), linked to TR_LINKED\n\
            TAG_VOL=0,Start Cascade,TR_VOL\n\
            ; Mid-tick cascade subscriber on LocalVar 0 -> sets GlobalVar 1 & plays EVA\n\
            TAG_CASCADE=0,On LocalVar0,TR_CASCADE\n\
            ; Mid-tick second cascade subscriber on GlobalVar 1 -> shows subtitle\n\
            TAG_CASCADE2=0,On GlobalVar1,TR_CASCADE2\n\
            ; SemiPersistent (1) attached to 2 enemy units -> Victory when BOTH destroyed\n\
            TAG_SEMI=1,Destroy Both Targets,TR_SEMI\n\
            ; Persistent (2): fires every time Americans enters cell\n\
            TAG_PERS=2,Repeatable Entry,TR_PERS\n\
            [Triggers]\n\
            TR_VOL=Americans,TR_LINKED,Start,0,1,1,1,0\n\
            TR_LINKED=Americans,<none>,LinkedCamera,0,1,1,1,0\n\
            TR_CASCADE=Americans,<none>,Cascade1,0,1,1,1,0\n\
            TR_CASCADE2=Americans,<none>,Cascade2,0,1,1,1,0\n\
            TR_SEMI=USSR,<none>,VictoryCheck,0,1,1,1,0\n\
            TR_PERS=Americans,<none>,RepeatPing,0,1,1,1,0\n\
            [Events]\n\
            TR_VOL=1,13,0,2\n\
            TR_LINKED=0\n\
            TR_CASCADE=1,36,0,0\n\
            TR_CASCADE2=1,27,0,1\n\
            TR_SEMI=1,7,0,0\n\
            TR_PERS=1,1,0,Americans\n\
            [Actions]\n\
            TR_VOL=1,36,0,0,0,0,0,0,A\n\
            TR_LINKED=1,17,0,0,0,0,0,0,A\n\
            TR_CASCADE=2,22,0,1,0,0,0,0,A,19,0,EVA_NewObjective,0,0,0,0,A\n\
            TR_CASCADE2=1,11,0,TXT_CASCADE_OK,0,0,0,0,A\n\
            TR_SEMI=1,1,0,Americans,0,0,0,0,A\n\
            TR_PERS=1,19,0,EVA_SensorAlert,0,0,0,0,A\n\
            [Units]\n\
            0=USSR,HTNK,256,10,10,0,Guard,TAG_SEMI,0,-1,0,-1,0,1\n\
            1=USSR,HTNK,256,12,12,0,Guard,TAG_SEMI,0,-1,0,-1,0,1\n";

        let ir = MissionIr::parse_str(map_ini);
        let transpiled = CampaignTranspiler::transpile("test_mission", &ir);

        let mut sb = LuaSandbox::default();
        assert!(sb
            .load_mission_chunks("test_mission", &transpiled.chunks)
            .is_ok());

        let mut world = MockSimWorld::default();
        let mut sched = TriggerBucketScheduler::new();
        let Ok(bstats) = sched.attach_mission(&sb, "test_mission", &mut world) else {
            panic!("attach_mission failed");
        };
        assert_eq!(bstats.timer_tags, 1);
        assert_eq!(bstats.local_var_keys, 1);
        assert_eq!(bstats.global_var_keys, 1);
        assert_eq!(bstats.object_destroyed_tags, 1);
        assert_eq!(bstats.cell_entered_tags, 1);

        // Tick 10: Timer not yet due -> 0 Lua closures invoked!
        world.tick = 10;
        let Ok(st10) = sched.step_tick(&mut sb, &mut world) else {
            panic!("step tick 10 failed");
        };
        assert_eq!(st10.candidates_evaluated, 0);
        assert_eq!(st10.triggers_fired, 0);

        // Tick 30: Elapsed 2s fires TR_VOL -> linked TR_LINKED -> mid-tick cascade TR_CASCADE -> TR_CASCADE2!
        world.tick = 30;
        let Ok(st30) = sched.step_tick(&mut sb, &mut world) else {
            panic!("step tick 30 failed");
        };
        assert!(st30.triggers_fired >= 4);
        assert!(st30.cascade_waves >= 2);
        assert!(sched.is_tag_fired_dead("TAG_VOL"));
        assert!(sched.is_tag_fired_dead("TAG_CASCADE"));
        assert!(sched.is_tag_fired_dead("TAG_CASCADE2"));
        assert_eq!(world.mission.get_local(0), 1);
        assert_eq!(world.mission.get_global(1), 1);
        assert!(world.actions.contains(&SimAction::PlayEva {
            speech_id: "EVA_NewObjective".to_owned(),
        }));
        assert!(world.actions.contains(&SimAction::ShowSubtitle {
            csf_key: "TXT_CASCADE_OK".to_owned(),
            duration_ticks: 90,
        }));

        // Persistent (2): fires twice on separate entries without dying.
        world.tick = 35;
        sched.notify_cell_entered("TAG_PERS", "Americans");
        assert!(sched.step_tick(&mut sb, &mut world).is_ok());
        assert!(!sched.is_tag_fired_dead("TAG_PERS"));
        world.tick = 40;
        sched.notify_cell_entered("TAG_PERS", "Americans");
        assert!(sched.step_tick(&mut sb, &mut world).is_ok());
        let ping_count = world
            .actions
            .iter()
            .filter(
                |a| matches!(a, SimAction::PlayEva { speech_id } if speech_id == "EVA_SensorAlert"),
            )
            .count();
        assert_eq!(ping_count, 2);

        // SemiPersistent (1) with 2 attached tanks: 1st kill does NOT fire Victory; 2nd kill DOES!
        world.tick = 45;
        sched.notify_object_destroyed("TAG_SEMI");
        assert!(sched.step_tick(&mut sb, &mut world).is_ok());
        assert_eq!(world.mission.outcome(), MissionOutcome::InProgress);
        assert!(!sched.is_tag_fired_dead("TAG_SEMI"));

        world.tick = 50;
        sched.notify_object_destroyed("TAG_SEMI");
        assert!(sched.step_tick(&mut sb, &mut world).is_ok());
        assert_eq!(world.mission.outcome(), MissionOutcome::Victory);
        assert!(sched.is_tag_fired_dead("TAG_SEMI"));
    }
}
