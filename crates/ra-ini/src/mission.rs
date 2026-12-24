//! Full-series RA2 / RoC / YR / Mental Omega Campaign Mission IR compiler.
//!
//! Compiles `.map` / `.mpr` / `.yrm` mission INI data into deterministic structures covering:
//! - `[Basic]`, `[Header]`, `[Map]` (`Size`, `LocalSize`, `Theater`)
//! - `[Waypoints]` (Westwood base-26 `A..ZZ` <-> `0..701` and `Y * 1000 + X` cell decoding)
//! - `[VariableNames]`
//! - `[Tags]` (`0/1/2` -> [`ra_core::TriggerPersistence`] + attachment counts)
//! - `[Triggers]`, variable-stride `[Events]` (`ParamFlag == 2` 3-token payload vs standard
//!   2-token payload across vanilla `0..=61`, Ares `60..=86`, Phobos `500..`), and 8-token
//!   `[Actions]` (vanilla `0..=145`, Ares `146..=148`, Phobos `500..` with base-26 waypoints)
//! - `[TaskForces]`, `[ScriptTypes]`, `[TeamTypes]`
//! - Pre-placed map objects (`[Units]`, `[Infantry]`, `[Structures]`, `[Aircraft]`,
//!   `[Terrain]`, `[Smudge]`, `[CellTags]`)

use std::collections::BTreeMap;

use ra_core::{CellCoord, TriggerPersistence};
use serde::{Deserialize, Serialize};

use crate::document::{parse_ini_bool, parse_ini_i32, IniDocument, IniOptions};

/// Maximum valid Westwood waypoint index (`ZZ` = `701`, 702 total waypoints `0..=701`).
pub const MAX_WESTWOOD_WAYPOINT: u16 = 701;

/// Map theater identifier from `[Map] Theater=`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TheaterKind {
    #[default]
    Temperate,
    Snow,
    Urban,
    NewUrban,
    Lunar,
    Desert,
    Custom(String),
}

impl TheaterKind {
    /// Parses a Westwood theater string (case-insensitive).
    pub fn from_ini_str(raw: &str) -> Self {
        let s = raw.trim();
        match s.to_ascii_uppercase().as_str() {
            "TEMPERATE" => Self::Temperate,
            "SNOW" => Self::Snow,
            "URBAN" => Self::Urban,
            "NEWURBAN" => Self::NewUrban,
            "LUNAR" => Self::Lunar,
            "DESERT" => Self::Desert,
            "" => Self::Temperate,
            _ => Self::Custom(s.to_owned()),
        }
    }
}

/// Rectangular cell bounds from `[Map] Size=` and `LocalSize=`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MapBounds {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl MapBounds {
    /// Parses `"left,top,width,height"` into [`MapBounds`].
    pub fn parse_csv(raw: &str) -> Option<Self> {
        let mut it = raw.split(',').map(str::trim);
        let left = parse_ini_i32(it.next()?)?;
        let top = parse_ini_i32(it.next()?)?;
        let width = parse_ini_i32(it.next()?)?;
        let height = parse_ini_i32(it.next()?)?;
        Some(Self {
            left,
            top,
            width,
            height,
        })
    }
}

/// Scenario metadata from `[Basic]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionBasic {
    pub name: String,
    pub player_house: String,
    pub next_scenario: String,
    pub alt_next_scenario: String,
    pub official: bool,
    pub multiplayer_only: bool,
    pub new_ini_format: i32,
    pub carry_over_cap: i32,
    pub carry_over_money: i32,
    pub end_of_game: bool,
    pub skip_score: bool,
    pub one_time_only: bool,
    pub skip_map_select: bool,
    pub init_time: i32,
    pub percent: i32,
    pub intro_movie: Option<String>,
    pub brief_movie: Option<String>,
    pub win_movie: Option<String>,
    pub lose_movie: Option<String>,
    pub action_movie: Option<String>,
    pub theme: Option<String>,
}

/// Optional map header block from `[Header]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionHeader {
    pub width: i32,
    pub height: i32,
    pub start_x: i32,
    pub start_y: i32,
    pub number_starting_points: u16,
    pub waypoint_paths: u16,
    /// Starting-point coordinates recorded as `Waypoint1=x,y` inside `[Header]`.
    pub starting_waypoints: BTreeMap<u16, CellCoord>,
}

/// Map geometry and theater block from `[Map]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionMapInfo {
    pub size: MapBounds,
    pub local_size: MapBounds,
    pub theater: TheaterKind,
}

/// Map local variable metadata from `[VariableNames]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableNameDef {
    pub index: u16,
    pub name: String,
    pub initial_value: bool,
}

/// Origin classification for trigger event IDs across vanilla, Ares, and Phobos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventOrigin {
    /// Vanilla RA2 / YR events (`0..=59`).
    Vanilla,
    /// Shared boundary IDs (`60..=61`: YR baseline / Ares `TechTypeExists` & `TechTypeDoesntExist`).
    VanillaOrAres,
    /// Ares extension events (`62..=86`).
    Ares,
    /// Phobos extension events (`500..=699`).
    Phobos,
    /// Unknown / custom mod event ID.
    Custom,
}

impl EventOrigin {
    #[inline]
    pub const fn classify(event_type: u32) -> Self {
        match event_type {
            0..=59 => Self::Vanilla,
            60..=61 => Self::VanillaOrAres,
            62..=86 => Self::Ares,
            500..=699 => Self::Phobos,
            _ => Self::Custom,
        }
    }

    #[inline]
    pub const fn is_ares_range(event_type: u32) -> bool {
        event_type >= 60 && event_type <= 86
    }

    #[inline]
    pub const fn is_phobos_range(event_type: u32) -> bool {
        event_type >= 500 && event_type <= 699
    }
}

/// Origin classification for trigger action IDs across vanilla, Ares, and Phobos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActionOrigin {
    /// Vanilla RA2 / YR actions (`0..=145`).
    Vanilla,
    /// Ares extension actions (`146..=148`).
    Ares,
    /// Phobos extension actions (`500..=899`).
    Phobos,
    /// Unknown / custom mod action ID.
    Custom,
}

impl ActionOrigin {
    #[inline]
    pub const fn classify(action_type: u32) -> Self {
        match action_type {
            0..=145 => Self::Vanilla,
            146..=148 => Self::Ares,
            500..=899 => Self::Phobos,
            _ => Self::Custom,
        }
    }
}

/// Compiled tag entry from `[Tags]` mapped to [`ra_core::TriggerPersistence`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagDef {
    pub id: String,
    pub persistence: TriggerPersistence,
    pub name: String,
    pub trigger_id: String,
    /// Total attached objects/cells/teams referencing this tag (used for `SemiPersistent` mode).
    pub attached_count: u32,
}

/// Single event inside a trigger's `[Events]` list (supports variable-stride `ParamFlag == 2`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerEventDef {
    pub event_type: u32,
    pub origin: EventOrigin,
    /// Westwood `ParamFlag`: `2` denotes a 3-token payload (`param_flag, param1, param2`);
    /// standard events carry a 2-token payload (`param_flag, param1`).
    pub param_flag: u32,
    pub param1: String,
    pub param2: Option<String>,
}

/// Single 8-token action inside a trigger's `[Actions]` list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerActionDef {
    pub action_type: u32,
    pub origin: ActionOrigin,
    pub param_flag: u32,
    /// The 6 raw action parameter tokens (`params[5]` is the Westwood base-26 waypoint slot).
    pub params: [String; 6],
    /// Decoded waypoint index when `params[5]` encodes a Westwood base-26 (`A..ZZ`) or
    /// explicit waypoint token.
    pub waypoint: Option<u16>,
}

/// Compiled trigger entry from `[Triggers]` joined with its `[Events]` and `[Actions]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerDef {
    pub id: String,
    pub house: String,
    pub linked_trigger: Option<String>,
    pub name: String,
    pub disabled: bool,
    pub easy: bool,
    pub medium: bool,
    pub hard: bool,
    pub events: Vec<TriggerEventDef>,
    pub actions: Vec<TriggerActionDef>,
}

/// Unit count entry inside a `[TaskForces]` section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskForceEntry {
    pub count: u32,
    pub techno_id: String,
}

/// Compiled task force composition from `[TaskForces]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskForceDef {
    pub id: String,
    pub name: String,
    pub group: i32,
    pub entries: Vec<TaskForceEntry>,
}

/// Single instruction step inside a `[ScriptTypes]` AI script.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptStepDef {
    pub line: u32,
    pub opcode: u32,
    pub param: i32,
}

/// Compiled AI squad script from `[ScriptTypes]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptTypeDef {
    pub id: String,
    pub name: String,
    pub steps: Vec<ScriptStepDef>,
}

/// Compiled AI team template from `[TeamTypes]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamTypeDef {
    pub id: String,
    pub name: String,
    pub house: String,
    pub task_force_id: String,
    pub script_id: String,
    pub tag_id: Option<String>,
    pub waypoint_raw: String,
    pub waypoint: Option<u16>,
    pub max: u32,
    pub veteran_level: u8,
    pub priority: i32,
    pub group: i32,
    pub full: bool,
    pub loadable: bool,
    pub autocreate: bool,
    pub reinforce: bool,
    pub aggressive: bool,
    pub suicide: bool,
    pub droppod: bool,
    pub use_transport_origin: bool,
    pub on_trans_only: bool,
    pub avoid_threats: bool,
    pub prebuild: bool,
    pub recruitable: bool,
    pub mind_control_decision: i32,
}

/// Pre-placed vehicle from `[Units]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedUnit {
    pub id: String,
    pub house: String,
    pub techno_id: String,
    pub health: u16,
    pub cell: CellCoord,
    pub facing: u8,
    pub mission: String,
    pub tag: Option<String>,
    pub veterancy: u8,
    pub group: i32,
    pub high: bool,
    pub follows_id: i32,
    pub autocreate_no_recruit: bool,
    pub autocreate_yes_recruit: bool,
}

/// Pre-placed infantry from `[Infantry]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedInfantry {
    pub id: String,
    pub house: String,
    pub techno_id: String,
    pub health: u16,
    pub cell: CellCoord,
    pub sub_cell: u8,
    pub mission: String,
    pub facing: u8,
    pub tag: Option<String>,
    pub veterancy: u8,
    pub group: i32,
    pub high: bool,
    pub autocreate_no_recruit: bool,
    pub autocreate_yes_recruit: bool,
}

/// Pre-placed building from `[Structures]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedStructure {
    pub id: String,
    pub house: String,
    pub techno_id: String,
    pub health: u16,
    pub cell: CellCoord,
    pub facing: u8,
    pub tag: Option<String>,
    pub ai_sellable: bool,
    pub ai_rebuildable: bool,
    pub powered_down: bool,
    pub spotlight: u8,
    pub upgrades: Vec<String>,
    pub nominal: bool,
}

/// Pre-placed aircraft from `[Aircraft]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedAircraft {
    pub id: String,
    pub house: String,
    pub techno_id: String,
    pub health: u16,
    pub cell: CellCoord,
    pub facing: u8,
    pub mission: String,
    pub tag: Option<String>,
    pub veterancy: u8,
    pub group: i32,
    pub autocreate_no_recruit: bool,
    pub autocreate_yes_recruit: bool,
}

/// Pre-placed terrain object (trees, poles, etc.) from `[Terrain]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedTerrain {
    pub cell: CellCoord,
    pub terrain_id: String,
}

/// Pre-placed crater / scorch smudge from `[Smudge]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedSmudge {
    pub id: String,
    pub smudge_id: String,
    pub cell: CellCoord,
    pub data: i32,
}

/// Pre-placed cell-trigger attachment from `[CellTags]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedCellTag {
    pub cell: CellCoord,
    pub tag_id: String,
}

/// Complete deterministic Intermediate Representation of a Westwood `.map` / `.mpr` / `.yrm`
/// campaign or skirmish scenario.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionIr {
    pub basic: MissionBasic,
    pub header: MissionHeader,
    pub map: MissionMapInfo,
    pub waypoints: BTreeMap<u16, CellCoord>,
    pub variable_names: BTreeMap<u16, VariableNameDef>,
    pub tags: BTreeMap<String, TagDef>,
    pub triggers: BTreeMap<String, TriggerDef>,
    pub task_forces: BTreeMap<String, TaskForceDef>,
    pub scripts: BTreeMap<String, ScriptTypeDef>,
    pub teams: BTreeMap<String, TeamTypeDef>,
    pub units: Vec<PlacedUnit>,
    pub infantry: Vec<PlacedInfantry>,
    pub structures: Vec<PlacedStructure>,
    pub aircraft: Vec<PlacedAircraft>,
    pub terrain: Vec<PlacedTerrain>,
    pub smudges: Vec<PlacedSmudge>,
    pub cell_tags: Vec<PlacedCellTag>,
}

/// Decodes a Westwood base-26 waypoint token (`A`..`Z` -> `0..25`, `AA`..`ZZ` -> `26..701`)
/// or decimal integer string (`"0"`..`"701"`) into a waypoint index.
pub fn decode_waypoint_token(raw: &str) -> Option<u16> {
    let s = raw.trim();
    if s.is_empty()
        || s == "-1"
        || s.eq_ignore_ascii_case("<none>")
        || s.eq_ignore_ascii_case("none")
    {
        return None;
    }
    if let Ok(num) = s.parse::<u16>() {
        return (num <= MAX_WESTWOOD_WAYPOINT).then_some(num);
    }
    let bytes = s.as_bytes();
    if (1..=2).contains(&bytes.len()) && bytes.iter().all(|b| b.is_ascii_alphabetic()) {
        let mut acc: u32 = 0;
        for &b in bytes {
            let v = u32::from(b.to_ascii_uppercase() - b'A');
            acc = acc * 26 + v + 1;
        }
        let idx = acc.checked_sub(1)?;
        let idx_u16 = u16::try_from(idx).ok()?;
        return (idx_u16 <= MAX_WESTWOOD_WAYPOINT).then_some(idx_u16);
    }
    None
}

/// Encodes a Westwood waypoint index (`0..=701`) into its canonical base-26 label (`A..ZZ`).
pub fn encode_waypoint_token(index: u16) -> Option<String> {
    if index > MAX_WESTWOOD_WAYPOINT {
        return None;
    }
    if index < 26 {
        let ch = (b'A' + index as u8) as char;
        return Some(ch.to_string());
    }
    let adjusted = index - 26;
    let hi = (b'A' + (adjusted / 26) as u8) as char;
    let lo = (b'A' + (adjusted % 26) as u8) as char;
    let mut s = String::with_capacity(2);
    s.push(hi);
    s.push(lo);
    Some(s)
}

/// Decodes a Westwood packed map cell integer (`Y * 1000 + X`) into [`CellCoord`].
#[inline]
pub const fn decode_packed_cell(packed: i32) -> CellCoord {
    let x = packed.rem_euclid(1000) as i16;
    let y = packed.div_euclid(1000) as i16;
    CellCoord::new(x, y)
}

/// Converts a raw Westwood tag persistence code (`0`/`1`/`2`) into [`TriggerPersistence`].
#[inline]
pub const fn persistence_from_u8(raw: u8) -> TriggerPersistence {
    match raw {
        1 => TriggerPersistence::SemiPersistent,
        2 => TriggerPersistence::Persistent,
        _ => TriggerPersistence::Volatile,
    }
}

impl MissionIr {
    /// Parses raw `.map` / `.mpr` / `.yrm` bytes directly into a compiled [`MissionIr`].
    pub fn parse_bytes(bytes: &[u8]) -> Self {
        let doc = IniDocument::parse_bytes(bytes);
        Self::compile(&doc)
    }

    /// Parses UTF-8 mission INI text directly into a compiled [`MissionIr`].
    pub fn parse_str(text: &str) -> Self {
        Self::parse_bytes(text.as_bytes())
    }

    /// Compiles a parsed [`IniDocument`] (resolving `[Child]:[Base]` inheritance automatically)
    /// into a deterministic [`MissionIr`].
    pub fn compile(doc: &IniDocument) -> Self {
        let mut resolved = doc.clone();
        let _ = resolved.resolve_inheritance(&IniOptions::default());

        let basic = compile_basic(&resolved);
        let header = compile_header(&resolved);
        let map = compile_map_info(&resolved);
        let waypoints = compile_waypoints(&resolved);
        let variable_names = compile_variable_names(&resolved);
        let task_forces = compile_task_forces(&resolved);
        let scripts = compile_scripts(&resolved);
        let teams = compile_teams(&resolved);

        let units = compile_units(&resolved);
        let infantry = compile_infantry(&resolved);
        let structures = compile_structures(&resolved);
        let aircraft = compile_aircraft(&resolved);
        let terrain = compile_terrain(&resolved);
        let smudges = compile_smudges(&resolved);
        let cell_tags = compile_cell_tags(&resolved);

        // Aggregate attached object/cell/team counts per TagID for `SemiPersistent` semantics.
        let mut tag_attachments: BTreeMap<String, u32> = BTreeMap::new();
        for tag in units
            .iter()
            .filter_map(|u| u.tag.as_deref())
            .chain(infantry.iter().filter_map(|i| i.tag.as_deref()))
            .chain(structures.iter().filter_map(|s| s.tag.as_deref()))
            .chain(aircraft.iter().filter_map(|a| a.tag.as_deref()))
            .chain(cell_tags.iter().map(|c| c.tag_id.as_str()))
            .chain(teams.values().filter_map(|t| t.tag_id.as_deref()))
        {
            *tag_attachments.entry(tag.to_owned()).or_insert(0) += 1;
        }

        let tags = compile_tags(&resolved, &tag_attachments);
        let mut events_map = compile_events(&resolved);
        let mut actions_map = compile_actions(&resolved);
        let triggers = compile_triggers(&resolved, &mut events_map, &mut actions_map);

        Self {
            basic,
            header,
            map,
            waypoints,
            variable_names,
            tags,
            triggers,
            task_forces,
            scripts,
            teams,
            units,
            infantry,
            structures,
            aircraft,
            terrain,
            smudges,
            cell_tags,
        }
    }
}

fn compile_basic(doc: &IniDocument) -> MissionBasic {
    let mut b = MissionBasic {
        name: String::from("Unnamed Mission"),
        player_house: String::from("Americans"),
        ..MissionBasic::default()
    };
    if let Some(sec) = doc.section("Basic") {
        if let Some(v) = non_empty_opt(sec.get("Name")) {
            b.name = v;
        }
        if let Some(v) = non_empty_opt(sec.get("Player")) {
            b.player_house = v;
        }
        b.next_scenario = non_empty_opt(sec.get("NextScenario")).unwrap_or_default();
        b.alt_next_scenario = non_empty_opt(sec.get("AltNextScenario")).unwrap_or_default();
        b.official = sec.get_bool("Official").unwrap_or(false);
        b.multiplayer_only = sec.get_bool("MultiplayerOnly").unwrap_or(false);
        b.new_ini_format = sec.get_i32("NewINIFormat").unwrap_or(4);
        b.carry_over_cap = sec.get_i32("CarryOverCap").unwrap_or(0);
        b.carry_over_money = sec.get_i32("CarryOverMoney").unwrap_or(0);
        b.end_of_game = sec.get_bool("EndOfGame").unwrap_or(false);
        b.skip_score = sec.get_bool("SkipScore").unwrap_or(false);
        b.one_time_only = sec.get_bool("OneTimeOnly").unwrap_or(false);
        b.skip_map_select = sec.get_bool("SkipMapSelect").unwrap_or(false);
        b.init_time = sec.get_i32("InitTime").unwrap_or(10000);
        b.percent = sec.get_i32("Percent").unwrap_or(0);
        b.intro_movie = non_empty_opt(sec.get("Intro"));
        b.brief_movie = non_empty_opt(sec.get("Brief"));
        b.win_movie = non_empty_opt(sec.get("Win"));
        b.lose_movie = non_empty_opt(sec.get("Lose"));
        b.action_movie = non_empty_opt(sec.get("Action"));
        b.theme = non_empty_opt(sec.get("Theme"));
    }
    b
}

fn compile_header(doc: &IniDocument) -> MissionHeader {
    let mut h = MissionHeader::default();
    if let Some(sec) = doc.section("Header") {
        h.width = sec.get_i32("Width").unwrap_or(0);
        h.height = sec.get_i32("Height").unwrap_or(0);
        h.start_x = sec.get_i32("StartX").unwrap_or(0);
        h.start_y = sec.get_i32("StartY").unwrap_or(0);
        h.number_starting_points = sec
            .get_u32("NumberStartingPoints")
            .map(|v| v.min(u32::from(u16::MAX)) as u16)
            .unwrap_or(0);
        h.waypoint_paths = sec
            .get_u32("WaypointPaths")
            .map(|v| v.min(u32::from(u16::MAX)) as u16)
            .unwrap_or(0);
        for entry in sec.entries() {
            let lower = entry.key.trim().to_ascii_lowercase();
            if let Some(idx_str) = lower.strip_prefix("waypoint") {
                if let Ok(wp_num) = idx_str.parse::<u16>() {
                    if let Some((xs, ys)) = entry.value.split_once(',') {
                        if let (Some(x), Some(y)) = (parse_ini_i32(xs), parse_ini_i32(ys)) {
                            h.starting_waypoints
                                .insert(wp_num, CellCoord::new(x as i16, y as i16));
                        }
                    }
                }
            }
        }
    }
    h
}

fn compile_map_info(doc: &IniDocument) -> MissionMapInfo {
    let mut m = MissionMapInfo::default();
    if let Some(sec) = doc.section("Map") {
        if let Some(size) = sec.get("Size").and_then(MapBounds::parse_csv) {
            m.size = size;
        }
        if let Some(local) = sec.get("LocalSize").and_then(MapBounds::parse_csv) {
            m.local_size = local;
        }
        if let Some(th) = sec.get("Theater") {
            m.theater = TheaterKind::from_ini_str(th);
        }
    }
    m
}

fn compile_waypoints(doc: &IniDocument) -> BTreeMap<u16, CellCoord> {
    let mut out = BTreeMap::new();
    let Some(sec) = doc.section("Waypoints") else {
        return out;
    };
    for entry in sec.entries() {
        let Some(wp_id) = decode_waypoint_token(&entry.key) else {
            continue;
        };
        if let Some(packed) = parse_ini_i32(&entry.value) {
            out.insert(wp_id, decode_packed_cell(packed));
        }
    }
    out
}

fn compile_variable_names(doc: &IniDocument) -> BTreeMap<u16, VariableNameDef> {
    let mut out = BTreeMap::new();
    let Some(sec) = doc.section("VariableNames") else {
        return out;
    };
    for entry in sec.entries() {
        let Ok(idx) = entry.key.trim().parse::<u16>() else {
            continue;
        };
        let mut parts = entry.value.split(',');
        let name = parts.next().map(str::trim).unwrap_or("").to_owned();
        let initial_value = parts.next().and_then(parse_ini_bool).unwrap_or(false);
        out.insert(
            idx,
            VariableNameDef {
                index: idx,
                name,
                initial_value,
            },
        );
    }
    out
}

fn compile_task_forces(doc: &IniDocument) -> BTreeMap<String, TaskForceDef> {
    let mut out = BTreeMap::new();
    for tf_id in doc.section_values("TaskForces") {
        let Some(sec) = doc.section(&tf_id) else {
            continue;
        };
        let mut name = tf_id.clone();
        let mut group = -1i32;
        let mut numbered: BTreeMap<u32, TaskForceEntry> = BTreeMap::new();
        for entry in sec.entries() {
            if entry.key.eq_ignore_ascii_case("Name") {
                name = entry.value.clone();
            } else if entry.key.eq_ignore_ascii_case("Group") {
                group = parse_ini_i32(&entry.value).unwrap_or(-1);
            } else if let Ok(slot) = entry.key.trim().parse::<u32>() {
                if let Some((cnt_s, unit_s)) = entry.value.split_once(',') {
                    let count = cnt_s.trim().parse::<u32>().unwrap_or(1);
                    let techno_id = unit_s.trim().to_owned();
                    if !techno_id.is_empty() {
                        numbered.insert(slot, TaskForceEntry { count, techno_id });
                    }
                }
            }
        }
        out.insert(
            tf_id.clone(),
            TaskForceDef {
                id: tf_id,
                name,
                group,
                entries: numbered.into_values().collect(),
            },
        );
    }
    out
}

fn compile_scripts(doc: &IniDocument) -> BTreeMap<String, ScriptTypeDef> {
    let mut out = BTreeMap::new();
    for sc_id in doc.section_values("ScriptTypes") {
        let Some(sec) = doc.section(&sc_id) else {
            continue;
        };
        let mut name = sc_id.clone();
        let mut numbered: BTreeMap<u32, ScriptStepDef> = BTreeMap::new();
        for entry in sec.entries() {
            if entry.key.eq_ignore_ascii_case("Name") {
                name = entry.value.clone();
            } else if let Ok(line) = entry.key.trim().parse::<u32>() {
                if let Some((op_s, param_s)) = entry.value.split_once(',') {
                    let opcode = op_s.trim().parse::<u32>().unwrap_or(0);
                    let param = parse_ini_i32(param_s).unwrap_or(0);
                    numbered.insert(
                        line,
                        ScriptStepDef {
                            line,
                            opcode,
                            param,
                        },
                    );
                }
            }
        }
        out.insert(
            sc_id.clone(),
            ScriptTypeDef {
                id: sc_id,
                name,
                steps: numbered.into_values().collect(),
            },
        );
    }
    out
}

fn compile_teams(doc: &IniDocument) -> BTreeMap<String, TeamTypeDef> {
    let mut out = BTreeMap::new();
    for tm_id in doc.section_values("TeamTypes") {
        let Some(sec) = doc.section(&tm_id) else {
            continue;
        };
        let waypoint_raw = non_empty_opt(sec.get("Waypoint")).unwrap_or_default();
        let waypoint = decode_waypoint_token(&waypoint_raw);
        let team = TeamTypeDef {
            id: tm_id.clone(),
            name: non_empty_opt(sec.get("Name")).unwrap_or_else(|| tm_id.clone()),
            house: non_empty_opt(sec.get("House")).unwrap_or_else(|| String::from("USSR")),
            task_force_id: non_empty_opt(sec.get("TaskForce")).unwrap_or_default(),
            script_id: non_empty_opt(sec.get("Script")).unwrap_or_default(),
            tag_id: non_empty_opt(sec.get("Tag")),
            waypoint_raw,
            waypoint,
            max: sec.get_u32("Max").unwrap_or(5),
            veteran_level: sec
                .get_u32("VeteranLevel")
                .map(|v| v.min(u32::from(u8::MAX)) as u8)
                .unwrap_or(1),
            priority: sec.get_i32("Priority").unwrap_or(5),
            group: sec.get_i32("Group").unwrap_or(-1),
            full: sec.get_bool("Full").unwrap_or(false),
            loadable: sec.get_bool("Loadable").unwrap_or(false),
            autocreate: sec.get_bool("Autocreate").unwrap_or(false),
            reinforce: sec.get_bool("Reinforce").unwrap_or(false),
            aggressive: sec.get_bool("Aggressive").unwrap_or(false),
            suicide: sec.get_bool("Suicide").unwrap_or(false),
            droppod: sec.get_bool("Droppod").unwrap_or(false),
            use_transport_origin: sec.get_bool("UseTransportOrigin").unwrap_or(false),
            on_trans_only: sec.get_bool("OnTransOnly").unwrap_or(false),
            avoid_threats: sec.get_bool("AvoidThreats").unwrap_or(false),
            prebuild: sec.get_bool("Prebuild").unwrap_or(false),
            recruitable: sec.get_bool("Recruitable").unwrap_or(true),
            mind_control_decision: sec.get_i32("MindControlDecision").unwrap_or(0),
        };
        out.insert(tm_id, team);
    }
    out
}

fn compile_tags(
    doc: &IniDocument,
    attachments: &BTreeMap<String, u32>,
) -> BTreeMap<String, TagDef> {
    let mut out = BTreeMap::new();
    let Some(sec) = doc.section("Tags") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() >= 3 {
            let persistence = persistence_from_u8(cols[0].parse::<u8>().unwrap_or(0));
            let name = cols[1].to_owned();
            let trigger_id = cols[2].to_owned();
            let attached_count = attachments.get(&entry.key).copied().unwrap_or(0);
            out.insert(
                entry.key.clone(),
                TagDef {
                    id: entry.key.clone(),
                    persistence,
                    name,
                    trigger_id,
                    attached_count,
                },
            );
        }
    }
    out
}

/// Parses variable-stride `[Events]` (`ParamFlag == 2` consumes 3 payload tokens:
/// `param_flag, param1, param2`; standard events consume 2 payload tokens: `param_flag, param1`).
fn compile_events(doc: &IniDocument) -> BTreeMap<String, Vec<TriggerEventDef>> {
    let mut out = BTreeMap::new();
    let Some(sec) = doc.section("Events") else {
        return out;
    };
    for entry in sec.entries() {
        let toks: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        let Some(&count_tok) = toks.first() else {
            continue;
        };
        let count = count_tok.parse::<usize>().unwrap_or(0);
        let mut idx = 1usize;
        let mut parsed = Vec::with_capacity(count);
        for _ in 0..count {
            if idx + 2 >= toks.len() {
                break;
            }
            let event_type = toks[idx].parse::<u32>().unwrap_or(0);
            let param_flag = toks[idx + 1].parse::<u32>().unwrap_or(0);
            let param1 = toks[idx + 2].to_owned();
            idx += 3;
            let param2 = if param_flag == 2 && idx < toks.len() {
                let p2 = toks[idx].to_owned();
                idx += 1;
                Some(p2)
            } else {
                None
            };
            parsed.push(TriggerEventDef {
                event_type,
                origin: EventOrigin::classify(event_type),
                param_flag,
                param1,
                param2,
            });
        }
        out.insert(entry.key.clone(), parsed);
    }
    out
}

/// Parses strict 8-token `[Actions]` entries with automatic Westwood base-26 waypoint decoding.
fn compile_actions(doc: &IniDocument) -> BTreeMap<String, Vec<TriggerActionDef>> {
    let mut out = BTreeMap::new();
    let Some(sec) = doc.section("Actions") else {
        return out;
    };
    for entry in sec.entries() {
        let toks: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        let Some(&count_tok) = toks.first() else {
            continue;
        };
        let count = count_tok.parse::<usize>().unwrap_or(0);
        let mut idx = 1usize;
        let mut parsed = Vec::with_capacity(count);
        for _ in 0..count {
            if idx + 7 >= toks.len() {
                break;
            }
            let action_type = toks[idx].parse::<u32>().unwrap_or(0);
            let param_flag = toks[idx + 1].parse::<u32>().unwrap_or(0);
            let params = [
                toks[idx + 2].to_owned(),
                toks[idx + 3].to_owned(),
                toks[idx + 4].to_owned(),
                toks[idx + 5].to_owned(),
                toks[idx + 6].to_owned(),
                toks[idx + 7].to_owned(),
            ];
            let waypoint = decode_action_waypoint(&params[5]);
            idx += 8;
            parsed.push(TriggerActionDef {
                action_type,
                origin: ActionOrigin::classify(action_type),
                param_flag,
                params,
                waypoint,
            });
        }
        out.insert(entry.key.clone(), parsed);
    }
    out
}

fn decode_action_waypoint(raw: &str) -> Option<u16> {
    let s = raw.trim();
    if s.is_empty() || s == "0" || s == "-1" || s.eq_ignore_ascii_case("<none>") {
        return None;
    }
    decode_waypoint_token(s)
}

fn compile_triggers(
    doc: &IniDocument,
    events_map: &mut BTreeMap<String, Vec<TriggerEventDef>>,
    actions_map: &mut BTreeMap<String, Vec<TriggerActionDef>>,
) -> BTreeMap<String, TriggerDef> {
    let mut out = BTreeMap::new();
    let Some(sec) = doc.section("Triggers") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() >= 7 {
            let linked_trigger = non_empty_opt(Some(cols[1]));
            let events = events_map.remove(&entry.key).unwrap_or_default();
            let actions = actions_map.remove(&entry.key).unwrap_or_default();
            out.insert(
                entry.key.clone(),
                TriggerDef {
                    id: entry.key.clone(),
                    house: cols[0].to_owned(),
                    linked_trigger,
                    name: cols[2].to_owned(),
                    disabled: cols[3] == "1",
                    easy: cols[4] == "1",
                    medium: cols[5] == "1",
                    hard: cols[6] == "1",
                    events,
                    actions,
                },
            );
        }
    }
    out
}

fn compile_units(doc: &IniDocument) -> Vec<PlacedUnit> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("Units") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() < 7 {
            continue;
        }
        let x = parse_ini_i32(cols[3]).unwrap_or(0) as i16;
        let y = parse_ini_i32(cols[4]).unwrap_or(0) as i16;
        out.push(PlacedUnit {
            id: entry.key.clone(),
            house: cols[0].to_owned(),
            techno_id: cols[1].to_owned(),
            health: cols[2].parse::<u16>().unwrap_or(256),
            cell: CellCoord::new(x, y),
            facing: cols[5].parse::<u8>().unwrap_or(0),
            mission: cols[6].to_owned(),
            tag: cols.get(7).and_then(|s| non_empty_opt(Some(s))),
            veterancy: cols.get(8).and_then(|s| s.parse().ok()).unwrap_or(0),
            group: cols.get(9).and_then(|s| parse_ini_i32(s)).unwrap_or(-1),
            high: cols.get(10).is_some_and(|s| *s == "1"),
            follows_id: cols.get(11).and_then(|s| parse_ini_i32(s)).unwrap_or(-1),
            autocreate_no_recruit: cols.get(12).is_some_and(|s| *s == "1"),
            autocreate_yes_recruit: cols.get(13).is_some_and(|s| *s == "1"),
        });
    }
    out
}

fn compile_infantry(doc: &IniDocument) -> Vec<PlacedInfantry> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("Infantry") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() < 8 {
            continue;
        }
        let x = parse_ini_i32(cols[3]).unwrap_or(0) as i16;
        let y = parse_ini_i32(cols[4]).unwrap_or(0) as i16;
        out.push(PlacedInfantry {
            id: entry.key.clone(),
            house: cols[0].to_owned(),
            techno_id: cols[1].to_owned(),
            health: cols[2].parse::<u16>().unwrap_or(256),
            cell: CellCoord::new(x, y),
            sub_cell: cols[5].parse::<u8>().unwrap_or(0),
            mission: cols[6].to_owned(),
            facing: cols[7].parse::<u8>().unwrap_or(0),
            tag: cols.get(8).and_then(|s| non_empty_opt(Some(s))),
            veterancy: cols.get(9).and_then(|s| s.parse().ok()).unwrap_or(0),
            group: cols.get(10).and_then(|s| parse_ini_i32(s)).unwrap_or(-1),
            high: cols.get(11).is_some_and(|s| *s == "1"),
            autocreate_no_recruit: cols.get(12).is_some_and(|s| *s == "1"),
            autocreate_yes_recruit: cols.get(13).is_some_and(|s| *s == "1"),
        });
    }
    out
}

fn compile_structures(doc: &IniDocument) -> Vec<PlacedStructure> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("Structures") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() < 7 {
            continue;
        }
        let x = parse_ini_i32(cols[3]).unwrap_or(0) as i16;
        let y = parse_ini_i32(cols[4]).unwrap_or(0) as i16;
        let mut upgrades = Vec::new();
        for &col_idx in &[12usize, 13, 14] {
            if let Some(upg) = cols.get(col_idx).and_then(|s| non_empty_opt(Some(s))) {
                upgrades.push(upg);
            }
        }
        out.push(PlacedStructure {
            id: entry.key.clone(),
            house: cols[0].to_owned(),
            techno_id: cols[1].to_owned(),
            health: cols[2].parse::<u16>().unwrap_or(256),
            cell: CellCoord::new(x, y),
            facing: cols[5].parse::<u8>().unwrap_or(0),
            tag: non_empty_opt(Some(cols[6])),
            ai_sellable: cols.get(7).is_some_and(|s| *s == "1"),
            ai_rebuildable: cols.get(8).is_some_and(|s| *s == "1"),
            powered_down: cols.get(9).is_some_and(|s| *s == "1"),
            spotlight: cols.get(11).and_then(|s| s.parse().ok()).unwrap_or(0),
            upgrades,
            nominal: cols.get(16).is_some_and(|s| *s == "1"),
        });
    }
    out
}

fn compile_aircraft(doc: &IniDocument) -> Vec<PlacedAircraft> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("Aircraft") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() < 7 {
            continue;
        }
        let x = parse_ini_i32(cols[3]).unwrap_or(0) as i16;
        let y = parse_ini_i32(cols[4]).unwrap_or(0) as i16;
        out.push(PlacedAircraft {
            id: entry.key.clone(),
            house: cols[0].to_owned(),
            techno_id: cols[1].to_owned(),
            health: cols[2].parse::<u16>().unwrap_or(256),
            cell: CellCoord::new(x, y),
            facing: cols[5].parse::<u8>().unwrap_or(0),
            mission: cols[6].to_owned(),
            tag: cols.get(7).and_then(|s| non_empty_opt(Some(s))),
            veterancy: cols.get(8).and_then(|s| s.parse().ok()).unwrap_or(0),
            group: cols.get(9).and_then(|s| parse_ini_i32(s)).unwrap_or(-1),
            autocreate_no_recruit: cols.get(10).is_some_and(|s| *s == "1"),
            autocreate_yes_recruit: cols.get(11).is_some_and(|s| *s == "1"),
        });
    }
    out
}

fn compile_terrain(doc: &IniDocument) -> Vec<PlacedTerrain> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("Terrain") else {
        return out;
    };
    for entry in sec.entries() {
        let Some(packed) = parse_ini_i32(&entry.key) else {
            continue;
        };
        let terrain_id = entry.value.trim();
        if !terrain_id.is_empty() {
            out.push(PlacedTerrain {
                cell: decode_packed_cell(packed),
                terrain_id: terrain_id.to_owned(),
            });
        }
    }
    out
}

fn compile_smudges(doc: &IniDocument) -> Vec<PlacedSmudge> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("Smudge") else {
        return out;
    };
    for entry in sec.entries() {
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        if cols.len() < 3 {
            continue;
        }
        let x = parse_ini_i32(cols[1]).unwrap_or(0) as i16;
        let y = parse_ini_i32(cols[2]).unwrap_or(0) as i16;
        let data = cols.get(3).and_then(|s| parse_ini_i32(s)).unwrap_or(0);
        out.push(PlacedSmudge {
            id: entry.key.clone(),
            smudge_id: cols[0].to_owned(),
            cell: CellCoord::new(x, y),
            data,
        });
    }
    out
}

fn compile_cell_tags(doc: &IniDocument) -> Vec<PlacedCellTag> {
    let mut out = Vec::new();
    let Some(sec) = doc.section("CellTags") else {
        return out;
    };
    for entry in sec.entries() {
        let Some(packed) = parse_ini_i32(&entry.key) else {
            continue;
        };
        if let Some(tag_id) = non_empty_opt(Some(&entry.value)) {
            out.push(PlacedCellTag {
                cell: decode_packed_cell(packed),
                tag_id,
            });
        }
    }
    out
}

fn non_empty_opt(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("<none>") {
        None
    } else {
        Some(s.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_westwood_base26_waypoints_and_packed_cells() {
        assert_eq!(decode_waypoint_token("A"), Some(0));
        assert_eq!(decode_waypoint_token("Z"), Some(25));
        assert_eq!(decode_waypoint_token("AA"), Some(26));
        assert_eq!(decode_waypoint_token("AZ"), Some(51));
        assert_eq!(decode_waypoint_token("BA"), Some(52));
        assert_eq!(decode_waypoint_token("ZZ"), Some(701));
        assert_eq!(decode_waypoint_token("701"), Some(701));
        assert_eq!(decode_waypoint_token("702"), None);
        assert_eq!(decode_waypoint_token("<none>"), None);

        for idx in [0u16, 1, 25, 26, 51, 52, 700, 701] {
            let Some(encoded) = encode_waypoint_token(idx) else {
                panic!("failed to encode waypoint {idx}");
            };
            assert_eq!(decode_waypoint_token(&encoded), Some(idx));
        }

        assert_eq!(decode_packed_cell(45032), CellCoord::new(32, 45));
        assert_eq!(decode_packed_cell(123456), CellCoord::new(456, 123));
    }

    #[test]
    fn parses_variable_stride_events_8token_actions_and_placed_objects() {
        let map_ini = "\
            [Basic]\n\
            Name=Mental Omega: Final Dawn\n\
            Player=Guild1\n\
            NextScenario=MO02.MAP\n\
            Official=yes\n\
            [Header]\n\
            Width=120\n\
            Height=120\n\
            NumberStartingPoints=2\n\
            Waypoint1=15,20\n\
            [Map]\n\
            Size=0,0,120,120\n\
            LocalSize=2,4,116,112\n\
            Theater=LUNAR\n\
            [Waypoints]\n\
            0=25010\n\
            26=40055\n\
            ZZ=99088\n\
            [VariableNames]\n\
            0=BaseSecured,0\n\
            1=AresOnline,1\n\
            [TaskForces]\n\
            0=01000001\n\
            [01000001]\n\
            Name=Foehn Strike\n\
            Group=-1\n\
            0=3,FOEHN_MECH\n\
            1=2,E1\n\
            [ScriptTypes]\n\
            0=01000002\n\
            [01000002]\n\
            Name=Attack Loop\n\
            0=3,26\n\
            1=6,1\n\
            [TeamTypes]\n\
            0=01000003\n\
            [01000003]\n\
            Name=Foehn Reinforce\n\
            House=Guild1\n\
            TaskForce=01000001\n\
            Script=01000002\n\
            Tag=02000002\n\
            Waypoint=AA\n\
            Max=2\n\
            VeteranLevel=2\n\
            Droppod=yes\n\
            [Tags]\n\
            02000001=0,Intro Volatile,03000001\n\
            02000002=1,Destroy All Semi,03000002\n\
            02000003=2,Repeatable Ares,03000003\n\
            [Triggers]\n\
            03000001=Guild1,<none>,Intro,0,1,1,1,0\n\
            03000002=USSR,03000001,DestroyAll,0,1,1,1,0\n\
            03000003=Guild1,<none>,AresCheck,1,1,1,1,0\n\
            [Events]\n\
            ; Mix of ParamFlag=0 (2-token payload), ParamFlag=2 (3-token payload), Ares 81, Phobos 500\n\
            03000001=3,13,0,5,60,2,1,CACNST,81,2,2,FOEHN_MECH\n\
            03000002=1,8,0,0\n\
            03000003=2,500,2,0,1,86,2,3,E1\n\
            [Actions]\n\
            ; 8-token actions: ReinforceAtWaypoint (80 -> AA=26) + Ares SetEvaVoice (148 -> ZZ=701)\n\
            03000001=2,80,0,01000003,0,0,0,0,AA,148,0,2,0,0,0,0,ZZ\n\
            03000002=1,1,0,0,0,0,0,0,A\n\
            [Units]\n\
            0=USSR,HTNK,256,30,40,64,Guard,02000002,0,-1,0,-1,0,1\n\
            [Infantry]\n\
            0=Guild1,E1,256,12,18,2,Guard,128,02000002,1,-1,0,0,1\n\
            [Structures]\n\
            0=USSR,NACNST,256,50,60,0,02000002,1,1,0,1,0,UPG1,None,None,1,0\n\
            [Aircraft]\n\
            0=Guild1,ORCA,256,22,24,0,Guard,None,0,-1,0,1\n\
            [Terrain]\n\
            33044=TREE01\n\
            [Smudge]\n\
            0=CRAT01,18,29,0\n\
            [CellTags]\n\
            25010=02000001\n";

        let ir = MissionIr::parse_str(map_ini);
        assert_eq!(ir.basic.name, "Mental Omega: Final Dawn");
        assert_eq!(ir.map.theater, TheaterKind::Lunar);
        assert_eq!(
            ir.map.size,
            MapBounds {
                left: 0,
                top: 0,
                width: 120,
                height: 120
            }
        );
        assert_eq!(
            ir.header.starting_waypoints.get(&1),
            Some(&CellCoord::new(15, 20))
        );
        assert_eq!(ir.waypoints.get(&0), Some(&CellCoord::new(10, 25)));
        assert_eq!(ir.waypoints.get(&26), Some(&CellCoord::new(55, 40)));
        assert_eq!(ir.waypoints.get(&701), Some(&CellCoord::new(88, 99)));
        assert!(ir.variable_names.get(&1).is_some_and(|v| v.initial_value));

        // Verify Tag persistence mapping & attachment counts (Unit + Infantry + Structure + Team = 4!)
        let Some(t1) = ir.tags.get("02000001") else {
            panic!("missing tag 1");
        };
        let Some(t2) = ir.tags.get("02000002") else {
            panic!("missing tag 2");
        };
        let Some(t3) = ir.tags.get("02000003") else {
            panic!("missing tag 3");
        };
        assert_eq!(t1.persistence, TriggerPersistence::Volatile);
        assert_eq!(t1.attached_count, 1);
        assert_eq!(t2.persistence, TriggerPersistence::SemiPersistent);
        assert_eq!(t2.attached_count, 4);
        assert_eq!(t3.persistence, TriggerPersistence::Persistent);

        // Verify variable-stride [Events] parsing
        let Some(trig1) = ir.triggers.get("03000001") else {
            panic!("missing trig 1");
        };
        assert_eq!(trig1.events.len(), 3);
        assert_eq!(trig1.events[0].event_type, 13);
        assert_eq!(trig1.events[0].param1, "5");
        assert_eq!(trig1.events[0].param2, None);
        assert_eq!(trig1.events[1].event_type, 60);
        assert_eq!(trig1.events[1].origin, EventOrigin::VanillaOrAres);
        assert_eq!(trig1.events[1].param1, "1");
        assert_eq!(trig1.events[1].param2.as_deref(), Some("CACNST"));
        assert_eq!(trig1.events[2].event_type, 81);
        assert_eq!(trig1.events[2].origin, EventOrigin::Ares);
        assert_eq!(trig1.events[2].param2.as_deref(), Some("FOEHN_MECH"));

        // Verify 8-token [Actions] with base-26 waypoint decoding
        assert_eq!(trig1.actions.len(), 2);
        assert_eq!(trig1.actions[0].action_type, 80);
        assert_eq!(trig1.actions[0].params[0], "01000003");
        assert_eq!(trig1.actions[0].waypoint, Some(26));
        assert_eq!(trig1.actions[1].action_type, 148);
        assert_eq!(trig1.actions[1].origin, ActionOrigin::Ares);
        assert_eq!(trig1.actions[1].waypoint, Some(701));

        let Some(trig3) = ir.triggers.get("03000003") else {
            panic!("missing trig 3");
        };
        assert!(trig3.disabled);
        assert_eq!(trig3.events[0].origin, EventOrigin::Phobos);
        assert_eq!(trig3.events[1].event_type, 86);
        assert_eq!(trig3.events[1].origin, EventOrigin::Ares);

        // Verify Teams, Scripts, TaskForces, and pre-placed objects
        assert_eq!(ir.teams.get("01000003").and_then(|t| t.waypoint), Some(26));
        assert_eq!(ir.units.len(), 1);
        assert_eq!(ir.infantry.len(), 1);
        assert_eq!(ir.structures.len(), 1);
        assert_eq!(ir.structures[0].upgrades, vec!["UPG1"]);
        assert_eq!(ir.aircraft.len(), 1);
        assert_eq!(ir.terrain[0].cell, CellCoord::new(44, 33));
        assert_eq!(ir.smudges[0].cell, CellCoord::new(18, 29));
    }

    #[test]
    fn compiles_large_mental_omega_scale_mission_deterministically() {
        let mut ini = String::from(
            "[Basic]\nName=MO Stress 600 Triggers\nPlayer=Guild1\n\
             [Map]\nSize=0,0,200,200\nLocalSize=2,4,196,192\nTheater=URBAN\n\
             [VariableNames]\n",
        );
        for v in 0..120u16 {
            ini.push_str(&format!("{v}=Var_{v},0\n"));
        }
        ini.push_str("[Waypoints]\n");
        for w in 0..702u16 {
            let packed = i32::from(w % 200) * 1000 + i32::from((w * 7) % 200);
            ini.push_str(&format!("{w}={packed}\n"));
        }
        ini.push_str("[Tags]\n");
        for i in 0..600u32 {
            let pers = i % 3;
            ini.push_str(&format!("T{i:04}={pers},Tag {i},TR{i:04}\n"));
        }
        ini.push_str("[Triggers]\n");
        for i in 0..600u32 {
            ini.push_str(&format!("TR{i:04}=Guild1,<none>,Trig {i},0,1,1,1,0\n"));
        }
        ini.push_str("[Events]\n");
        for i in 0..600u32 {
            if i % 2 == 0 {
                ini.push_str(&format!("TR{i:04}=2,13,0,{i},81,2,1,FOEHN_MECH\n"));
            } else {
                ini.push_str(&format!("TR{i:04}=1,500,2,{},1\n", i % 120));
            }
        }
        ini.push_str("[Actions]\n");
        for i in 0..600u32 {
            let Some(wp_tok) = encode_waypoint_token((i % 702) as u16) else {
                panic!("invalid waypoint index");
            };
            ini.push_str(&format!("TR{i:04}=1,146,0,100,0,0,0,0,{wp_tok}\n"));
        }

        let ir_a = MissionIr::parse_str(&ini);
        let ir_b = MissionIr::parse_str(&ini);
        assert_eq!(ir_a, ir_b);
        assert_eq!(ir_a.variable_names.len(), 120);
        assert_eq!(ir_a.waypoints.len(), 702);
        assert_eq!(ir_a.tags.len(), 600);
        assert_eq!(ir_a.triggers.len(), 600);
        assert_eq!(
            ir_a.triggers
                .get("TR0599")
                .and_then(|t| t.actions.first())
                .and_then(|a| a.waypoint),
            Some(599)
        );
    }
}
