//! Chunked RA2 / RoC / YR / Mental Omega Campaign Mission INI-to-Lua 5.4 Transpiler.
//!
//! Compiles `&ra_ini::MissionIr` (`[Waypoints]`, `[VariableNames]`, `[TaskForces]`,
//! `[ScriptTypes]`, `[TeamTypes]`, `[Tags]`, `[Triggers]`, `[Events]` across vanilla `0..=61`,
//! Ares `60..=86`, and Phobos `500..`, plus `[Actions]` across vanilla `0..=145`, Ares
//! `146..=148`, and Phobos `500..`) into chunked sandboxed Lua 5.4 modules (`<= 64` triggers
//! per chunk) so 3,000-trigger Mental Omega missions never hit `piccolo 0.3.3`'s 255-prototype
//! chunk limit (`EV-LUA-PROTO-LIMIT`).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use ra_ini::{MissionIr, TriggerActionDef, TriggerDef, TriggerEventDef};

/// Default maximum triggers per emitted Lua chunk (`64` triggers = `<= 128` inner closures,
/// staying well below `piccolo 0.3.3`'s 255-prototype chunk cap).
pub const DEFAULT_MAX_TRIGGERS_PER_CHUNK: usize = 64;

/// Result of transpiling one [`MissionIr`] into chunked Lua 5.4 modules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranspiledCampaign {
    pub mission_id: String,
    pub chunks: Vec<String>,
    pub trigger_count: usize,
    pub tag_count: usize,
}

impl TranspiledCampaign {
    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
}

/// Lossless chunked campaign transpiler targeting `ra.register_mission` /
/// `ra.add_mission_triggers`.
pub struct CampaignTranspiler;

impl CampaignTranspiler {
    /// Transpiles `ir` into chunked Lua 5.4 source modules using [`DEFAULT_MAX_TRIGGERS_PER_CHUNK`].
    pub fn transpile(mission_id: &str, ir: &MissionIr) -> TranspiledCampaign {
        Self::transpile_with_chunk_cap(mission_id, ir, DEFAULT_MAX_TRIGGERS_PER_CHUNK)
    }

    /// Transpiles `ir` with a custom per-chunk trigger cap (`1..=100`).
    pub fn transpile_with_chunk_cap(
        mission_id: &str,
        ir: &MissionIr,
        max_triggers_per_chunk: usize,
    ) -> TranspiledCampaign {
        let cap = max_triggers_per_chunk.clamp(1, 100);
        let trigger_count = ir.triggers.len();
        let tag_count = ir.tags.len();

        if trigger_count <= cap {
            let single = emit_mission_chunk(mission_id, ir, true);
            return TranspiledCampaign {
                mission_id: mission_id.to_owned(),
                chunks: vec![single],
                trigger_count,
                tag_count,
            };
        }

        // Chunk 0: skeleton metadata (waypoints, local vars, task forces, scripts, teams, tags).
        let mut chunks = Vec::with_capacity(1 + trigger_count.div_ceil(cap));
        chunks.push(emit_mission_chunk(mission_id, ir, false));

        // Chunks 1..K: `ra.add_mission_triggers(mission_id, { ... })` shards (`<= cap` triggers).
        let all_triggers: Vec<&TriggerDef> = ir.triggers.values().collect();
        for batch in all_triggers.chunks(cap) {
            let mut out = String::with_capacity(batch.len() * 320);
            let _ = writeln!(
                out,
                "return ra.add_mission_triggers({}, {{",
                lua_escape(mission_id)
            );
            for trig in batch {
                emit_trigger_entry(&mut out, trig, "  ");
            }
            let _ = writeln!(out, "}})");
            chunks.push(out);
        }

        TranspiledCampaign {
            mission_id: mission_id.to_owned(),
            chunks,
            trigger_count,
            tag_count,
        }
    }
}

fn lua_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn emit_mission_chunk(mission_id: &str, ir: &MissionIr, include_triggers: bool) -> String {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(
        out,
        "-- Auto-transpiled from RA2/RoC/YR/MO Mission IR: {}",
        ir.basic.name.replace('\n', " ")
    );
    let _ = writeln!(out, "return ra.register_mission({{");
    let _ = writeln!(out, "  id = {},", lua_escape(mission_id));
    let _ = writeln!(out, "  name = {},", lua_escape(&ir.basic.name));
    let _ = writeln!(out, "  player = {},", lua_escape(&ir.basic.player_house));

    // Waypoints
    let _ = writeln!(out, "  waypoints = {{");
    for (&wp_id, cell) in &ir.waypoints {
        let _ = writeln!(out, "    [{wp_id}] = {{ x = {}, y = {} }},", cell.x, cell.y);
    }
    let _ = writeln!(out, "  }},");

    // Initial Local Variables from [VariableNames]
    let _ = writeln!(out, "  local_vars = {{");
    for (&idx, var) in &ir.variable_names {
        let init = i32::from(var.initial_value);
        let _ = writeln!(out, "    [{idx}] = {init},");
    }
    let _ = writeln!(out, "  }},");

    // TaskForces
    let _ = writeln!(out, "  task_forces = {{");
    for tf in ir.task_forces.values() {
        let _ = write!(
            out,
            "    [{}] = {{ name = {}, units = {{ ",
            lua_escape(&tf.id),
            lua_escape(&tf.name)
        );
        for entry in &tf.entries {
            let _ = write!(
                out,
                "{{ count = {}, unit = {} }}, ",
                entry.count,
                lua_escape(&entry.techno_id)
            );
        }
        let _ = writeln!(out, "}} }},");
    }
    let _ = writeln!(out, "  }},");

    // ScriptTypes
    let _ = writeln!(out, "  scripts = {{");
    for sc in ir.scripts.values() {
        let _ = write!(
            out,
            "    [{}] = {{ name = {}, steps = {{ ",
            lua_escape(&sc.id),
            lua_escape(&sc.name)
        );
        for st in &sc.steps {
            let _ = write!(out, "{{ op = {}, param = {} }}, ", st.opcode, st.param);
        }
        let _ = writeln!(out, "}} }},");
    }
    let _ = writeln!(out, "  }},");

    // TeamTypes
    let _ = writeln!(out, "  teams = {{");
    for tm in ir.teams.values() {
        let wp = tm.waypoint.unwrap_or(0);
        let _ = writeln!(
            out,
            "    [{}] = {{ name = {}, house = {}, task_force = {}, script = {}, waypoint = {wp}, droppod = {} }},",
            lua_escape(&tm.id),
            lua_escape(&tm.name),
            lua_escape(&tm.house),
            lua_escape(&tm.task_force_id),
            lua_escape(&tm.script_id),
            tm.droppod
        );
    }
    let _ = writeln!(out, "  }},");

    // Tags
    let _ = writeln!(out, "  tags = {{");
    for tag in ir.tags.values() {
        let _ = writeln!(
            out,
            "    [{}] = {{ name = {}, persistence = {}, trigger = {}, attached_count = {} }},",
            lua_escape(&tag.id),
            lua_escape(&tag.name),
            tag.persistence as u8,
            lua_escape(&tag.trigger_id),
            tag.attached_count
        );
    }
    let _ = writeln!(out, "  }},");

    // Triggers
    let _ = writeln!(out, "  triggers = {{");
    if include_triggers {
        for trig in ir.triggers.values() {
            emit_trigger_entry(&mut out, trig, "    ");
        }
    }
    let _ = writeln!(out, "  }},");
    let _ = writeln!(out, "}})");
    out
}

fn emit_trigger_entry(out: &mut String, trig: &TriggerDef, indent: &str) {
    let linked_lua = match &trig.linked_trigger {
        Some(l) => lua_escape(l),
        None => "nil".to_owned(),
    };
    let subs = classify_trigger_buckets(trig);

    let _ = writeln!(out, "{indent}[{}] = {{", lua_escape(&trig.id));
    let _ = writeln!(out, "{indent}  name = {},", lua_escape(&trig.name));
    let _ = writeln!(out, "{indent}  house = {},", lua_escape(&trig.house));
    let _ = writeln!(out, "{indent}  disabled = {},", trig.disabled);
    let _ = writeln!(out, "{indent}  linked = {linked_lua},");

    // Event-subscription bucket hints for `TriggerBucketScheduler`
    let _ = write!(
        out,
        "{indent}  buckets = {{ timer = {}, object_destroyed = {}, cell_entered = {}, any_event = {}",
        subs.timer, subs.object_destroyed, subs.cell_entered, subs.any_event
    );
    if let Some(el) = subs.elapsed_ticks {
        let _ = write!(out, ", elapsed_ticks = {el}");
    }
    if !subs.local_vars.is_empty() {
        let _ = write!(out, ", local_vars = {{ ");
        for v in &subs.local_vars {
            let _ = write!(out, "{v}, ");
        }
        let _ = write!(out, "}}");
    }
    if !subs.global_vars.is_empty() {
        let _ = write!(out, ", global_vars = {{ ");
        for v in &subs.global_vars {
            let _ = write!(out, "{v}, ");
        }
        let _ = write!(out, "}}");
    }
    if !subs.house_technos.is_empty() {
        let _ = write!(out, ", house_technos = {{ ");
        for ht in &subs.house_technos {
            let _ = write!(out, "{}, ", lua_escape(ht));
        }
        let _ = write!(out, "}}");
    }
    let _ = writeln!(out, " }},");

    // check(ctx, tag_id, req_count)
    let _ = writeln!(out, "{indent}  check = function(ctx, tag_id, req_count)");
    if trig.events.is_empty() {
        let _ = writeln!(out, "{indent}    return false");
    } else {
        let exprs: Vec<String> = trig
            .events
            .iter()
            .map(|ev| emit_event_expr(&trig.id, &trig.house, ev))
            .collect();
        let _ = writeln!(out, "{indent}    return ({})", exprs.join(") and ("));
    }
    let _ = writeln!(out, "{indent}  end,");

    // run(ctx, mission)
    let _ = writeln!(out, "{indent}  run = function(ctx, mission)");
    for act in &trig.actions {
        let _ = writeln!(out, "{indent}    {}", emit_action_stmt(act));
    }
    let _ = writeln!(out, "{indent}  end,");
    let _ = writeln!(out, "{indent}}},");
}

struct EmittedBuckets {
    timer: bool,
    elapsed_ticks: Option<u32>,
    local_vars: BTreeSet<u16>,
    global_vars: BTreeSet<u16>,
    object_destroyed: bool,
    cell_entered: bool,
    house_technos: BTreeSet<String>,
    any_event: bool,
}

fn classify_trigger_buckets(trig: &TriggerDef) -> EmittedBuckets {
    let mut b = EmittedBuckets {
        timer: false,
        elapsed_ticks: None,
        local_vars: BTreeSet::new(),
        global_vars: BTreeSet::new(),
        object_destroyed: false,
        cell_entered: false,
        house_technos: BTreeSet::new(),
        any_event: false,
    };

    for ev in &trig.events {
        match ev.event_type {
            // CellEnteredBucket: EnteredBy (1), CrossesHLine (24), CrossesVLine (25)
            1 | 24 | 25 => b.cell_entered = true,
            // ObjectDestroyedBucket: Destroyed by anything / anybody / all (4, 7, 48)
            4 | 7 | 48 => b.object_destroyed = true,
            // AnyEventBucket: Any event (8)
            8 => b.any_event = true,
            // TimerBucket: Elapsed time (13), Mission timer expired (14), Timer thresholds (15..=16)
            13 => {
                b.timer = true;
                let secs = ev.param1.parse::<i32>().unwrap_or(0).max(0) as u32;
                let ticks = secs.saturating_mul(15);
                b.elapsed_ticks = Some(b.elapsed_ticks.map_or(ticks, |prev| prev.max(ticks)));
            }
            14..=16 => b.timer = true,
            // HouseTechnoBucket: Vanilla (19..=22, 57), YR/Ares (60..=62), Ares ext (71..=86)
            19..=22 | 57 | 60..=62 | 71..=86 => {
                let techno = ev.param2.as_deref().unwrap_or(&ev.param1);
                b.house_technos.insert(format!("{}:{}", trig.house, techno));
            }
            // GlobalVarBucket: Global set (27) / clear (28)
            27 | 28 => {
                let idx = ev.param1.parse::<u16>().unwrap_or(0).min(255);
                b.global_vars.insert(idx);
            }
            // LocalVarBucket: Local set (36) / clear (37) / Phobos local-var range (500..=515)
            36 | 37 | 500..=515 => {
                let idx = ev.param1.parse::<u16>().unwrap_or(0).min(511);
                b.local_vars.insert(idx);
            }
            // Unknown / exotic custom events -> AnyEventBucket fallback
            _ => b.any_event = true,
        }
    }

    b
}

/// Transpiles one Westwood / Ares / Phobos `[Events]` condition into a Lua 5.4 boolean expression.
fn emit_event_expr(trig_id: &str, trig_house: &str, ev: &TriggerEventDef) -> String {
    match ev.event_type {
        // 1: Entered by House
        1 => {
            let house = if ev.param1.is_empty() || ev.param1 == "-1" {
                trig_house
            } else {
                &ev.param1
            };
            format!("ctx.house_entered(tag_id, {})", lua_escape(house))
        }
        // 4 / 7 / 48: Destroyed by anything / anybody / all attached
        4 | 7 | 48 => "ctx.destroyed_count(tag_id) >= req_count".to_owned(),
        // 8: Any event
        8 => "true".to_owned(),
        // 13: Elapsed time (seconds at 15 ticks/sec)
        13 => {
            let secs = ev.param1.parse::<i32>().unwrap_or(0).max(0);
            format!(
                "ctx.elapsed_ticks({}) >= {}",
                lua_escape(trig_id),
                secs.saturating_mul(15)
            )
        }
        // 14: Mission timer expired
        14 => "ctx.timer_expired()".to_owned(),
        // 19..=22 / 57 / 60 / 62: House builds or owns TechnoType (Vanilla + YR + Ares)
        19..=22 | 57 | 60 | 62 => {
            let techno = ev.param2.as_deref().unwrap_or(&ev.param1);
            format!(
                "ctx.house_owns({}, {})",
                lua_escape(trig_house),
                lua_escape(techno)
            )
        }
        // 61: Ares TechTypeDoesntExist / House does not own TechnoType
        61 => {
            let techno = ev.param2.as_deref().unwrap_or(&ev.param1);
            format!(
                "(not ctx.house_owns({}, {}))",
                lua_escape(trig_house),
                lua_escape(techno)
            )
        }
        // 24: Crosses horizontal line (cell Y)
        24 => {
            let y = ev.param1.parse::<i32>().unwrap_or(0);
            format!("ctx.crossed_h_line(tag_id, {y})")
        }
        // 25: Crosses vertical line (cell X)
        25 => {
            let x = ev.param1.parse::<i32>().unwrap_or(0);
            format!("ctx.crossed_v_line(tag_id, {x})")
        }
        // 27: Global variable is set (explicit `~= 0` because 0 is truthy in Lua!)
        27 => {
            let idx = ev.param1.parse::<u16>().unwrap_or(0).min(255);
            format!("(ctx.global_var({idx}) ~= 0)")
        }
        // 28: Global variable is clear
        28 => {
            let idx = ev.param1.parse::<u16>().unwrap_or(0).min(255);
            format!("(ctx.global_var({idx}) == 0)")
        }
        // 36: Local variable is set
        36 => {
            let idx = ev.param1.parse::<u16>().unwrap_or(0).min(511);
            format!("(ctx.local_var({idx}) ~= 0)")
        }
        // 37: Local variable is clear
        37 => {
            let idx = ev.param1.parse::<u16>().unwrap_or(0).min(511);
            format!("(ctx.local_var({idx}) == 0)")
        }
        // 500..=515: Phobos local variable numeric comparison (500 = equals, 501 = greater, else non-zero)
        500 => {
            let idx = ev.param1.parse::<u16>().unwrap_or(0).min(511);
            let target = ev
                .param2
                .as_deref()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(1);
            format!("(ctx.local_var({idx}) == {target})")
        }
        501 => {
            let idx = ev.param1.parse::<u16>().unwrap_or(0).min(511);
            let target = ev
                .param2
                .as_deref()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            format!("(ctx.local_var({idx}) > {target})")
        }
        // Ares 63..=86 & other Phobos 502+ -> custom event bridge
        other => {
            let p = ev.param2.as_deref().unwrap_or(&ev.param1);
            format!("ctx.custom_event(tag_id, {other}, {})", lua_escape(p))
        }
    }
}

/// Transpiles one Westwood / Ares / Phobos `[Actions]` entry into a Lua 5.4 statement.
fn emit_action_stmt(act: &TriggerActionDef) -> String {
    let p0 = &act.params[0];
    let wp = act.waypoint.unwrap_or(0);
    match act.action_type {
        // 1: Winner is House
        1 => format!("ctx.winner_is({})", lua_escape(p0)),
        // 2: Loser is House
        2 => format!("ctx.loser_is({})", lua_escape(p0)),
        // 4: Create Team
        4 => format!("ctx.create_team({})", lua_escape(p0)),
        // 7 / 80: Reinforce Team / Reinforce Team at Waypoint
        7 | 80 => format!("ctx.reinforce_team({}, {wp})", lua_escape(p0)),
        // 11 / 103: Text Trigger / CSF Subtitle
        11 | 103 => format!("ctx.csf_subtitle({})", lua_escape(p0)),
        // 12: Force Trigger
        12 => format!("ctx.force_trigger({})", lua_escape(p0)),
        // 17: Center View / Camera Pan to Waypoint
        17 => {
            let target_wp = act
                .waypoint
                .or_else(|| ra_ini::decode_waypoint_token(p0))
                .unwrap_or(0);
            format!("ctx.camera_pan({target_wp})")
        }
        // 19 / 115: Play EVA Speech / Sound
        19 | 115 => format!("ctx.eva_speech({})", lua_escape(p0)),
        // 22: Set Global Variable
        22 => {
            let idx = p0.parse::<u16>().unwrap_or(0).min(255);
            format!("ctx.set_global({idx}, 1)")
        }
        // 23: Clear Global Variable
        23 => {
            let idx = p0.parse::<u16>().unwrap_or(0).min(255);
            format!("ctx.set_global({idx}, 0)")
        }
        // 26: Start Mission Timer
        26 => "ctx.start_timer()".to_owned(),
        // 27: Set Mission Timer (seconds)
        27 => {
            let secs = p0.parse::<i32>().unwrap_or(0);
            format!("ctx.set_timer({secs})")
        }
        // 28: Add Timer Value (seconds)
        28 => {
            let secs = p0.parse::<i32>().unwrap_or(0);
            format!("ctx.add_timer({secs})")
        }
        // 29: Stop Mission Timer
        29 => "ctx.stop_timer()".to_owned(),
        // 36: Set Local Variable
        36 => {
            let idx = p0.parse::<u16>().unwrap_or(0).min(511);
            format!("ctx.set_local({idx}, 1)")
        }
        // 37: Clear Local Variable
        37 => {
            let idx = p0.parse::<u16>().unwrap_or(0).min(511);
            format!("ctx.set_local({idx}, 0)")
        }
        // 53: Enable Trigger
        53 => format!("ctx.enable_trigger({})", lua_escape(p0)),
        // 54: Disable Trigger
        54 => format!("ctx.disable_trigger({})", lua_escape(p0)),
        // 107: Chronoshift Team to Waypoint
        107 => format!("ctx.chronoshift_team({}, {wp})", lua_escape(p0)),
        // Ares 146..=148 & Phobos 500.. / extended actions
        other => format!("ctx.custom_action({other}, {}, {wp})", lua_escape(p0)),
    }
}

#[cfg(test)]
mod tests {
    use ra_ini::{encode_waypoint_token, MissionIr};

    use super::*;
    use crate::sandbox::{LuaSandbox, SandboxConfig};

    #[test]
    fn transpiles_3000_trigger_mental_omega_mission_into_64_trigger_chunks() {
        // Synthesize a 3,000-trigger MO-scale MissionIr (> piccolo's 255-prototype limit!).
        let mut ini = String::from(
            "[Basic]\nName=EMIGDAL Stress 3000\nPlayer=Guild1\n\
             [Map]\nSize=0,0,200,200\nLocalSize=2,4,196,192\nTheater=NEWURBAN\n\
             [Waypoints]\n0=10010\n26=40055\n\
             [Tags]\n",
        );
        for i in 0..3_000u32 {
            let pers = i % 3;
            let _ = writeln!(ini, "T{i:04}={pers},Tag {i},TR{i:04}");
        }
        ini.push_str("[Triggers]\n");
        for i in 0..3_000u32 {
            let _ = writeln!(ini, "TR{i:04}=Guild1,<none>,Trig {i},0,1,1,1,0");
        }
        ini.push_str("[Events]\n");
        for i in 0..3_000u32 {
            if i % 3 == 0 {
                let _ = writeln!(ini, "TR{i:04}=1,36,0,{}", i % 120);
            } else if i % 3 == 1 {
                let _ = writeln!(ini, "TR{i:04}=1,13,0,{}", 10 + (i % 50));
            } else {
                let _ = writeln!(ini, "TR{i:04}=1,81,2,1,FOEHN_MECH");
            }
        }
        ini.push_str("[Actions]\n");
        for i in 0..3_000u32 {
            let Some(wp) = encode_waypoint_token((i % 27) as u16) else {
                panic!("bad waypoint");
            };
            let _ = writeln!(ini, "TR{i:04}=1,146,0,100,0,0,0,0,{wp}");
        }

        let ir = MissionIr::parse_str(&ini);
        let transpiled = CampaignTranspiler::transpile("emigdal_3000", &ir);
        assert_eq!(transpiled.trigger_count, 3_000);
        assert_eq!(transpiled.tag_count, 3_000);
        // 1 skeleton chunk + ceil(3000 / 64) = 47 trigger chunks = 48 chunks total.
        assert_eq!(transpiled.chunk_count(), 48);

        let mut sb = LuaSandbox::new(SandboxConfig {
            max_memory_bytes: 32 * 1024 * 1024,
            ..SandboxConfig::default()
        });
        let loaded = sb.load_mission_chunks("emigdal_3000", &transpiled.chunks);
        assert!(loaded.is_ok(), "chunked mission load failed: {loaded:?}");
        let Some(m) = sb.registry().missions.get("emigdal_3000") else {
            panic!("missing transpiled mission in registry");
        };
        assert_eq!(m.triggers.len(), 3_000);
        assert_eq!(m.tags.len(), 3_000);
    }
}
