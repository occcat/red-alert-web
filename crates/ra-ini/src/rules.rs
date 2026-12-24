//! 4-Edition (`ra2` / `roc` / `yr` / `mo`) Rules, Art, Tech-Tree Codex, and
//! Runtime Lua Mod DSL compiler.

use std::collections::{BTreeMap, BTreeSet};

use ra_core::{
    EditionId, ModCrateDef, ModSuperWeaponDef, ModUnitDef, ModWarheadDef, ModWeaponDef,
    LEPTONS_PER_CELL,
};
use serde::{Deserialize, Serialize};

use crate::armor::{ArmorRegistry, ArmorTypeId, WarheadVersusTable};
use crate::document::{
    parse_csv_list, parse_ini_i32, parse_scaled_decimal, IniDocument, IniOptions, IniSection,
};

/// Canonical Westwood `ILocomotion` COM CLSIDs mapped to static Rust enums.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LocomotorKind {
    #[default]
    None,
    Drive,
    Hover,
    Tunnel,
    Walk,
    DropPod,
    Fly,
    Teleport,
    Mech,
    Ship,
    Jumpjet,
    Rocket,
    Custom(String),
}

impl LocomotorKind {
    /// Parses either a Westwood COM CLSID (`{4A582741-9839-11d1-B709-00A024DDAFD1}`) or a
    /// human-readable name (`"Drive"`, `"Jumpjet"`, etc., case-insensitive).
    pub fn from_clsid_or_name(raw: &str) -> Self {
        let s = raw.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("none") {
            return Self::None;
        }
        let inner = s
            .strip_prefix('{')
            .and_then(|v| v.strip_suffix('}'))
            .unwrap_or(s)
            .trim();
        let upper = inner.to_ascii_uppercase();
        match upper.as_str() {
            "4A582741-9839-11D1-B709-00A024DDAFD1" | "DRIVE" => Self::Drive,
            "4A582742-9839-11D1-B709-00A024DDAFD1" | "HOVER" => Self::Hover,
            "4A582743-9839-11D1-B709-00A024DDAFD1" | "TUNNEL" => Self::Tunnel,
            "4A582744-9839-11D1-B709-00A024DDAFD1" | "WALK" | "FOOT" => Self::Walk,
            "4A582745-9839-11D1-B709-00A024DDAFD1" | "DROPPOD" => Self::DropPod,
            "4A582746-9839-11D1-B709-00A024DDAFD1" | "FLY" | "AIRCRAFT" => Self::Fly,
            "4A582747-9839-11D1-B709-00A024DDAFD1" | "TELEPORT" | "CHRONO" => Self::Teleport,
            "55D141B8-DB94-11D1-AC98-006008055BB5" | "MECH" | "WALKER" => Self::Mech,
            "2BEA74E1-7CCA-11D3-BE14-00104B62A16C" | "SHIP" | "NAVAL" => Self::Ship,
            "92612C46-F71F-11D1-AC9F-006008055BB5" | "JUMPJET" => Self::Jumpjet,
            "B7B49766-E576-11D3-9BD9-00104B972FE8" | "ROCKET" => Self::Rocket,
            _ => Self::Custom(s.to_owned()),
        }
    }
}

/// Core `[General]` simulation rules compiled to deterministic integers/permille.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneralRules {
    pub build_speed_permille: i32,
    pub veteran_ratio_permille: i32,
    pub veteran_combat_permille: i32,
    pub veteran_speed_permille: i32,
    pub veteran_sight_permille: i32,
    pub veteran_armor_permille: i32,
    pub veteran_rof_permille: i32,
    pub refund_percent_permille: i32,
    pub repair_step: i32,
    pub repair_percent_permille: i32,
    pub crew_escape_permille: i32,
    pub chrono_delay: i32,
    pub chrono_reinf_delay: i32,
    pub paradrop_radius_leptons: i32,
    pub emp_duration: i32,
    pub base_units: Vec<String>,
    pub harvester_units: Vec<String>,
    pub pad_aircraft: Vec<String>,
    pub allied_crew: String,
    pub soviet_crew: String,
    pub third_side_crew: Option<String>,
    pub engineer: String,
    pub technician: String,
}

impl Default for GeneralRules {
    fn default() -> Self {
        Self {
            build_speed_permille: 800,
            veteran_ratio_permille: 3000,
            veteran_combat_permille: 1100,
            veteran_speed_permille: 1200,
            veteran_sight_permille: 1000,
            veteran_armor_permille: 1500,
            veteran_rof_permille: 600,
            refund_percent_permille: 500,
            repair_step: 7,
            repair_percent_permille: 200,
            crew_escape_permille: 500,
            chrono_delay: 60,
            chrono_reinf_delay: 192,
            paradrop_radius_leptons: 5 * LEPTONS_PER_CELL,
            emp_duration: 150,
            base_units: Vec::new(),
            harvester_units: Vec::new(),
            pad_aircraft: Vec::new(),
            allied_crew: String::from("E1"),
            soviet_crew: String::from("E2"),
            third_side_crew: None,
            engineer: String::from("ENGINEER"),
            technician: String::from("E1"),
        }
    }
}

/// Faction side entry from `[Sides]` (supports 2/3/6+ sides: Allied, Soviet, Yuri, Foehn Revolt, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideDef {
    pub id: String,
    pub index: u16,
    pub countries: Vec<String>,
}

/// Playable or non-playable country entry from `[Countries]` + `[<CountryId>]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountryDef {
    pub id: String,
    pub index: u16,
    pub name: String,
    pub ui_name: Option<String>,
    pub side: String,
    pub color: String,
    pub prefix: String,
    pub suffix: String,
    pub multiplay: bool,
    pub multiplay_passive: bool,
    pub smart_ai: bool,
    pub parent_country: Option<String>,
    pub armor_mult_permille: i32,
    pub firepower_mult_permille: i32,
    pub groundspeed_mult_permille: i32,
    pub airspeed_mult_permille: i32,
    pub buildtime_mult_permille: i32,
    pub cost_infantry_mult_permille: i32,
    pub cost_units_mult_permille: i32,
    pub cost_aircraft_mult_permille: i32,
    pub cost_buildings_mult_permille: i32,
    pub veteran_infantry: Vec<String>,
    pub veteran_units: Vec<String>,
    pub veteran_aircraft: Vec<String>,
    /// `true` when this country represents Republic of China's `[Confederation]` China slot override.
    pub is_china_override: bool,
}

/// High-level techno category matching Westwood's 4 buildable type registries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TechnoCategory {
    Infantry,
    Vehicle,
    Aircraft,
    Building,
}

/// Ares / Phobos `Shield.*` rechargeable shield rules on a techno.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AresShieldRules {
    pub strength: i32,
    pub initial_strength: i32,
    pub armor_name: String,
    pub armor: ArmorTypeId,
    pub powered: bool,
    pub respawn: i32,
    pub respawn_rate: i32,
    pub self_healing: i32,
    pub self_healing_rate: i32,
    pub absorb_over_damage: bool,
}

/// Ares / Phobos `AttachEffect.*` buff/debuff rules on a techno, weapon, or warhead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AresAttachEffectRules {
    pub duration: i32,
    pub animation: Option<String>,
    pub speed_mult_permille: i32,
    pub armor_mult_permille: i32,
    pub firepower_mult_permille: i32,
    pub rof_mult_permille: i32,
    pub penetrates_iron_curtain: bool,
    pub discard_on_entry: bool,
    pub cumulative: bool,
    pub force_decloak: bool,
}

/// Ares `EMP.*` resistance and threshold rules on a techno.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AresEmpRules {
    pub immune_to_emp: bool,
    pub threshold: i32,
    pub cap: i32,
    pub duration: i32,
    pub modifier_permille: i32,
}

impl Default for AresEmpRules {
    fn default() -> Self {
        Self {
            immune_to_emp: false,
            threshold: 0,
            cap: -1,
            duration: 0,
            modifier_permille: 1000,
        }
    }
}

/// Compiled Infantry / Vehicle / Aircraft / Building rules entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TechnoRules {
    pub id: String,
    pub category: TechnoCategory,
    pub name: String,
    pub ui_name: Option<String>,
    pub image: String,
    pub cost: i32,
    pub soylent: Option<i32>,
    pub strength: i32,
    pub armor_name: String,
    pub armor: ArmorTypeId,
    pub speed: i32,
    pub sight: i32,
    pub rot: i32,
    pub points: i32,
    pub tech_level: i32,
    pub locomotor: LocomotorKind,
    pub primary: Option<String>,
    pub secondary: Option<String>,
    pub elite_primary: Option<String>,
    pub elite_secondary: Option<String>,
    pub occupy_weapon: Option<String>,
    pub elite_occupy_weapon: Option<String>,
    pub prerequisites: Vec<String>,
    pub owners: Vec<String>,
    pub required_houses: Vec<String>,
    pub forbidden_houses: Vec<String>,
    pub power: i32,
    pub refinery: bool,
    pub harvester: bool,
    pub resource_gatherer: bool,
    pub resource_destination: bool,
    pub storage: i32,
    pub mind_control: bool,
    pub immune_to_psionics: bool,
    pub bunkerable: bool,
    pub open_topped: bool,
    pub can_occupy_fire: bool,
    pub passengers: u8,
    pub grinder: bool,
    pub construction_yard: bool,
    pub factory: Option<String>,
    pub super_weapon: Option<String>,
    pub super_weapon2: Option<String>,
    pub build_limit: i32,
    pub trainable: bool,
    pub deploy_to: Option<String>,
    pub undeploys_into: Option<String>,
    pub crusher: bool,
    pub crushable: bool,
    pub amphibious: bool,
    pub teleporter: bool,
    pub cloakable: bool,
    pub sensors: bool,
    pub sensors_sight: i32,
    pub drainable: bool,
    pub shield: Option<AresShieldRules>,
    pub attach_effect: Option<AresAttachEffectRules>,
    pub emp: AresEmpRules,
    pub can_be_reversed: bool,
    pub reverse_engineers: Vec<String>,
    pub bounty: bool,
    pub bounty_value: i32,
    pub chronoshift_allow: bool,
    pub protected_driver: bool,
    pub vehicle_thief_allowed: bool,
    pub immune_to_abduction: bool,
    pub convert_deploy: Option<String>,
    pub initial_payload_types: Vec<String>,
    pub initial_payload_nums: Vec<u32>,
    pub is_mod_injected: bool,
}

/// Compiled weapon definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponRules {
    pub id: String,
    pub damage: i32,
    pub rof: u16,
    pub range_leptons: i32,
    pub minimum_range_leptons: i32,
    pub speed: i32,
    pub burst: u8,
    pub warhead: String,
    pub projectile: String,
    pub anim: Vec<String>,
    pub report: Vec<String>,
    pub bright: bool,
    pub is_laser: bool,
    pub is_electric_bolt: bool,
    pub is_sonic: bool,
    pub is_rad_beam: bool,
    pub omni_fire: bool,
    pub limbo_launch: bool,
    pub suicide: bool,
    pub area_fire: bool,
    pub decloak_to_fire: bool,
    pub attach_effect: Option<AresAttachEffectRules>,
    pub is_mod_injected: bool,
}

/// Compiled warhead definition including dynamic Ares `Versus.<Armor>` table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarheadRules {
    pub id: String,
    pub cell_spread_leptons: i32,
    pub percent_at_max_permille: u16,
    pub versus: WarheadVersusTable,
    pub inf_death: u8,
    pub prone_damage_permille: u16,
    pub wall: bool,
    pub wood: bool,
    pub tiberium: bool,
    pub conventional: bool,
    pub bullets: bool,
    pub sonic: bool,
    pub temporal: bool,
    pub mind_control: bool,
    pub emp_duration: i32,
    pub emp_cap: i32,
    pub radiation_level: i32,
    pub penetrates_bunker: bool,
    pub affects_allies: bool,
    pub affects_enemies: bool,
    pub causes_genetic_mutation: bool,
    pub attach_effect: Option<AresAttachEffectRules>,
    pub anim_list: Vec<String>,
    pub is_mod_injected: bool,
}

/// Complete superweapon handler taxonomy covering vanilla RA2 (7), YR (12),
/// and all 19 Ares `Type=` handlers used across Mental Omega's 135 superweapons.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SuperWeaponType {
    Nuke,
    IronCurtain,
    LightningStorm,
    ChronoSphere,
    ChronoWarp,
    ParaDrop,
    AmerParaDrop,
    PsychicDominator,
    PsychicReveal,
    ForceShield,
    GeneticMutator,
    SpyPlane,
    UnitDelivery,
    GenericWarhead,
    EMPulse,
    HunterSeeker,
    DropPod,
    Battery,
    SonarPulse,
    Firestorm,
    Custom(String),
}

impl SuperWeaponType {
    /// Parses any Westwood RA2/YR/Ares `Type=` superweapon handler string.
    pub fn from_ini_str(raw: &str) -> Self {
        let s = raw.trim();
        let lower = s.to_ascii_lowercase();
        match lower.as_str() {
            "nuke" | "multimissile" => Self::Nuke,
            "ironcurtain" => Self::IronCurtain,
            "lightningstorm" => Self::LightningStorm,
            "chronosphere" => Self::ChronoSphere,
            "chronowarp" => Self::ChronoWarp,
            "paradrop" => Self::ParaDrop,
            "amerparadrop" => Self::AmerParaDrop,
            "psychicdominator" => Self::PsychicDominator,
            "psychicreveal" => Self::PsychicReveal,
            "forceshield" => Self::ForceShield,
            "geneticmutator" | "geneticconverter" => Self::GeneticMutator,
            "spyplane" => Self::SpyPlane,
            "unitdelivery" => Self::UnitDelivery,
            "genericwarhead" => Self::GenericWarhead,
            "empulse" => Self::EMPulse,
            "hunterseeker" => Self::HunterSeeker,
            "droppod" => Self::DropPod,
            "battery" => Self::Battery,
            "sonarpulse" => Self::SonarPulse,
            "firestorm" => Self::Firestorm,
            _ => Self::Custom(s.to_owned()),
        }
    }
}

/// Compiled superweapon definition from `[SuperWeaponTypes]` or Lua `ModSuperWeaponDef`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperWeaponRules {
    pub id: String,
    pub name: String,
    pub ui_name: Option<String>,
    pub sw_type: SuperWeaponType,
    /// Recharge duration in deterministic seconds.
    pub recharge_seconds: u32,
    /// Recharge duration in canonical 15Hz Westwood logic ticks (`recharge_seconds * 15`).
    pub recharge_ticks_15hz: u32,
    pub is_powered: bool,
    pub disableable_from_shell: bool,
    pub show_timer: bool,
    pub sidebar_image: Option<String>,
    pub cameo_pcx: Option<String>,
    pub action: Option<String>,
    pub weapon_type: Option<String>,
    pub deliver_types: Vec<String>,
    pub range_leptons: i32,
    pub money_amount: i32,
    pub sw_create_radar_event: bool,
    pub sw_fire_into_shroud: bool,
    pub sw_ai_targeting: Option<String>,
    pub sw_inhibitors: Vec<String>,
    pub sw_warhead: Option<String>,
    pub sw_damage: i32,
    pub is_mod_injected: bool,
}

/// Compiled crate / pickup definition (from `[Powerups]` or Lua `ModCrateDef`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrateRules {
    pub id: String,
    pub display_name: String,
    pub weight: u16,
    pub art_image: Option<String>,
    pub is_mod_injected: bool,
}

/// Single frame span inside a Westwood `[Sequence]` definition (`Start,Count,FacingStride`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeqSpan {
    pub start: u16,
    pub count: u16,
    pub facing_stride: u16,
}

/// Compiled Westwood 8-direction infantry `.SHP` animation sequence (`[GSequence]`, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfantrySequence {
    pub ready: SeqSpan,
    pub guard: SeqSpan,
    pub walk: SeqSpan,
    pub prone: SeqSpan,
    pub crawl: SeqSpan,
    pub fire_up: SeqSpan,
    pub fire_prone: SeqSpan,
    pub down: SeqSpan,
    pub up: SeqSpan,
    pub deployed: SeqSpan,
    pub deployed_fire: SeqSpan,
    pub die1: SeqSpan,
    pub die2: SeqSpan,
}

impl Default for InfantrySequence {
    /// Standard Westwood 8-direction infantry `.SHP` layout fallback when a custom sequence is absent.
    fn default() -> Self {
        Self {
            ready: SeqSpan {
                start: 0,
                count: 1,
                facing_stride: 1,
            },
            guard: SeqSpan {
                start: 0,
                count: 1,
                facing_stride: 1,
            },
            walk: SeqSpan {
                start: 8,
                count: 6,
                facing_stride: 6,
            },
            prone: SeqSpan {
                start: 86,
                count: 1,
                facing_stride: 6,
            },
            crawl: SeqSpan {
                start: 86,
                count: 6,
                facing_stride: 6,
            },
            fire_up: SeqSpan {
                start: 86,
                count: 6,
                facing_stride: 6,
            },
            fire_prone: SeqSpan {
                start: 86,
                count: 6,
                facing_stride: 6,
            },
            down: SeqSpan {
                start: 86,
                count: 2,
                facing_stride: 2,
            },
            up: SeqSpan {
                start: 86,
                count: 2,
                facing_stride: 2,
            },
            deployed: SeqSpan {
                start: 164,
                count: 1,
                facing_stride: 0,
            },
            deployed_fire: SeqSpan {
                start: 165,
                count: 6,
                facing_stride: 6,
            },
            die1: SeqSpan {
                start: 134,
                count: 15,
                facing_stride: 0,
            },
            die2: SeqSpan {
                start: 149,
                count: 15,
                facing_stride: 0,
            },
        }
    }
}

/// Compiled `art*.ini` entry (`Image`, `Voxel`, `Cameo`, `Foundation`, `Sequence`, animations, FLHs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtEntry {
    pub id: String,
    pub image: String,
    pub voxel: bool,
    pub cameo: Option<String>,
    pub cameo_pcx: Option<String>,
    pub alt_cameo: Option<String>,
    pub foundation: (u8, u8),
    pub sequence: Option<String>,
    pub remapable: bool,
    pub new_theater: bool,
    pub shadow: bool,
    pub primary_fire_flh: Option<(i32, i32, i32)>,
    pub secondary_fire_flh: Option<(i32, i32, i32)>,
    pub turret_offset: i32,
    pub active_anims: Vec<String>,
    pub turret_anim: Option<String>,
}

/// Fully resolved art binding following Westwood's `techno.id -> techno.image -> art.image` chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedArt {
    pub image: String,
    pub voxel: bool,
    pub cameo: Option<String>,
    pub cameo_pcx: Option<String>,
    pub alt_cameo: Option<String>,
    pub foundation: (u8, u8),
    pub sequence: Option<String>,
    pub remapable: bool,
    pub new_theater: bool,
    pub shadow: bool,
    pub turret_offset: i32,
    pub active_anims: Vec<String>,
    pub turret_anim: Option<String>,
}

/// Registry of compiled `art.ini` / `artmd.ini` / `artmo.ini` visual bindings and infantry sequences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtRegistry {
    entries: BTreeMap<String, ArtEntry>,
    pub sequences: BTreeMap<String, InfantrySequence>,
}

impl ArtRegistry {
    /// Compiles an `art*.ini` [`IniDocument`] (resolving `[Child]:[Base]` inheritance automatically).
    pub fn compile(doc: &IniDocument) -> Self {
        let mut resolved = doc.clone();
        let _ = resolved.resolve_inheritance(&IniOptions::default());
        let mut entries = BTreeMap::new();
        let mut sequences = BTreeMap::new();
        for sec in resolved.sections() {
            let key = sec.name.to_ascii_lowercase();
            let image = sec
                .get("Image")
                .filter(|s| !s.is_empty())
                .unwrap_or(&sec.name)
                .to_owned();
            let foundation = sec
                .get("Foundation")
                .map(parse_foundation)
                .unwrap_or((1, 1));
            let mut active_anims = Vec::new();
            for anim_key in [
                "ActiveAnim",
                "ActiveAnimTwo",
                "ActiveAnimThree",
                "ActiveAnimFour",
                "IdleAnim",
                "SuperAnim",
            ] {
                if let Some(val) = non_empty_opt(sec.get(anim_key)) {
                    if !active_anims
                        .iter()
                        .any(|existing: &String| existing.eq_ignore_ascii_case(&val))
                    {
                        active_anims.push(val);
                    }
                }
            }
            let turret_anim =
                non_empty_opt(sec.get("TurretAnim")).or_else(|| non_empty_opt(sec.get("Anim")));
            let entry = ArtEntry {
                id: sec.name.clone(),
                image,
                voxel: sec.get_bool("Voxel").unwrap_or(false),
                cameo: non_empty_opt(sec.get("Cameo")),
                cameo_pcx: non_empty_opt(sec.get("CameoPCX")),
                alt_cameo: non_empty_opt(sec.get("AltCameo")),
                foundation,
                sequence: non_empty_opt(sec.get("Sequence")),
                remapable: sec.get_bool("Remapable").unwrap_or(true),
                new_theater: sec.get_bool("NewTheater").unwrap_or(false),
                shadow: sec.get_bool("Shadow").unwrap_or(true),
                primary_fire_flh: sec.get("PrimaryFireFLH").and_then(parse_i32_triple),
                secondary_fire_flh: sec.get("SecondaryFireFLH").and_then(parse_i32_triple),
                turret_offset: sec.get_i32("TurretOffset").unwrap_or(0),
                active_anims,
                turret_anim,
            };
            entries.insert(key.clone(), entry);

            if let (Some(ready_raw), Some(walk_raw)) = (sec.get("Ready"), sec.get("Walk")) {
                if let (Some(ready), Some(walk)) =
                    (parse_seq_span(ready_raw), parse_seq_span(walk_raw))
                {
                    let def = InfantrySequence::default();
                    let guard = sec.get("Guard").and_then(parse_seq_span).unwrap_or(ready);
                    let crawl = sec.get("Crawl").and_then(parse_seq_span).unwrap_or(walk);
                    let prone = sec
                        .get("Prone")
                        .and_then(parse_seq_span)
                        .unwrap_or(SeqSpan {
                            start: crawl.start,
                            count: 1,
                            facing_stride: crawl.facing_stride,
                        });
                    let fire_up = sec
                        .get("FireUp")
                        .and_then(parse_seq_span)
                        .unwrap_or(def.fire_up);
                    let fire_prone = sec
                        .get("FireProne")
                        .and_then(parse_seq_span)
                        .unwrap_or(fire_up);
                    let down = sec.get("Down").and_then(parse_seq_span).unwrap_or(def.down);
                    let up = sec.get("Up").and_then(parse_seq_span).unwrap_or(def.up);
                    let deployed = sec
                        .get("Deployed")
                        .and_then(parse_seq_span)
                        .unwrap_or(ready);
                    let deployed_fire = sec
                        .get("DeployedFire")
                        .and_then(parse_seq_span)
                        .unwrap_or(fire_up);
                    let die1 = sec.get("Die1").and_then(parse_seq_span).unwrap_or(def.die1);
                    let die2 = sec.get("Die2").and_then(parse_seq_span).unwrap_or(def.die2);
                    sequences.insert(
                        key,
                        InfantrySequence {
                            ready,
                            guard,
                            walk,
                            prone,
                            crawl,
                            fire_up,
                            fire_prone,
                            down,
                            up,
                            deployed,
                            deployed_fire,
                            die1,
                            die2,
                        },
                    );
                }
            }
        }
        Self { entries, sequences }
    }

    /// Looks up an art entry by case-insensitive section ID.
    #[inline]
    pub fn get(&self, id: &str) -> Option<&ArtEntry> {
        self.entries.get(&id.to_ascii_lowercase())
    }

    /// Looks up an infantry animation sequence by case-insensitive section name.
    #[inline]
    pub fn sequence(&self, name: &str) -> Option<&InfantrySequence> {
        self.sequences.get(&name.to_ascii_lowercase())
    }

    /// Resolves authentic Westwood art indirection (`techno.image` first, then `techno.id`,
    /// then chained `art_entry.image`) so e.g. RA2 `[MTNK]` (`Image=GTNK`) resolves `[GTNK]`
    /// while `[APOC]` (`Image=MTNK`) resolves `[MTNK]` without cross-talk.
    pub fn resolve_for_techno(&self, techno: &TechnoRules) -> ResolvedArt {
        let primary = self.get(&techno.image).or_else(|| self.get(&techno.id));
        let Some(p) = primary else {
            return ResolvedArt {
                image: techno.image.clone(),
                voxel: false,
                cameo: None,
                cameo_pcx: None,
                alt_cameo: None,
                foundation: (1, 1),
                sequence: None,
                remapable: true,
                new_theater: false,
                shadow: true,
                turret_offset: 0,
                active_anims: Vec::new(),
                turret_anim: None,
            };
        };

        let chained = if !p.image.eq_ignore_ascii_case(&p.id) {
            self.get(&p.image)
        } else {
            None
        };
        let final_image = chained
            .map(|c| c.image.clone())
            .unwrap_or_else(|| p.image.clone());
        let foundation = if p.foundation != (1, 1) {
            p.foundation
        } else {
            chained.map_or((1, 1), |c| c.foundation)
        };
        let active_anims = if !p.active_anims.is_empty() {
            p.active_anims.clone()
        } else {
            chained.map_or_else(Vec::new, |c| c.active_anims.clone())
        };

        ResolvedArt {
            image: final_image,
            voxel: p.voxel || chained.is_some_and(|c| c.voxel),
            cameo: p
                .cameo
                .clone()
                .or_else(|| chained.and_then(|c| c.cameo.clone())),
            cameo_pcx: p
                .cameo_pcx
                .clone()
                .or_else(|| chained.and_then(|c| c.cameo_pcx.clone())),
            alt_cameo: p
                .alt_cameo
                .clone()
                .or_else(|| chained.and_then(|c| c.alt_cameo.clone())),
            foundation,
            sequence: p
                .sequence
                .clone()
                .or_else(|| chained.and_then(|c| c.sequence.clone())),
            remapable: p.remapable,
            new_theater: p.new_theater || chained.is_some_and(|c| c.new_theater),
            shadow: p.shadow,
            turret_offset: if p.turret_offset != 0 {
                p.turret_offset
            } else {
                chained.map_or(0, |c| c.turret_offset)
            },
            active_anims,
            turret_anim: p
                .turret_anim
                .clone()
                .or_else(|| chained.and_then(|c| c.turret_anim.clone())),
        }
    }

    /// Resolves an art entry by raw ID when no [`TechnoRules`] entry is available.
    pub fn resolve_by_id(&self, id: &str) -> ResolvedArt {
        let Some(p) = self.get(id) else {
            return ResolvedArt {
                image: id.to_owned(),
                voxel: false,
                cameo: None,
                cameo_pcx: None,
                alt_cameo: None,
                foundation: (1, 1),
                sequence: None,
                remapable: true,
                new_theater: false,
                shadow: true,
                turret_offset: 0,
                active_anims: Vec::new(),
                turret_anim: None,
            };
        };
        let chained = if !p.image.eq_ignore_ascii_case(&p.id) {
            self.get(&p.image)
        } else {
            None
        };
        ResolvedArt {
            image: chained
                .map(|c| c.image.clone())
                .unwrap_or_else(|| p.image.clone()),
            voxel: p.voxel || chained.is_some_and(|c| c.voxel),
            cameo: p
                .cameo
                .clone()
                .or_else(|| chained.and_then(|c| c.cameo.clone())),
            cameo_pcx: p
                .cameo_pcx
                .clone()
                .or_else(|| chained.and_then(|c| c.cameo_pcx.clone())),
            alt_cameo: p
                .alt_cameo
                .clone()
                .or_else(|| chained.and_then(|c| c.alt_cameo.clone())),
            foundation: if p.foundation != (1, 1) {
                p.foundation
            } else {
                chained.map_or((1, 1), |c| c.foundation)
            },
            sequence: p
                .sequence
                .clone()
                .or_else(|| chained.and_then(|c| c.sequence.clone())),
            remapable: p.remapable,
            new_theater: p.new_theater || chained.is_some_and(|c| c.new_theater),
            shadow: p.shadow,
            turret_offset: if p.turret_offset != 0 {
                p.turret_offset
            } else {
                chained.map_or(0, |c| c.turret_offset)
            },
            active_anims: if !p.active_anims.is_empty() {
                p.active_anims.clone()
            } else {
                chained.map_or_else(Vec::new, |c| c.active_anims.clone())
            },
            turret_anim: p
                .turret_anim
                .clone()
                .or_else(|| chained.and_then(|c| c.turret_anim.clone())),
        }
    }

    /// Inserts or replaces an art entry (e.g., from a runtime Lua mod unit).
    pub fn insert(&mut self, entry: ArtEntry) {
        self.entries.insert(entry.id.to_ascii_lowercase(), entry);
    }

    /// Number of compiled art sections.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no art entries exist.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Complete compiled multi-edition rules registry (`ra2` / `roc` / `yr` / `mo`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesRegistry {
    pub edition: EditionId,
    pub general: GeneralRules,
    pub sides: Vec<SideDef>,
    side_index: BTreeMap<String, usize>,
    pub country_order: Vec<String>,
    pub countries: BTreeMap<String, CountryDef>,
    pub armors: ArmorRegistry,
    pub infantry_ids: Vec<String>,
    pub vehicle_ids: Vec<String>,
    pub aircraft_ids: Vec<String>,
    pub building_ids: Vec<String>,
    pub technos: BTreeMap<String, TechnoRules>,
    pub weapons: BTreeMap<String, WeaponRules>,
    pub warheads: BTreeMap<String, WarheadRules>,
    pub superweapon_order: Vec<String>,
    pub superweapons: BTreeMap<String, SuperWeaponRules>,
    pub crates: BTreeMap<String, CrateRules>,
}

impl RulesRegistry {
    /// Compiles a resolved (or raw, auto-inheriting) [`IniDocument`] into a [`RulesRegistry`].
    pub fn compile(edition: EditionId, doc: &IniDocument) -> Self {
        let mut resolved = doc.clone();
        let _ = resolved.resolve_inheritance(&IniOptions::default());

        let general = compile_general(&resolved);
        let (sides, side_index) = compile_sides(&resolved);
        let mut armors = ArmorRegistry::new();
        armors.compile_from_ini(&resolved);

        let (country_order, mut countries) = compile_countries(edition, &resolved, &sides);

        let mut infantry_ids = Vec::new();
        let mut vehicle_ids = Vec::new();
        let mut aircraft_ids = Vec::new();
        let mut building_ids = Vec::new();
        let mut technos: BTreeMap<String, TechnoRules> = BTreeMap::new();
        let mut referenced_weapons: BTreeSet<String> = BTreeSet::new();

        for (list_sec, category, id_bucket) in [
            ("InfantryTypes", TechnoCategory::Infantry, &mut infantry_ids),
            ("VehicleTypes", TechnoCategory::Vehicle, &mut vehicle_ids),
            ("AircraftTypes", TechnoCategory::Aircraft, &mut aircraft_ids),
            ("BuildingTypes", TechnoCategory::Building, &mut building_ids),
        ] {
            let mut seen = BTreeSet::new();
            for raw_id in resolved.section_values(list_sec) {
                let norm = raw_id.to_ascii_lowercase();
                if !seen.insert(norm.clone()) {
                    continue;
                }
                id_bucket.push(raw_id.clone());
                let rules = compile_techno(&raw_id, category, &resolved, &mut armors);
                for w in [
                    &rules.primary,
                    &rules.secondary,
                    &rules.elite_primary,
                    &rules.elite_secondary,
                    &rules.occupy_weapon,
                    &rules.elite_occupy_weapon,
                ]
                .into_iter()
                .flatten()
                {
                    referenced_weapons.insert(w.clone());
                }
                technos.insert(norm, rules);
            }
        }

        // Detect Republic of China `[Confederation]` China slot override via edition or signature units.
        if let Some(confed) = countries.get_mut("confederation") {
            let has_roc_signature_units = technos.values().any(|t| {
                matches!(
                    t.id.to_ascii_uppercase().as_str(),
                    "CACNST" | "PLA" | "CMCV" | "J10"
                ) && t
                    .owners
                    .iter()
                    .any(|o| o.eq_ignore_ascii_case("Confederation"))
            });
            if edition == EditionId::Roc || has_roc_signature_units {
                confed.is_china_override = true;
            }
        }

        // Compile `[SuperWeaponTypes]`
        let mut superweapon_order = Vec::new();
        let mut superweapons = BTreeMap::new();
        let mut seen_sw = BTreeSet::new();
        for raw_id in resolved.section_values("SuperWeaponTypes") {
            let norm = raw_id.to_ascii_lowercase();
            if !seen_sw.insert(norm.clone()) {
                continue;
            }
            superweapon_order.push(raw_id.clone());
            let sw = compile_superweapon(&raw_id, &resolved);
            if let Some(ref w) = sw.weapon_type {
                referenced_weapons.insert(w.clone());
            }
            superweapons.insert(norm, sw);
        }

        // Compile weapons referenced by technos/superweapons plus any explicit weapon-like sections.
        let mut weapons: BTreeMap<String, WeaponRules> = BTreeMap::new();
        let mut referenced_warheads: BTreeSet<String> = BTreeSet::new();
        for w_id in &referenced_weapons {
            if let Some(sec) = resolved.section(w_id) {
                let w = compile_weapon(&sec.name, sec);
                if !w.warhead.is_empty() {
                    referenced_warheads.insert(w.warhead.clone());
                }
                weapons.insert(w_id.to_ascii_lowercase(), w);
            }
        }

        // Compile `[Warheads]` plus any warhead referenced by weapons or superweapons.
        let mut warheads: BTreeMap<String, WarheadRules> = BTreeMap::new();
        let mut warhead_ids: Vec<String> = resolved.section_values("Warheads");
        for wh in &referenced_warheads {
            warhead_ids.push(wh.clone());
        }
        for sw in superweapons.values() {
            if let Some(ref wh) = sw.sw_warhead {
                warhead_ids.push(wh.clone());
            }
        }
        let mut seen_wh = BTreeSet::new();
        for wh_id in warhead_ids {
            let norm = wh_id.to_ascii_lowercase();
            if !seen_wh.insert(norm.clone()) {
                continue;
            }
            let wh = compile_warhead(&wh_id, &resolved, &mut armors);
            warheads.insert(norm, wh);
        }

        // Compile `[Powerups]` crate table if present.
        let crates = compile_crates(&resolved);

        Self {
            edition,
            general,
            sides,
            side_index,
            country_order,
            countries,
            armors,
            infantry_ids,
            vehicle_ids,
            aircraft_ids,
            building_ids,
            technos,
            weapons,
            warheads,
            superweapon_order,
            superweapons,
            crates,
        }
    }

    /// Looks up a side definition by case-insensitive ID.
    #[inline]
    pub fn side(&self, id: &str) -> Option<&SideDef> {
        let &idx = self.side_index.get(&id.to_ascii_lowercase())?;
        self.sides.get(idx)
    }

    /// Resolves which side owns `country_id` (case-insensitive).
    pub fn side_of_country(&self, country_id: &str) -> Option<&SideDef> {
        if let Some(country) = self.country(country_id) {
            if let Some(side) = self.side(&country.side) {
                return Some(side);
            }
        }
        self.sides.iter().find(|side| {
            side.countries
                .iter()
                .any(|c| c.eq_ignore_ascii_case(country_id))
        })
    }

    /// Looks up a country definition by case-insensitive ID.
    #[inline]
    pub fn country(&self, id: &str) -> Option<&CountryDef> {
        self.countries.get(&id.to_ascii_lowercase())
    }

    /// Looks up a techno (infantry/vehicle/aircraft/building) by case-insensitive ID.
    #[inline]
    pub fn techno(&self, id: &str) -> Option<&TechnoRules> {
        self.technos.get(&id.to_ascii_lowercase())
    }

    /// Looks up a weapon definition by case-insensitive ID.
    #[inline]
    pub fn weapon(&self, id: &str) -> Option<&WeaponRules> {
        self.weapons.get(&id.to_ascii_lowercase())
    }

    /// Looks up a warhead definition by case-insensitive ID.
    #[inline]
    pub fn warhead(&self, id: &str) -> Option<&WarheadRules> {
        self.warheads.get(&id.to_ascii_lowercase())
    }

    /// Looks up a superweapon definition by case-insensitive ID.
    #[inline]
    pub fn superweapon(&self, id: &str) -> Option<&SuperWeaponRules> {
        self.superweapons.get(&id.to_ascii_lowercase())
    }

    /// Looks up a crate definition by case-insensitive ID.
    #[inline]
    pub fn crate_def(&self, id: &str) -> Option<&CrateRules> {
        self.crates.get(&id.to_ascii_lowercase())
    }

    /// Computes deterministic warhead damage permille against `armor_name` (supports 200+ armors).
    pub fn warhead_versus_permille(&self, warhead_id: &str, armor_name: &str) -> u16 {
        let Some(wh) = self.warhead(warhead_id) else {
            return 1000;
        };
        let Some(armor_id) = self.armors.get_id(armor_name) else {
            return 1000;
        };
        wh.versus.multiplier_permille(armor_id, &self.armors)
    }

    /// Injects a runtime Lua [`ModUnitDef`] from `ra_core::contracts` into this registry.
    pub fn inject_mod_unit(&mut self, def: &ModUnitDef) {
        let armor_id = self.armors.intern(&def.armor);
        let loco = LocomotorKind::from_clsid_or_name(&def.locomotor);
        let category = match loco {
            LocomotorKind::Walk => TechnoCategory::Infantry,
            LocomotorKind::Fly | LocomotorKind::Rocket => TechnoCategory::Aircraft,
            LocomotorKind::None => TechnoCategory::Building,
            _ => TechnoCategory::Vehicle,
        };
        let shield = if def.shield_strength > 0 {
            Some(AresShieldRules {
                strength: def.shield_strength,
                initial_strength: def.shield_strength,
                armor_name: def.armor.clone(),
                armor: armor_id,
                powered: false,
                respawn: 0,
                respawn_rate: 0,
                self_healing: 0,
                self_healing_rate: 0,
                absorb_over_damage: false,
            })
        } else {
            None
        };
        let image = def
            .art_image
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| def.id.clone());

        let rules = TechnoRules {
            id: def.id.clone(),
            category,
            name: def.display_name.clone(),
            ui_name: None,
            image,
            cost: def.cost,
            soylent: Some(def.cost / 2),
            strength: def.strength,
            armor_name: def.armor.clone(),
            armor: armor_id,
            speed: def.speed,
            sight: 6,
            rot: 5,
            points: (def.cost / 100).max(1),
            tech_level: 1,
            locomotor: loco,
            primary: def.primary_weapon.clone(),
            secondary: def.secondary_weapon.clone(),
            elite_primary: None,
            elite_secondary: None,
            occupy_weapon: None,
            elite_occupy_weapon: None,
            prerequisites: Vec::new(),
            owners: self.country_order.clone(),
            required_houses: Vec::new(),
            forbidden_houses: Vec::new(),
            power: 0,
            refinery: false,
            harvester: false,
            resource_gatherer: false,
            resource_destination: false,
            storage: 0,
            mind_control: false,
            immune_to_psionics: false,
            bunkerable: false,
            open_topped: false,
            can_occupy_fire: false,
            passengers: 0,
            grinder: false,
            construction_yard: false,
            factory: None,
            super_weapon: None,
            super_weapon2: None,
            build_limit: 0,
            trainable: true,
            deploy_to: None,
            undeploys_into: None,
            crusher: false,
            crushable: category == TechnoCategory::Infantry,
            amphibious: false,
            teleporter: false,
            cloakable: false,
            sensors: false,
            sensors_sight: 0,
            drainable: false,
            shield,
            attach_effect: None,
            emp: AresEmpRules::default(),
            can_be_reversed: false,
            reverse_engineers: Vec::new(),
            bounty: false,
            bounty_value: 0,
            chronoshift_allow: true,
            protected_driver: false,
            vehicle_thief_allowed: false,
            immune_to_abduction: false,
            convert_deploy: None,
            initial_payload_types: Vec::new(),
            initial_payload_nums: Vec::new(),
            is_mod_injected: true,
        };

        let norm = def.id.to_ascii_lowercase();
        let is_new = !self.technos.contains_key(&norm);
        self.technos.insert(norm, rules);
        if is_new {
            match category {
                TechnoCategory::Infantry => self.infantry_ids.push(def.id.clone()),
                TechnoCategory::Vehicle => self.vehicle_ids.push(def.id.clone()),
                TechnoCategory::Aircraft => self.aircraft_ids.push(def.id.clone()),
                TechnoCategory::Building => self.building_ids.push(def.id.clone()),
            }
        }
    }

    /// Injects a runtime Lua [`ModWeaponDef`] from `ra_core::contracts`.
    pub fn inject_mod_weapon(&mut self, def: &ModWeaponDef) {
        let rules = WeaponRules {
            id: def.id.clone(),
            damage: def.damage,
            rof: def.rof_ticks,
            range_leptons: def.range_leptons,
            minimum_range_leptons: 0,
            speed: 100,
            burst: def.burst.max(1),
            warhead: def.warhead.clone(),
            projectile: def.projectile.clone(),
            anim: Vec::new(),
            report: Vec::new(),
            bright: false,
            is_laser: false,
            is_electric_bolt: false,
            is_sonic: false,
            is_rad_beam: false,
            omni_fire: false,
            limbo_launch: false,
            suicide: false,
            area_fire: false,
            decloak_to_fire: true,
            attach_effect: None,
            is_mod_injected: true,
        };
        self.weapons.insert(def.id.to_ascii_lowercase(), rules);
    }

    /// Injects a runtime Lua [`ModWarheadDef`] from `ra_core::contracts`, interning any new armors.
    pub fn inject_mod_warhead(&mut self, def: &ModWarheadDef) {
        let mut versus = WarheadVersusTable::default();
        for (armor_name, permille) in &def.verses_permille {
            let armor_id = self.armors.intern(armor_name);
            versus.set_override(armor_id, *permille);
        }
        let rules = WarheadRules {
            id: def.id.clone(),
            cell_spread_leptons: def.cell_spread_leptons,
            percent_at_max_permille: 500,
            versus,
            inf_death: 1,
            prone_damage_permille: 1000,
            wall: false,
            wood: false,
            tiberium: false,
            conventional: true,
            bullets: false,
            sonic: false,
            temporal: false,
            mind_control: def.mind_control,
            emp_duration: i32::from(def.emp_ticks),
            emp_cap: -1,
            radiation_level: 0,
            penetrates_bunker: false,
            affects_allies: true,
            affects_enemies: true,
            causes_genetic_mutation: false,
            attach_effect: None,
            anim_list: Vec::new(),
            is_mod_injected: true,
        };
        self.warheads.insert(def.id.to_ascii_lowercase(), rules);
    }

    /// Injects a runtime Lua [`ModCrateDef`] from `ra_core::contracts`.
    pub fn inject_mod_crate(&mut self, def: &ModCrateDef) {
        let rules = CrateRules {
            id: def.id.clone(),
            display_name: def.display_name.clone(),
            weight: def.weight,
            art_image: def.art_image.clone(),
            is_mod_injected: true,
        };
        self.crates.insert(def.id.to_ascii_lowercase(), rules);
    }

    /// Injects a runtime Lua [`ModSuperWeaponDef`] from `ra_core::contracts`.
    pub fn inject_mod_superweapon(&mut self, def: &ModSuperWeaponDef) {
        let norm = def.id.to_ascii_lowercase();
        let is_new = !self.superweapons.contains_key(&norm);
        let rules = SuperWeaponRules {
            id: def.id.clone(),
            name: def.display_name.clone(),
            ui_name: None,
            sw_type: SuperWeaponType::from_ini_str(&def.sw_type),
            recharge_seconds: def.recharge_ticks / 15,
            recharge_ticks_15hz: def.recharge_ticks,
            is_powered: false,
            disableable_from_shell: true,
            show_timer: true,
            sidebar_image: def.cameo_image.clone(),
            cameo_pcx: None,
            action: None,
            weapon_type: None,
            deliver_types: Vec::new(),
            range_leptons: 0,
            money_amount: 0,
            sw_create_radar_event: true,
            sw_fire_into_shroud: true,
            sw_ai_targeting: None,
            sw_inhibitors: Vec::new(),
            sw_warhead: None,
            sw_damage: 0,
            is_mod_injected: true,
        };
        self.superweapons.insert(norm, rules);
        if is_new {
            self.superweapon_order.push(def.id.clone());
        }
    }

    /// Builds a searchable [`CodexCatalog`] combining rules, optional art entries, and a CSF
    /// string-table resolver closure (`csf_lookup(ui_name_key) -> Option<&str>`).
    pub fn build_codex<'a, F>(&self, art: Option<&ArtRegistry>, csf_lookup: F) -> CodexCatalog
    where
        F: Fn(&str) -> Option<&'a str>,
    {
        let mut entries = Vec::new();

        for (ids, kind) in [
            (&self.infantry_ids, CodexKind::Infantry),
            (&self.vehicle_ids, CodexKind::Vehicle),
            (&self.aircraft_ids, CodexKind::Aircraft),
            (&self.building_ids, CodexKind::Building),
        ] {
            for id in ids {
                let Some(t) = self.techno(id) else {
                    continue;
                };
                let display_name = t
                    .ui_name
                    .as_deref()
                    .and_then(&csf_lookup)
                    .map(str::to_owned)
                    .unwrap_or_else(|| t.name.clone());
                let side_ids = resolve_sides_for_owners(self, &t.owners);
                let cameo = art.and_then(|a| {
                    let resolved = a.resolve_for_techno(t);
                    resolved.cameo.or(resolved.cameo_pcx)
                });

                entries.push(CodexEntry {
                    id: t.id.clone(),
                    kind,
                    display_name,
                    edition: self.edition,
                    side_ids,
                    owners: t.owners.clone(),
                    prerequisites: t.prerequisites.clone(),
                    cost: t.cost,
                    strength: t.strength,
                    armor: t.armor_name.clone(),
                    speed: t.speed,
                    tech_level: t.tech_level,
                    cameo,
                    primary_weapon: t.primary.clone(),
                    secondary_weapon: t.secondary.clone(),
                    super_weapon_type: None,
                    is_mod_injected: t.is_mod_injected,
                });
            }
        }

        for id in &self.superweapon_order {
            let Some(sw) = self.superweapon(id) else {
                continue;
            };
            let display_name = sw
                .ui_name
                .as_deref()
                .and_then(&csf_lookup)
                .map(str::to_owned)
                .unwrap_or_else(|| sw.name.clone());

            // Derive owning countries/prerequisites from buildings granting this superweapon.
            let mut owners_set = BTreeSet::new();
            let mut prereqs = Vec::new();
            for b_id in &self.building_ids {
                if let Some(b) = self.techno(b_id) {
                    let grants = b
                        .super_weapon
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&sw.id))
                        || b.super_weapon2
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(&sw.id));
                    if grants {
                        prereqs.push(b.id.clone());
                        for o in &b.owners {
                            owners_set.insert(o.clone());
                        }
                    }
                }
            }
            let owners: Vec<String> = owners_set.into_iter().collect();
            let side_ids = resolve_sides_for_owners(self, &owners);
            let cameo = sw.sidebar_image.clone().or_else(|| sw.cameo_pcx.clone());

            entries.push(CodexEntry {
                id: sw.id.clone(),
                kind: CodexKind::SuperWeapon,
                display_name,
                edition: self.edition,
                side_ids,
                owners,
                prerequisites: prereqs,
                cost: 0,
                strength: 0,
                armor: String::new(),
                speed: 0,
                tech_level: 10,
                cameo,
                primary_weapon: sw.weapon_type.clone(),
                secondary_weapon: None,
                super_weapon_type: Some(sw.sw_type.clone()),
                is_mod_injected: sw.is_mod_injected,
            });
        }

        CodexCatalog {
            edition: self.edition,
            entries,
        }
    }

    /// Convenience wrapper over [`Self::build_codex`] using a CSF `BTreeMap` (case-insensitive keys).
    pub fn build_codex_with_csf_map(
        &self,
        art: Option<&ArtRegistry>,
        csf_labels: &BTreeMap<String, String>,
    ) -> CodexCatalog {
        let already_lower = csf_labels
            .keys()
            .all(|k| !k.bytes().any(|b| b.is_ascii_uppercase()));
        if already_lower {
            return self.build_codex(art, |key| {
                csf_labels
                    .get(&key.to_ascii_lowercase())
                    .map(String::as_str)
            });
        }
        let lower_map: BTreeMap<String, &str> = csf_labels
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.as_str()))
            .collect();
        self.build_codex(art, |key| lower_map.get(&key.to_ascii_lowercase()).copied())
    }
}

/// Kind of entry in the searchable tech-tree [`CodexCatalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CodexKind {
    Infantry,
    Vehicle,
    Aircraft,
    Building,
    SuperWeapon,
}

/// Single unit, building, or superweapon entry inside [`CodexCatalog`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexEntry {
    pub id: String,
    pub kind: CodexKind,
    pub display_name: String,
    pub edition: EditionId,
    pub side_ids: Vec<String>,
    pub owners: Vec<String>,
    pub prerequisites: Vec<String>,
    pub cost: i32,
    pub strength: i32,
    pub armor: String,
    pub speed: i32,
    pub tech_level: i32,
    pub cameo: Option<String>,
    pub primary_weapon: Option<String>,
    pub secondary_weapon: Option<String>,
    pub super_weapon_type: Option<SuperWeaponType>,
    pub is_mod_injected: bool,
}

/// Searchable tech-tree codex catalog powering sidebar quick-reference across all 4 editions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexCatalog {
    pub edition: EditionId,
    pub entries: Vec<CodexEntry>,
}

impl CodexCatalog {
    /// Case-insensitive search across ID, localized CSF display name, owning countries, and sides.
    pub fn search(&self, query: &str) -> Vec<&CodexEntry> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|e| {
                e.id.to_ascii_lowercase().contains(&q)
                    || e.display_name.to_lowercase().contains(&q)
                    || e.owners.iter().any(|o| o.to_ascii_lowercase().contains(&q))
                    || e.side_ids
                        .iter()
                        .any(|s| s.to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    /// Filters entries by [`CodexKind`].
    pub fn by_kind(&self, kind: CodexKind) -> Vec<&CodexEntry> {
        self.entries.iter().filter(|e| e.kind == kind).collect()
    }

    /// Filters entries buildable/usable by a specific country ID.
    pub fn by_owner(&self, country_id: &str) -> Vec<&CodexEntry> {
        self.entries
            .iter()
            .filter(|e| e.owners.iter().any(|o| o.eq_ignore_ascii_case(country_id)))
            .collect()
    }

    /// Filters entries belonging to a specific side ID (`GDI`, `Nod`, `ThirdSide`, `FourthSide`).
    pub fn by_side(&self, side_id: &str) -> Vec<&CodexEntry> {
        self.entries
            .iter()
            .filter(|e| e.side_ids.iter().any(|s| s.eq_ignore_ascii_case(side_id)))
            .collect()
    }

    /// Returns entries unlocked for `country_id` given `owned_buildings` and current `tech_level`.
    pub fn available_for(
        &self,
        country_id: &str,
        owned_buildings: &[&str],
        tech_level: i32,
    ) -> Vec<&CodexEntry> {
        self.entries
            .iter()
            .filter(|e| {
                e.tech_level >= 0
                    && e.tech_level <= tech_level
                    && e.owners.iter().any(|o| o.eq_ignore_ascii_case(country_id))
                    && e.prerequisites.iter().all(|req| {
                        owned_buildings
                            .iter()
                            .any(|owned| owned.eq_ignore_ascii_case(req))
                    })
            })
            .collect()
    }
}

fn resolve_sides_for_owners(rules: &RulesRegistry, owners: &[String]) -> Vec<String> {
    let mut sides = BTreeSet::new();
    for owner in owners {
        if let Some(side) = rules.side_of_country(owner) {
            sides.insert(side.id.clone());
        }
    }
    sides.into_iter().collect()
}

fn compile_general(doc: &IniDocument) -> GeneralRules {
    let mut g = GeneralRules::default();
    if let Some(sec) = doc.section("General") {
        if let Some(v) = sec.get_permille("BuildSpeed") {
            g.build_speed_permille = v;
        }
        if let Some(v) = sec.get_permille("VeteranRatio") {
            g.veteran_ratio_permille = v;
        }
        if let Some(v) = sec.get_permille("VeteranCombat") {
            g.veteran_combat_permille = v;
        }
        if let Some(v) = sec.get_permille("VeteranSpeed") {
            g.veteran_speed_permille = v;
        }
        if let Some(v) = sec.get_permille("VeteranSight") {
            g.veteran_sight_permille = v;
        }
        if let Some(v) = sec.get_permille("VeteranArmor") {
            g.veteran_armor_permille = v;
        }
        if let Some(v) = sec.get_permille("VeteranROF") {
            g.veteran_rof_permille = v;
        }
        if let Some(v) = sec.get_permille("RefundPercent") {
            g.refund_percent_permille = v;
        }
        if let Some(v) = sec.get_i32("RepairStep") {
            g.repair_step = v;
        }
        if let Some(v) = sec.get_permille("RepairPercent") {
            g.repair_percent_permille = v;
        }
        if let Some(v) = sec.get_permille("CrewEscape") {
            g.crew_escape_permille = v;
        }
        if let Some(v) = sec.get_i32("ChronoDelay") {
            g.chrono_delay = v;
        }
        if let Some(v) = sec.get_i32("ChronoReinfDelay") {
            g.chrono_reinf_delay = v;
        }
        if let Some(v) = sec.get_leptons("ParadropRadius") {
            g.paradrop_radius_leptons = v;
        }
        if let Some(v) = sec.get_i32("EMPulseDuration") {
            g.emp_duration = v;
        }
        g.base_units = sec.get_list("BaseUnit");
        g.harvester_units = sec.get_list("HarvesterUnit");
        g.pad_aircraft = sec.get_list("PadAircraft");
        if let Some(v) = non_empty_opt(sec.get("AlliedCrew")) {
            g.allied_crew = v;
        }
        if let Some(v) = non_empty_opt(sec.get("SovietCrew")) {
            g.soviet_crew = v;
        }
        g.third_side_crew = non_empty_opt(sec.get("ThirdSideCrew"));
        if let Some(v) = non_empty_opt(sec.get("Engineer")) {
            g.engineer = v;
        }
        if let Some(v) = non_empty_opt(sec.get("Technician")) {
            g.technician = v;
        }
    }
    g
}

fn compile_sides(doc: &IniDocument) -> (Vec<SideDef>, BTreeMap<String, usize>) {
    let mut sides: Vec<SideDef> = Vec::new();
    let mut side_index: BTreeMap<String, usize> = BTreeMap::new();
    if let Some(sec) = doc.section("Sides") {
        for entry in sec.entries() {
            let id = entry.key.trim();
            if id.is_empty() {
                continue;
            }
            let norm = id.to_ascii_lowercase();
            let countries = parse_csv_list(&entry.value);
            if let Some(&idx) = side_index.get(&norm) {
                if let Some(existing) = sides.get_mut(idx) {
                    existing.countries = countries;
                }
            } else {
                let idx = sides.len();
                sides.push(SideDef {
                    id: id.to_owned(),
                    index: idx as u16,
                    countries,
                });
                side_index.insert(norm, idx);
            }
        }
    }
    (sides, side_index)
}

fn compile_countries(
    edition: EditionId,
    doc: &IniDocument,
    sides: &[SideDef],
) -> (Vec<String>, BTreeMap<String, CountryDef>) {
    let mut country_order = Vec::new();
    let mut countries = BTreeMap::new();
    let mut seen = BTreeSet::new();

    for (idx, raw_id) in doc.section_values("Countries").into_iter().enumerate() {
        let norm = raw_id.to_ascii_lowercase();
        if !seen.insert(norm.clone()) {
            continue;
        }
        country_order.push(raw_id.clone());
        let sec = doc.section(&raw_id);
        let inferred_side = sides
            .iter()
            .find(|s| s.countries.iter().any(|c| c.eq_ignore_ascii_case(&raw_id)))
            .map(|s| s.id.clone())
            .unwrap_or_default();
        let side = sec
            .and_then(|s| non_empty_opt(s.get("Side")))
            .unwrap_or(inferred_side);

        let def = CountryDef {
            id: raw_id.clone(),
            index: idx as u16,
            name: sec
                .and_then(|s| non_empty_opt(s.get("Name")))
                .unwrap_or_else(|| raw_id.clone()),
            ui_name: sec.and_then(|s| non_empty_opt(s.get("UIName"))),
            side,
            color: sec
                .and_then(|s| non_empty_opt(s.get("Color")))
                .unwrap_or_else(|| String::from("Grey")),
            prefix: sec
                .and_then(|s| non_empty_opt(s.get("Prefix")))
                .unwrap_or_default(),
            suffix: sec
                .and_then(|s| non_empty_opt(s.get("Suffix")))
                .unwrap_or_default(),
            multiplay: sec.and_then(|s| s.get_bool("Multiplay")).unwrap_or(false),
            multiplay_passive: sec
                .and_then(|s| s.get_bool("MultiplayPassive"))
                .unwrap_or(false),
            smart_ai: sec.and_then(|s| s.get_bool("SmartAI")).unwrap_or(false),
            parent_country: sec.and_then(|s| non_empty_opt(s.get("ParentCountry"))),
            armor_mult_permille: sec
                .and_then(|s| s.get_permille("ArmorMult"))
                .unwrap_or(1000),
            firepower_mult_permille: sec
                .and_then(|s| s.get_permille("FirepowerMult"))
                .unwrap_or(1000),
            groundspeed_mult_permille: sec
                .and_then(|s| s.get_permille("GroundspeedMult"))
                .unwrap_or(1000),
            airspeed_mult_permille: sec
                .and_then(|s| s.get_permille("AirspeedMult"))
                .unwrap_or(1000),
            buildtime_mult_permille: sec
                .and_then(|s| s.get_permille("BuildTimeMult"))
                .unwrap_or(1000),
            cost_infantry_mult_permille: sec
                .and_then(|s| s.get_permille("CostInfantryMult"))
                .unwrap_or(1000),
            cost_units_mult_permille: sec
                .and_then(|s| s.get_permille("CostUnitsMult"))
                .unwrap_or(1000),
            cost_aircraft_mult_permille: sec
                .and_then(|s| s.get_permille("CostAircraftMult"))
                .unwrap_or(1000),
            cost_buildings_mult_permille: sec
                .and_then(|s| s.get_permille("CostBuildingsMult"))
                .unwrap_or(1000),
            veteran_infantry: sec
                .map(|s| s.get_list("VeteranInfantry"))
                .unwrap_or_default(),
            veteran_units: sec.map(|s| s.get_list("VeteranUnits")).unwrap_or_default(),
            veteran_aircraft: sec
                .map(|s| s.get_list("VeteranAircraft"))
                .unwrap_or_default(),
            is_china_override: edition == EditionId::Roc
                && raw_id.eq_ignore_ascii_case("Confederation"),
        };
        countries.insert(norm, def);
    }

    (country_order, countries)
}

fn compile_techno(
    id: &str,
    category: TechnoCategory,
    doc: &IniDocument,
    armors: &mut ArmorRegistry,
) -> TechnoRules {
    let sec = doc.section(id);
    let default_armor = match category {
        TechnoCategory::Infantry => "none",
        TechnoCategory::Building => "wood",
        _ => "light",
    };
    let armor_name = sec
        .and_then(|s| non_empty_opt(s.get("Armor")))
        .unwrap_or_else(|| default_armor.to_owned());
    let armor = armors.intern(&armor_name);

    let default_loco = match category {
        TechnoCategory::Infantry => LocomotorKind::Walk,
        TechnoCategory::Vehicle => LocomotorKind::Drive,
        TechnoCategory::Aircraft => LocomotorKind::Fly,
        TechnoCategory::Building => LocomotorKind::None,
    };
    let locomotor = sec
        .and_then(|s| non_empty_opt(s.get("Locomotor")))
        .map(|raw| LocomotorKind::from_clsid_or_name(&raw))
        .unwrap_or(default_loco);

    let shield = sec.and_then(|s| compile_shield(s, armors));
    let attach_effect = sec.and_then(compile_attach_effect);
    let emp = sec.map(compile_emp).unwrap_or_default();

    let mut reverse_engineers = sec
        .map(|s| s.get_list("ReverseEngineersAs"))
        .unwrap_or_default();
    if let Some(extra) = sec.and_then(|s| non_empty_opt(s.get("ReverseEngineer"))) {
        if !reverse_engineers
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&extra))
        {
            reverse_engineers.push(extra);
        }
    }

    let initial_payload_nums = sec
        .map(|s| {
            s.get_list("InitialPayload.Nums")
                .into_iter()
                .filter_map(|v| v.parse::<u32>().ok())
                .collect()
        })
        .unwrap_or_default();

    TechnoRules {
        id: id.to_owned(),
        category,
        name: sec
            .and_then(|s| non_empty_opt(s.get("Name")))
            .unwrap_or_else(|| id.to_owned()),
        ui_name: sec.and_then(|s| non_empty_opt(s.get("UIName"))),
        image: sec
            .and_then(|s| non_empty_opt(s.get("Image")))
            .unwrap_or_else(|| id.to_owned()),
        cost: sec.and_then(|s| s.get_i32("Cost")).unwrap_or(0),
        soylent: sec.and_then(|s| s.get_i32("Soylent")),
        strength: sec.and_then(|s| s.get_i32("Strength")).unwrap_or(100),
        armor_name,
        armor,
        speed: sec.and_then(|s| s.get_i32("Speed")).unwrap_or(0),
        sight: sec.and_then(|s| s.get_i32("Sight")).unwrap_or(4),
        rot: sec.and_then(|s| s.get_i32("ROT")).unwrap_or(5),
        points: sec.and_then(|s| s.get_i32("Points")).unwrap_or(0),
        tech_level: sec.and_then(|s| s.get_i32("TechLevel")).unwrap_or(-1),
        locomotor,
        primary: sec.and_then(|s| non_empty_opt(s.get("Primary"))),
        secondary: sec.and_then(|s| non_empty_opt(s.get("Secondary"))),
        elite_primary: sec.and_then(|s| non_empty_opt(s.get("ElitePrimary"))),
        elite_secondary: sec.and_then(|s| non_empty_opt(s.get("EliteSecondary"))),
        occupy_weapon: sec.and_then(|s| non_empty_opt(s.get("OccupyWeapon"))),
        elite_occupy_weapon: sec.and_then(|s| non_empty_opt(s.get("EliteOccupyWeapon"))),
        prerequisites: sec.map(|s| s.get_list("Prerequisite")).unwrap_or_default(),
        owners: sec.map(|s| s.get_list("Owner")).unwrap_or_default(),
        required_houses: sec
            .map(|s| s.get_list("RequiredHouses"))
            .unwrap_or_default(),
        forbidden_houses: sec
            .map(|s| s.get_list("ForbiddenHouses"))
            .unwrap_or_default(),
        power: sec.and_then(|s| s.get_i32("Power")).unwrap_or(0),
        refinery: sec.and_then(|s| s.get_bool("Refinery")).unwrap_or(false),
        harvester: sec.and_then(|s| s.get_bool("Harvester")).unwrap_or(false),
        resource_gatherer: sec
            .and_then(|s| s.get_bool("ResourceGatherer"))
            .unwrap_or(false),
        resource_destination: sec
            .and_then(|s| s.get_bool("ResourceDestination"))
            .unwrap_or(false),
        storage: sec.and_then(|s| s.get_i32("Storage")).unwrap_or(0),
        mind_control: sec.and_then(|s| s.get_bool("MindControl")).unwrap_or(false),
        immune_to_psionics: sec
            .and_then(|s| s.get_bool("ImmuneToPsionics"))
            .unwrap_or(false),
        bunkerable: sec.and_then(|s| s.get_bool("Bunkerable")).unwrap_or(false),
        open_topped: sec.and_then(|s| s.get_bool("OpenTopped")).unwrap_or(false),
        can_occupy_fire: sec
            .and_then(|s| s.get_bool("CanOccupyFire"))
            .unwrap_or(false),
        passengers: sec
            .and_then(|s| s.get_u32("Passengers"))
            .map(|v| v.min(u32::from(u8::MAX)) as u8)
            .unwrap_or(0),
        grinder: sec.and_then(|s| s.get_bool("Grinder")).unwrap_or(false),
        construction_yard: sec
            .and_then(|s| s.get_bool("ConstructionYard"))
            .unwrap_or(false),
        factory: sec.and_then(|s| non_empty_opt(s.get("Factory"))),
        super_weapon: sec.and_then(|s| non_empty_opt(s.get("SuperWeapon"))),
        super_weapon2: sec.and_then(|s| non_empty_opt(s.get("SuperWeapon2"))),
        build_limit: sec.and_then(|s| s.get_i32("BuildLimit")).unwrap_or(0),
        trainable: sec.and_then(|s| s.get_bool("Trainable")).unwrap_or(true),
        deploy_to: sec.and_then(|s| non_empty_opt(s.get("DeploysInto"))),
        undeploys_into: sec.and_then(|s| non_empty_opt(s.get("UndeploysInto"))),
        crusher: sec.and_then(|s| s.get_bool("Crusher")).unwrap_or(false),
        crushable: sec
            .and_then(|s| s.get_bool("Crushable"))
            .unwrap_or(category == TechnoCategory::Infantry),
        amphibious: sec
            .and_then(|s| s.get_bool("Amphibious"))
            .or_else(|| {
                sec.and_then(|s| s.get("MovementZone"))
                    .map(|mz| mz.eq_ignore_ascii_case("Amphibious"))
            })
            .unwrap_or(false),
        teleporter: sec.and_then(|s| s.get_bool("Teleporter")).unwrap_or(false),
        cloakable: sec.and_then(|s| s.get_bool("Cloakable")).unwrap_or(false),
        sensors: sec.and_then(|s| s.get_bool("Sensors")).unwrap_or(false),
        sensors_sight: sec.and_then(|s| s.get_i32("SensorsSight")).unwrap_or(0),
        drainable: sec.and_then(|s| s.get_bool("Drainable")).unwrap_or(false),
        shield,
        attach_effect,
        emp,
        can_be_reversed: sec
            .and_then(|s| s.get_bool("CanBeReversed"))
            .unwrap_or(false),
        reverse_engineers,
        bounty: sec.and_then(|s| s.get_bool("Bounty")).unwrap_or(false),
        bounty_value: sec.and_then(|s| s.get_i32("Bounty.Value")).unwrap_or(0),
        chronoshift_allow: sec
            .and_then(|s| s.get_bool("Chronoshift.Allow"))
            .unwrap_or(true),
        protected_driver: sec
            .and_then(|s| s.get_bool("ProtectedDriver"))
            .unwrap_or(false),
        vehicle_thief_allowed: sec
            .and_then(|s| s.get_bool("VehicleThief.Allowed"))
            .unwrap_or(false),
        immune_to_abduction: sec
            .and_then(|s| s.get_bool("ImmuneToAbduction"))
            .unwrap_or(false),
        convert_deploy: sec.and_then(|s| non_empty_opt(s.get("Convert.Deploy"))),
        initial_payload_types: sec
            .map(|s| s.get_list("InitialPayload.Types"))
            .unwrap_or_default(),
        initial_payload_nums,
        is_mod_injected: false,
    }
}

fn compile_shield(sec: &IniSection, armors: &mut ArmorRegistry) -> Option<AresShieldRules> {
    let strength = sec.get_i32("Shield.Strength")?;
    if strength <= 0 {
        return None;
    }
    let armor_name = non_empty_opt(sec.get("Shield.Armor")).unwrap_or_else(|| String::from("none"));
    let armor = armors.intern(&armor_name);
    Some(AresShieldRules {
        strength,
        initial_strength: sec.get_i32("Shield.InitialStrength").unwrap_or(strength),
        armor_name,
        armor,
        powered: sec.get_bool("Shield.Powered").unwrap_or(false),
        respawn: sec.get_i32("Shield.Respawn").unwrap_or(0),
        respawn_rate: sec.get_i32("Shield.Respawn.Rate").unwrap_or(0),
        self_healing: sec.get_i32("Shield.SelfHealing").unwrap_or(0),
        self_healing_rate: sec.get_i32("Shield.SelfHealing.Rate").unwrap_or(0),
        absorb_over_damage: sec.get_bool("Shield.AbsorbOverDamage").unwrap_or(false),
    })
}

fn compile_attach_effect(sec: &IniSection) -> Option<AresAttachEffectRules> {
    let has_any = sec.contains_key("AttachEffect.Duration")
        || sec.contains_key("AttachEffect.Animation")
        || sec.contains_key("AttachEffect.SpeedMultiplier")
        || sec.contains_key("AttachEffect.ArmorMultiplier")
        || sec.contains_key("AttachEffect.FirepowerMultiplier")
        || sec.contains_key("AttachEffect.ROFMultiplier");
    if !has_any {
        return None;
    }
    Some(AresAttachEffectRules {
        duration: sec.get_i32("AttachEffect.Duration").unwrap_or(0),
        animation: non_empty_opt(sec.get("AttachEffect.Animation")),
        speed_mult_permille: sec
            .get_permille("AttachEffect.SpeedMultiplier")
            .unwrap_or(1000),
        armor_mult_permille: sec
            .get_permille("AttachEffect.ArmorMultiplier")
            .unwrap_or(1000),
        firepower_mult_permille: sec
            .get_permille("AttachEffect.FirepowerMultiplier")
            .unwrap_or(1000),
        rof_mult_permille: sec
            .get_permille("AttachEffect.ROFMultiplier")
            .unwrap_or(1000),
        penetrates_iron_curtain: sec
            .get_bool("AttachEffect.PenetratesIronCurtain")
            .unwrap_or(false),
        discard_on_entry: sec.get_bool("AttachEffect.DiscardOnEntry").unwrap_or(false),
        cumulative: sec.get_bool("AttachEffect.Cumulative").unwrap_or(false),
        force_decloak: sec.get_bool("AttachEffect.ForceDecloak").unwrap_or(false),
    })
}

fn compile_emp(sec: &IniSection) -> AresEmpRules {
    AresEmpRules {
        immune_to_emp: sec.get_bool("ImmuneToEMP").unwrap_or(false),
        threshold: sec.get_i32("EMP.Threshold").unwrap_or(0),
        cap: sec.get_i32("EMP.Cap").unwrap_or(-1),
        duration: sec.get_i32("EMP.Duration").unwrap_or(0),
        modifier_permille: sec.get_permille("EMP.Modifier").unwrap_or(1000),
    }
}

fn compile_weapon(id: &str, sec: &IniSection) -> WeaponRules {
    WeaponRules {
        id: id.to_owned(),
        damage: sec.get_i32("Damage").unwrap_or(0),
        rof: sec
            .get_u32("ROF")
            .map(|v| v.min(u32::from(u16::MAX)) as u16)
            .unwrap_or(30),
        range_leptons: sec.get_leptons("Range").unwrap_or(0),
        minimum_range_leptons: sec.get_leptons("MinimumRange").unwrap_or(0),
        speed: sec.get_i32("Speed").unwrap_or(100),
        burst: sec
            .get_u32("Burst")
            .map(|v| v.clamp(1, u32::from(u8::MAX)) as u8)
            .unwrap_or(1),
        warhead: non_empty_opt(sec.get("Warhead")).unwrap_or_default(),
        projectile: non_empty_opt(sec.get("Projectile")).unwrap_or_default(),
        anim: sec.get_list("Anim"),
        report: sec.get_list("Report"),
        bright: sec.get_bool("Bright").unwrap_or(false),
        is_laser: sec.get_bool("IsLaser").unwrap_or(false),
        is_electric_bolt: sec.get_bool("IsElectricBolt").unwrap_or(false),
        is_sonic: sec.get_bool("IsSonic").unwrap_or(false),
        is_rad_beam: sec.get_bool("IsRadBeam").unwrap_or(false),
        omni_fire: sec.get_bool("OmniFire").unwrap_or(false),
        limbo_launch: sec.get_bool("LimboLaunch").unwrap_or(false),
        suicide: sec.get_bool("Suicide").unwrap_or(false),
        area_fire: sec.get_bool("AreaFire").unwrap_or(false),
        decloak_to_fire: sec.get_bool("DecloakToFire").unwrap_or(true),
        attach_effect: compile_attach_effect(sec),
        is_mod_injected: false,
    }
}

fn compile_warhead(id: &str, doc: &IniDocument, armors: &mut ArmorRegistry) -> WarheadRules {
    let Some(sec) = doc.section(id) else {
        return WarheadRules {
            id: id.to_owned(),
            cell_spread_leptons: 0,
            percent_at_max_permille: 1000,
            versus: WarheadVersusTable::default(),
            inf_death: 0,
            prone_damage_permille: 1000,
            wall: false,
            wood: false,
            tiberium: false,
            conventional: true,
            bullets: false,
            sonic: false,
            temporal: false,
            mind_control: false,
            emp_duration: 0,
            emp_cap: -1,
            radiation_level: 0,
            penetrates_bunker: false,
            affects_allies: true,
            affects_enemies: true,
            causes_genetic_mutation: false,
            attach_effect: None,
            anim_list: Vec::new(),
            is_mod_injected: false,
        };
    };

    let versus = WarheadVersusTable::parse_from_section(sec, armors);
    WarheadRules {
        id: sec.name.clone(),
        cell_spread_leptons: sec.get_leptons("CellSpread").unwrap_or(0),
        percent_at_max_permille: sec
            .get_permille("PercentAtMax")
            .map(|v| v.clamp(0, i32::from(u16::MAX)) as u16)
            .unwrap_or(1000),
        versus,
        inf_death: sec
            .get_u32("InfDeath")
            .map(|v| v.min(u32::from(u8::MAX)) as u8)
            .unwrap_or(0),
        prone_damage_permille: sec
            .get_permille("ProneDamage")
            .map(|v| v.clamp(0, i32::from(u16::MAX)) as u16)
            .unwrap_or(1000),
        wall: sec.get_bool("Wall").unwrap_or(false),
        wood: sec.get_bool("Wood").unwrap_or(false),
        tiberium: sec.get_bool("Tiberium").unwrap_or(false),
        conventional: sec.get_bool("Conventional").unwrap_or(true),
        bullets: sec.get_bool("Bullets").unwrap_or(false),
        sonic: sec.get_bool("Sonic").unwrap_or(false),
        temporal: sec.get_bool("Temporal").unwrap_or(false),
        mind_control: sec.get_bool("MindControl").unwrap_or(false),
        emp_duration: sec.get_i32("EMP.Duration").unwrap_or(0),
        emp_cap: sec.get_i32("EMP.Cap").unwrap_or(-1),
        radiation_level: sec.get_i32("Radiation").unwrap_or(0),
        penetrates_bunker: sec.get_bool("PenetratesBunker").unwrap_or(false),
        affects_allies: sec.get_bool("AffectsAllies").unwrap_or(true),
        affects_enemies: sec.get_bool("AffectsEnemies").unwrap_or(true),
        causes_genetic_mutation: sec.get_bool("MakesDisguise").unwrap_or(false)
            || sec.get_bool("GeneticMutator").unwrap_or(false),
        attach_effect: compile_attach_effect(sec),
        anim_list: sec.get_list("AnimList"),
        is_mod_injected: false,
    }
}

fn compile_superweapon(id: &str, doc: &IniDocument) -> SuperWeaponRules {
    let sec = doc.section(id);
    // Westwood `RechargeTime=` is specified in minutes (possibly fractional like `2.5` -> 150s).
    let recharge_seconds = sec
        .and_then(|s| s.get("RechargeTime"))
        .and_then(|raw| parse_scaled_decimal(raw, 60))
        .map(|secs| secs.max(0) as u32)
        .unwrap_or(300);
    let sw_type = sec
        .and_then(|s| non_empty_opt(s.get("Type")))
        .map(|raw| SuperWeaponType::from_ini_str(&raw))
        .unwrap_or_else(|| SuperWeaponType::Custom(id.to_owned()));

    SuperWeaponRules {
        id: sec.map(|s| s.name.clone()).unwrap_or_else(|| id.to_owned()),
        name: sec
            .and_then(|s| non_empty_opt(s.get("Name")))
            .unwrap_or_else(|| id.to_owned()),
        ui_name: sec.and_then(|s| non_empty_opt(s.get("UIName"))),
        sw_type,
        recharge_seconds,
        recharge_ticks_15hz: recharge_seconds.saturating_mul(15),
        is_powered: sec.and_then(|s| s.get_bool("IsPowered")).unwrap_or(true),
        disableable_from_shell: sec
            .and_then(|s| s.get_bool("DisableableFromShell"))
            .unwrap_or(true),
        show_timer: sec.and_then(|s| s.get_bool("ShowTimer")).unwrap_or(false),
        sidebar_image: sec.and_then(|s| non_empty_opt(s.get("SidebarImage"))),
        cameo_pcx: sec.and_then(|s| non_empty_opt(s.get("SidebarPCX"))),
        action: sec.and_then(|s| non_empty_opt(s.get("Action"))),
        weapon_type: sec.and_then(|s| non_empty_opt(s.get("WeaponType"))),
        deliver_types: sec.map(|s| s.get_list("Deliver.Types")).unwrap_or_default(),
        range_leptons: sec.and_then(|s| s.get_leptons("Range")).unwrap_or(0),
        money_amount: sec.and_then(|s| s.get_i32("Money.Amount")).unwrap_or(0),
        sw_create_radar_event: sec
            .and_then(|s| s.get_bool("SW.CreateRadarEvent"))
            .unwrap_or(true),
        sw_fire_into_shroud: sec
            .and_then(|s| s.get_bool("SW.FireIntoShroud"))
            .unwrap_or(true),
        sw_ai_targeting: sec.and_then(|s| non_empty_opt(s.get("SW.AITargeting"))),
        sw_inhibitors: sec.map(|s| s.get_list("SW.Inhibitors")).unwrap_or_default(),
        sw_warhead: sec.and_then(|s| non_empty_opt(s.get("SW.Warhead"))),
        sw_damage: sec.and_then(|s| s.get_i32("SW.Damage")).unwrap_or(0),
        is_mod_injected: false,
    }
}

fn compile_crates(doc: &IniDocument) -> BTreeMap<String, CrateRules> {
    let mut crates = BTreeMap::new();
    let Some(sec) = doc.section("Powerups") else {
        return crates;
    };
    for entry in sec.entries() {
        let id = entry.key.trim();
        if id.is_empty() {
            continue;
        }
        let cols: Vec<&str> = entry.value.split(',').map(str::trim).collect();
        let weight = cols
            .first()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let art_image = cols.get(1).and_then(|s| non_empty_opt(Some(s)));
        crates.insert(
            id.to_ascii_lowercase(),
            CrateRules {
                id: id.to_owned(),
                display_name: id.to_owned(),
                weight,
                art_image,
                is_mod_injected: false,
            },
        );
    }
    crates
}

fn non_empty_opt(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("<none>") {
        None
    } else {
        Some(s.to_owned())
    }
}

fn parse_foundation(raw: &str) -> (u8, u8) {
    let s = raw.trim().to_ascii_lowercase();
    if let Some((w, h)) = s.split_once('x') {
        let width = w.trim().parse::<u8>().unwrap_or(1).max(1);
        let height = h.trim().parse::<u8>().unwrap_or(1).max(1);
        return (width, height);
    }
    (1, 1)
}

fn parse_i32_triple(raw: &str) -> Option<(i32, i32, i32)> {
    let mut it = raw.split(',').map(str::trim);
    let a = parse_ini_i32(it.next()?)?;
    let b = parse_ini_i32(it.next()?)?;
    let c = parse_ini_i32(it.next()?)?;
    Some((a, b, c))
}

fn parse_seq_span(raw: &str) -> Option<SeqSpan> {
    let mut it = raw.split(',').map(str::trim);
    let start = parse_ini_i32(it.next()?)?.clamp(0, i32::from(u16::MAX)) as u16;
    let count = parse_ini_i32(it.next()?)?.clamp(0, i32::from(u16::MAX)) as u16;
    let facing_stride = it
        .next()
        .and_then(parse_ini_i32)
        .unwrap_or(0)
        .clamp(0, i32::from(u16::MAX)) as u16;
    Some(SeqSpan {
        start,
        count,
        facing_stride,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_11_westwood_locomotor_clsids() {
        let cases = [
            (
                "{4A582741-9839-11d1-B709-00A024DDAFD1}",
                LocomotorKind::Drive,
            ),
            (
                "{4A582742-9839-11d1-B709-00A024DDAFD1}",
                LocomotorKind::Hover,
            ),
            (
                "{4A582743-9839-11d1-B709-00A024DDAFD1}",
                LocomotorKind::Tunnel,
            ),
            (
                "{4A582744-9839-11d1-B709-00A024DDAFD1}",
                LocomotorKind::Walk,
            ),
            (
                "{4A582745-9839-11d1-B709-00A024DDAFD1}",
                LocomotorKind::DropPod,
            ),
            ("{4A582746-9839-11d1-B709-00A024DDAFD1}", LocomotorKind::Fly),
            (
                "{4A582747-9839-11d1-B709-00A024DDAFD1}",
                LocomotorKind::Teleport,
            ),
            (
                "{55D141B8-DB94-11d1-AC98-006008055BB5}",
                LocomotorKind::Mech,
            ),
            (
                "{2BEA74E1-7CCA-11d3-BE14-00104B62A16C}",
                LocomotorKind::Ship,
            ),
            (
                "{92612C46-F71F-11d1-AC9F-006008055BB5}",
                LocomotorKind::Jumpjet,
            ),
            (
                "{B7B49766-E576-11d3-9BD9-00104B972FE8}",
                LocomotorKind::Rocket,
            ),
        ];
        for (clsid, expected) in cases {
            assert_eq!(LocomotorKind::from_clsid_or_name(clsid), expected);
        }
    }

    #[test]
    fn compiles_roc_confederation_china_and_codex_with_csf() {
        let rules_ini = "\
            [Sides]\n\
            GDI=Americans\n\
            Nod=Russians,Confederation\n\
            [Countries]\n\
            0=Americans\n\
            1=Russians\n\
            2=Confederation\n\
            [Confederation]\n\
            Name=Confederation\n\
            UIName=Name:Confederation\n\
            Side=Nod\n\
            Multiplay=yes\n\
            [InfantryTypes]\n\
            0=PLA\n\
            [BuildingTypes]\n\
            0=CACNST\n\
            [CACNST]\n\
            Name=China Construction Yard\n\
            UIName=Name:CACNST\n\
            Owner=Confederation\n\
            Cost=2500\n\
            Strength=1500\n\
            Armor=concrete\n\
            TechLevel=1\n\
            ConstructionYard=yes\n\
            [PLA]\n\
            Name=PLA Soldier\n\
            UIName=Name:PLA\n\
            Owner=Confederation\n\
            Prerequisite=CACNST\n\
            Cost=150\n\
            Strength=200\n\
            Speed=5\n\
            Armor=flak\n\
            TechLevel=1\n\
            Primary=PLAGun\n\
            [PLAGun]\n\
            Damage=30\n\
            ROF=20\n\
            Range=5.5\n\
            Warhead=SA\n\
            Projectile=InvisibleLow\n\
            [Warheads]\n\
            0=SA\n\
            [SA]\n\
            CellSpread=0.5\n\
            Verses=100%,90%,80%,50%,25%,25%,50%,25%,25%,100%,100%\n\
            InfDeath=1\n\
            ProneDamage=70%\n";

        let art_ini = "\
            [PLA]\n\
            Cameo=PLAICON\n\
            Sequence=GISequence\n\
            [CACNST]\n\
            Foundation=4x4\n\
            Cameo=CNSTICON\n";

        let rules_doc = IniDocument::parse_str(rules_ini);
        let art_doc = IniDocument::parse_str(art_ini);
        let rules = RulesRegistry::compile(EditionId::Roc, &rules_doc);
        let art = ArtRegistry::compile(&art_doc);

        let Some(china) = rules.country("Confederation") else {
            panic!("missing Confederation");
        };
        assert!(china.is_china_override);
        assert_eq!(china.side, "Nod");

        let Some(pla) = rules.techno("PLA") else {
            panic!("missing PLA");
        };
        assert_eq!(pla.cost, 150);
        assert_eq!(pla.locomotor, LocomotorKind::Walk);

        let Some(art_cacnst) = art.get("CACNST") else {
            panic!("missing CACNST art");
        };
        assert_eq!(art_cacnst.foundation, (4, 4));

        let mut csf = BTreeMap::new();
        csf.insert(String::from("Name:PLA"), String::from("解放军"));
        csf.insert(String::from("Name:CACNST"), String::from("中国建造场"));
        let codex = rules.build_codex_with_csf_map(Some(&art), &csf);

        let hits = codex.search("解放军");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "PLA");
        assert_eq!(hits[0].cameo.as_deref(), Some("PLAICON"));
        // Without CACNST owned, only CACNST itself (no prerequisites) is buildable.
        assert_eq!(codex.available_for("Confederation", &[], 1).len(), 1);
        // Once CACNST is owned, both CACNST and PLA (Prerequisite=CACNST) are unlocked.
        assert_eq!(
            codex.available_for("Confederation", &["CACNST"], 1).len(),
            2
        );
    }

    #[test]
    fn compiles_yr_mo_sides_ares_superweapons_and_lua_mod_injection() {
        let mo_ini = "\
            [Sides]\n\
            GDI=Americans\n\
            Nod=Russians\n\
            ThirdSide=YuriCountry\n\
            FourthSide=Guild1,Guild2,Guild3\n\
            Civilian=Neutral\n\
            Mutant=Special\n\
            [Countries]\n\
            0=Americans\n\
            1=Russians\n\
            2=YuriCountry\n\
            3=Guild1\n\
            [ArmorTypes]\n\
            foehn_composite=heavy\n\
            [VehicleTypes]\n\
            0=BFRT\n\
            1=FOEHN_MECH\n\
            [BFRT]\n\
            Name=Battle Fortress\n\
            Cost=2000\n\
            Strength=900\n\
            Armor=heavy\n\
            OpenTopped=yes\n\
            Bunkerable=no\n\
            Passengers=5\n\
            CanOccupyFire=yes\n\
            [FOEHN_MECH]\n\
            Name=Mega Walker\n\
            Owner=Guild1\n\
            Cost=2200\n\
            Strength=1200\n\
            Armor=foehn_composite\n\
            Locomotor={55D141B8-DB94-11d1-AC98-006008055BB5}\n\
            Shield.Strength=400\n\
            Shield.Armor=foehn_composite\n\
            AttachEffect.Duration=90\n\
            AttachEffect.SpeedMultiplier=1.25\n\
            EMP.Threshold=100\n\
            CanBeReversed=yes\n\
            ReverseEngineersAs=FOEHN_MECH\n\
            [SuperWeaponTypes]\n\
            0=UnitDelivSW\n\
            1=EmpPulseSW\n\
            2=GenWhSW\n\
            3=PsychDomSW\n\
            [UnitDelivSW]\n\
            Type=UnitDelivery\n\
            RechargeTime=2.5\n\
            Deliver.Types=FOEHN_MECH\n\
            [EmpPulseSW]\n\
            Type=EMPulse\n\
            RechargeTime=4\n\
            [GenWhSW]\n\
            Type=GenericWarhead\n\
            SW.Warhead=MO_WH\n\
            SW.Damage=500\n\
            [PsychDomSW]\n\
            Type=PsychicDominator\n\
            RechargeTime=10\n\
            [Warheads]\n\
            0=MO_WH\n\
            [MO_WH]\n\
            Versus.foehn_composite=60%\n";

        let doc = IniDocument::parse_str(mo_ini);
        let mut rules = RulesRegistry::compile(EditionId::Mo, &doc);

        assert_eq!(rules.sides.len(), 6);
        assert_eq!(
            rules.side_of_country("Guild1").map(|s| s.id.as_str()),
            Some("FourthSide")
        );
        let Some(mech) = rules.techno("FOEHN_MECH") else {
            panic!("missing FOEHN_MECH");
        };
        assert_eq!(mech.locomotor, LocomotorKind::Mech);
        assert_eq!(mech.shield.as_ref().map(|s| s.strength), Some(400));
        assert_eq!(
            mech.attach_effect.as_ref().map(|a| a.speed_mult_permille),
            Some(1250)
        );
        assert_eq!(mech.emp.threshold, 100);
        assert!(mech.can_be_reversed);
        assert_eq!(
            rules.warhead_versus_permille("MO_WH", "foehn_composite"),
            600
        );
        assert_eq!(
            rules.superweapon("UnitDelivSW").map(|s| &s.sw_type),
            Some(&SuperWeaponType::UnitDelivery)
        );
        assert_eq!(
            rules.superweapon("UnitDelivSW").map(|s| s.recharge_seconds),
            Some(150)
        );

        // Seamless runtime Lua mod injection
        rules.inject_mod_warhead(&ModWarheadDef {
            id: String::from("LUA_PLASMA_WH"),
            cell_spread_leptons: 512,
            verses_permille: vec![(String::from("foehn_composite"), 1400)],
            emp_ticks: 60,
            mind_control: false,
        });
        rules.inject_mod_weapon(&ModWeaponDef {
            id: String::from("LUA_PLASMA_GUN"),
            damage: 180,
            range_leptons: 1792,
            rof_ticks: 45,
            warhead: String::from("LUA_PLASMA_WH"),
            projectile: String::from("Cannon"),
            burst: 2,
        });
        rules.inject_mod_unit(&ModUnitDef {
            id: String::from("LUA_PRISM_WALKER"),
            display_name: String::from("Lua Prism Walker"),
            cost: 1600,
            strength: 650,
            speed: 6,
            armor: String::from("foehn_composite"),
            locomotor: String::from("Mech"),
            primary_weapon: Some(String::from("LUA_PLASMA_GUN")),
            secondary_weapon: None,
            art_image: Some(String::from("FOEHN_MECH")),
            shield_strength: 250,
        });
        rules.inject_mod_crate(&ModCrateDef {
            id: String::from("LUA_OVERCLOCK_CRATE"),
            display_name: String::from("Overclock Crate"),
            weight: 10,
            art_image: None,
        });
        rules.inject_mod_superweapon(&ModSuperWeaponDef {
            id: String::from("LUA_ORBITAL_DROP"),
            display_name: String::from("Orbital Drop"),
            sw_type: String::from("DropPod"),
            recharge_ticks: 1800,
            cameo_image: Some(String::from("DROPICON")),
        });

        assert_eq!(
            rules.warhead_versus_permille("LUA_PLASMA_WH", "foehn_composite"),
            1400
        );
        assert!(rules
            .techno("LUA_PRISM_WALKER")
            .is_some_and(|u| u.is_mod_injected));
        assert!(rules
            .weapon("LUA_PLASMA_GUN")
            .is_some_and(|w| w.is_mod_injected));
        assert!(rules
            .crate_def("LUA_OVERCLOCK_CRATE")
            .is_some_and(|c| c.is_mod_injected));
        assert_eq!(
            rules.superweapon("LUA_ORBITAL_DROP").map(|s| &s.sw_type),
            Some(&SuperWeaponType::DropPod)
        );
    }

    #[test]
    fn recognizes_all_vanilla_yr_and_19_ares_superweapon_types() {
        let cases = [
            ("Nuke", SuperWeaponType::Nuke),
            ("MultiMissile", SuperWeaponType::Nuke),
            ("IronCurtain", SuperWeaponType::IronCurtain),
            ("LightningStorm", SuperWeaponType::LightningStorm),
            ("ChronoSphere", SuperWeaponType::ChronoSphere),
            ("ChronoWarp", SuperWeaponType::ChronoWarp),
            ("ParaDrop", SuperWeaponType::ParaDrop),
            ("AmerParaDrop", SuperWeaponType::AmerParaDrop),
            ("PsychicDominator", SuperWeaponType::PsychicDominator),
            ("PsychicReveal", SuperWeaponType::PsychicReveal),
            ("ForceShield", SuperWeaponType::ForceShield),
            ("GeneticMutator", SuperWeaponType::GeneticMutator),
            ("GeneticConverter", SuperWeaponType::GeneticMutator),
            ("SpyPlane", SuperWeaponType::SpyPlane),
            ("UnitDelivery", SuperWeaponType::UnitDelivery),
            ("GenericWarhead", SuperWeaponType::GenericWarhead),
            ("EMPulse", SuperWeaponType::EMPulse),
            ("HunterSeeker", SuperWeaponType::HunterSeeker),
            ("DropPod", SuperWeaponType::DropPod),
            ("Battery", SuperWeaponType::Battery),
            ("SonarPulse", SuperWeaponType::SonarPulse),
            ("Firestorm", SuperWeaponType::Firestorm),
        ];
        for (raw, expected) in cases {
            assert_eq!(SuperWeaponType::from_ini_str(raw), expected);
        }
    }

    #[test]
    fn resolves_westwood_image_indirection_active_anims_and_infantry_sequences() {
        let rules_ini = "\
            [VehicleTypes]\n0=MTNK\n1=APOC\n\
            [InfantryTypes]\n0=E1\n\
            [BuildingTypes]\n0=GACNST\n1=CACNST\n\
            [MTNK]\nName=Grizzly Tank\nImage=GTNK\nCost=700\n\
            [APOC]\nName=Apocalypse Tank\nImage=MTNK\nCost=1750\n\
            [E1]\nName=GI\nImage=GI\nCost=200\n\
            [GACNST]\nName=Allied Construction Yard\nCost=2500\n\
            [CACNST]\nName=China Construction Yard\nImage=NACNST\nCost=2500\n";
        let art_ini = "\
            [GTNK]\nVoxel=yes\nCameo=GTNKICON\n\
            [MTNK]\nVoxel=yes\nCameo=MTNKICON\nTurretOffset=128\n\
            [GI]\nSequence=GSequence\nCameo=GIICON\n\
            [GSequence]\nReady=0,1,1\nGuard=0,1,1\nWalk=8,6,6\nCrawl=86,6,6\nProne=86,1,6\nFireUp=164,6,6\nFireProne=212,6,6\nDeployed=292,1,0\nDeployedFire=293,6,6\nDie1=134,15,0\nDie2=149,15,0\n\
            [GACNST]\nFoundation=4x4\nNewTheater=yes\nActiveAnim=GACNST_A\nActiveAnimTwo=GACNST_B\nIdleAnim=GACNST_C\nCameo=CNSTICON\n\
            [NACNST]\nFoundation=4x4\nNewTheater=yes\nActiveAnim=NACNST_A\nCameo=CNSTICON\n";

        let rules = RulesRegistry::compile(EditionId::Ra2, &IniDocument::parse_str(rules_ini));
        let art = ArtRegistry::compile(&IniDocument::parse_str(art_ini));

        // Grizzly [MTNK] must resolve [GTNK], NOT Apocalypse [MTNK]!
        let Some(grizzly) = rules.techno("MTNK") else {
            panic!("missing MTNK");
        };
        let g_art = art.resolve_for_techno(grizzly);
        assert_eq!(g_art.image, "GTNK");
        assert!(g_art.voxel);
        assert_eq!(g_art.cameo.as_deref(), Some("GTNKICON"));

        // Apocalypse [APOC] resolves [MTNK] with TurretOffset=128!
        let Some(apoc) = rules.techno("APOC") else {
            panic!("missing APOC");
        };
        let a_art = art.resolve_for_techno(apoc);
        assert_eq!(a_art.image, "MTNK");
        assert!(a_art.voxel);
        assert_eq!(a_art.cameo.as_deref(), Some("MTNKICON"));
        assert_eq!(a_art.turret_offset, 128);

        // GI [E1] resolves [GI] + [GSequence]!
        let Some(gi) = rules.techno("E1") else {
            panic!("missing E1");
        };
        let gi_art = art.resolve_for_techno(gi);
        assert_eq!(gi_art.image, "GI");
        assert_eq!(gi_art.sequence.as_deref(), Some("GSequence"));
        let Some(seq) = art.sequence("GSequence") else {
            panic!("missing GSequence");
        };
        assert_eq!(
            seq.walk,
            SeqSpan {
                start: 8,
                count: 6,
                facing_stride: 6
            }
        );
        assert_eq!(
            seq.deployed_fire,
            SeqSpan {
                start: 293,
                count: 6,
                facing_stride: 6
            }
        );

        // Building ActiveAnim* and CACNST -> NACNST indirection!
        let Some(gacnst) = rules.techno("GACNST") else {
            panic!("missing GACNST");
        };
        let gac_art = art.resolve_for_techno(gacnst);
        assert_eq!(gac_art.foundation, (4, 4));
        assert!(gac_art.new_theater);
        assert_eq!(
            gac_art.active_anims,
            vec!["GACNST_A", "GACNST_B", "GACNST_C"]
        );

        let Some(cacnst) = rules.techno("CACNST") else {
            panic!("missing CACNST");
        };
        let cac_art = art.resolve_for_techno(cacnst);
        assert_eq!(cac_art.image, "NACNST");
        assert_eq!(cac_art.foundation, (4, 4));
        assert_eq!(cac_art.active_anims, vec!["NACNST_A"]);
    }
}
