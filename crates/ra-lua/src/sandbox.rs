//! Capability-less `piccolo 0.3.3` Lua 5.4 deterministic sandbox and zero-`unsafe`
//! synchronous [`SimWorldBridge`] mailbox host.
//!
//! Security & Determinism Guarantees:
//! - `#![forbid(unsafe_code)]`, zero production `unwrap()`/`expect()`, `wasm32`-ready.
//! - Strips `io`, `os`, `debug`, `package`, `require`, `dofile`, `loadfile`, `load`, `rawset`,
//!   `setmetatable`, `collectgarbage`, `math.random`, and `math.randomseed`.
//! - Wraps `_ENV`, `_G`, `ra`, `math`, `string` (with bounded `string.rep`), `table`, and `ctx`
//!   in frozen read-only empty-table proxies raising `DETERMINISM_VIOLATION` on mutation.
//! - Enforces stepped fuel metering (`max_hook_fuel`, `max_trigger_fuel`, `max_load_fuel`) and
//!   hard `lua.total_memory()` GC heap ceiling.
//! - Synchronously bridges Lua calls to `&mut dyn ra_core::SimWorldBridge` via `CallbackReturn::Yield`
//!   without any `unsafe` pointers or lifetime transmutation.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use piccolo::{
    Callback, CallbackReturn, Closure, Context, Error as PiccoloError, Executor, ExecutorMode,
    Fuel, Function, Lua, MetaMethod, StashedClosure, StashedExecutor, StashedTable, Table,
    UserData, Value,
};
use ra_core::{
    CellCoord, CoordStruct, GenerationalId, MissionOutcome, ModCrateDef, ModSuperWeaponDef,
    ModUnitDef, ModWarheadDef, ModWeaponDef, SimAction, SimWorldBridge, TriggerPersistence,
    LEPTONS_PER_CELL,
};

use crate::dsl::{
    CrateHookKind, LuaMissionDef, LuaModRegistry, LuaScriptStep, LuaTagDef, LuaTeamDef,
    LuaTriggerMeta, SuperWeaponHookKind, TriggerSubscriptions, UnitHookKind,
};
use crate::error::SandboxError;

/// Stepped fuel & GC heap budget configuration for [`LuaSandbox`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxConfig {
    /// Fuel slice passed per `Executor::step` iteration (default `2_048`).
    pub fuel_chunk: i32,
    /// Maximum fuel per entity/crate/superweapon lifecycle hook call (default `10_000`).
    pub max_hook_fuel: i32,
    /// Maximum fuel per campaign trigger predicate/action closure (default `12_000`).
    pub max_trigger_fuel: i32,
    /// Maximum fuel per top-level script registration / chunk load (default `250_000`).
    pub max_load_fuel: i32,
    /// Hard Lua GC heap ceiling in bytes checked every fuel slice (default `2 MiB`).
    pub max_memory_bytes: usize,
    /// Hard byte cap for `string.rep` output (default `64 KiB`).
    pub max_string_rep_bytes: usize,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            fuel_chunk: 2_048,
            max_hook_fuel: 10_000,
            max_trigger_fuel: 12_000,
            max_load_fuel: 250_000,
            max_memory_bytes: 2 * 1024 * 1024,
            max_string_rep_bytes: 64 * 1024,
        }
    }
}

/// Typed result returned from a sandboxed Lua evaluation or lifecycle hook.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HookOutcome {
    #[default]
    None,
    Bool(bool),
    Int(i64),
    DamageOverride {
        damage: i32,
        absorbed: i32,
    },
}

/// Optional campaign-specific runtime context passed alongside `&mut dyn SimWorldBridge`
/// when executing transpiled mission trigger closures.
#[derive(Clone, Debug, Default)]
pub struct CampaignBridgeContext {
    pub mission_id: String,
    pub waypoints: BTreeMap<u16, CellCoord>,
    pub trigger_disabled: BTreeMap<String, bool>,
    pub trigger_elapsed_start: BTreeMap<String, u32>,
    pub destroyed_counts: BTreeMap<String, u32>,
    pub entered_by: BTreeMap<String, BTreeSet<String>>,
    pub crossed_h_lines: BTreeMap<String, BTreeSet<i32>>,
    pub crossed_v_lines: BTreeMap<String, BTreeSet<i32>>,
    pub house_techno_counts: BTreeMap<(String, String), u32>,
    pub custom_event_flags: BTreeSet<(String, u32, String)>,
    pub pending_forced_triggers: Vec<String>,
    pub changed_local_vars: BTreeSet<u16>,
    pub changed_global_vars: BTreeSet<u16>,
    pub timer_expired: bool,
}

impl CampaignBridgeContext {
    pub fn reset_tick_dirty_vars(&mut self) {
        self.changed_local_vars.clear();
        self.changed_global_vars.clear();
    }
}

#[derive(Clone, Copy)]
struct EntityHandle(GenerationalId);

#[derive(Clone, Copy)]
struct EntityVarsHandle(GenerationalId);

#[derive(Clone, Copy)]
struct MissionHandle;

#[derive(Clone, Debug)]
enum BridgeOp {
    GetTick,
    GetEdition,
    EntityExists(GenerationalId),
    EntityPos(GenerationalId),
    EntityHouse(GenerationalId),
    EntityHp(GenerationalId),
    EntityGetField {
        entity: GenerationalId,
        field: String,
    },
    EntityGetInt {
        entity: GenerationalId,
        slot: usize,
    },
    EntitySetInt {
        entity: GenerationalId,
        slot: usize,
        value: i32,
    },
    EntityGetFlag {
        entity: GenerationalId,
        bit: u8,
    },
    EntitySetFlag {
        entity: GenerationalId,
        bit: u8,
        enabled: bool,
    },
    LocalVarGet(u16),
    LocalVarSet(u16, i32),
    GlobalVarGet(u16),
    GlobalVarSet(u16, i32),
    CustomSlotGet(usize),
    CustomSlotSet(usize, i32),
    MissionGetField(String),
    // SimAction enqueuing ops
    SpawnUnit {
        unit_id: String,
        house: u8,
        coord: CoordStruct,
    },
    DestroyEntity(GenerationalId),
    PlayEva(String),
    ShowSubtitle {
        csf_key: String,
        duration_ticks: u16,
    },
    PanCamera(CoordStruct),
    PanCameraWaypoint(u16),
    StartTimer(i32),
    StopTimer,
    SetTimerSeconds(i32),
    AddTimerSeconds(i32),
    SetOutcome(MissionOutcome),
    FireSuperWeapon {
        sw_id: String,
        house: u8,
        target: CoordStruct,
    },
    ReinforceTeam {
        team_id: String,
        waypoint: u16,
    },
    CreateTeam {
        team_id: String,
    },
    ChronoshiftTeam {
        team_id: String,
        waypoint: u16,
    },
    ChronoshiftUnits {
        units: Vec<GenerationalId>,
        dest: CoordStruct,
    },
    ApplyAttachEffect {
        entity: GenerationalId,
        effect_id: String,
        duration_ticks: u16,
    },
    CustomCommand {
        tag: String,
        payload: Vec<i32>,
    },
    // Campaign trigger query & control ops
    ElapsedTicks(String),
    TimerExpired,
    HouseEntered {
        tag: String,
        house: String,
    },
    DestroyedCount(String),
    CrossedHLine {
        tag: String,
        line_y: i32,
    },
    CrossedVLine {
        tag: String,
        line_x: i32,
    },
    HouseOwns {
        house: String,
        techno_id: String,
    },
    CustomEvent {
        tag: String,
        event_id: u32,
        param1: String,
    },
    EnableTrigger(String),
    DisableTrigger(String),
    ForceTrigger(String),
    WinnerIs(String),
    LoserIs(String),
    CustomAction {
        action_id: u32,
        param0: String,
        waypoint: u16,
    },
}

enum BridgeReply {
    Nil,
    Bool(bool),
    Int(i64),
    Str(String),
    Coord(CoordStruct),
    HpPair(i32, i32),
}

type TriggerHookPair = (Option<StashedClosure>, Option<StashedClosure>);
type MissionTriggerPatch = (
    String,
    BTreeMap<String, LuaTriggerMeta>,
    HashMap<String, TriggerHookPair>,
);

#[derive(Default)]
struct StagingArea {
    missions: Vec<(LuaMissionDef, HashMap<String, TriggerHookPair>)>,
    mission_trigger_patches: Vec<MissionTriggerPatch>,
    units: Vec<(ModUnitDef, HashMap<UnitHookKind, StashedClosure>)>,
    weapons: Vec<ModWeaponDef>,
    warheads: Vec<ModWarheadDef>,
    crates: Vec<(ModCrateDef, HashMap<CrateHookKind, StashedClosure>)>,
    superweapons: Vec<(
        ModSuperWeaponDef,
        HashMap<SuperWeaponHookKind, StashedClosure>,
    )>,
}

/// Deterministic capability-less `piccolo 0.3.3` Lua 5.4 host for Red Alert Web.
pub struct LuaSandbox {
    lua: Lua,
    config: SandboxConfig,
    exec: StashedExecutor,
    frozen_env: StashedTable,
    ctx_table: StashedTable,
    entity_mt: StashedTable,
    mission_mt: StashedTable,
    pending_op: Rc<RefCell<Option<BridgeOp>>>,
    staging: Rc<RefCell<StagingArea>>,
    registry: LuaModRegistry,
    mission_triggers: HashMap<String, HashMap<String, TriggerHookPair>>,
    unit_hooks: HashMap<String, HashMap<UnitHookKind, StashedClosure>>,
    crate_hooks: HashMap<String, HashMap<CrateHookKind, StashedClosure>>,
    superweapon_hooks: HashMap<String, HashMap<SuperWeaponHookKind, StashedClosure>>,
    total_hooks_executed: u64,
    total_fuel_consumed: u64,
}

impl Default for LuaSandbox {
    fn default() -> Self {
        Self::new(SandboxConfig::default())
    }
}

impl LuaSandbox {
    /// Creates a new capability-less `piccolo 0.3.3` VM with frozen read-only `_ENV`, `_G`,
    /// `ra`, `math`, `string`, `table`, and `ctx` proxies.
    pub fn new(config: SandboxConfig) -> Self {
        #[cfg(target_arch = "wasm32")]
        ra_wasm_rng::ensure_linked();

        let mut lua = Lua::core();
        let pending_op: Rc<RefCell<Option<BridgeOp>>> = Rc::new(RefCell::new(None));
        let staging: Rc<RefCell<StagingArea>> = Rc::new(RefCell::new(StagingArea::default()));

        let (exec, frozen_env, ctx_table, entity_mt, mission_mt) = lua.enter(|ctx| {
            // 1. Strip all capability-bearing / non-deterministic globals.
            const BANNED_GLOBALS: &[&str] = &[
                "io",
                "os",
                "debug",
                "package",
                "require",
                "dofile",
                "loadfile",
                "load",
                "rawset",
                "setmetatable",
                "collectgarbage",
            ];
            for &name in BANNED_GLOBALS {
                let _ = ctx.set_global(name, Value::Nil);
            }

            let deny_write = Callback::from_fn(&ctx, |ctx, _exec, stack| {
                let key_desc = match stack.get(1) {
                    Value::String(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
                    Value::Integer(i) => i.to_string(),
                    other => other.type_name().to_owned(),
                };
                let msg = format!(
                    "DETERMINISM_VIOLATION: writing '{key_desc}' on frozen table is forbidden; use entity.vars or mission blackboards"
                );
                Err(PiccoloError::from_value(ctx.intern(msg.as_bytes()).into()))
            });

            // 2. Bounded `string` table wrapped in frozen empty proxy.
            let string_backing = Table::new(&ctx);
            if let Value::Table(orig) = ctx.get_global("string") {
                copy_table_entries(ctx, orig, string_backing);
            }
            let max_rep = config.max_string_rep_bytes;
            let _ = string_backing.set(
                ctx,
                "rep",
                Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
                    let (val, count, sep): (Value, i64, Option<Value>) = stack.consume(ctx)?;
                    let s_bytes = value_to_lua_string_bytes(val).ok_or_else(|| {
                        PiccoloError::from_value(
                            ctx.intern_static(b"bad argument #1 to 'string.rep'").into(),
                        )
                    })?;
                    if count <= 0 {
                        stack.replace(ctx, ctx.intern_static(b""));
                        return Ok(CallbackReturn::Return);
                    }
                    let sep_bytes = match sep {
                        Some(Value::Nil) | None => Vec::new(),
                        Some(v) => value_to_lua_string_bytes(v).ok_or_else(|| {
                            PiccoloError::from_value(
                                ctx.intern_static(b"bad argument #3 to 'string.rep'").into(),
                            )
                        })?,
                    };
                    let n = count as usize;
                    let total = s_bytes
                        .len()
                        .checked_mul(n)
                        .and_then(|a| {
                            sep_bytes
                                .len()
                                .checked_mul(n.saturating_sub(1))
                                .and_then(|b| a.checked_add(b))
                        })
                        .unwrap_or(usize::MAX);
                    if total > max_rep {
                        let msg = format!(
                            "MEMORY_BOMB: string.rep ({total} B) exceeds sandbox cap ({max_rep} B)"
                        );
                        return Err(PiccoloError::from_value(ctx.intern(msg.as_bytes()).into()));
                    }
                    let mut out = Vec::with_capacity(total);
                    for i in 0..n {
                        if i > 0 && !sep_bytes.is_empty() {
                            out.extend_from_slice(&sep_bytes);
                        }
                        out.extend_from_slice(&s_bytes);
                    }
                    stack.replace(ctx, ctx.intern(&out));
                    Ok(CallbackReturn::Return)
                }),
            );
            let string_proxy = make_readonly_proxy(ctx, string_backing, deny_write);

            // 3. Deterministic `math` table (strip `random` and `randomseed`).
            let math_backing = Table::new(&ctx);
            if let Value::Table(orig) = ctx.get_global("math") {
                copy_table_entries(ctx, orig, math_backing);
            }
            let _ = math_backing.set(ctx, "random", Value::Nil);
            let _ = math_backing.set(ctx, "randomseed", Value::Nil);
            let math_proxy = make_readonly_proxy(ctx, math_backing, deny_write);

            // 4. Frozen `table` proxy.
            let table_backing = Table::new(&ctx);
            if let Value::Table(orig) = ctx.get_global("table") {
                copy_table_entries(ctx, orig, table_backing);
            }
            let table_proxy = make_readonly_proxy(ctx, table_backing, deny_write);

            // 5. Frozen `ra` campaign & Mod DSL API proxy.
            let ra_proxy = build_ra_dsl_proxy(ctx, staging.clone(), deny_write);

            // 6. Frozen `_ENV` / `_G` empty-table proxy.
            let env_backing = Table::new(&ctx);
            for &safe_name in &[
                "assert", "error", "ipairs", "next", "pairs", "pcall", "rawget", "select",
                "tonumber", "tostring", "type",
            ] {
                let v = ctx.get_global(safe_name);
                if !v.is_nil() {
                    let _ = env_backing.set(ctx, safe_name, v);
                }
            }
            let _ = env_backing.set(ctx, "math", math_proxy);
            let _ = env_backing.set(ctx, "string", string_proxy);
            let _ = env_backing.set(ctx, "table", table_proxy);
            let _ = env_backing.set(ctx, "ra", ra_proxy);

            let frozen_env = make_readonly_proxy(ctx, env_backing, deny_write);
            let _ = env_backing.set(ctx, "_G", frozen_env);
            let _ = env_backing.set(ctx, "_ENV", frozen_env);

            // 7. Entity, Mission, and `ctx` bridge proxies.
            let entity_vars_mt = build_entity_vars_mt(ctx, pending_op.clone());
            let entity_mt = build_entity_mt(ctx, entity_vars_mt, pending_op.clone());
            let mission_mt = build_mission_mt(ctx, pending_op.clone(), deny_write);
            let ctx_table = build_ctx_proxy(ctx, pending_op.clone(), deny_write);

            let noop = Callback::from_fn(&ctx, |_, _, _| Ok(CallbackReturn::Return));
            let exec = Executor::start(ctx, noop.into(), ());

            (
                ctx.stash(exec),
                ctx.stash(frozen_env),
                ctx.stash(ctx_table),
                ctx.stash(entity_mt),
                ctx.stash(mission_mt),
            )
        });

        Self {
            lua,
            config,
            exec,
            frozen_env,
            ctx_table,
            entity_mt,
            mission_mt,
            pending_op,
            staging,
            registry: LuaModRegistry::new(),
            mission_triggers: HashMap::new(),
            unit_hooks: HashMap::new(),
            crate_hooks: HashMap::new(),
            superweapon_hooks: HashMap::new(),
            total_hooks_executed: 0,
            total_fuel_consumed: 0,
        }
    }

    #[inline]
    pub fn config(&self) -> SandboxConfig {
        self.config
    }

    #[inline]
    pub fn registry(&self) -> &LuaModRegistry {
        &self.registry
    }

    #[inline]
    pub fn total_memory(&self) -> usize {
        self.lua.total_memory()
    }

    #[inline]
    pub fn total_hooks_executed(&self) -> u64 {
        self.total_hooks_executed
    }

    #[inline]
    pub fn total_fuel_consumed(&self) -> u64 {
        self.total_fuel_consumed
    }

    /// Loads chunked campaign modules (each `<= 64` triggers) transactionally.
    pub fn load_mission_chunks(
        &mut self,
        prefix: &str,
        chunks: &[String],
    ) -> Result<Vec<String>, SandboxError> {
        let mut all_ids = Vec::new();
        for (idx, chunk) in chunks.iter().enumerate() {
            let ids = self.load_script(&format!("{prefix}_chunk{idx}.lua"), chunk)?;
            all_ids.extend(ids);
        }
        Ok(all_ids)
    }

    /// Transactionally compiles and executes a registration script defining missions, units,
    /// weapons, warheads, crates, or superweapons. Failures roll back cleanly leaving live
    /// state untouched.
    pub fn load_script(&mut self, name: &str, source: &str) -> Result<Vec<String>, SandboxError> {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        self.clear_staging();
        self.pending_op.borrow_mut().take();

        let compile_res = self.lua.try_enter(|ctx| {
            let env = ctx.fetch(&self.frozen_env);
            let closure = Closure::load_with_env(ctx, Some(name), source.as_bytes(), env)?;
            ctx.fetch(&self.exec).restart(ctx, closure.into(), ());
            Ok(())
        });
        if let Err(err) = compile_res {
            return Err(SandboxError::Syntax(err.to_string()));
        }

        if let Err(err) = self.drive_executor(self.config.max_load_fuel, None, None) {
            self.clear_staging();
            self.lua.gc_collect();
            return Err(err);
        }

        // Atomic commit from staging into live registry & closure tables.
        let mut applied = Vec::new();
        let mut st = self.staging.borrow_mut();

        for (def, hooks) in st.missions.drain(..) {
            let id = def.id.clone();
            applied.push(format!("mission:{id}"));
            self.registry.missions.insert(id.clone(), def);
            self.mission_triggers.insert(id, hooks);
        }
        for (mid, metas, hooks) in st.mission_trigger_patches.drain(..) {
            if let Some(m) = self.registry.missions.get_mut(&mid) {
                for (tid, meta) in metas {
                    m.triggers.insert(tid, meta);
                }
            }
            let hmap = self.mission_triggers.entry(mid).or_default();
            for (tid, pair) in hooks {
                hmap.insert(tid, pair);
            }
        }
        for def in st.warheads.drain(..) {
            let id = def.id.clone();
            applied.push(format!("warhead:{id}"));
            self.registry.warheads.insert(id, def);
        }
        for def in st.weapons.drain(..) {
            let id = def.id.clone();
            applied.push(format!("weapon:{id}"));
            self.registry.weapons.insert(id, def);
        }
        for (def, hooks) in st.units.drain(..) {
            let id = def.id.clone();
            applied.push(format!("unit:{id}"));
            self.registry.units.insert(id.clone(), def);
            self.unit_hooks.insert(id, hooks);
        }
        for (def, hooks) in st.crates.drain(..) {
            let id = def.id.clone();
            applied.push(format!("crate:{id}"));
            self.registry.crates.insert(id.clone(), def);
            self.crate_hooks.insert(id, hooks);
        }
        for (def, hooks) in st.superweapons.drain(..) {
            let id = def.id.clone();
            applied.push(format!("superweapon:{id}"));
            self.registry.superweapons.insert(id.clone(), def);
            self.superweapon_hooks.insert(id, hooks);
        }

        Ok(applied)
    }

    /// Evaluates an isolated snippet under the frozen `_ENV` (no world access).
    pub fn eval_sandboxed(
        &mut self,
        name: &str,
        source: &str,
    ) -> Result<HookOutcome, SandboxError> {
        self.pending_op.borrow_mut().take();
        let compile_res = self.lua.try_enter(|ctx| {
            let env = ctx.fetch(&self.frozen_env);
            let closure = Closure::load_with_env(ctx, Some(name), source.as_bytes(), env)?;
            ctx.fetch(&self.exec).restart(ctx, closure.into(), ());
            Ok(())
        });
        if let Err(err) = compile_res {
            return Err(SandboxError::Syntax(err.to_string()));
        }
        self.drive_executor(self.config.max_hook_fuel, None, None)
    }

    /// Evaluates a sandboxed Lua function with direct synchronous access to `ctx` and `world`.
    pub fn eval_with_world(
        &mut self,
        name: &str,
        source: &str,
        world: &mut dyn SimWorldBridge,
    ) -> Result<HookOutcome, SandboxError> {
        self.pending_op.borrow_mut().take();
        let wrapped = format!("return function(ctx, mission)\n{source}\nend");
        self.lua
            .try_enter(|ctx| {
                let env = ctx.fetch(&self.frozen_env);
                let loader = Closure::load_with_env(ctx, Some(name), wrapped.as_bytes(), env)?;
                ctx.fetch(&self.exec).restart(ctx, loader.into(), ());
                Ok(())
            })
            .map_err(|e| SandboxError::Syntax(e.to_string()))?;

        // Run wrapper to obtain the inner closure.
        let inner_closure = self.run_and_extract_closure(self.config.max_load_fuel)?;

        self.lua.enter(|ctx| {
            let func: Function = ctx.fetch(&inner_closure).into();
            let ctx_val = Value::Table(ctx.fetch(&self.ctx_table));
            let m_mt = ctx.fetch(&self.mission_mt);
            let m_ud = make_mission_ud(ctx, m_mt);
            ctx.fetch(&self.exec).restart(ctx, func, (ctx_val, m_ud));
        });
        self.drive_executor(self.config.max_hook_fuel, Some(world), None)
    }

    /// Evaluates a transpiled campaign trigger's `check(ctx, tag_id, req_count)` closure.
    pub fn eval_trigger_check(
        &mut self,
        mission_id: &str,
        trigger_id: &str,
        tag_id: &str,
        req_count: u32,
        world: &mut dyn SimWorldBridge,
        campaign: &mut CampaignBridgeContext,
    ) -> Result<bool, SandboxError> {
        let Some(closure) = self
            .mission_triggers
            .get(mission_id)
            .and_then(|m| m.get(trigger_id))
            .and_then(|(chk, _)| chk.clone())
        else {
            return Ok(false);
        };
        self.pending_op.borrow_mut().take();
        self.lua.enter(|ctx| {
            let func: Function = ctx.fetch(&closure).into();
            let ctx_val = Value::Table(ctx.fetch(&self.ctx_table));
            let tag_str = ctx.intern(tag_id.as_bytes());
            ctx.fetch(&self.exec)
                .restart(ctx, func, (ctx_val, tag_str, i64::from(req_count)));
        });
        let outcome =
            self.drive_executor(self.config.max_trigger_fuel, Some(world), Some(campaign))?;
        Ok(matches!(outcome, HookOutcome::Bool(true)))
    }

    /// Executes a transpiled campaign trigger's `run(ctx, mission)` action closure.
    pub fn run_trigger_actions(
        &mut self,
        mission_id: &str,
        trigger_id: &str,
        world: &mut dyn SimWorldBridge,
        campaign: &mut CampaignBridgeContext,
    ) -> Result<(), SandboxError> {
        let Some(closure) = self
            .mission_triggers
            .get(mission_id)
            .and_then(|m| m.get(trigger_id))
            .and_then(|(_, run)| run.clone())
        else {
            return Ok(());
        };
        self.pending_op.borrow_mut().take();
        self.lua.enter(|ctx| {
            let func: Function = ctx.fetch(&closure).into();
            let ctx_val = Value::Table(ctx.fetch(&self.ctx_table));
            let mt = ctx.fetch(&self.mission_mt);
            let m_ud = make_mission_ud(ctx, mt);
            ctx.fetch(&self.exec).restart(ctx, func, (ctx_val, m_ud));
        });
        let _ = self.drive_executor(self.config.max_trigger_fuel, Some(world), Some(campaign))?;
        Ok(())
    }

    /// Invokes a pure-Lua unit/infantry/building lifecycle hook (`on_spawn`, `on_tick`, `on_fire`,
    /// `on_damage`, `on_deploy`).
    pub fn call_unit_hook(
        &mut self,
        unit_id: &str,
        hook: UnitHookKind,
        entity: GenerationalId,
        extra_arg: Option<i64>,
        world: &mut dyn SimWorldBridge,
    ) -> Result<HookOutcome, SandboxError> {
        if !self.registry.units.contains_key(unit_id) {
            return Err(SandboxError::UnknownUnit(unit_id.to_owned()));
        }
        let Some(closure) = self
            .unit_hooks
            .get(unit_id)
            .and_then(|m| m.get(&hook))
            .cloned()
        else {
            return Ok(HookOutcome::None);
        };
        self.pending_op.borrow_mut().take();
        self.lua.enter(|ctx| {
            let func: Function = ctx.fetch(&closure).into();
            let ctx_val = Value::Table(ctx.fetch(&self.ctx_table));
            let mt = ctx.fetch(&self.entity_mt);
            let e_ud = make_entity_ud(ctx, entity, mt);
            let ex = ctx.fetch(&self.exec);
            match extra_arg {
                Some(arg) => ex.restart(ctx, func, (ctx_val, e_ud, arg)),
                None => ex.restart(ctx, func, (ctx_val, e_ud)),
            }
        });
        self.drive_executor(self.config.max_hook_fuel, Some(world), None)
    }

    /// Invokes a pure-Lua crate `on_crate_pickup` / `on_pickup` hook.
    pub fn call_crate_pickup(
        &mut self,
        crate_id: &str,
        entity: GenerationalId,
        world: &mut dyn SimWorldBridge,
    ) -> Result<HookOutcome, SandboxError> {
        if !self.registry.crates.contains_key(crate_id) {
            return Err(SandboxError::UnknownCrate(crate_id.to_owned()));
        }
        let Some(closure) = self
            .crate_hooks
            .get(crate_id)
            .and_then(|m| m.get(&CrateHookKind::OnPickup))
            .cloned()
        else {
            return Ok(HookOutcome::None);
        };
        self.pending_op.borrow_mut().take();
        self.lua.enter(|ctx| {
            let func: Function = ctx.fetch(&closure).into();
            let ctx_val = Value::Table(ctx.fetch(&self.ctx_table));
            let mt = ctx.fetch(&self.entity_mt);
            let e_ud = make_entity_ud(ctx, entity, mt);
            ctx.fetch(&self.exec).restart(ctx, func, (ctx_val, e_ud));
        });
        self.drive_executor(self.config.max_hook_fuel, Some(world), None)
    }

    /// Invokes a pure-Lua superweapon `on_ready` or `on_activate` hook.
    pub fn call_superweapon_hook(
        &mut self,
        sw_id: &str,
        hook: SuperWeaponHookKind,
        house: u8,
        target: CoordStruct,
        world: &mut dyn SimWorldBridge,
    ) -> Result<HookOutcome, SandboxError> {
        if !self.registry.superweapons.contains_key(sw_id) {
            return Err(SandboxError::UnknownSuperWeapon(sw_id.to_owned()));
        }
        let Some(closure) = self
            .superweapon_hooks
            .get(sw_id)
            .and_then(|m| m.get(&hook))
            .cloned()
        else {
            return Ok(HookOutcome::None);
        };
        self.pending_op.borrow_mut().take();
        self.lua.enter(|ctx| {
            let func: Function = ctx.fetch(&closure).into();
            let ctx_val = Value::Table(ctx.fetch(&self.ctx_table));
            let ex = ctx.fetch(&self.exec);
            match hook {
                SuperWeaponHookKind::OnReady => {
                    ex.restart(ctx, func, (ctx_val, i64::from(house)));
                }
                SuperWeaponHookKind::OnActivate => {
                    ex.restart(
                        ctx,
                        func,
                        (
                            ctx_val,
                            i64::from(house),
                            i64::from(target.x),
                            i64::from(target.y),
                            i64::from(target.z),
                        ),
                    );
                }
            }
        });
        self.drive_executor(self.config.max_hook_fuel, Some(world), None)
    }

    fn clear_staging(&mut self) {
        let mut st = self.staging.borrow_mut();
        st.missions.clear();
        st.mission_trigger_patches.clear();
        st.units.clear();
        st.weapons.clear();
        st.warheads.clear();
        st.crates.clear();
        st.superweapons.clear();
    }

    fn run_and_extract_closure(&mut self, max_fuel: i32) -> Result<StashedClosure, SandboxError> {
        let mut remaining = max_fuel;
        let chunk = self.config.fuel_chunk.max(1);
        while remaining > 0 {
            let slice = remaining.min(chunk);
            let mut fuel = Fuel::with(slice);
            let halted = self
                .lua
                .enter(|ctx| ctx.fetch(&self.exec).step(ctx, &mut fuel));
            let spent = (slice - fuel.remaining()).max(1);
            remaining -= spent;
            if !halted {
                continue;
            }
            return self.lua.enter(|ctx| {
                let ex = ctx.fetch(&self.exec);
                match ex.take_result::<Value>(ctx) {
                    Ok(Ok(Value::Function(Function::Closure(c)))) => Ok(ctx.stash(c)),
                    Ok(Ok(_)) => Err(SandboxError::Runtime(
                        "wrapper did not return function".into(),
                    )),
                    Ok(Err(err)) => Err(classify_lua_error(
                        err.to_string(),
                        self.config.max_memory_bytes,
                    )),
                    Err(bad) => Err(SandboxError::Runtime(bad.to_string())),
                }
            });
        }
        self.lua.enter(|ctx| ctx.fetch(&self.exec).stop(&ctx));
        Err(SandboxError::FuelExhausted {
            fuel_used: max_fuel,
        })
    }

    fn drive_executor(
        &mut self,
        max_fuel: i32,
        mut world: Option<&mut dyn SimWorldBridge>,
        mut campaign: Option<&mut CampaignBridgeContext>,
    ) -> Result<HookOutcome, SandboxError> {
        self.total_hooks_executed = self.total_hooks_executed.saturating_add(1);
        let mut remaining = max_fuel;
        let chunk = self.config.fuel_chunk.max(1);
        let max_mem = self.config.max_memory_bytes;

        while remaining > 0 {
            let slice = remaining.min(chunk);
            let mut fuel = Fuel::with(slice);
            let halted = self
                .lua
                .enter(|ctx| ctx.fetch(&self.exec).step(ctx, &mut fuel));
            let spent = (slice - fuel.remaining()).max(1);
            remaining -= spent;
            self.total_fuel_consumed = self.total_fuel_consumed.saturating_add(spent as u64);

            if self.lua.total_memory() > max_mem {
                self.lua.gc_collect();
                if self.lua.total_memory() > max_mem {
                    self.lua.enter(|ctx| ctx.fetch(&self.exec).stop(&ctx));
                    return Err(SandboxError::MemoryLimitExceeded {
                        mem_bytes: self.lua.total_memory(),
                    });
                }
            }

            if !halted {
                continue;
            }

            if let Some(op) = self.pending_op.borrow_mut().take() {
                let Some(w) = world.as_deref_mut() else {
                    self.lua.enter(|ctx| ctx.fetch(&self.exec).stop(&ctx));
                    return Err(SandboxError::Runtime(
                        "SimWorldBridge called outside hook execution".into(),
                    ));
                };

                let mode = self.lua.enter(|ctx| {
                    let ex = ctx.fetch(&self.exec);
                    let _ = ex.take_result::<()>(ctx);
                    ex.mode()
                });
                if mode != ExecutorMode::Suspended {
                    return Err(SandboxError::UnexpectedYield);
                }

                let reply = execute_bridge_op(w, campaign.as_deref_mut(), op);
                self.lua.enter(|ctx| {
                    let ex = ctx.fetch(&self.exec);
                    match reply {
                        Ok(BridgeReply::Nil) => {
                            let _ = ex.resume(ctx, Value::Nil);
                        }
                        Ok(BridgeReply::Bool(b)) => {
                            let _ = ex.resume(ctx, Value::Boolean(b));
                        }
                        Ok(BridgeReply::Int(i)) => {
                            let _ = ex.resume(ctx, Value::Integer(i));
                        }
                        Ok(BridgeReply::Str(s)) => {
                            let _ = ex.resume(ctx, ctx.intern(s.as_bytes()));
                        }
                        Ok(BridgeReply::Coord(c)) => {
                            let tbl = Table::new(&ctx);
                            let _ = tbl.set(ctx, "x", i64::from(c.x));
                            let _ = tbl.set(ctx, "y", i64::from(c.y));
                            let _ = tbl.set(ctx, "z", i64::from(c.z));
                            let _ = ex.resume(ctx, Value::Table(tbl));
                        }
                        Ok(BridgeReply::HpPair(hp, max_hp)) => {
                            let _ = ex.resume(ctx, (i64::from(hp), i64::from(max_hp)));
                        }
                        Err(msg) => {
                            let err = PiccoloError::from_value(ctx.intern(msg.as_bytes()).into());
                            let _ = ex.resume_err(&ctx, err);
                        }
                    }
                });
                continue;
            }

            return self.lua.enter(|ctx| -> Result<HookOutcome, SandboxError> {
                let ex = ctx.fetch(&self.exec);
                match ex.mode() {
                    ExecutorMode::Result => match ex.take_result::<Value>(ctx) {
                        Ok(Ok(val)) => {
                            if ex.mode() == ExecutorMode::Suspended {
                                ex.stop(&ctx);
                                return Err(SandboxError::UnexpectedYield);
                            }
                            Ok(parse_hook_outcome(ctx, val))
                        }
                        Ok(Err(err)) => Err(classify_lua_error(err.to_string(), max_mem)),
                        Err(bad) => Err(SandboxError::Runtime(bad.to_string())),
                    },
                    ExecutorMode::Stopped => Ok(HookOutcome::None),
                    ExecutorMode::Suspended => {
                        ex.stop(&ctx);
                        Err(SandboxError::UnexpectedYield)
                    }
                    other => Err(SandboxError::Runtime(format!("unexpected mode: {other:?}"))),
                }
            });
        }

        self.lua.enter(|ctx| ctx.fetch(&self.exec).stop(&ctx));
        Err(SandboxError::FuelExhausted {
            fuel_used: max_fuel - remaining,
        })
    }
}

fn classify_lua_error(msg: String, max_mem: usize) -> SandboxError {
    if msg.contains("DETERMINISM_VIOLATION") {
        SandboxError::DeterminismViolation(msg)
    } else if msg.contains("MEMORY_BOMB") {
        SandboxError::MemoryLimitExceeded {
            mem_bytes: max_mem.saturating_add(1),
        }
    } else {
        SandboxError::Runtime(msg)
    }
}

fn parse_hook_outcome<'gc>(ctx: Context<'gc>, val: Value<'gc>) -> HookOutcome {
    match val {
        Value::Boolean(b) => HookOutcome::Bool(b),
        Value::Integer(i) => HookOutcome::Int(i),
        Value::Table(t) => {
            let dmg = val_to_i64(t.get(ctx, "damage")).unwrap_or(0) as i32;
            let absorbed = val_to_i64(t.get(ctx, "absorbed")).unwrap_or(0) as i32;
            HookOutcome::DamageOverride {
                damage: dmg,
                absorbed,
            }
        }
        _ => HookOutcome::None,
    }
}

fn execute_bridge_op(
    world: &mut dyn SimWorldBridge,
    campaign: Option<&mut CampaignBridgeContext>,
    op: BridgeOp,
) -> Result<BridgeReply, String> {
    match op {
        BridgeOp::GetTick => Ok(BridgeReply::Int(i64::from(world.current_tick()))),
        BridgeOp::GetEdition => Ok(BridgeReply::Str(world.edition().slug().to_owned())),
        BridgeOp::EntityExists(id) => Ok(BridgeReply::Bool(world.entity_exists(id))),
        BridgeOp::EntityPos(id) => match world.entity_position(id) {
            Some(c) => Ok(BridgeReply::Coord(c)),
            None => Ok(BridgeReply::Nil),
        },
        BridgeOp::EntityHouse(id) => match world.entity_house(id) {
            Some(h) => Ok(BridgeReply::Int(i64::from(h))),
            None => Ok(BridgeReply::Nil),
        },
        BridgeOp::EntityHp(id) => match world.entity_hp(id) {
            Some((hp, max_hp)) => Ok(BridgeReply::HpPair(hp, max_hp)),
            None => Ok(BridgeReply::Nil),
        },
        BridgeOp::EntityGetField { entity, field } => Ok(match field.as_str() {
            "id" => BridgeReply::Int(entity.to_u64() as i64),
            "exists" => BridgeReply::Bool(world.entity_exists(entity)),
            "x" => world
                .entity_position(entity)
                .map_or(BridgeReply::Nil, |c| BridgeReply::Int(i64::from(c.x))),
            "y" => world
                .entity_position(entity)
                .map_or(BridgeReply::Nil, |c| BridgeReply::Int(i64::from(c.y))),
            "z" => world
                .entity_position(entity)
                .map_or(BridgeReply::Nil, |c| BridgeReply::Int(i64::from(c.z))),
            "house" => world
                .entity_house(entity)
                .map_or(BridgeReply::Nil, |h| BridgeReply::Int(i64::from(h))),
            "hp" => world
                .entity_hp(entity)
                .map_or(BridgeReply::Nil, |(hp, _)| BridgeReply::Int(i64::from(hp))),
            "max_hp" => world
                .entity_hp(entity)
                .map_or(BridgeReply::Nil, |(_, m)| BridgeReply::Int(i64::from(m))),
            _ => BridgeReply::Nil,
        }),
        BridgeOp::EntityGetInt { entity, slot } => {
            let v = world
                .entity_blackboard(entity)
                .map_or(0, |bb| bb.get_int(slot));
            Ok(BridgeReply::Int(i64::from(v)))
        }
        BridgeOp::EntitySetInt {
            entity,
            slot,
            value,
        } => {
            if let Some(bb) = world.entity_blackboard_mut(entity) {
                bb.set_int(slot, value);
            }
            world.enqueue_action(SimAction::SetEntityVar {
                entity,
                slot: slot.min(u8::MAX as usize) as u8,
                value,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::EntityGetFlag { entity, bit } => {
            let v = world
                .entity_blackboard(entity)
                .is_some_and(|bb| bb.get_flag(bit));
            Ok(BridgeReply::Bool(v))
        }
        BridgeOp::EntitySetFlag {
            entity,
            bit,
            enabled,
        } => {
            if let Some(bb) = world.entity_blackboard_mut(entity) {
                bb.set_flag(bit, enabled);
            }
            Ok(BridgeReply::Nil)
        }
        BridgeOp::LocalVarGet(idx) => {
            let v = world.mission_blackboard().get_local(usize::from(idx));
            Ok(BridgeReply::Int(i64::from(v)))
        }
        BridgeOp::LocalVarSet(idx, val) => {
            world
                .mission_blackboard_mut()
                .set_local(usize::from(idx), val);
            world.enqueue_action(SimAction::SetLocalVar {
                index: idx,
                value: val,
            });
            if let Some(c) = campaign {
                c.changed_local_vars.insert(idx);
            }
            Ok(BridgeReply::Nil)
        }
        BridgeOp::GlobalVarGet(idx) => {
            let v = world.mission_blackboard().get_global(usize::from(idx));
            Ok(BridgeReply::Int(i64::from(v)))
        }
        BridgeOp::GlobalVarSet(idx, val) => {
            world
                .mission_blackboard_mut()
                .set_global(usize::from(idx), val);
            world.enqueue_action(SimAction::SetGlobalVar {
                index: idx,
                value: val,
            });
            if let Some(c) = campaign {
                c.changed_global_vars.insert(idx);
            }
            Ok(BridgeReply::Nil)
        }
        BridgeOp::CustomSlotGet(slot) => {
            let v = world.mission_blackboard().get_custom(slot);
            Ok(BridgeReply::Int(i64::from(v)))
        }
        BridgeOp::CustomSlotSet(slot, val) => {
            world.mission_blackboard_mut().set_custom(slot, val);
            Ok(BridgeReply::Nil)
        }
        BridgeOp::MissionGetField(field) => {
            let mb = world.mission_blackboard();
            Ok(match field.as_str() {
                "timer_ticks" => BridgeReply::Int(i64::from(mb.mission_timer_ticks)),
                "timer_active" => BridgeReply::Bool(mb.mission_timer_active != 0),
                "outcome" => BridgeReply::Int(i64::from(mb.outcome)),
                "active_triggers" => BridgeReply::Int(i64::from(mb.active_triggers)),
                _ => BridgeReply::Nil,
            })
        }
        BridgeOp::SpawnUnit {
            unit_id,
            house,
            coord,
        } => {
            world.enqueue_action(SimAction::SpawnUnit {
                unit_id,
                house,
                coord,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::DestroyEntity(entity) => {
            world.enqueue_action(SimAction::DestroyEntity { entity });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::PlayEva(speech_id) => {
            world.enqueue_action(SimAction::PlayEva { speech_id });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ShowSubtitle {
            csf_key,
            duration_ticks,
        } => {
            world.enqueue_action(SimAction::ShowSubtitle {
                csf_key,
                duration_ticks,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::PanCamera(coord) => {
            world.enqueue_action(SimAction::PanCamera { coord });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::PanCameraWaypoint(wp) => {
            let coord = campaign
                .as_deref()
                .and_then(|c| c.waypoints.get(&wp).copied())
                .map_or(CoordStruct::ZERO, |cell| CoordStruct::from_cell(cell, 0));
            world.enqueue_action(SimAction::PanCamera { coord });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::StartTimer(ticks) => {
            let final_ticks = {
                let mb = world.mission_blackboard_mut();
                if ticks >= 0 {
                    mb.mission_timer_ticks = ticks;
                }
                mb.mission_timer_active = 1;
                mb.mission_timer_ticks
            };
            if let Some(c) = campaign {
                c.timer_expired = false;
            }
            world.enqueue_action(SimAction::StartMissionTimer { ticks: final_ticks });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::StopTimer => {
            world.mission_blackboard_mut().mission_timer_active = 0;
            world.enqueue_action(SimAction::StopMissionTimer);
            Ok(BridgeReply::Nil)
        }
        BridgeOp::SetTimerSeconds(secs) => {
            let ticks = secs.saturating_mul(15);
            let mb = world.mission_blackboard_mut();
            mb.mission_timer_ticks = ticks;
            if let Some(c) = campaign {
                c.timer_expired = false;
            }
            world.enqueue_action(SimAction::StartMissionTimer { ticks });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::AddTimerSeconds(secs) => {
            let delta = secs.saturating_mul(15);
            let mb = world.mission_blackboard_mut();
            mb.mission_timer_ticks = mb.mission_timer_ticks.saturating_add(delta);
            Ok(BridgeReply::Nil)
        }
        BridgeOp::SetOutcome(outcome) => {
            world.mission_blackboard_mut().set_outcome(outcome);
            world.enqueue_action(SimAction::SetMissionOutcome { outcome });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::FireSuperWeapon {
            sw_id,
            house,
            target,
        } => {
            world.enqueue_action(SimAction::FireSuperWeapon {
                sw_id,
                house,
                target,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ReinforceTeam { team_id, waypoint } => {
            world.enqueue_action(SimAction::ReinforceTeam { team_id, waypoint });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::CreateTeam { team_id } => {
            world.enqueue_action(SimAction::ReinforceTeam {
                team_id,
                waypoint: 0,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ChronoshiftTeam { team_id, waypoint } => {
            let dest = campaign
                .as_deref()
                .and_then(|c| c.waypoints.get(&waypoint).copied())
                .map_or(CoordStruct::ZERO, |cell| CoordStruct::from_cell(cell, 0));
            world.enqueue_action(SimAction::CustomCommand {
                tag: format!("chronoshift_team:{team_id}"),
                payload: vec![i32::from(waypoint), dest.x, dest.y],
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ChronoshiftUnits { units, dest } => {
            world.enqueue_action(SimAction::ChronoshiftUnits { units, dest });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ApplyAttachEffect {
            entity,
            effect_id,
            duration_ticks,
        } => {
            world.enqueue_action(SimAction::ApplyAttachEffect {
                entity,
                effect_id,
                duration_ticks,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::CustomCommand { tag, payload } => {
            world.enqueue_action(SimAction::CustomCommand { tag, payload });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ElapsedTicks(trig_id) => {
            let start = campaign
                .as_deref()
                .and_then(|c| c.trigger_elapsed_start.get(&trig_id).copied())
                .unwrap_or(0);
            Ok(BridgeReply::Int(i64::from(
                world.current_tick().saturating_sub(start),
            )))
        }
        BridgeOp::TimerExpired => {
            let expired = campaign.as_deref().is_some_and(|c| c.timer_expired);
            Ok(BridgeReply::Bool(expired))
        }
        BridgeOp::HouseEntered { tag, house } => {
            let ok = campaign
                .as_deref()
                .and_then(|c| c.entered_by.get(&tag))
                .is_some_and(|s| s.contains(&house) || s.contains("*"));
            Ok(BridgeReply::Bool(ok))
        }
        BridgeOp::DestroyedCount(tag) => {
            let count = campaign
                .as_deref()
                .and_then(|c| c.destroyed_counts.get(&tag).copied())
                .unwrap_or(0);
            Ok(BridgeReply::Int(i64::from(count)))
        }
        BridgeOp::CrossedHLine { tag, line_y } => {
            let ok = campaign
                .as_deref()
                .and_then(|c| c.crossed_h_lines.get(&tag))
                .is_some_and(|s| s.contains(&line_y));
            Ok(BridgeReply::Bool(ok))
        }
        BridgeOp::CrossedVLine { tag, line_x } => {
            let ok = campaign
                .as_deref()
                .and_then(|c| c.crossed_v_lines.get(&tag))
                .is_some_and(|s| s.contains(&line_x));
            Ok(BridgeReply::Bool(ok))
        }
        BridgeOp::HouseOwns { house, techno_id } => {
            let owns = campaign
                .as_deref()
                .and_then(|c| c.house_techno_counts.get(&(house, techno_id)).copied())
                .unwrap_or(0)
                > 0;
            Ok(BridgeReply::Bool(owns))
        }
        BridgeOp::CustomEvent {
            tag,
            event_id,
            param1,
        } => {
            let met = campaign
                .as_deref()
                .is_some_and(|c| c.custom_event_flags.contains(&(tag, event_id, param1)));
            Ok(BridgeReply::Bool(met))
        }
        BridgeOp::EnableTrigger(tid) => {
            if let Some(c) = campaign {
                c.trigger_disabled.insert(tid.clone(), false);
                c.trigger_elapsed_start.insert(tid, world.current_tick());
            }
            Ok(BridgeReply::Nil)
        }
        BridgeOp::DisableTrigger(tid) => {
            if let Some(c) = campaign {
                c.trigger_disabled.insert(tid, true);
            }
            Ok(BridgeReply::Nil)
        }
        BridgeOp::ForceTrigger(tid) => {
            if let Some(c) = campaign {
                c.pending_forced_triggers.push(tid);
            }
            Ok(BridgeReply::Nil)
        }
        BridgeOp::WinnerIs(_house) => {
            world
                .mission_blackboard_mut()
                .set_outcome(MissionOutcome::Victory);
            world.enqueue_action(SimAction::SetMissionOutcome {
                outcome: MissionOutcome::Victory,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::LoserIs(_house) => {
            world
                .mission_blackboard_mut()
                .set_outcome(MissionOutcome::Defeat);
            world.enqueue_action(SimAction::SetMissionOutcome {
                outcome: MissionOutcome::Defeat,
            });
            Ok(BridgeReply::Nil)
        }
        BridgeOp::CustomAction {
            action_id,
            param0,
            waypoint,
        } => {
            world.enqueue_action(SimAction::CustomCommand {
                tag: format!("trigger_action:{action_id}:{param0}"),
                payload: vec![action_id as i32, i32::from(waypoint)],
            });
            Ok(BridgeReply::Nil)
        }
    }
}

// --- Frozen Proxy & Metatable Builders ---

fn copy_table_entries<'gc>(ctx: Context<'gc>, src: Table<'gc>, dst: Table<'gc>) {
    let mut cursor = Value::Nil;
    while let piccolo::table::NextValue::Found { key, value } = src.next(cursor) {
        let _ = dst.set(ctx, key, value);
        cursor = key;
    }
}

fn make_readonly_proxy<'gc>(
    ctx: Context<'gc>,
    backing: Table<'gc>,
    deny_write: Callback<'gc>,
) -> Table<'gc> {
    let mt = Table::new(&ctx);
    let _ = mt.set(ctx, MetaMethod::Index, backing);
    let _ = mt.set(ctx, MetaMethod::NewIndex, deny_write);
    let _ = mt.set(ctx, "__metatable", ctx.intern_static(b"locked"));
    let proxy = Table::new(&ctx);
    proxy.set_metatable(&ctx, Some(mt));
    proxy
}

fn make_entity_ud<'gc>(ctx: Context<'gc>, id: GenerationalId, mt: Table<'gc>) -> Value<'gc> {
    let ud = UserData::new_static(&ctx, EntityHandle(id));
    ud.set_metatable(&ctx, Some(mt));
    Value::UserData(ud)
}

fn make_mission_ud<'gc>(ctx: Context<'gc>, mt: Table<'gc>) -> Value<'gc> {
    let ud = UserData::new_static(&ctx, MissionHandle);
    ud.set_metatable(&ctx, Some(mt));
    Value::UserData(ud)
}

fn yield_op<'gc>(
    pending: &Rc<RefCell<Option<BridgeOp>>>,
    op: BridgeOp,
) -> Result<CallbackReturn<'gc>, PiccoloError<'gc>> {
    *pending.borrow_mut() = Some(op);
    Ok(CallbackReturn::Yield {
        to_thread: None,
        then: None,
    })
}

fn value_to_lua_string_bytes(val: Value<'_>) -> Option<Vec<u8>> {
    match val {
        Value::String(s) => Some(s.as_bytes().to_vec()),
        Value::Integer(i) => Some(i.to_string().into_bytes()),
        Value::Number(n) => Some(n.to_string().into_bytes()),
        _ => None,
    }
}

fn val_to_str(val: Value<'_>) -> Option<String> {
    match val {
        Value::String(s) => Some(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        Value::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn val_to_i64(val: Value<'_>) -> Option<i64> {
    match val {
        Value::Integer(i) => Some(i),
        Value::Number(f) => Some(f as i64),
        _ => None,
    }
}

fn val_to_bool(val: Value<'_>) -> bool {
    match val {
        Value::Boolean(b) => b,
        Value::Nil => false,
        Value::Integer(i) => i != 0,
        _ => true,
    }
}

fn decode_entity_arg<'gc>(
    ctx: Context<'gc>,
    val: Value<'gc>,
) -> Result<GenerationalId, PiccoloError<'gc>> {
    match val {
        Value::UserData(ud) => ud
            .downcast_static::<EntityHandle>()
            .map(|h| h.0)
            .map_err(|_| {
                PiccoloError::from_value(ctx.intern_static(b"expected entity handle").into())
            }),
        Value::Integer(raw) => Ok(GenerationalId::from_u64(raw as u64)),
        _ => Err(PiccoloError::from_value(
            ctx.intern_static(b"expected entity handle or integer id")
                .into(),
        )),
    }
}

fn build_entity_vars_mt<'gc>(
    ctx: Context<'gc>,
    pending: Rc<RefCell<Option<BridgeOp>>>,
) -> Table<'gc> {
    let mt = Table::new(&ctx);
    let pg = pending.clone();
    let _ = mt.set(
        ctx,
        MetaMethod::Index,
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let (ud, slot): (UserData, i64) = stack.consume(ctx)?;
            let entity = ud
                .downcast_static::<EntityVarsHandle>()
                .map_err(|_| {
                    PiccoloError::from_value(ctx.intern_static(b"bad entity vars handle").into())
                })?
                .0;
            yield_op(
                &pg,
                BridgeOp::EntityGetInt {
                    entity,
                    slot: slot.max(0) as usize,
                },
            )
        }),
    );
    let _ = mt.set(
        ctx,
        MetaMethod::NewIndex,
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let (ud, slot, val): (UserData, i64, Value) = stack.consume(ctx)?;
            let entity = ud
                .downcast_static::<EntityVarsHandle>()
                .map_err(|_| {
                    PiccoloError::from_value(ctx.intern_static(b"bad entity vars handle").into())
                })?
                .0;
            let iv = match val {
                Value::Integer(i) => i as i32,
                Value::Number(f) => f as i32,
                Value::Boolean(b) => i32::from(b),
                Value::Nil => 0,
                other => {
                    let msg = format!(
                        "DETERMINISM_VIOLATION: EntityBlackboard slots accept integer/bool/nil, got {}",
                        other.type_name()
                    );
                    return Err(PiccoloError::from_value(ctx.intern(msg.as_bytes()).into()));
                }
            };
            yield_op(
                &pending,
                BridgeOp::EntitySetInt {
                    entity,
                    slot: slot.max(0) as usize,
                    value: iv,
                },
            )
        }),
    );
    let _ = mt.set(ctx, "__metatable", ctx.intern_static(b"locked"));
    mt
}

fn build_entity_mt<'gc>(
    ctx: Context<'gc>,
    vars_mt: Table<'gc>,
    pending: Rc<RefCell<Option<BridgeOp>>>,
) -> Table<'gc> {
    let mt = Table::new(&ctx);
    let pg = pending.clone();
    let _ = mt.set(
        ctx,
        MetaMethod::Index,
        Callback::from_fn_with(&ctx, vars_mt, move |vars_mt, ctx, _exec, mut stack| {
            let (ud, key): (UserData, piccolo::String) = stack.consume(ctx)?;
            let entity = ud
                .downcast_static::<EntityHandle>()
                .map_err(|_| {
                    PiccoloError::from_value(ctx.intern_static(b"bad entity handle").into())
                })?
                .0;
            let field = String::from_utf8_lossy(key.as_bytes()).into_owned();
            if field == "vars" {
                let vud = UserData::new_static(&ctx, EntityVarsHandle(entity));
                vud.set_metatable(&ctx, Some(*vars_mt));
                stack.replace(ctx, Value::UserData(vud));
                return Ok(CallbackReturn::Return);
            }
            yield_op(&pg, BridgeOp::EntityGetField { entity, field })
        }),
    );
    let _ = mt.set(
        ctx,
        MetaMethod::NewIndex,
        Callback::from_fn(&ctx, |ctx, _exec, stack| {
            let key_desc = match stack.get(1) {
                Value::String(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
                other => other.type_name().to_owned(),
            };
            let msg = format!(
                "DETERMINISM_VIOLATION: entity field '{key_desc}' is read-only; write entity.vars[slot] or ctx actions"
            );
            Err(PiccoloError::from_value(ctx.intern(msg.as_bytes()).into()))
        }),
    );
    let _ = mt.set(ctx, "__metatable", ctx.intern_static(b"locked"));
    mt
}

fn build_mission_mt<'gc>(
    ctx: Context<'gc>,
    pending: Rc<RefCell<Option<BridgeOp>>>,
    deny_write: Callback<'gc>,
) -> Table<'gc> {
    let mt = Table::new(&ctx);
    let _ = mt.set(
        ctx,
        MetaMethod::Index,
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let (_ud, key): (UserData, piccolo::String) = stack.consume(ctx)?;
            let field = String::from_utf8_lossy(key.as_bytes()).into_owned();
            yield_op(&pending, BridgeOp::MissionGetField(field))
        }),
    );
    let _ = mt.set(ctx, MetaMethod::NewIndex, deny_write);
    let _ = mt.set(ctx, "__metatable", ctx.intern_static(b"locked"));
    mt
}

fn build_ctx_proxy<'gc>(
    ctx: Context<'gc>,
    pending: Rc<RefCell<Option<BridgeOp>>>,
    deny_write: Callback<'gc>,
) -> Table<'gc> {
    let backing = Table::new(&ctx);

    macro_rules! reg_cb {
        ($name:expr, $body:expr) => {
            let _ = backing.set(ctx, $name, Callback::from_fn(&ctx, $body));
        };
    }

    let p = pending.clone();
    reg_cb!("tick", move |_ctx, _exec, _stack| {
        yield_op(&p, BridgeOp::GetTick)
    });

    let p = pending.clone();
    reg_cb!("edition", move |_ctx, _exec, _stack| {
        yield_op(&p, BridgeOp::GetEdition)
    });

    let p = pending.clone();
    reg_cb!("entity_exists", move |ctx, _exec, mut stack| {
        let v: Value = stack.consume(ctx)?;
        let id = decode_entity_arg(ctx, v)?;
        yield_op(&p, BridgeOp::EntityExists(id))
    });

    let p = pending.clone();
    reg_cb!("entity_pos", move |ctx, _exec, mut stack| {
        let v: Value = stack.consume(ctx)?;
        let id = decode_entity_arg(ctx, v)?;
        yield_op(&p, BridgeOp::EntityPos(id))
    });

    let p = pending.clone();
    reg_cb!("entity_house", move |ctx, _exec, mut stack| {
        let v: Value = stack.consume(ctx)?;
        let id = decode_entity_arg(ctx, v)?;
        yield_op(&p, BridgeOp::EntityHouse(id))
    });

    let p = pending.clone();
    reg_cb!("entity_hp", move |ctx, _exec, mut stack| {
        let v: Value = stack.consume(ctx)?;
        let id = decode_entity_arg(ctx, v)?;
        yield_op(&p, BridgeOp::EntityHp(id))
    });

    let p = pending.clone();
    reg_cb!("get_entity_var", move |ctx, _exec, mut stack| {
        let (v, slot): (Value, i64) = stack.consume(ctx)?;
        let entity = decode_entity_arg(ctx, v)?;
        yield_op(
            &p,
            BridgeOp::EntityGetInt {
                entity,
                slot: slot.max(0) as usize,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("set_entity_var", move |ctx, _exec, mut stack| {
        let (v, slot, val): (Value, i64, i64) = stack.consume(ctx)?;
        let entity = decode_entity_arg(ctx, v)?;
        yield_op(
            &p,
            BridgeOp::EntitySetInt {
                entity,
                slot: slot.max(0) as usize,
                value: val as i32,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("get_entity_flag", move |ctx, _exec, mut stack| {
        let (v, bit): (Value, i64) = stack.consume(ctx)?;
        let entity = decode_entity_arg(ctx, v)?;
        yield_op(
            &p,
            BridgeOp::EntityGetFlag {
                entity,
                bit: bit.clamp(0, 63) as u8,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("set_entity_flag", move |ctx, _exec, mut stack| {
        let (v, bit, enabled): (Value, i64, bool) = stack.consume(ctx)?;
        let entity = decode_entity_arg(ctx, v)?;
        yield_op(
            &p,
            BridgeOp::EntitySetFlag {
                entity,
                bit: bit.clamp(0, 63) as u8,
                enabled,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("local_var", move |ctx, _exec, mut stack| {
        let idx: i64 = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::LocalVarGet(idx.clamp(0, 511) as u16))
    });

    let p = pending.clone();
    reg_cb!("set_local", move |ctx, _exec, mut stack| {
        let (idx, val): (i64, Value) = stack.consume(ctx)?;
        let iv = match val {
            Value::Boolean(b) => i32::from(b),
            Value::Integer(i) => i as i32,
            Value::Number(f) => f as i32,
            _ => 0,
        };
        yield_op(&p, BridgeOp::LocalVarSet(idx.clamp(0, 511) as u16, iv))
    });

    let p = pending.clone();
    reg_cb!("global_var", move |ctx, _exec, mut stack| {
        let idx: i64 = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::GlobalVarGet(idx.clamp(0, 255) as u16))
    });

    let p = pending.clone();
    reg_cb!("set_global", move |ctx, _exec, mut stack| {
        let (idx, val): (i64, Value) = stack.consume(ctx)?;
        let iv = match val {
            Value::Boolean(b) => i32::from(b),
            Value::Integer(i) => i as i32,
            Value::Number(f) => f as i32,
            _ => 0,
        };
        yield_op(&p, BridgeOp::GlobalVarSet(idx.clamp(0, 255) as u16, iv))
    });

    let p = pending.clone();
    reg_cb!("custom_slot", move |ctx, _exec, mut stack| {
        let slot: i64 = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::CustomSlotGet(slot.clamp(0, 15) as usize))
    });

    let p = pending.clone();
    reg_cb!("set_custom_slot", move |ctx, _exec, mut stack| {
        let (slot, val): (i64, i64) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::CustomSlotSet(slot.clamp(0, 15) as usize, val as i32),
        )
    });

    let p = pending.clone();
    reg_cb!("spawn_unit", move |ctx, _exec, mut stack| {
        let (unit_id, house, x, y, z): (piccolo::String, i64, i64, i64, Option<i64>) =
            stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::SpawnUnit {
                unit_id: String::from_utf8_lossy(unit_id.as_bytes()).into_owned(),
                house: house.clamp(0, 255) as u8,
                coord: CoordStruct::new(x as i32, y as i32, z.unwrap_or(0) as i32),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("destroy_entity", move |ctx, _exec, mut stack| {
        let v: Value = stack.consume(ctx)?;
        let id = decode_entity_arg(ctx, v)?;
        yield_op(&p, BridgeOp::DestroyEntity(id))
    });

    let p = pending.clone();
    reg_cb!("play_eva", move |ctx, _exec, mut stack| {
        let s: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::PlayEva(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("eva_speech", move |ctx, _exec, mut stack| {
        let s: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::PlayEva(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("show_subtitle", move |ctx, _exec, mut stack| {
        let (s, dur): (piccolo::String, Option<i64>) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::ShowSubtitle {
                csf_key: String::from_utf8_lossy(s.as_bytes()).into_owned(),
                duration_ticks: dur.unwrap_or(90).clamp(1, i64::from(u16::MAX)) as u16,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("csf_subtitle", move |ctx, _exec, mut stack| {
        let s: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::ShowSubtitle {
                csf_key: String::from_utf8_lossy(s.as_bytes()).into_owned(),
                duration_ticks: 90,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("pan_camera", move |ctx, _exec, mut stack| {
        let (x, y, z): (i64, i64, Option<i64>) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::PanCamera(CoordStruct::new(x as i32, y as i32, z.unwrap_or(0) as i32)),
        )
    });

    let p = pending.clone();
    reg_cb!("camera_pan", move |ctx, _exec, mut stack| {
        let wp: i64 = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::PanCameraWaypoint(wp.clamp(0, 701) as u16))
    });

    let p = pending.clone();
    reg_cb!("start_timer", move |ctx, _exec, mut stack| {
        let ticks: Option<i64> = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::StartTimer(ticks.unwrap_or(-1) as i32))
    });

    let p = pending.clone();
    reg_cb!("stop_timer", move |_ctx, _exec, _stack| {
        yield_op(&p, BridgeOp::StopTimer)
    });

    let p = pending.clone();
    reg_cb!("set_timer", move |ctx, _exec, mut stack| {
        let secs: i64 = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::SetTimerSeconds(secs as i32))
    });

    let p = pending.clone();
    reg_cb!("add_timer", move |ctx, _exec, mut stack| {
        let secs: i64 = stack.consume(ctx)?;
        yield_op(&p, BridgeOp::AddTimerSeconds(secs as i32))
    });

    let p = pending.clone();
    reg_cb!("set_outcome", move |ctx, _exec, mut stack| {
        let code: i64 = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::SetOutcome(MissionOutcome::from_i32(code as i32)),
        )
    });

    let p = pending.clone();
    reg_cb!("fire_superweapon", move |ctx, _exec, mut stack| {
        let (sw, house, x, y, z): (piccolo::String, i64, i64, i64, Option<i64>) =
            stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::FireSuperWeapon {
                sw_id: String::from_utf8_lossy(sw.as_bytes()).into_owned(),
                house: house.clamp(0, 255) as u8,
                target: CoordStruct::new(x as i32, y as i32, z.unwrap_or(0) as i32),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("reinforce_team", move |ctx, _exec, mut stack| {
        let (tid, wp): (piccolo::String, i64) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::ReinforceTeam {
                team_id: String::from_utf8_lossy(tid.as_bytes()).into_owned(),
                waypoint: wp.clamp(0, 701) as u16,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("create_team", move |ctx, _exec, mut stack| {
        let tid: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::CreateTeam {
                team_id: String::from_utf8_lossy(tid.as_bytes()).into_owned(),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("chronoshift_team", move |ctx, _exec, mut stack| {
        let (tid, wp): (piccolo::String, i64) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::ChronoshiftTeam {
                team_id: String::from_utf8_lossy(tid.as_bytes()).into_owned(),
                waypoint: wp.clamp(0, 701) as u16,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("chronoshift_units", move |ctx, _exec, mut stack| {
        let (tbl, x, y, z): (Table, i64, i64, Option<i64>) = stack.consume(ctx)?;
        let mut units = Vec::new();
        for i in 1..=tbl.length() {
            if let Ok(id) = decode_entity_arg(ctx, tbl.get(ctx, i)) {
                units.push(id);
            }
        }
        yield_op(
            &p,
            BridgeOp::ChronoshiftUnits {
                units,
                dest: CoordStruct::new(x as i32, y as i32, z.unwrap_or(0) as i32),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("apply_attach_effect", move |ctx, _exec, mut stack| {
        let (v, eff, dur): (Value, piccolo::String, i64) = stack.consume(ctx)?;
        let entity = decode_entity_arg(ctx, v)?;
        yield_op(
            &p,
            BridgeOp::ApplyAttachEffect {
                entity,
                effect_id: String::from_utf8_lossy(eff.as_bytes()).into_owned(),
                duration_ticks: dur.clamp(1, i64::from(u16::MAX)) as u16,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("custom_command", move |ctx, _exec, mut stack| {
        let tag_val = stack.get(0);
        let tag = val_to_str(tag_val).ok_or_else(|| {
            PiccoloError::from_value(
                ctx.intern_static(b"custom_command requires tag string")
                    .into(),
            )
        })?;
        let mut payload = Vec::new();
        for idx in 1..stack.len() {
            if let Some(iv) = val_to_i64(stack.get(idx)) {
                payload.push(iv as i32);
            }
        }
        stack.clear();
        yield_op(&p, BridgeOp::CustomCommand { tag, payload })
    });

    // Campaign trigger query & control helpers
    let p = pending.clone();
    reg_cb!("elapsed_ticks", move |ctx, _exec, mut stack| {
        let tid: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::ElapsedTicks(String::from_utf8_lossy(tid.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("timer_expired", move |_ctx, _exec, _stack| {
        yield_op(&p, BridgeOp::TimerExpired)
    });

    let p = pending.clone();
    reg_cb!("house_entered", move |ctx, _exec, mut stack| {
        let (tag, house): (piccolo::String, piccolo::String) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::HouseEntered {
                tag: String::from_utf8_lossy(tag.as_bytes()).into_owned(),
                house: String::from_utf8_lossy(house.as_bytes()).into_owned(),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("destroyed_count", move |ctx, _exec, mut stack| {
        let tag: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::DestroyedCount(String::from_utf8_lossy(tag.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("crossed_h_line", move |ctx, _exec, mut stack| {
        let (tag, y): (piccolo::String, i64) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::CrossedHLine {
                tag: String::from_utf8_lossy(tag.as_bytes()).into_owned(),
                line_y: y as i32,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("crossed_v_line", move |ctx, _exec, mut stack| {
        let (tag, x): (piccolo::String, i64) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::CrossedVLine {
                tag: String::from_utf8_lossy(tag.as_bytes()).into_owned(),
                line_x: x as i32,
            },
        )
    });

    let p = pending.clone();
    reg_cb!("house_owns", move |ctx, _exec, mut stack| {
        let (house, tech): (piccolo::String, piccolo::String) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::HouseOwns {
                house: String::from_utf8_lossy(house.as_bytes()).into_owned(),
                techno_id: String::from_utf8_lossy(tech.as_bytes()).into_owned(),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("custom_event", move |ctx, _exec, mut stack| {
        let (tag, event_id, p1): (piccolo::String, i64, piccolo::String) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::CustomEvent {
                tag: String::from_utf8_lossy(tag.as_bytes()).into_owned(),
                event_id: event_id.max(0) as u32,
                param1: String::from_utf8_lossy(p1.as_bytes()).into_owned(),
            },
        )
    });

    let p = pending.clone();
    reg_cb!("enable_trigger", move |ctx, _exec, mut stack| {
        let tid: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::EnableTrigger(String::from_utf8_lossy(tid.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("disable_trigger", move |ctx, _exec, mut stack| {
        let tid: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::DisableTrigger(String::from_utf8_lossy(tid.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("force_trigger", move |ctx, _exec, mut stack| {
        let tid: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::ForceTrigger(String::from_utf8_lossy(tid.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("winner_is", move |ctx, _exec, mut stack| {
        let h: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::WinnerIs(String::from_utf8_lossy(h.as_bytes()).into_owned()),
        )
    });

    let p = pending.clone();
    reg_cb!("loser_is", move |ctx, _exec, mut stack| {
        let h: piccolo::String = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::LoserIs(String::from_utf8_lossy(h.as_bytes()).into_owned()),
        )
    });

    let p = pending;
    reg_cb!("custom_action", move |ctx, _exec, mut stack| {
        let (act, p0, wp): (i64, piccolo::String, i64) = stack.consume(ctx)?;
        yield_op(
            &p,
            BridgeOp::CustomAction {
                action_id: act.max(0) as u32,
                param0: String::from_utf8_lossy(p0.as_bytes()).into_owned(),
                waypoint: wp.clamp(0, 701) as u16,
            },
        )
    });

    let _ = backing.set(ctx, "LEPTONS_PER_CELL", i64::from(LEPTONS_PER_CELL));

    make_readonly_proxy(ctx, backing, deny_write)
}

fn build_ra_dsl_proxy<'gc>(
    ctx: Context<'gc>,
    staging: Rc<RefCell<StagingArea>>,
    deny_write: Callback<'gc>,
) -> Table<'gc> {
    let backing = Table::new(&ctx);

    let st_m = staging.clone();
    let _ = backing.set(
        ctx,
        "register_mission",
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let tbl: Table = stack.consume(ctx)?;
            let (def, hooks) = parse_mission_table(ctx, tbl)?;
            st_m.borrow_mut().missions.push((def, hooks));
            stack.replace(ctx, tbl);
            Ok(CallbackReturn::Return)
        }),
    );

    let st_mt = staging.clone();
    let _ = backing.set(
        ctx,
        "add_mission_triggers",
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let (mid, trs): (piccolo::String, Table) = stack.consume(ctx)?;
            let mid_s = String::from_utf8_lossy(mid.as_bytes()).into_owned();
            let (metas, hooks) = parse_triggers_table(ctx, trs);
            st_mt
                .borrow_mut()
                .mission_trigger_patches
                .push((mid_s, metas, hooks));
            stack.replace(ctx, Value::Nil);
            Ok(CallbackReturn::Return)
        }),
    );

    for (fn_name, default_loco) in [
        ("define_unit", "Drive"),
        ("define_infantry", "Foot"),
        ("define_building", "Building"),
    ] {
        let st = staging.clone();
        let _ = backing.set(
            ctx,
            fn_name,
            Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
                let tbl: Table = stack.consume(ctx)?;
                let (def, hooks) = parse_unit_table(ctx, tbl, default_loco)?;
                st.borrow_mut().units.push((def, hooks));
                stack.replace(ctx, tbl);
                Ok(CallbackReturn::Return)
            }),
        );
    }

    let st_w = staging.clone();
    let _ = backing.set(
        ctx,
        "define_weapon",
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let tbl: Table = stack.consume(ctx)?;
            let def = parse_weapon_table(ctx, tbl)?;
            st_w.borrow_mut().weapons.push(def);
            stack.replace(ctx, tbl);
            Ok(CallbackReturn::Return)
        }),
    );

    let st_wh = staging.clone();
    let _ = backing.set(
        ctx,
        "define_warhead",
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let tbl: Table = stack.consume(ctx)?;
            let def = parse_warhead_table(ctx, tbl)?;
            st_wh.borrow_mut().warheads.push(def);
            stack.replace(ctx, tbl);
            Ok(CallbackReturn::Return)
        }),
    );

    let st_c = staging.clone();
    let _ = backing.set(
        ctx,
        "define_crate",
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let tbl: Table = stack.consume(ctx)?;
            let (def, hooks) = parse_crate_table(ctx, tbl)?;
            st_c.borrow_mut().crates.push((def, hooks));
            stack.replace(ctx, tbl);
            Ok(CallbackReturn::Return)
        }),
    );

    let st_sw = staging;
    let _ = backing.set(
        ctx,
        "define_superweapon",
        Callback::from_fn(&ctx, move |ctx, _exec, mut stack| {
            let tbl: Table = stack.consume(ctx)?;
            let (def, hooks) = parse_superweapon_table(ctx, tbl)?;
            st_sw.borrow_mut().superweapons.push((def, hooks));
            stack.replace(ctx, tbl);
            Ok(CallbackReturn::Return)
        }),
    );

    make_readonly_proxy(ctx, backing, deny_write)
}

// --- Lua Table Parsers ---

fn parse_mission_table<'gc>(
    ctx: Context<'gc>,
    tbl: Table<'gc>,
) -> Result<(LuaMissionDef, HashMap<String, TriggerHookPair>), PiccoloError<'gc>> {
    let id = val_to_str(tbl.get(ctx, "id")).ok_or_else(|| {
        PiccoloError::from_value(ctx.intern_static(b"mission.id is required").into())
    })?;
    let name = val_to_str(tbl.get(ctx, "name")).unwrap_or_else(|| id.clone());
    let player = val_to_str(tbl.get(ctx, "player")).unwrap_or_else(|| "Americans".to_owned());

    let mut waypoints = BTreeMap::new();
    if let Value::Table(wps) = tbl.get(ctx, "waypoints") {
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = wps.next(cursor) {
            cursor = key;
            if let (Some(wp_id), Value::Table(pt)) = (val_to_i64(key), value) {
                let x = val_to_i64(pt.get(ctx, "x")).unwrap_or(0) as i16;
                let y = val_to_i64(pt.get(ctx, "y")).unwrap_or(0) as i16;
                waypoints.insert(wp_id.clamp(0, 701) as u16, CellCoord::new(x, y));
            }
        }
    }

    let mut initial_local_vars = BTreeMap::new();
    if let Value::Table(vars) = tbl.get(ctx, "local_vars") {
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = vars.next(cursor) {
            cursor = key;
            if let Some(idx) = val_to_i64(key) {
                let val = match value {
                    Value::Boolean(b) => i32::from(b),
                    Value::Integer(i) => i as i32,
                    _ => 0,
                };
                initial_local_vars.insert(idx.clamp(0, 511) as u16, val);
            }
        }
    }

    let mut task_forces = BTreeMap::new();
    if let Value::Table(tfs) = tbl.get(ctx, "task_forces") {
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = tfs.next(cursor) {
            cursor = key;
            if let (Some(tf_id), Value::Table(tf_tbl)) = (val_to_str(key), value) {
                let mut entries = Vec::new();
                if let Value::Table(units) = tf_tbl.get(ctx, "units") {
                    for i in 1..=units.length() {
                        if let Value::Table(row) = units.get(ctx, i) {
                            let cnt = val_to_i64(row.get(ctx, "count")).unwrap_or(1).max(0) as u32;
                            let ut = val_to_str(row.get(ctx, "unit")).unwrap_or_default();
                            entries.push((cnt, ut));
                        }
                    }
                }
                task_forces.insert(tf_id, entries);
            }
        }
    }

    let mut scripts = BTreeMap::new();
    if let Value::Table(scs) = tbl.get(ctx, "scripts") {
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = scs.next(cursor) {
            cursor = key;
            if let (Some(sc_id), Value::Table(sc_tbl)) = (val_to_str(key), value) {
                let mut steps = Vec::new();
                if let Value::Table(st_tbl) = sc_tbl.get(ctx, "steps") {
                    for i in 1..=st_tbl.length() {
                        if let Value::Table(row) = st_tbl.get(ctx, i) {
                            let opcode = val_to_i64(row.get(ctx, "op")).unwrap_or(0).max(0) as u32;
                            let param = val_to_i64(row.get(ctx, "param")).unwrap_or(0) as i32;
                            steps.push(LuaScriptStep { opcode, param });
                        }
                    }
                }
                scripts.insert(sc_id, steps);
            }
        }
    }

    let mut teams = BTreeMap::new();
    if let Value::Table(tms) = tbl.get(ctx, "teams") {
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = tms.next(cursor) {
            cursor = key;
            if let (Some(tm_id), Value::Table(tm_tbl)) = (val_to_str(key), value) {
                teams.insert(
                    tm_id.clone(),
                    LuaTeamDef {
                        id: tm_id.clone(),
                        name: val_to_str(tm_tbl.get(ctx, "name")).unwrap_or(tm_id),
                        house: val_to_str(tm_tbl.get(ctx, "house"))
                            .unwrap_or_else(|| "USSR".to_owned()),
                        task_force_id: val_to_str(tm_tbl.get(ctx, "task_force"))
                            .unwrap_or_default(),
                        script_id: val_to_str(tm_tbl.get(ctx, "script")).unwrap_or_default(),
                        waypoint: val_to_i64(tm_tbl.get(ctx, "waypoint"))
                            .unwrap_or(0)
                            .clamp(0, 701) as u16,
                        droppod: val_to_bool(tm_tbl.get(ctx, "droppod")),
                    },
                );
            }
        }
    }

    let mut tags = BTreeMap::new();
    if let Value::Table(tgs) = tbl.get(ctx, "tags") {
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = tgs.next(cursor) {
            cursor = key;
            if let (Some(tag_id), Value::Table(tg_tbl)) = (val_to_str(key), value) {
                let pers = match val_to_i64(tg_tbl.get(ctx, "persistence")).unwrap_or(0) {
                    1 => TriggerPersistence::SemiPersistent,
                    2 => TriggerPersistence::Persistent,
                    _ => TriggerPersistence::Volatile,
                };
                tags.insert(
                    tag_id.clone(),
                    LuaTagDef {
                        id: tag_id.clone(),
                        name: val_to_str(tg_tbl.get(ctx, "name")).unwrap_or(tag_id),
                        persistence: pers,
                        trigger_id: val_to_str(tg_tbl.get(ctx, "trigger")).unwrap_or_default(),
                        attached_count: val_to_i64(tg_tbl.get(ctx, "attached_count"))
                            .unwrap_or(0)
                            .max(0) as u32,
                    },
                );
            }
        }
    }

    let (triggers, hooks) = if let Value::Table(trs) = tbl.get(ctx, "triggers") {
        parse_triggers_table(ctx, trs)
    } else {
        (BTreeMap::new(), HashMap::new())
    };

    Ok((
        LuaMissionDef {
            id,
            name,
            player,
            waypoints,
            initial_local_vars,
            task_forces,
            scripts,
            teams,
            tags,
            triggers,
        },
        hooks,
    ))
}

fn parse_triggers_table<'gc>(
    ctx: Context<'gc>,
    trs: Table<'gc>,
) -> (
    BTreeMap<String, LuaTriggerMeta>,
    HashMap<String, TriggerHookPair>,
) {
    let mut triggers = BTreeMap::new();
    let mut hooks = HashMap::new();
    let mut cursor = Value::Nil;
    while let piccolo::table::NextValue::Found { key, value } = trs.next(cursor) {
        cursor = key;
        if let (Some(tr_id), Value::Table(tr_tbl)) = (val_to_str(key), value) {
            let check_cl = match tr_tbl.get(ctx, "check") {
                Value::Function(Function::Closure(c)) => Some(ctx.stash(c)),
                _ => None,
            };
            let run_cl = match tr_tbl.get(ctx, "run") {
                Value::Function(Function::Closure(c)) => Some(ctx.stash(c)),
                _ => None,
            };
            hooks.insert(tr_id.clone(), (check_cl, run_cl));

            let subs = parse_subscriptions(ctx, tr_tbl);
            triggers.insert(
                tr_id.clone(),
                LuaTriggerMeta {
                    id: tr_id.clone(),
                    name: val_to_str(tr_tbl.get(ctx, "name")).unwrap_or(tr_id),
                    house: val_to_str(tr_tbl.get(ctx, "house"))
                        .unwrap_or_else(|| "Americans".to_owned()),
                    disabled: val_to_bool(tr_tbl.get(ctx, "disabled")),
                    linked_trigger: val_to_str(tr_tbl.get(ctx, "linked")),
                    subscriptions: subs,
                },
            );
        }
    }
    (triggers, hooks)
}

fn parse_subscriptions<'gc>(ctx: Context<'gc>, tr_tbl: Table<'gc>) -> TriggerSubscriptions {
    let mut subs = TriggerSubscriptions::default();
    let Value::Table(st) = tr_tbl.get(ctx, "buckets") else {
        subs.any_event = true;
        return subs;
    };
    subs.timer = val_to_bool(st.get(ctx, "timer"));
    subs.elapsed_ticks_threshold =
        val_to_i64(st.get(ctx, "elapsed_ticks")).map(|v| v.max(0) as u32);
    subs.object_destroyed = val_to_bool(st.get(ctx, "object_destroyed"));
    subs.cell_entered = val_to_bool(st.get(ctx, "cell_entered"));
    subs.any_event = val_to_bool(st.get(ctx, "any_event"));

    if let Value::Table(lvs) = st.get(ctx, "local_vars") {
        for i in 1..=lvs.length() {
            if let Some(idx) = val_to_i64(lvs.get(ctx, i)) {
                subs.local_vars.push(idx.clamp(0, 511) as u16);
            }
        }
    }
    if let Value::Table(gvs) = st.get(ctx, "global_vars") {
        for i in 1..=gvs.length() {
            if let Some(idx) = val_to_i64(gvs.get(ctx, i)) {
                subs.global_vars.push(idx.clamp(0, 255) as u16);
            }
        }
    }
    if let Value::Table(hts) = st.get(ctx, "house_technos") {
        for i in 1..=hts.length() {
            if let Some(s) = val_to_str(hts.get(ctx, i)) {
                subs.house_technos.push(s);
            }
        }
    }
    subs
}

fn parse_unit_table<'gc>(
    ctx: Context<'gc>,
    tbl: Table<'gc>,
    default_locomotor: &str,
) -> Result<(ModUnitDef, HashMap<UnitHookKind, StashedClosure>), PiccoloError<'gc>> {
    let id = val_to_str(tbl.get(ctx, "id")).ok_or_else(|| {
        PiccoloError::from_value(ctx.intern_static(b"unit.id is required").into())
    })?;
    let mut hooks = HashMap::new();
    let hooks_tbl = match tbl.get(ctx, "hooks") {
        Value::Table(ht) => Some(ht),
        _ => None,
    };
    for (name, kind) in [
        ("on_spawn", UnitHookKind::OnSpawn),
        ("on_tick", UnitHookKind::OnTick),
        ("on_fire", UnitHookKind::OnFire),
        ("on_damage", UnitHookKind::OnDamage),
        ("on_deploy", UnitHookKind::OnDeploy),
    ] {
        let from_sub = hooks_tbl.and_then(|ht| match ht.get(ctx, name) {
            Value::Function(Function::Closure(c)) => Some(c),
            _ => None,
        });
        let from_top = match tbl.get(ctx, name) {
            Value::Function(Function::Closure(c)) => Some(c),
            _ => None,
        };
        if let Some(cl) = from_sub.or(from_top) {
            hooks.insert(kind, ctx.stash(cl));
        }
    }

    let def = ModUnitDef {
        id: id.clone(),
        display_name: val_to_str(tbl.get(ctx, "display_name"))
            .or_else(|| val_to_str(tbl.get(ctx, "name")))
            .unwrap_or(id),
        cost: val_to_i64(tbl.get(ctx, "cost")).unwrap_or(800) as i32,
        strength: val_to_i64(tbl.get(ctx, "strength")).unwrap_or(300) as i32,
        speed: val_to_i64(tbl.get(ctx, "speed")).unwrap_or(6) as i32,
        armor: val_to_str(tbl.get(ctx, "armor")).unwrap_or_else(|| "heavy".to_owned()),
        locomotor: val_to_str(tbl.get(ctx, "locomotor"))
            .unwrap_or_else(|| default_locomotor.to_owned()),
        primary_weapon: val_to_str(tbl.get(ctx, "primary_weapon"))
            .or_else(|| val_to_str(tbl.get(ctx, "primary"))),
        secondary_weapon: val_to_str(tbl.get(ctx, "secondary_weapon"))
            .or_else(|| val_to_str(tbl.get(ctx, "secondary"))),
        art_image: val_to_str(tbl.get(ctx, "art_image"))
            .or_else(|| val_to_str(tbl.get(ctx, "image"))),
        shield_strength: val_to_i64(tbl.get(ctx, "shield_strength")).unwrap_or(0) as i32,
    };
    Ok((def, hooks))
}

fn parse_weapon_table<'gc>(
    ctx: Context<'gc>,
    tbl: Table<'gc>,
) -> Result<ModWeaponDef, PiccoloError<'gc>> {
    let id = val_to_str(tbl.get(ctx, "id")).ok_or_else(|| {
        PiccoloError::from_value(ctx.intern_static(b"weapon.id is required").into())
    })?;
    Ok(ModWeaponDef {
        id,
        damage: val_to_i64(tbl.get(ctx, "damage")).unwrap_or(50) as i32,
        range_leptons: val_to_i64(tbl.get(ctx, "range_leptons"))
            .or_else(|| val_to_i64(tbl.get(ctx, "range")))
            .unwrap_or(1536) as i32,
        rof_ticks: val_to_i64(tbl.get(ctx, "rof_ticks"))
            .or_else(|| val_to_i64(tbl.get(ctx, "rof")))
            .unwrap_or(45)
            .clamp(1, i64::from(u16::MAX)) as u16,
        warhead: val_to_str(tbl.get(ctx, "warhead")).unwrap_or_else(|| "AP".to_owned()),
        projectile: val_to_str(tbl.get(ctx, "projectile")).unwrap_or_else(|| "Cannon".to_owned()),
        burst: val_to_i64(tbl.get(ctx, "burst")).unwrap_or(1).clamp(1, 255) as u8,
    })
}

fn parse_warhead_table<'gc>(
    ctx: Context<'gc>,
    tbl: Table<'gc>,
) -> Result<ModWarheadDef, PiccoloError<'gc>> {
    let id = val_to_str(tbl.get(ctx, "id")).ok_or_else(|| {
        PiccoloError::from_value(ctx.intern_static(b"warhead.id is required").into())
    })?;
    let mut verses_permille = Vec::new();
    if let Value::Table(vt) = tbl.get(ctx, "verses") {
        let mut sorted = BTreeMap::new();
        let mut cursor = Value::Nil;
        while let piccolo::table::NextValue::Found { key, value } = vt.next(cursor) {
            cursor = key;
            if let (Some(armor), Some(pm)) = (val_to_str(key), val_to_i64(value)) {
                sorted.insert(armor, pm.clamp(0, i64::from(u16::MAX)) as u16);
            }
        }
        verses_permille.extend(sorted);
    }
    Ok(ModWarheadDef {
        id,
        cell_spread_leptons: val_to_i64(tbl.get(ctx, "cell_spread_leptons")).unwrap_or(128) as i32,
        verses_permille,
        emp_ticks: val_to_i64(tbl.get(ctx, "emp_ticks"))
            .unwrap_or(0)
            .clamp(0, i64::from(u16::MAX)) as u16,
        mind_control: val_to_bool(tbl.get(ctx, "mind_control")),
    })
}

fn parse_crate_table<'gc>(
    ctx: Context<'gc>,
    tbl: Table<'gc>,
) -> Result<(ModCrateDef, HashMap<CrateHookKind, StashedClosure>), PiccoloError<'gc>> {
    let id = val_to_str(tbl.get(ctx, "id")).ok_or_else(|| {
        PiccoloError::from_value(ctx.intern_static(b"crate.id is required").into())
    })?;
    let mut hooks = HashMap::new();
    let hooks_tbl = match tbl.get(ctx, "hooks") {
        Value::Table(ht) => Some(ht),
        _ => None,
    };
    for name in ["on_crate_pickup", "on_pickup"] {
        let from_sub = hooks_tbl.and_then(|ht| match ht.get(ctx, name) {
            Value::Function(Function::Closure(c)) => Some(c),
            _ => None,
        });
        let from_top = match tbl.get(ctx, name) {
            Value::Function(Function::Closure(c)) => Some(c),
            _ => None,
        };
        if let Some(cl) = from_sub.or(from_top) {
            hooks.insert(CrateHookKind::OnPickup, ctx.stash(cl));
            break;
        }
    }
    let def = ModCrateDef {
        id: id.clone(),
        display_name: val_to_str(tbl.get(ctx, "display_name"))
            .or_else(|| val_to_str(tbl.get(ctx, "name")))
            .unwrap_or(id),
        weight: val_to_i64(tbl.get(ctx, "weight"))
            .unwrap_or(10)
            .clamp(1, i64::from(u16::MAX)) as u16,
        art_image: val_to_str(tbl.get(ctx, "art_image"))
            .or_else(|| val_to_str(tbl.get(ctx, "icon"))),
    };
    Ok((def, hooks))
}

fn parse_superweapon_table<'gc>(
    ctx: Context<'gc>,
    tbl: Table<'gc>,
) -> Result<
    (
        ModSuperWeaponDef,
        HashMap<SuperWeaponHookKind, StashedClosure>,
    ),
    PiccoloError<'gc>,
> {
    let id = val_to_str(tbl.get(ctx, "id")).ok_or_else(|| {
        PiccoloError::from_value(ctx.intern_static(b"superweapon.id is required").into())
    })?;
    let mut hooks = HashMap::new();
    let hooks_tbl = match tbl.get(ctx, "hooks") {
        Value::Table(ht) => Some(ht),
        _ => None,
    };
    for (name, kind) in [
        ("on_ready", SuperWeaponHookKind::OnReady),
        ("on_activate", SuperWeaponHookKind::OnActivate),
    ] {
        let from_sub = hooks_tbl.and_then(|ht| match ht.get(ctx, name) {
            Value::Function(Function::Closure(c)) => Some(c),
            _ => None,
        });
        let from_top = match tbl.get(ctx, name) {
            Value::Function(Function::Closure(c)) => Some(c),
            _ => None,
        };
        if let Some(cl) = from_sub.or(from_top) {
            hooks.insert(kind, ctx.stash(cl));
        }
    }
    let def = ModSuperWeaponDef {
        id: id.clone(),
        display_name: val_to_str(tbl.get(ctx, "display_name"))
            .or_else(|| val_to_str(tbl.get(ctx, "name")))
            .unwrap_or(id),
        sw_type: val_to_str(tbl.get(ctx, "sw_type"))
            .or_else(|| val_to_str(tbl.get(ctx, "type")))
            .unwrap_or_else(|| "CustomLua".to_owned()),
        recharge_ticks: val_to_i64(tbl.get(ctx, "recharge_ticks"))
            .unwrap_or(450)
            .max(1) as u32,
        cameo_image: val_to_str(tbl.get(ctx, "cameo_image"))
            .or_else(|| val_to_str(tbl.get(ctx, "cameo"))),
    };
    Ok((def, hooks))
}

#[cfg(test)]
pub(crate) mod test_world {
    use std::collections::BTreeMap;

    use ra_core::{
        CoordStruct, EditionId, EntityBlackboard, GenerationalId, MissionBlackboard, ModCrateDef,
        ModSuperWeaponDef, ModUnitDef, ModWarheadDef, ModWeaponDef, SimAction, SimWorldBridge,
    };

    #[derive(Clone, Debug)]
    pub struct MockEntity {
        pub pos: CoordStruct,
        pub house: u8,
        pub hp: i32,
        pub max_hp: i32,
        pub blackboard: EntityBlackboard,
    }

    #[derive(Clone, Debug)]
    pub struct MockSimWorld {
        pub tick: u32,
        pub edition: EditionId,
        pub entities: BTreeMap<GenerationalId, MockEntity>,
        pub mission: MissionBlackboard,
        pub actions: Vec<SimAction>,
        pub units: BTreeMap<String, ModUnitDef>,
        pub weapons: BTreeMap<String, ModWeaponDef>,
        pub warheads: BTreeMap<String, ModWarheadDef>,
        pub crates: BTreeMap<String, ModCrateDef>,
        pub superweapons: BTreeMap<String, ModSuperWeaponDef>,
    }

    impl Default for MockSimWorld {
        fn default() -> Self {
            Self {
                tick: 0,
                edition: EditionId::Mo,
                entities: BTreeMap::new(),
                mission: MissionBlackboard::new(),
                actions: Vec::new(),
                units: BTreeMap::new(),
                weapons: BTreeMap::new(),
                warheads: BTreeMap::new(),
                crates: BTreeMap::new(),
                superweapons: BTreeMap::new(),
            }
        }
    }

    impl MockSimWorld {
        pub fn insert_entity(
            &mut self,
            id: GenerationalId,
            house: u8,
            pos: CoordStruct,
            hp: i32,
            max_hp: i32,
        ) {
            self.entities.insert(
                id,
                MockEntity {
                    pos,
                    house,
                    hp,
                    max_hp,
                    blackboard: EntityBlackboard::new(),
                },
            );
        }
    }

    impl SimWorldBridge for MockSimWorld {
        fn current_tick(&self) -> u32 {
            self.tick
        }
        fn edition(&self) -> EditionId {
            self.edition
        }
        fn entity_exists(&self, id: GenerationalId) -> bool {
            self.entities.contains_key(&id)
        }
        fn entity_position(&self, id: GenerationalId) -> Option<CoordStruct> {
            self.entities.get(&id).map(|e| e.pos)
        }
        fn entity_house(&self, id: GenerationalId) -> Option<u8> {
            self.entities.get(&id).map(|e| e.house)
        }
        fn entity_hp(&self, id: GenerationalId) -> Option<(i32, i32)> {
            self.entities.get(&id).map(|e| (e.hp, e.max_hp))
        }
        fn entity_blackboard(&self, id: GenerationalId) -> Option<&EntityBlackboard> {
            self.entities.get(&id).map(|e| &e.blackboard)
        }
        fn entity_blackboard_mut(&mut self, id: GenerationalId) -> Option<&mut EntityBlackboard> {
            self.entities.get_mut(&id).map(|e| &mut e.blackboard)
        }
        fn mission_blackboard(&self) -> &MissionBlackboard {
            &self.mission
        }
        fn mission_blackboard_mut(&mut self) -> &mut MissionBlackboard {
            &mut self.mission
        }
        fn enqueue_action(&mut self, action: SimAction) {
            self.actions.push(action);
        }
        fn register_mod_unit(&mut self, def: ModUnitDef) {
            self.units.insert(def.id.clone(), def);
        }
        fn register_mod_weapon(&mut self, def: ModWeaponDef) {
            self.weapons.insert(def.id.clone(), def);
        }
        fn register_mod_warhead(&mut self, def: ModWarheadDef) {
            self.warheads.insert(def.id.clone(), def);
        }
        fn register_mod_crate(&mut self, def: ModCrateDef) {
            self.crates.insert(def.id.clone(), def);
        }
        fn register_mod_superweapon(&mut self, def: ModSuperWeaponDef) {
            self.superweapons.insert(def.id.clone(), def);
        }
    }
}

#[cfg(test)]
mod tests {
    use ra_cas::LuaPreflightValidator;

    use super::test_world::MockSimWorld;
    use super::*;
    use crate::preflight::{
        preflight_validate_untrusted_lua, preflight_validate_untrusted_lua_bytes,
        PiccoloLuaPreflight,
    };

    #[test]
    fn sandbox_strips_capabilities_and_freezes_env_proxies() {
        let mut sb = LuaSandbox::default();

        // Stripped globals must evaluate to nil.
        let check = sb.eval_sandboxed(
            "caps.lua",
            "return io == nil and os == nil and debug == nil and package == nil \
             and require == nil and load == nil and rawset == nil and setmetatable == nil \
             and math.random == nil and math.randomseed == nil",
        );
        assert_eq!(check, Ok(HookOutcome::Bool(true)));

        // Mutating _ENV, _G, ra, math, string, or table raises DETERMINISM_VIOLATION.
        for snippet in [
            "leaked_global = 1",
            "_G.leaked = 2",
            "ra.hack = 3",
            "math.abs = function(x) return x end",
            "string.rep = function() return '' end",
            "table.insert = nil",
        ] {
            let err = sb.eval_sandboxed("mutate.lua", snippet);
            assert!(
                matches!(err, Err(SandboxError::DeterminismViolation(_))),
                "expected DeterminismViolation for '{snippet}', got {err:?}"
            );
        }
    }

    #[test]
    fn sandbox_enforces_fuel_string_rep_and_gc_memory_limits() {
        let mut sb = LuaSandbox::new(SandboxConfig {
            max_hook_fuel: 4_000,
            max_memory_bytes: 512 * 1024,
            max_string_rep_bytes: 4_096,
            ..SandboxConfig::default()
        });

        let inf = sb.eval_sandboxed("loop.lua", "while true do end");
        assert!(matches!(inf, Err(SandboxError::FuelExhausted { .. })));

        let rep_bomb = sb.eval_sandboxed("rep.lua", "return string.rep('A', 100000)");
        assert!(matches!(
            rep_bomb,
            Err(SandboxError::MemoryLimitExceeded { .. })
        ));

        let mem_bomb = sb.eval_sandboxed(
            "mem.lua",
            "local t = {}; local s = string.rep('X', 2048); \
             for i = 1, 600 do t[i] = s .. tostring(i) end; return #t",
        );
        assert!(matches!(
            mem_bomb,
            Err(SandboxError::MemoryLimitExceeded { .. }) | Err(SandboxError::FuelExhausted { .. })
        ));
    }

    #[test]
    fn synchronous_sim_world_bridge_reads_writes_blackboards_and_enqueues_actions() {
        let mut sb = LuaSandbox::default();
        let mut world = MockSimWorld {
            tick: 42,
            ..MockSimWorld::default()
        };
        let unit_id = GenerationalId::new(7, 3);
        world.insert_entity(unit_id, 2, CoordStruct::new(1024, 2048, 104), 320, 400);

        let res = sb.eval_with_world(
            "bridge.lua",
            r#"
            ctx.set_local(300, 77)
            ctx.set_global(180, -12)
            ctx.set_custom_slot(5, 999)
            ctx.set_entity_var(3 * 4294967296 + 7, 2, 1234)
            ctx.set_entity_flag(3 * 4294967296 + 7, 9, true)
            ctx.play_eva("EVA_ReinforcementsHaveArrived")
            ctx.show_subtitle("TXT_OBJ_01", 120)
            ctx.spawn_unit("APOC", 2, 1024, 2048, 0)
            return ctx.tick() + ctx.local_var(300) + ctx.global_var(180)
            "#,
            &mut world,
        );
        assert_eq!(res, Ok(HookOutcome::Int(42 + 77 - 12)));
        assert_eq!(world.mission.get_local(300), 77);
        assert_eq!(world.mission.get_global(180), -12);
        assert_eq!(world.mission.get_custom(5), 999);
        let Some(ent) = world.entities.get(&unit_id) else {
            panic!("missing test entity");
        };
        assert_eq!(ent.blackboard.get_int(2), 1234);
        assert!(ent.blackboard.get_flag(9));
        assert!(world.actions.contains(&SimAction::PlayEva {
            speech_id: "EVA_ReinforcementsHaveArrived".to_owned(),
        }));
        assert!(world.actions.contains(&SimAction::ShowSubtitle {
            csf_key: "TXT_OBJ_01".to_owned(),
            duration_ticks: 120,
        }));
    }

    #[test]
    fn preflight_validator_rejects_bytecode_escapes_and_bad_syntax() {
        assert!(preflight_validate_untrusted_lua("local x = 1 + 2; return x").is_ok());
        assert!(preflight_validate_untrusted_lua_bytes("bad.lua", b"\x1bLuaQ\x00").is_err());
        assert!(preflight_validate_untrusted_lua("return os.execute('rm')").is_err());
        assert!(preflight_validate_untrusted_lua("return math.random()").is_err());
        assert!(preflight_validate_untrusted_lua("function broken(").is_err());

        let cas_validator = PiccoloLuaPreflight::default();
        assert!(cas_validator
            .validate_lua("mods/ok.lua", b"return 42")
            .is_ok());
        assert!(cas_validator
            .validate_lua("mods/evil.lua", b"require('io')")
            .is_err());
    }
}
