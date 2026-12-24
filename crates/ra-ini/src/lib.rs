//! Multi-edition RA2/RoC/YR/MO INI compiler with Ares `[$Include]` / `[Child]:[Base]`
//! prototype inheritance, 200+ dynamic armor registry, tech-tree codex, and campaign mission IR.

#![forbid(unsafe_code)]

pub mod armor;
pub mod document;
pub mod rules;

pub use armor::{
    ArmorRegistry, ArmorTypeDef, ArmorTypeId, VersusTargetingFlags, WarheadVersusTable,
};
pub use document::{
    normalize_include_path, parse_cells_to_leptons, parse_csv_list, parse_ini_bool, parse_ini_i32,
    parse_ini_u32, parse_permille, parse_scaled_decimal, IniDocument, IniEntry, IniError,
    IniOptions, IniSection,
};
pub use ra_core::ENGINE_VERSION;
pub use rules::{
    AresAttachEffectRules, AresEmpRules, AresShieldRules, ArtEntry, ArtRegistry, CodexCatalog,
    CodexEntry, CodexKind, CountryDef, CrateRules, GeneralRules, LocomotorKind, RulesRegistry,
    SideDef, SuperWeaponRules, SuperWeaponType, TechnoCategory, TechnoRules, WarheadRules,
    WeaponRules,
};
