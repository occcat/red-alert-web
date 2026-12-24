//! 4-Edition (`ra2` / `roc` / `yr` / `mo`) metadata, procedural fallback rules/CSF/campaigns,
//! VFS asset overlay loader, and synthesized tactical audio bank.

use std::collections::BTreeMap;

use ra_audio::{AudioMixer, BgmTrack, StereoClip, TARGET_SAMPLE_RATE};
use ra_core::{EditionId, MemoryVfs};
use ra_formats::{decode_aud, decode_wav_pcm, AudioIdx, CsfFile, DecodedPcm};
use ra_ini::{ArtRegistry, IniDocument, IniOptions, MissionIr, RulesRegistry};
use ra_render::AmbientLightingTint;
use ra_sim::build_skirmish_preset_rules;
use serde::{Deserialize, Serialize};

/// Sound bank IDs for built-in synthesized or VFS-loaded SFX and EVA cues.
pub const SFX_UI_CLICK: u16 = 1;
pub const SFX_UNIT_SELECT: u16 = 2;
pub const SFX_UNIT_MOVE: u16 = 3;
pub const SFX_CANNON_FIRE: u16 = 4;
pub const SFX_LASER_FIRE: u16 = 5;
pub const SFX_EXPLOSION: u16 = 6;
pub const SFX_SUPERWEAPON: u16 = 7;
pub const SFX_EVA_ONLINE: u16 = 100;
pub const SFX_EVA_UNIT_READY: u16 = 101;
pub const SFX_EVA_CONSTRUCTION: u16 = 102;
pub const SFX_EVA_REINFORCEMENTS: u16 = 103;
pub const SFX_EVA_SW_READY: u16 = 104;
pub const SFX_EVA_LOW_POWER: u16 = 105;
pub const SFX_EVA_VICTORY: u16 = 106;
pub const SFX_EVA_DEFEAT: u16 = 107;
pub const SFX_EVA_MOD_RELOAD: u16 = 108;

/// Playable faction descriptor presented in the Skirmish / Edition UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionOption {
    pub country_id: String,
    pub display_name: String,
    pub side_name: String,
    pub color_slot: u8,
    pub starting_mcv: String,
    pub vanguard_types: Vec<String>,
}

/// Built-in playable campaign mission descriptor for an edition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignMissionInfo {
    pub index: u32,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub player_country: String,
    pub enemy_country: String,
    pub theater: String,
}

/// Static metadata for each of the 4 supported Red Alert 2 editions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditionInfo {
    pub slug: String,
    pub display_name: String,
    pub version_tag: String,
    pub accent_hex: String,
    pub summary: String,
    pub factions: Vec<FactionOption>,
    pub missions: Vec<CampaignMissionInfo>,
}

/// Converts a raw numeric edition ID (`0..=3`) into [`EditionId`].
#[inline]
pub const fn edition_from_u32(raw: u32) -> EditionId {
    match raw {
        1 => EditionId::Roc,
        2 => EditionId::Yr,
        3 => EditionId::Mo,
        _ => EditionId::Ra2,
    }
}

/// Returns rich UI metadata, factions, and campaign missions for `edition`.
pub fn edition_info(edition: EditionId) -> EditionInfo {
    match edition {
        EditionId::Ra2 => EditionInfo {
            slug: String::from("ra2"),
            display_name: String::from("红警原版"),
            version_tag: String::from("v1.006"),
            accent_hex: String::from("#3b82f6"),
            summary: String::from("盟军与苏军双阵营经典原版战役与遭遇战"),
            factions: vec![
                FactionOption {
                    country_id: String::from("Americans"),
                    display_name: String::from("美国（盟军）"),
                    side_name: String::from("盟军"),
                    color_slot: 3,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("MTNK"),
                        String::from("MTNK"),
                        String::from("E1"),
                        String::from("E1"),
                        String::from("CMIN"),
                    ],
                },
                FactionOption {
                    country_id: String::from("Russians"),
                    display_name: String::from("苏俄（苏军）"),
                    side_name: String::from("苏军"),
                    color_slot: 2,
                    starting_mcv: String::from("SMCV"),
                    vanguard_types: vec![
                        String::from("HTNK"),
                        String::from("HTNK"),
                        String::from("APOC"),
                        String::from("E2"),
                        String::from("E2"),
                    ],
                },
            ],
            missions: vec![
                CampaignMissionInfo {
                    index: 0,
                    id: String::from("ra2_all01"),
                    title: String::from("盟军第 1 关：孤胆守卫"),
                    subtitle: String::from("守卫自由港基地并肃清苏军先遣装甲部队"),
                    player_country: String::from("Americans"),
                    enemy_country: String::from("Russians"),
                    theater: String::from("TEMPERATE"),
                },
                CampaignMissionInfo {
                    index: 1,
                    id: String::from("ra2_sov01"),
                    title: String::from("苏军第 1 关：红色黎明"),
                    subtitle: String::from("率领犀牛坦克群摧毁盟军前线指挥中心"),
                    player_country: String::from("Russians"),
                    enemy_country: String::from("Americans"),
                    theater: String::from("URBAN"),
                },
            ],
        },
        EditionId::Roc => EditionInfo {
            slug: String::from("roc"),
            display_name: String::from("共和国之辉"),
            version_tag: String::from("RoC"),
            accent_hex: String::from("#dc2626"),
            summary: String::from(
                "经典中国阵营（Confederation 槽位覆盖）：解放军、中国建造场与天启改",
            ),
            factions: vec![
                FactionOption {
                    country_id: String::from("Confederation"),
                    display_name: String::from("中国（共和国之辉）"),
                    side_name: String::from("中国"),
                    color_slot: 10,
                    starting_mcv: String::from("CMCV"),
                    vanguard_types: vec![
                        String::from("APOC"),
                        String::from("HTNK"),
                        String::from("PLA"),
                        String::from("PLA"),
                        String::from("PLA"),
                    ],
                },
                FactionOption {
                    country_id: String::from("Americans"),
                    display_name: String::from("盟军联军"),
                    side_name: String::from("盟军"),
                    color_slot: 3,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("MTNK"),
                        String::from("MTNK"),
                        String::from("E1"),
                        String::from("E1"),
                    ],
                },
            ],
            missions: vec![
                CampaignMissionInfo {
                    index: 0,
                    id: String::from("roc_chn01"),
                    title: String::from("中国第 1 关：神州崛起"),
                    subtitle: String::from("展开中国基地车，部署解放军与天启编队击退来犯敌军"),
                    player_country: String::from("Confederation"),
                    enemy_country: String::from("Americans"),
                    theater: String::from("TEMPERATE"),
                },
                CampaignMissionInfo {
                    index: 1,
                    id: String::from("roc_chn02"),
                    title: String::from("中国第 2 关：东海防线"),
                    subtitle: String::from("依托解放军沙袋阵地与重型坦克守卫沿海战略基地"),
                    player_country: String::from("Confederation"),
                    enemy_country: String::from("Russians"),
                    theater: String::from("SNOW"),
                },
            ],
        },
        EditionId::Yr => EditionInfo {
            slug: String::from("yr"),
            display_name: String::from("尤里的复仇"),
            version_tag: String::from("v1.001"),
            accent_hex: String::from("#9333ea"),
            summary: String::from("三阵营混战：心灵控制、奴隶矿场、战斗要塞与 12 种超级武器"),
            factions: vec![
                FactionOption {
                    country_id: String::from("YuriCountry"),
                    display_name: String::from("尤里阵营"),
                    side_name: String::from("尤里"),
                    color_slot: 7,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("MIND"),
                        String::from("SMIN"),
                        String::from("BRUTE"),
                        String::from("BRUTE"),
                    ],
                },
                FactionOption {
                    country_id: String::from("Americans"),
                    display_name: String::from("盟军（战斗要塞）"),
                    side_name: String::from("盟军"),
                    color_slot: 3,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("BFRT"),
                        String::from("MTNK"),
                        String::from("E1"),
                        String::from("E1"),
                    ],
                },
            ],
            missions: vec![
                CampaignMissionInfo {
                    index: 0,
                    id: String::from("yr_all01"),
                    title: String::from("盟军第 1 关：时空逆转"),
                    subtitle: String::from("阻击尤里心灵突击车，保护时空转换器能源供应"),
                    player_country: String::from("Americans"),
                    enemy_country: String::from("YuriCountry"),
                    theater: String::from("URBAN"),
                },
                CampaignMissionInfo {
                    index: 1,
                    id: String::from("yr_yuri01"),
                    title: String::from("尤里第 1 关：心灵支配"),
                    subtitle: String::from("操控心灵控制与奴隶矿场扩张，瓦解盟军防线"),
                    player_country: String::from("YuriCountry"),
                    enemy_country: String::from("Americans"),
                    theater: String::from("DESERT"),
                },
            ],
        },
        EditionId::Mo => EditionInfo {
            slug: String::from("mo"),
            display_name: String::from("心灵终结"),
            version_tag: String::from("v3.3.6"),
            accent_hex: String::from("#14b8a6"),
            summary: String::from(
                "四阵营 6+ Sides、200+ 动态护甲、焚风护盾、附加效果与 19 种 Ares 超武",
            ),
            factions: vec![
                FactionOption {
                    country_id: String::from("Foehn"),
                    display_name: String::from("焚风反抗军（Foehn）"),
                    side_name: String::from("焚风反抗军"),
                    color_slot: 9,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("FOEHNTNK"),
                        String::from("FOEHNTNK"),
                        String::from("E1"),
                        String::from("CMIN"),
                    ],
                },
                FactionOption {
                    country_id: String::from("YuriCountry"),
                    display_name: String::from("厄普西隆（Epsilon）"),
                    side_name: String::from("厄普西隆"),
                    color_slot: 7,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("MIND"),
                        String::from("SMIN"),
                        String::from("BRUTE"),
                    ],
                },
                FactionOption {
                    country_id: String::from("Americans"),
                    display_name: String::from("盟军太平洋阵线"),
                    side_name: String::from("盟军"),
                    color_slot: 3,
                    starting_mcv: String::from("AMCV"),
                    vanguard_types: vec![
                        String::from("BFRT"),
                        String::from("MTNK"),
                        String::from("E1"),
                    ],
                },
            ],
            missions: vec![
                CampaignMissionInfo {
                    index: 0,
                    id: String::from("mo_foehn01"),
                    title: String::from("焚风第 1 关：新星觉醒"),
                    subtitle: String::from("启动焚风护盾重坦与 Ares 超级武器，突破厄普西隆封锁"),
                    player_country: String::from("Foehn"),
                    enemy_country: String::from("YuriCountry"),
                    theater: String::from("LUNAR"),
                },
                CampaignMissionInfo {
                    index: 1,
                    id: String::from("mo_eps01"),
                    title: String::from("厄普西隆第 1 关：心灵日蚀"),
                    subtitle: String::from("运用 EMP 与心灵支配器压制盟军重装集群"),
                    player_country: String::from("YuriCountry"),
                    enemy_country: String::from("Americans"),
                    theater: String::from("NEWURBAN"),
                },
            ],
        },
    }
}

/// Returns the signature ambient lighting tint for `edition`.
pub fn edition_ambient_tint(edition: EditionId) -> AmbientLightingTint {
    match edition {
        EditionId::Ra2 => AmbientLightingTint::DAYLIGHT,
        EditionId::Roc => AmbientLightingTint {
            ambient: 1.02,
            tint_rgb: [1.04, 1.0, 0.96],
            min_shade_scale: 0.25,
            max_shade_scale: 1.75,
        },
        EditionId::Yr => AmbientLightingTint {
            ambient: 0.94,
            tint_rgb: [1.02, 0.95, 1.08],
            min_shade_scale: 0.24,
            max_shade_scale: 1.72,
        },
        EditionId::Mo => AmbientLightingTint {
            ambient: 0.92,
            tint_rgb: [0.90, 1.04, 1.08],
            min_shade_scale: 0.22,
            max_shade_scale: 1.78,
        },
    }
}

/// Loads rules, art, and CSF string table for `edition`, overlaying any real INI/CSF assets
/// present in `vfs` over the deterministic built-in preset rules.
pub fn load_edition_data(
    edition: EditionId,
    vfs: &MemoryVfs,
) -> (RulesRegistry, ArtRegistry, BTreeMap<String, String>) {
    let mut rules = build_skirmish_preset_rules(edition);
    let mut csf_labels = default_csf_labels(edition);

    // Attempt to load real Westwood/Ares rules INI from VFS if mounted.
    let rule_candidates: &[&str] = match edition {
        EditionId::Mo => &["rulesmo.ini", "ini/rulesmo.ini", "rulesmd.ini", "rules.ini"],
        EditionId::Yr => &["rulesmd.ini", "ini/rulesmd.ini", "rules.ini"],
        EditionId::Roc | EditionId::Ra2 => &["rules.ini", "ini/rules.ini"],
    };
    let ini_opts = IniOptions::default();
    for path in rule_candidates {
        if vfs.contains(path) {
            if let Ok(mut doc) = IniDocument::parse_from_vfs(vfs, path, &ini_opts) {
                let _ = doc.resolve_inheritance(&ini_opts);
                let compiled = RulesRegistry::compile(edition, &doc);
                if !compiled.technos.is_empty() {
                    rules = compiled;
                }
                break;
            }
        }
    }

    // Ensure iconic signature units (Prism Tank & Kirov Airship) are present in preset rules
    // when no full VFS `rules*.ini` overrides them.
    ensure_iconic_builtin_units(&mut rules, edition);

    // Attempt to load real art*.ini from VFS if mounted.
    let art_candidates: &[&str] = match edition {
        EditionId::Mo => &["artmo.ini", "ini/artmo.ini", "artmd.ini", "art.ini"],
        EditionId::Yr => &["artmd.ini", "ini/artmd.ini", "art.ini"],
        EditionId::Roc | EditionId::Ra2 => &["art.ini", "ini/art.ini"],
    };
    let mut art = ArtRegistry::default();
    for path in art_candidates {
        if vfs.contains(path) {
            if let Ok(doc) = IniDocument::parse_from_vfs(vfs, path, &ini_opts) {
                art = ArtRegistry::compile(&doc);
                break;
            }
        }
    }

    // Attempt to parse real Westwood `.csf` stringtables from VFS (supporting Ares multi-CSF).
    // Preserve built-in Chinese display labels when an official English-only `.csf` overrides a
    // key with pure ASCII text so bilingual Chinese+English codex search always works.
    let csf_candidates: &[&str] = match edition {
        EditionId::Mo => &[
            "stringtable11.csf",
            "stringtable00.csf",
            "ra2md.csf",
            "ra2.csf",
        ],
        EditionId::Yr => &["ra2md.csf", "langmd/ra2md.csf", "ra2.csf"],
        EditionId::Roc | EditionId::Ra2 => &["ra2.csf", "language/ra2.csf"],
    };
    // Keys in `csf_labels` are stored normalized to ASCII lowercase for O(log N) lookups
    // across 15,000+ real Westwood/Ares `.csf` entries with zero linear scans.
    let lower_default_keys = csf_labels.clone();
    for path in csf_candidates {
        if let Some(bytes) = vfs.resolve(path) {
            if let Ok(parsed) = CsfFile::parse(bytes) {
                for (k, entry) in parsed.entries {
                    let trimmed = entry.value.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let incoming_is_ascii = trimmed.is_ascii();
                    let k_low = k.to_ascii_lowercase();
                    if incoming_is_ascii {
                        if let Some(zh) = lower_default_keys.get(&k_low) {
                            if !zh.is_ascii() && !zh.contains(trimmed) {
                                csf_labels.insert(k_low, format!("{zh} ({trimmed})"));
                                continue;
                            }
                        }
                    }
                    csf_labels.insert(k_low, entry.value);
                }
            }
        }
    }

    (rules, art, csf_labels)
}

/// Built-in localized Chinese CSF display names covering all 4 editions' units, buildings,
/// superweapons, and campaign subtitles so zero-asset instant demo mode is immediately readable.
pub fn default_csf_labels(edition: EditionId) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let entries: &[(&str, &str)] = &[
        ("Name:E1", "美国大兵"),
        ("Name:E2", "动员兵"),
        ("Name:PLA", "中国解放军"),
        ("Name:YURI", "尤里复制人"),
        ("Name:BRUTE", "狂兽人"),
        ("Name:SLAV", "矿奴"),
        ("Name:MTNK", "灰熊主战坦克"),
        ("Name:HTNK", "犀牛重型坦克"),
        ("Name:APOC", "天启坦克"),
        ("Name:SREF", "光棱坦克"),
        ("Name:ZEP", "基洛夫空艇"),
        ("Name:AMCV", "盟军基地车"),
        ("Name:SMCV", "苏军基地车"),
        ("Name:CMCV", "中国基地车"),
        ("Name:CMIN", "超时空采矿车"),
        ("Name:HARV", "武装采矿车"),
        ("Name:SMIN", "奴隶矿场"),
        ("Name:MIND", "心灵控制车"),
        ("Name:BFRT", "战斗要塞"),
        ("Name:FOEHNTNK", "焚风护盾重坦"),
        ("Name:DEST", "驱逐舰"),
        ("Name:SUB", "台风攻击潜艇"),
        ("Name:ORCA", "入侵者战机"),
        ("Name:HORNET", "大黄蜂舰载机"),
        ("Name:GACNST", "盟军建造场"),
        ("Name:NACNST", "苏军建造场"),
        ("Name:CACNST", "中国建造场"),
        ("Name:YACNST", "尤里建造场"),
        ("Name:GAPOWR", "发电厂"),
        ("Name:NAPOWR", "磁能反应炉"),
        ("Name:GAREFN", "盟军矿石精炼厂"),
        ("Name:NAREFN", "苏军矿石精炼厂"),
        ("Name:GAPILE", "盟军兵营"),
        ("Name:NAHAND", "苏军兵营"),
        ("Name:GAWEAP", "盟军战车工厂"),
        ("Name:NAWEAP", "苏军战车工厂"),
        ("Name:GARADA", "空指部雷达"),
        ("Name:GAAIRC", "空军机场"),
        ("Name:GAYARD", "盟军船坞"),
        ("Name:GAPILL", "机枪碉堡"),
        ("Name:CIVBUNK", "平民掩体"),
        ("Name:TANKBUNK", "坦克碉堡"),
        ("Name:NukeSpecial", "核弹发射井"),
        ("Name:IronCurtainSpecial", "铁幕装置"),
        ("Name:ForceShieldSpecial", "立场护盾"),
        ("Name:ChronoSphereSpecial", "超时空传送仪"),
        ("Name:LightningStormSpecial", "闪电风暴"),
        ("Name:PsychicDominatorSpecial", "心灵支配器"),
        ("Name:GeneticMutatorSpecial", "基因突变器"),
        ("Name:PsychicRevealSpecial", "心灵探测"),
        ("Name:SpyPlaneSpecial", "侦察机"),
        ("Name:ParaDropSpecial", "空降增援"),
        ("Name:AmerParaDropSpecial", "美国空降兵"),
        ("Name:UnitDeliverySpecial", "Ares 单位空投"),
        ("Name:GenericWarheadSpecial", "战术弹头打击"),
        ("Name:EMPulseSpecial", "电磁脉冲炮"),
        ("Name:HunterSeekerSpecial", "猎杀无人机"),
        ("Name:DropPodSpecial", "轨道空降仓"),
        ("Name:BatterySpecial", "应急能源电池"),
        ("Name:SonarPulseSpecial", "声呐脉冲"),
        ("Name:FirestormSpecial", "火风暴护盾"),
        (
            "TXT_MISSION_START",
            "作战指令已下达：建立基地防线并摧毁敌军指挥核心。",
        ),
        ("TXT_REINFORCEMENTS", "增援部队已抵达前线集结点！"),
        (
            "TXT_ROC_PLA_SANDBAG_DEPLOYED",
            "解放军已构筑沙袋阵地（减伤 35%）",
        ),
        (
            "TXT_CHRONO_OVERDRIVE",
            "超时空超频箱激活：单位机动与护盾大幅提升！",
        ),
        ("TXT_TEMPEST_SURGE_LAUNCHED", "焚风风暴涌动超武已发射！"),
        ("EVA_ONLINE", "EVA：战场控制已联机"),
        ("EVA_UNIT_READY", "EVA：单位训练完成"),
        ("EVA_CONSTRUCTION", "EVA：建筑建造完成"),
        ("EVA_REINFORCEMENTS", "EVA：增援部队已抵达"),
        ("EVA_SW_READY", "EVA：超级武器已就绪"),
        ("EVA_LOW_POWER", "EVA：电力不足，雷达离线"),
        ("EVA_VICTORY", "EVA：任务完成！战役胜利"),
        ("EVA_DEFEAT", "EVA：任务失败"),
    ];
    for (k, v) in entries {
        map.insert(k.to_ascii_lowercase(), (*v).to_owned());
    }
    if edition == EditionId::Roc {
        map.insert(String::from("name:confederation"), String::from("中国"));
    }
    map
}

fn ensure_iconic_builtin_units(rules: &mut RulesRegistry, edition: EditionId) {
    let edition_extra = match edition {
        EditionId::Ra2 => "\
            [InfantryTypes]\n0=E1\n\
            [VehicleTypes]\n0=MTNK\n1=SREF\n\
            [AircraftTypes]\n0=ZEP\n\
            [E1]\nName=GI\nUIName=Name:E1\nOwner=Americans\nCost=200\nStrength=125\nArmor=none\nSpeed=5\nTechLevel=1\nPrimary=M60\nLocomotor=Walk\n\
            [MTNK]\nName=Grizzly Tank\nUIName=Name:MTNK\nImage=GTNK\nOwner=Americans\nCost=700\nStrength=300\nArmor=heavy\nSpeed=7\nTechLevel=1\nPrimary=105mm\nLocomotor=Drive\n",
        EditionId::Roc => "\
            [InfantryTypes]\n0=PLA\n\
            [VehicleTypes]\n0=APOC\n1=SREF\n\
            [AircraftTypes]\n0=ZEP\n\
            [PLA]\nName=PLA Infantry\nUIName=Name:PLA\nOwner=Confederation\nCost=150\nStrength=200\nArmor=flak\nSpeed=5\nTechLevel=1\nPrimary=M60\nLocomotor=Walk\n\
            [APOC]\nName=Apocalypse Tank\nUIName=Name:APOC\nImage=MTNK\nOwner=Russians,Confederation\nCost=1750\nStrength=800\nArmor=heavy\nSpeed=4\nTechLevel=6\nPrimary=120mm\nLocomotor=Drive\n",
        EditionId::Yr => "\
            [InfantryTypes]\n0=YURI\n\
            [VehicleTypes]\n0=MIND\n1=SREF\n\
            [AircraftTypes]\n0=ZEP\n\
            [YURI]\nName=Yuri Clone\nUIName=Name:YURI\nOwner=YuriCountry\nCost=800\nStrength=125\nArmor=none\nSpeed=5\nTechLevel=5\nPrimary=PsiWave\nMindControl=yes\nLocomotor=Walk\n\
            [MIND]\nName=Mastermind\nUIName=Name:MIND\nOwner=YuriCountry\nCost=1750\nStrength=500\nArmor=heavy\nSpeed=5\nTechLevel=7\nPrimary=PsiWave\nMindControl=yes\nLocomotor=Drive\n",
        EditionId::Mo => "\
            [VehicleTypes]\n0=FOEHNTNK\n1=SREF\n\
            [AircraftTypes]\n0=ZEP\n\
            [FOEHNTNK]\nName=Foehn Tank\nUIName=Name:FOEHNTNK\nImage=MSAW\nOwner=Foehn,Guild1\nCost=1400\nStrength=450\nArmor=heavy\nSpeed=7\nTechLevel=1\nPrimary=120mm\nShield.Strength=300\nLocomotor=Drive\n",
    };
    let extra_ini = format!(
        "{edition_extra}\
        [SREF]\nName=Prism Tank\nUIName=Name:SREF\nOwner=Americans\nCost=1200\nStrength=150\nArmor=light\nSpeed=4\nTechLevel=6\nPrimary=PrismCannon\nLocomotor=Drive\nPrerequisite=GAWEAP\n\
        [ZEP]\nName=Kirov Airship\nUIName=Name:ZEP\nOwner=Russians,Confederation\nCost=2000\nStrength=2000\nArmor=heavy\nSpeed=3\nTechLevel=7\nPrimary=BlimpBomb\nLocomotor=Fly\nPrerequisite=NAWEAP\n\
        [PrismCannon]\nDamage=120\nROF=80\nRange=8\nWarhead=AP\nProjectile=InvisibleHigh\n\
        [BlimpBomb]\nDamage=250\nROF=45\nRange=2\nWarhead=AP\nProjectile=Cannon\n"
    );
    let doc = IniDocument::parse_str(&extra_ini);
    let mut extra = RulesRegistry::compile(edition, &doc);
    for (k, w) in extra.weapons {
        rules.weapons.entry(k).or_insert(w);
    }
    for id in extra.infantry_ids {
        let norm = id.to_ascii_lowercase();
        if let (Some(t), std::collections::btree_map::Entry::Vacant(e)) =
            (extra.technos.remove(&norm), rules.technos.entry(norm))
        {
            e.insert(t);
            rules.infantry_ids.push(id);
        }
    }
    for id in extra.vehicle_ids {
        let norm = id.to_ascii_lowercase();
        if let (Some(t), std::collections::btree_map::Entry::Vacant(e)) =
            (extra.technos.remove(&norm), rules.technos.entry(norm))
        {
            e.insert(t);
            rules.vehicle_ids.push(id);
        }
    }
    for id in extra.aircraft_ids {
        let norm = id.to_ascii_lowercase();
        if let (Some(t), std::collections::btree_map::Entry::Vacant(e)) =
            (extra.technos.remove(&norm), rules.technos.entry(norm))
        {
            e.insert(t);
            rules.aircraft_ids.push(id);
        }
    }
}

/// Generates an authentic Westwood/Ares `.map` INI string for a built-in campaign mission,
/// compiled through `ra-ini::MissionIr` and transpiled to Lua 5.4 by `CampaignTranspiler`.
pub fn build_builtin_campaign_ir(
    edition: EditionId,
    mission_idx: u32,
) -> (CampaignMissionInfo, MissionIr) {
    let info = edition_info(edition);
    let idx = (mission_idx as usize) % info.missions.len().max(1);
    let mission = info
        .missions
        .get(idx)
        .cloned()
        .unwrap_or(CampaignMissionInfo {
            index: 0,
            id: String::from("default_mission"),
            title: String::from("默认战役任务"),
            subtitle: String::from("摧毁敌方指挥部"),
            player_country: String::from("Americans"),
            enemy_country: String::from("Russians"),
            theater: String::from("TEMPERATE"),
        });

    let (reinf_unit, enemy_unit, ares_check_unit) = match edition {
        EditionId::Ra2 => ("MTNK", "HTNK", "MTNK"),
        EditionId::Roc => ("PLA", "MTNK", "APOC"),
        EditionId::Yr => ("BFRT", "MIND", "BFRT"),
        EditionId::Mo => ("FOEHNTNK", "MIND", "FOEHNTNK"),
    };

    let ini = format!(
        "[Basic]\n\
         Name={title}\n\
         Player={player}\n\
         Official=yes\n\
         [Map]\n\
         Size=0,0,48,48\n\
         LocalSize=2,2,44,44\n\
         Theater={theater}\n\
         [Waypoints]\n\
         0=10010\n\
         1=16014\n\
         2=32032\n\
         [VariableNames]\n\
         0=IntroComplete,0\n\
         1=WaveCount,0\n\
         [TaskForces]\n\
         0=TF_REINF\n\
         1=TF_ENEMY\n\
         [TF_REINF]\n\
         Name=Vanguard Reinforcements\n\
         0=2,{reinf_unit}\n\
         [TF_ENEMY]\n\
         Name=Enemy Patrol\n\
         0=2,{enemy_unit}\n\
         [ScriptTypes]\n\
         0=SCR_ADVANCE\n\
         [SCR_ADVANCE]\n\
         Name=Advance Patrol\n\
         0=3,1\n\
         1=0,0\n\
         [TeamTypes]\n\
         0=TM_REINF\n\
         1=TM_ENEMY\n\
         [TM_REINF]\n\
         Name=Allied Vanguard\n\
         House={player}\n\
         TaskForce=TF_REINF\n\
         Script=SCR_ADVANCE\n\
         Waypoint=A\n\
         [TM_ENEMY]\n\
         Name=Enemy Raid\n\
         House={enemy}\n\
         TaskForce=TF_ENEMY\n\
         Script=SCR_ADVANCE\n\
         Waypoint=C\n\
         [Tags]\n\
         TAG_INTRO=0,Mission Briefing,TR_INTRO\n\
         TAG_REINF=0,Early Reinforcements,TR_REINF\n\
         TAG_ARES=2,Ares Force Monitor,TR_ARES\n\
         [Triggers]\n\
         TR_INTRO={player},<none>,MissionBriefing,0,1,1,1,0\n\
         TR_REINF={player},<none>,EarlyReinforce,0,1,1,1,0\n\
         TR_ARES={player},<none>,AresCheck,0,1,1,1,0\n\
         [Events]\n\
         TR_INTRO=1,13,0,1\n\
         TR_REINF=1,13,0,20\n\
         TR_ARES=1,81,2,1,{ares_check_unit}\n\
         [Actions]\n\
         TR_INTRO=2,11,4,TXT_MISSION_START,0,0,0,0,A,21,0,EVA_ONLINE,0,0,0,0,A\n\
         TR_REINF=2,80,0,TM_REINF,0,0,0,0,B,11,4,TXT_REINFORCEMENTS,0,0,0,0,A\n\
         TR_ARES=1,36,0,1,0,0,0,0,A\n",
        title = mission.title,
        player = mission.player_country,
        enemy = mission.enemy_country,
        theater = mission.theater,
        reinf_unit = reinf_unit,
        enemy_unit = enemy_unit,
        ares_check_unit = ares_check_unit,
    );

    let ir = MissionIr::parse_str(&ini);
    (mission, ir)
}

/// Populates `mixer` with crisp procedural stereo sound effects & EVA tones, overlaid with any
/// real `.aud` / `.wav` files mounted inside `vfs`.
pub fn populate_audio_bank(mixer: &mut AudioMixer, edition: EditionId, vfs: &MemoryVfs) {
    // Crisp synthesized tactical cues (44.1 kHz stereo PCM) so audio is immediately alive.
    mixer.register_clip(SFX_UI_CLICK, synth_tone_clip(880.0, 1320.0, 0.045, 0.30));
    mixer.register_clip(SFX_UNIT_SELECT, synth_tone_clip(520.0, 660.0, 0.06, 0.32));
    mixer.register_clip(SFX_UNIT_MOVE, synth_tone_clip(440.0, 740.0, 0.075, 0.34));
    mixer.register_clip(SFX_CANNON_FIRE, synth_percussion_clip(145.0, 0.14, 0.55));
    mixer.register_clip(SFX_LASER_FIRE, synth_tone_clip(1480.0, 420.0, 0.12, 0.40));
    mixer.register_clip(SFX_EXPLOSION, synth_percussion_clip(85.0, 0.24, 0.65));
    mixer.register_clip(SFX_SUPERWEAPON, synth_tone_clip(180.0, 920.0, 0.35, 0.55));

    let base_freq = match edition {
        EditionId::Ra2 => 523.25,
        EditionId::Roc => 587.33,
        EditionId::Yr => 466.16,
        EditionId::Mo => 659.25,
    };
    mixer.register_clip(SFX_EVA_ONLINE, synth_chime_clip(base_freq, 0.20, 0.42));
    mixer.register_clip(
        SFX_EVA_UNIT_READY,
        synth_chime_clip(base_freq * 1.25, 0.16, 0.38),
    );
    mixer.register_clip(
        SFX_EVA_CONSTRUCTION,
        synth_chime_clip(base_freq * 1.12, 0.18, 0.38),
    );
    mixer.register_clip(
        SFX_EVA_REINFORCEMENTS,
        synth_chime_clip(base_freq * 1.5, 0.22, 0.42),
    );
    mixer.register_clip(
        SFX_EVA_SW_READY,
        synth_chime_clip(base_freq * 0.75, 0.28, 0.48),
    );
    mixer.register_clip(SFX_EVA_LOW_POWER, synth_tone_clip(320.0, 220.0, 0.22, 0.45));
    mixer.register_clip(
        SFX_EVA_VICTORY,
        synth_chime_clip(base_freq * 1.5, 0.32, 0.50),
    );
    mixer.register_clip(SFX_EVA_DEFEAT, synth_tone_clip(280.0, 140.0, 0.30, 0.45));
    mixer.register_clip(SFX_EVA_MOD_RELOAD, synth_chime_clip(880.0, 0.14, 0.40));

    // 1. Decode authentic clips directly from raw `audio.idx` + `audio.bag` (or `audiomd.*`) when mounted.
    let bag_pairs: &[(&str, &str)] = match edition {
        EditionId::Yr | EditionId::Mo => {
            &[("audiomd.idx", "audiomd.bag"), ("audio.idx", "audio.bag")]
        }
        EditionId::Ra2 | EditionId::Roc => {
            &[("audio.idx", "audio.bag"), ("audiomd.idx", "audiomd.bag")]
        }
    };
    let bag_clip_map: &[(u16, &[&str])] = &[
        (SFX_UI_CLICK, &["uplace", "gclick", "bclick", "uclick"]),
        (
            SFX_UNIT_SELECT,
            &["igisea", "igiseb", "igisec", "vgrisea", "vgriseb"],
        ),
        (SFX_UNIT_MOVE, &["igimoa", "igimob", "vgrimoa", "vgrimob"]),
        (
            SFX_CANNON_FIRE,
            &["vgrifira", "vgrifirb", "vtnkfira", "120mm", "bgun2"],
        ),
        (
            SFX_LASER_FIRE,
            &["vprifira", "vprifirb", "btesat1a", "glaser"],
        ),
        (
            SFX_EXPLOSION,
            &["gexp01a", "gexp02a", "gexp03a", "gexp14a", "xplos"],
        ),
        (SFX_SUPERWEAPON, &["snuklaua", "sweasira", "schrmova"]),
        (SFX_EVA_ONLINE, &["ceva001", "ceva048", "seva001"]),
        (SFX_EVA_UNIT_READY, &["ceva062", "seva062"]),
        (SFX_EVA_CONSTRUCTION, &["ceva052", "seva052"]),
        (SFX_EVA_REINFORCEMENTS, &["ceva058", "seva058"]),
        (SFX_EVA_SW_READY, &["ceva059", "ceva060", "seva059"]),
        (SFX_EVA_LOW_POWER, &["ceva053", "seva053"]),
        (SFX_EVA_VICTORY, &["ceva002", "seva002"]),
        (SFX_EVA_DEFEAT, &["ceva003", "seva003"]),
    ];
    for &(idx_path, bag_path) in bag_pairs {
        if let (Some(idx_bytes), Some(bag_bytes)) = (vfs.resolve(idx_path), vfs.resolve(bag_path)) {
            if let Ok(idx) = AudioIdx::parse(idx_bytes) {
                for &(sound_id, names) in bag_clip_map {
                    for &clip_name in names {
                        if let Some(entry) = idx.find(clip_name) {
                            if let Ok(pcm) = AudioIdx::decode_bag_entry(entry, bag_bytes) {
                                if !pcm.samples.is_empty() {
                                    mixer.register_clip(
                                        sound_id,
                                        ra_audio::resample_pcm_to_44100_stereo(&pcm),
                                    );
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Overlay explicit `.wav` / `.aud` clips mounted under `audio/` (from RA2PACK1 bundles or overlays).
    let vfs_sfx_stems: &[(&str, u16)] = &[
        ("audio/click", SFX_UI_CLICK),
        ("audio/select", SFX_UNIT_SELECT),
        ("audio/move", SFX_UNIT_MOVE),
        ("audio/cannon", SFX_CANNON_FIRE),
        ("audio/laser", SFX_LASER_FIRE),
        ("audio/explode", SFX_EXPLOSION),
        ("audio/superweapon", SFX_SUPERWEAPON),
        ("audio/eva_online", SFX_EVA_ONLINE),
        ("audio/eva_unit_ready", SFX_EVA_UNIT_READY),
        ("audio/eva_construction", SFX_EVA_CONSTRUCTION),
        ("audio/eva_reinforcements", SFX_EVA_REINFORCEMENTS),
        ("audio/eva_sw_ready", SFX_EVA_SW_READY),
        ("audio/eva_low_power", SFX_EVA_LOW_POWER),
        ("audio/eva_victory", SFX_EVA_VICTORY),
        ("audio/eva_defeat", SFX_EVA_DEFEAT),
    ];
    for &(stem, id) in vfs_sfx_stems {
        if let Some(pcm) = load_vfs_audio_clip(vfs, stem) {
            mixer.register_clip(id, ra_audio::resample_pcm_to_44100_stereo(&pcm));
        }
    }

    // Install a subtle looping synthetic tactical ambient pulse BGM track.
    if mixer.bgm().track_count() == 0 {
        let bgm_clip = synth_ambient_loop(edition);
        let idx = mixer.add_bgm_track(BgmTrack {
            id: 900,
            title: format!("{} Tactical Theme", edition.display_name()),
            asset_path: format!("audio/theme_{}.wav", edition.slug()),
            clip: Some(bgm_clip),
        });
        mixer.bgm_mut().set_volume(0.18);
        let _ = mixer.play_bgm_track(idx, true);
    }
}

fn load_vfs_audio_clip(vfs: &MemoryVfs, stem: &str) -> Option<DecodedPcm> {
    let wav_path = format!("{stem}.wav");
    if let Some(bytes) = vfs.resolve(&wav_path) {
        if let Ok(pcm) = decode_wav_pcm(bytes) {
            if !pcm.samples.is_empty() {
                return Some(pcm);
            }
        }
    }
    let aud_path = format!("{stem}.aud");
    if let Some(bytes) = vfs.resolve(&aud_path) {
        if let Ok(pcm) = decode_aud(bytes) {
            if !pcm.samples.is_empty() {
                return Some(pcm);
            }
        }
    }
    None
}

fn synth_tone_clip(f0: f32, f1: f32, dur_sec: f32, amp: f32) -> StereoClip {
    let frames = ((TARGET_SAMPLE_RATE as f32) * dur_sec).max(64.0) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    let mut phase = 0.0f32;
    let two_pi = core::f32::consts::TAU;
    for i in 0..frames {
        let t = (i as f32) / (frames as f32);
        let freq = f0 + (f1 - f0) * t;
        phase += two_pi * freq / (TARGET_SAMPLE_RATE as f32);
        let env = (1.0 - t) * (t * 16.0).min(1.0);
        let s = (phase.sin() * env * amp * 32_000.0).clamp(-32_767.0, 32_767.0) as i16;
        samples.push(s);
        samples.push(s);
    }
    StereoClip::from_interleaved(TARGET_SAMPLE_RATE, samples)
}

fn synth_chime_clip(base_hz: f32, dur_sec: f32, amp: f32) -> StereoClip {
    let frames = ((TARGET_SAMPLE_RATE as f32) * dur_sec).max(64.0) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    let two_pi = core::f32::consts::TAU;
    for i in 0..frames {
        let t = (i as f32) / (frames as f32);
        let time = (i as f32) / (TARGET_SAMPLE_RATE as f32);
        let env = (1.0 - t) * (t * 20.0).min(1.0);
        let w =
            0.65 * (two_pi * base_hz * time).sin() + 0.35 * (two_pi * base_hz * 1.5 * time).sin();
        let s = (w * env * amp * 32_000.0).clamp(-32_767.0, 32_767.0) as i16;
        samples.push(s);
        samples.push(s);
    }
    StereoClip::from_interleaved(TARGET_SAMPLE_RATE, samples)
}

fn synth_percussion_clip(base_hz: f32, dur_sec: f32, amp: f32) -> StereoClip {
    let frames = ((TARGET_SAMPLE_RATE as f32) * dur_sec).max(64.0) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    let mut lfsr: u32 = 0x5EED_1234;
    let two_pi = core::f32::consts::TAU;
    for i in 0..frames {
        let t = (i as f32) / (frames as f32);
        let time = (i as f32) / (TARGET_SAMPLE_RATE as f32);
        lfsr ^= lfsr << 13;
        lfsr ^= lfsr >> 17;
        lfsr ^= lfsr << 5;
        let noise = ((lfsr & 0xFFFF) as f32 / 32_768.0) - 1.0;
        let boom = (two_pi * base_hz * (1.0 - 0.6 * t) * time).sin();
        let env = (1.0 - t) * (1.0 - t);
        let val = (0.55 * boom + 0.45 * noise) * env * amp * 32_000.0;
        let s = val.clamp(-32_767.0, 32_767.0) as i16;
        samples.push(s);
        samples.push(s);
    }
    StereoClip::from_interleaved(TARGET_SAMPLE_RATE, samples)
}

fn synth_ambient_loop(edition: EditionId) -> StereoClip {
    // 0.5-second seamless low-register military pulse loop (22,050 frames).
    let frames = (TARGET_SAMPLE_RATE as usize) / 2;
    let mut samples = Vec::with_capacity(frames * 2);
    let root = match edition {
        EditionId::Ra2 => 82.41_f32, // E2
        EditionId::Roc => 87.31_f32, // F2
        EditionId::Yr => 73.42_f32,  // D2
        EditionId::Mo => 98.00_f32,  // G2
    };
    let two_pi = core::f32::consts::TAU;
    for i in 0..frames {
        let t = (i as f32) / (frames as f32);
        let time = (i as f32) / (TARGET_SAMPLE_RATE as f32);
        let pulse = 0.55 + 0.45 * (two_pi * 2.0 * t).sin();
        let l = (two_pi * root * time).sin() * 0.6 + (two_pi * root * 1.5 * time).sin() * 0.25;
        let r = (two_pi * root * time).sin() * 0.6 + (two_pi * root * 2.0 * time).sin() * 0.25;
        let sl = (l * pulse * 5_200.0).clamp(-32_767.0, 32_767.0) as i16;
        let sr = (r * pulse * 5_200.0).clamp(-32_767.0, 32_767.0) as i16;
        samples.push(sl);
        samples.push(sr);
    }
    StereoClip::from_interleaved(TARGET_SAMPLE_RATE, samples)
}
