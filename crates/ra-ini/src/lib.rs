//! Multi-edition RA2/RoC/YR/MO INI compiler with Ares `[$Include]` / `[Child]:[Base]`
//! prototype inheritance, 200+ dynamic armor registry, tech-tree codex, and campaign mission IR.

#![forbid(unsafe_code)]

pub mod armor;
pub mod document;
pub mod mission;
pub mod rules;

pub use armor::{
    ArmorRegistry, ArmorTypeDef, ArmorTypeId, VersusTargetingFlags, WarheadVersusTable,
};
pub use document::{
    normalize_include_path, parse_cells_to_leptons, parse_csv_list, parse_ini_bool, parse_ini_i32,
    parse_ini_u32, parse_permille, parse_scaled_decimal, IniDocument, IniEntry, IniError,
    IniOptions, IniSection,
};
pub use mission::{
    decode_packed_cell, decode_waypoint_token, encode_waypoint_token, persistence_from_u8,
    ActionOrigin, EventOrigin, MapBounds, MissionBasic, MissionHeader, MissionIr, MissionMapInfo,
    PlacedAircraft, PlacedCellTag, PlacedInfantry, PlacedSmudge, PlacedStructure, PlacedTerrain,
    PlacedUnit, ScriptStepDef, ScriptTypeDef, TagDef, TaskForceDef, TaskForceEntry, TeamTypeDef,
    TheaterKind, TriggerActionDef, TriggerDef, TriggerEventDef, VariableNameDef,
    MAX_WESTWOOD_WAYPOINT,
};
pub use ra_core::ENGINE_VERSION;
pub use rules::{
    AresAttachEffectRules, AresEmpRules, AresShieldRules, ArtEntry, ArtRegistry, CodexCatalog,
    CodexEntry, CodexKind, CountryDef, CrateRules, GeneralRules, InfantrySequence, LocomotorKind,
    ResolvedArt, RulesRegistry, SeqSpan, SideDef, SuperWeaponRules, SuperWeaponType,
    TechnoCategory, TechnoRules, WarheadRules, WeaponRules,
};

#[cfg(test)]
mod edition_tests {
    use std::collections::BTreeMap;

    use ra_core::{EditionId, MemoryVfs, TriggerPersistence};

    use super::*;

    #[test]
    fn end_to_end_four_edition_pipeline_ra2_roc_yr_mo() -> Result<(), IniError> {
        // 1. RA2 Vanilla base layer
        let ra2_base = IniDocument::parse_str(
            "[General]\nBuildSpeed=0.8\nBaseUnit=AMCV,SMCV\n\
             [Sides]\nGDI=Americans\nNod=Russians,Confederation\n\
             [Countries]\n0=Americans\n1=Russians\n2=Confederation\n\
             [Americans]\nSide=GDI\nMultiplay=yes\n\
             [Russians]\nSide=Nod\nMultiplay=yes\n\
             [Confederation]\nSide=Nod\nMultiplay=yes\n\
             [VehicleTypes]\n0=MTNK\n1=HTNK\n\
             [BuildingTypes]\n0=GACNST\n1=NAWEAP\n\
             [SuperWeaponTypes]\n0=ChronoSphereSpecial\n1=IronCurtainSpecial\n\
             [MTNK]\nName=Grizzly Battle Tank\nUIName=Name:MTNK\nOwner=Americans\nCost=700\n\
             Strength=300\nArmor=heavy\nSpeed=7\nTechLevel=1\nPrimary=105mm\n\
             Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
             [HTNK]\nName=Rhino Heavy Tank\nUIName=Name:HTNK\nOwner=Russians,Confederation\n\
             Cost=900\nStrength=400\nArmor=heavy\nSpeed=6\nTechLevel=1\nPrimary=120mm\n\
             [105mm]\nDamage=65\nROF=60\nRange=5\nWarhead=AP\nProjectile=Cannon\n\
             [120mm]\nDamage=90\nROF=65\nRange=5.75\nWarhead=AP\nProjectile=Cannon\n\
             [Warheads]\n0=AP\n\
             [AP]\nVerses=20%,20%,20%,75%,100%,100%,50%,60%,30%,100%,100%\n\
             [ChronoSphereSpecial]\nType=ChronoSphere\nRechargeTime=7\n\
             [IronCurtainSpecial]\nType=IronCurtain\nRechargeTime=5\n",
        );
        let ra2_rules = RulesRegistry::compile(EditionId::Ra2, &ra2_base);
        assert_eq!(ra2_rules.sides.len(), 2);
        assert_eq!(ra2_rules.techno("MTNK").map(|t| t.cost), Some(700));
        assert_eq!(
            ra2_rules.weapon("120mm").map(|w| w.range_leptons),
            Some(1472)
        );
        assert!(!ra2_rules
            .country("Confederation")
            .is_some_and(|c| c.is_china_override));

        // 2. Republic of China overlay over RA2 base (Confederation -> China)
        let roc_overlay = IniDocument::parse_str(
            "[InfantryTypes]\n+=PLA\n\
             [BuildingTypes]\n+=CACNST\n\
             [CACNST]\nName=China Construction Yard\nOwner=Confederation\nCost=2500\n\
             Strength=1500\nArmor=concrete\nTechLevel=1\nConstructionYard=yes\n\
             [PLA]\nName=PLA Infantry\nUIName=Name:PLA\nOwner=Confederation\n\
             Prerequisite=CACNST\nCost=150\nStrength=200\nArmor=flak\nSpeed=5\nTechLevel=1\n",
        );
        let roc_doc = IniDocument::merge_layers(&[&ra2_base, &roc_overlay]);
        let roc_rules = RulesRegistry::compile(EditionId::Roc, &roc_doc);
        assert!(roc_rules
            .country("Confederation")
            .is_some_and(|c| c.is_china_override));
        assert!(roc_rules.techno("PLA").is_some());
        assert!(roc_rules.techno("MTNK").is_some());

        // 3. Yuri's Revenge expansion (3rd Side, MindControl, OpenTopped, Bunkerable, 12 SW types)
        let yr_overlay = IniDocument::parse_str(
            "[Sides]\nThirdSide=YuriCountry\n\
             [Countries]\n+=YuriCountry\n\
             [YuriCountry]\nSide=ThirdSide\nMultiplay=yes\n\
             [VehicleTypes]\n+=BFRT\n+=SMIN\n+=MIND\n\
             [BFRT]\nName=Battle Fortress\nOwner=Americans\nCost=2000\nStrength=900\n\
             Armor=heavy\nOpenTopped=yes\nPassengers=5\nCanOccupyFire=yes\nBunkerable=no\n\
             [SMIN]\nName=Slave Miner\nOwner=YuriCountry\nCost=1500\nStrength=1000\n\
             Harvester=yes\nResourceGatherer=yes\nResourceDestination=yes\n\
             [MIND]\nName=Mastermind\nOwner=YuriCountry\nCost=1750\nStrength=500\n\
             MindControl=yes\n\
             [SuperWeaponTypes]\n+=PsychicDominatorSpecial\n+=ForceShieldSpecial\n\
             +=GeneticConverterSpecial\n+=PsychicRevealSpecial\n+=SpyPlaneSpecial\n\
             [PsychicDominatorSpecial]\nType=PsychicDominator\nRechargeTime=10\n\
             [ForceShieldSpecial]\nType=ForceShield\nRechargeTime=5\n\
             [GeneticConverterSpecial]\nType=GeneticMutator\nRechargeTime=10\n\
             [PsychicRevealSpecial]\nType=PsychicReveal\nRechargeTime=3\n\
             [SpyPlaneSpecial]\nType=SpyPlane\nRechargeTime=3\n",
        );
        let yr_doc = IniDocument::merge_layers(&[&ra2_base, &yr_overlay]);
        let yr_rules = RulesRegistry::compile(EditionId::Yr, &yr_doc);
        assert_eq!(yr_rules.sides.len(), 3);
        assert!(yr_rules
            .techno("BFRT")
            .is_some_and(|t| t.open_topped && t.passengers == 5));
        assert!(yr_rules.techno("MIND").is_some_and(|t| t.mind_control));
        assert!(yr_rules
            .techno("SMIN")
            .is_some_and(|t| t.resource_gatherer && t.resource_destination));
        assert_eq!(
            yr_rules
                .superweapon("ForceShieldSpecial")
                .map(|s| &s.sw_type),
            Some(&SuperWeaponType::ForceShield)
        );

        // 4. Mental Omega with [$Include], [Child]:[Base], 200+ [ArmorTypes] Versus.*, and Ares Mission IR
        let mut vfs = MemoryVfs::new();
        let mounted = vfs.mount_layer(
            "mo-pack",
            10,
            vec![
                (
                    String::from("rulesmo.ini"),
                    b"[$Include]\n1=ini\\armors.ini\n2=ini\\foehn.ini\n\
                      [Sides]\nGDI=Americans\nNod=Russians\nThirdSide=YuriCountry\n\
                      FourthSide=Guild1,Guild2,Guild3\nCivilian=Neutral\nMutant=Special\n\
                      [Countries]\n0=Americans\n1=Guild1\n\
                      [Warheads]\n0=SONIC_WH\n\
                      [SONIC_WH]\nVerses=100%,100%,100%,75%,50%,25%,50%,50%,50%,100%,100%\n\
                      Versus.foehn_tier1=80%\n\
                      Versus.foehn_tier2=35%\n"
                        .to_vec(),
                ),
                (
                    String::from("ini/armors.ini"),
                    b"[ArmorTypes]\nfoehn_tier1=heavy\nfoehn_tier2=foehn_tier1\nfoehn_tier3=foehn_tier2\n"
                        .to_vec(),
                ),
                (
                    String::from("ini/foehn.ini"),
                    b"[VehicleTypes]\n0=FOEHN_BASE\n1=FOEHN_ELITE\n\
                      [FOEHN_BASE]\nName=Foehn Tank\nOwner=Guild1\nCost=1100\nStrength=450\n\
                      Armor=foehn_tier1\nSpeed=7\nTechLevel=3\n\
                      [FOEHN_ELITE]:[FOEHN_BASE]\nName=Foehn Elite\nUIName=Name:FOEHN_ELITE\n\
                      Cost=1600\nArmor=foehn_tier3\nShield.Strength=300\n"
                        .to_vec(),
                ),
            ],
        );
        assert!(mounted.is_ok());

        let opts = IniOptions {
            strict_includes: true,
            ..IniOptions::default()
        };
        let mut mo_doc = IniDocument::parse_from_vfs(&vfs, "rulesmo.ini", &opts)?;
        mo_doc.resolve_inheritance(&opts)?;
        let mo_rules = RulesRegistry::compile(EditionId::Mo, &mo_doc);

        assert_eq!(mo_rules.sides.len(), 6);
        // FOEHN_ELITE inherits Speed=7 and Strength=450 from FOEHN_BASE, overrides Cost=1600 & Armor=foehn_tier3
        let Some(elite) = mo_rules.techno("FOEHN_ELITE") else {
            panic!("missing FOEHN_ELITE");
        };
        assert_eq!(elite.speed, 7);
        assert_eq!(elite.strength, 450);
        assert_eq!(elite.cost, 1600);
        assert_eq!(elite.shield.as_ref().map(|s| s.strength), Some(300));
        // foehn_tier3 inherits Versus.foehn_tier2 = 35% (350 permille)
        assert_eq!(
            mo_rules.warhead_versus_permille("SONIC_WH", "foehn_tier3"),
            350
        );

        let mut csf = BTreeMap::new();
        csf.insert(
            String::from("Name:FOEHN_ELITE"),
            String::from("焚风精英战车"),
        );
        let codex = mo_rules.build_codex_with_csf_map(None, &csf);
        assert_eq!(codex.search("焚风精英").len(), 1);
        assert_eq!(codex.by_side("FourthSide").len(), 2);

        // Ares mission IR embedded with [$Include]
        let mission_doc = IniDocument::parse_str(
            "[Basic]\nName=Foehn Awakening\nPlayer=Guild1\n\
             [Map]\nSize=0,0,100,100\nLocalSize=2,4,96,92\nTheater=NEWURBAN\n\
             [Waypoints]\n0=12034\nAA=56078\n\
             [Tags]\nT1=2,Ares Loop,TR1\n\
             [Triggers]\nTR1=Guild1,<none>,AresLoop,0,1,1,1,0\n\
             [Events]\nTR1=2,81,2,1,FOEHN_ELITE,13,0,10\n\
             [Actions]\nTR1=1,146,0,200,0,0,0,0,AA\n",
        );
        let ir = MissionIr::compile(&mission_doc);
        assert_eq!(
            ir.tags.get("T1").map(|t| t.persistence),
            Some(TriggerPersistence::Persistent)
        );
        let Some(tr1) = ir.triggers.get("TR1") else {
            panic!("missing TR1");
        };
        assert_eq!(tr1.events.len(), 2);
        assert_eq!(tr1.events[0].event_type, 81);
        assert_eq!(tr1.events[0].param2.as_deref(), Some("FOEHN_ELITE"));
        assert_eq!(tr1.events[1].event_type, 13);
        assert_eq!(tr1.actions[0].action_type, 146);
        assert_eq!(tr1.actions[0].origin, ActionOrigin::Ares);
        assert_eq!(tr1.actions[0].waypoint, Some(26));
        Ok(())
    }
}
