//! Dynamic Ares-compatible armor type registry (`200+` custom armors with inheritance)
//! and warhead `Versus.<Armor>` permille damage lookup tables.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::document::{parse_ini_bool, parse_permille, IniDocument, IniSection};

/// Interned dynamic armor type identifier (`0..11` = canonical Westwood vanilla armors;
/// `11..` = Ares/Mental Omega/Lua mod custom `[ArmorTypes]`).
#[repr(transparent)]
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct ArmorTypeId(pub u16);

impl ArmorTypeId {
    pub const NONE: Self = Self(0);
    pub const FLAK: Self = Self(1);
    pub const PLATE: Self = Self(2);
    pub const LIGHT: Self = Self(3);
    pub const MEDIUM: Self = Self(4);
    pub const HEAVY: Self = Self(5);
    pub const WOOD: Self = Self(6);
    pub const STEEL: Self = Self(7);
    pub const CONCRETE: Self = Self(8);
    pub const SPECIAL_1: Self = Self(9);
    pub const SPECIAL_2: Self = Self(10);

    /// Number of built-in Westwood RA2/YR armor classes (`0..11`).
    pub const VANILLA_COUNT: usize = 11;

    /// Canonical Westwood vanilla armor names in exact `Verses=` column order.
    pub const VANILLA_NAMES: [&'static str; Self::VANILLA_COUNT] = [
        "none",
        "flak",
        "plate",
        "light",
        "medium",
        "heavy",
        "wood",
        "steel",
        "concrete",
        "special_1",
        "special_2",
    ];

    /// Returns `true` if this armor ID is one of the 11 built-in Westwood armors.
    #[inline]
    pub const fn is_vanilla(self) -> bool {
        (self.0 as usize) < Self::VANILLA_COUNT
    }
}

/// Metadata for a single registered armor class.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmorTypeDef {
    pub id: ArmorTypeId,
    /// Canonical lowercase armor name.
    pub name: String,
    /// Optional parent armor class inherited by Ares `[ArmorTypes]` (`child=parent`).
    pub base: Option<ArmorTypeId>,
    /// Optional default permille multiplier when defined as `custom=75%` instead of a base name.
    pub default_versus_permille: Option<u16>,
}

/// Deterministic registry storing the 11 canonical Westwood armors plus arbitrary Ares/MO
/// `[ArmorTypes]` (`200+`) and runtime Lua mod armor classes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmorRegistry {
    armors: Vec<ArmorTypeDef>,
    name_to_id: BTreeMap<String, ArmorTypeId>,
}

impl Default for ArmorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ArmorRegistry {
    /// Creates a registry pre-populated with the 11 canonical Westwood armor types (`0..11`).
    pub fn new() -> Self {
        let mut reg = Self {
            armors: Vec::with_capacity(ArmorTypeId::VANILLA_COUNT),
            name_to_id: BTreeMap::new(),
        };
        for (idx, &name) in ArmorTypeId::VANILLA_NAMES.iter().enumerate() {
            let id = ArmorTypeId(idx as u16);
            reg.armors.push(ArmorTypeDef {
                id,
                name: name.to_owned(),
                base: None,
                default_versus_permille: None,
            });
            reg.name_to_id.insert(name.to_owned(), id);
        }
        reg
    }

    /// Compiles an [`IniDocument`]'s `[ArmorTypes]` section (supporting forward references
    /// and multi-level Ares armor inheritance chains).
    pub fn compile_from_ini(&mut self, doc: &IniDocument) {
        let Some(sec) = doc.section("ArmorTypes") else {
            return;
        };

        // Pass 1: intern every armor name (both LHS names and non-numeric RHS base names).
        let mut pending_links: Vec<(ArmorTypeId, String)> = Vec::new();
        for entry in sec.entries() {
            let child_name = entry.key.trim();
            if child_name.is_empty() {
                continue;
            }
            let child_id = self.intern(child_name);
            let rhs = entry.value.trim();
            if rhs.is_empty() {
                continue;
            }
            if is_percent_or_number(rhs) {
                if let Some(pm) = parse_permille(rhs) {
                    let clamped = pm.clamp(0, i32::from(u16::MAX)) as u16;
                    if let Some(def) = self.armors.get_mut(child_id.0 as usize) {
                        def.default_versus_permille = Some(clamped);
                        def.base = None;
                    }
                }
            } else {
                let _ = self.intern(rhs);
                pending_links.push((child_id, rhs.to_owned()));
            }
        }

        // Pass 2: resolve base armor links.
        for (child_id, base_name) in pending_links {
            if let Some(base_id) = self.get_id(&base_name) {
                if base_id != child_id {
                    if let Some(def) = self.armors.get_mut(child_id.0 as usize) {
                        def.base = Some(base_id);
                    }
                }
            }
        }
    }

    /// Interns an armor name (case-insensitive), returning its existing or newly allocated ID.
    pub fn intern(&mut self, name: &str) -> ArmorTypeId {
        let norm = name.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return ArmorTypeId::NONE;
        }
        if let Some(&id) = self.name_to_id.get(&norm) {
            return id;
        }
        let idx = u16::try_from(self.armors.len()).unwrap_or(u16::MAX);
        let id = ArmorTypeId(idx);
        self.armors.push(ArmorTypeDef {
            id,
            name: norm.clone(),
            base: None,
            default_versus_permille: None,
        });
        self.name_to_id.insert(norm, id);
        id
    }

    /// Registers or updates a custom armor inheriting from `base_name`.
    pub fn register_with_base(&mut self, name: &str, base_name: &str) -> ArmorTypeId {
        let base_id = self.intern(base_name);
        let child_id = self.intern(name);
        if child_id != base_id {
            if let Some(def) = self.armors.get_mut(child_id.0 as usize) {
                def.base = Some(base_id);
            }
        }
        child_id
    }

    /// Looks up an armor ID by case-insensitive name.
    #[inline]
    pub fn get_id(&self, name: &str) -> Option<ArmorTypeId> {
        self.name_to_id
            .get(&name.trim().to_ascii_lowercase())
            .copied()
    }

    /// Looks up metadata for an [`ArmorTypeId`].
    #[inline]
    pub fn get(&self, id: ArmorTypeId) -> Option<&ArmorTypeDef> {
        self.armors.get(id.0 as usize)
    }

    /// Returns the canonical lowercase name for `id`.
    #[inline]
    pub fn name_of(&self, id: ArmorTypeId) -> Option<&str> {
        self.get(id).map(|a| a.name.as_str())
    }

    /// Returns the direct parent armor of `id`, if any.
    #[inline]
    pub fn base_of(&self, id: ArmorTypeId) -> Option<ArmorTypeId> {
        self.get(id)?.base
    }

    /// Total number of registered armor types (including the 11 vanilla types).
    #[inline]
    pub fn len(&self) -> usize {
        self.armors.len()
    }

    /// Always `false` for a constructed registry since the 11 vanilla armors are pre-registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.armors.is_empty()
    }

    /// Iterates over all registered armors in deterministic `ArmorTypeId` order.
    #[inline]
    pub fn iter(&self) -> &[ArmorTypeDef] {
        &self.armors
    }
}

/// Optional Ares per-armor targeting flags (`Versus.<Armor>.ForceFire` / `.Retaliate` / `.PassiveAcquire`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersusTargetingFlags {
    pub force_fire: bool,
    pub retaliate: bool,
    pub passive_acquire: bool,
}

impl Default for VersusTargetingFlags {
    fn default() -> Self {
        Self {
            force_fire: true,
            retaliate: true,
            passive_acquire: true,
        }
    }
}

/// Deterministic integer permille (`1000 = 100%`) damage multiplier table for a warhead
/// supporting both classic 11-column `Verses=` and Ares `Versus.<Armor>=%` inheritance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarheadVersusTable {
    /// Base multipliers for the 11 built-in Westwood armors (`1000 = 100%`).
    pub vanilla: [u16; ArmorTypeId::VANILLA_COUNT],
    /// Explicit Ares `Versus.<Armor>` permille overrides keyed by [`ArmorTypeId`].
    pub overrides: BTreeMap<ArmorTypeId, u16>,
    /// Optional Ares per-armor targeting overrides (`ForceFire`, `Retaliate`, `PassiveAcquire`).
    pub targeting: BTreeMap<ArmorTypeId, VersusTargetingFlags>,
}

impl Default for WarheadVersusTable {
    fn default() -> Self {
        Self {
            vanilla: [1000; ArmorTypeId::VANILLA_COUNT],
            overrides: BTreeMap::new(),
            targeting: BTreeMap::new(),
        }
    }
}

impl WarheadVersusTable {
    /// Parses `Verses=` and all Ares `Versus.<Armor>[.<Flag>]` entries from a warhead INI section.
    pub fn parse_from_section(section: &IniSection, registry: &mut ArmorRegistry) -> Self {
        let mut table = Self::default();

        if let Some(verses_raw) = section.get("Verses") {
            for (idx, token) in verses_raw
                .split(',')
                .take(ArmorTypeId::VANILLA_COUNT)
                .enumerate()
            {
                if let Some(pm) = parse_permille(token) {
                    table.vanilla[idx] = pm.clamp(0, i32::from(u16::MAX)) as u16;
                }
            }
        }

        for entry in section.entries() {
            let key_lower = entry.key.trim().to_ascii_lowercase();
            let Some(rest) = key_lower.strip_prefix("versus.") else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            if let Some((armor_name, flag_name)) = rest.split_once('.') {
                let armor_id = registry.intern(armor_name);
                if let Some(flag_val) = parse_ini_bool(&entry.value) {
                    let flags = table.targeting.entry(armor_id).or_default();
                    match flag_name {
                        "forcefire" => flags.force_fire = flag_val,
                        "retaliate" => flags.retaliate = flag_val,
                        "passiveacquire" => flags.passive_acquire = flag_val,
                        _ => {}
                    }
                }
            } else if let Some(pm) = parse_permille(&entry.value) {
                let armor_id = registry.intern(rest);
                let clamped = pm.clamp(0, i32::from(u16::MAX)) as u16;
                table.set_override(armor_id, clamped);
            }
        }

        table
    }

    /// Sets an explicit permille multiplier for `armor` (`1000 = 100%`).
    pub fn set_override(&mut self, armor: ArmorTypeId, permille: u16) {
        self.overrides.insert(armor, permille);
        if armor.is_vanilla() {
            self.vanilla[armor.0 as usize] = permille;
        }
    }

    /// Resolves the effective permille multiplier for `armor`, walking Ares `[ArmorTypes]`
    /// parent chains safely (cycle-bounded) down to vanilla `Verses=` fallback.
    pub fn multiplier_permille(&self, armor: ArmorTypeId, registry: &ArmorRegistry) -> u16 {
        let max_hops = registry.len().saturating_add(1);
        let mut current = armor;
        for _ in 0..max_hops {
            if let Some(&explicit) = self.overrides.get(&current) {
                return explicit;
            }
            if current.is_vanilla() {
                return self.vanilla[current.0 as usize];
            }
            let Some(def) = registry.get(current) else {
                break;
            };
            if let Some(parent) = def.base {
                current = parent;
            } else if let Some(default_pm) = def.default_versus_permille {
                return default_pm;
            } else {
                break;
            }
        }
        1000
    }

    /// Resolves effective targeting flags for `armor`, following Ares armor inheritance.
    pub fn targeting_flags(
        &self,
        armor: ArmorTypeId,
        registry: &ArmorRegistry,
    ) -> VersusTargetingFlags {
        let max_hops = registry.len().saturating_add(1);
        let mut current = armor;
        for _ in 0..max_hops {
            if let Some(&flags) = self.targeting.get(&current) {
                return flags;
            }
            let Some(parent) = registry.base_of(current) else {
                break;
            };
            current = parent;
        }
        let mult = self.multiplier_permille(armor, registry);
        if mult == 0 {
            VersusTargetingFlags {
                force_fire: true,
                retaliate: false,
                passive_acquire: false,
            }
        } else {
            VersusTargetingFlags::default()
        }
    }

    /// Bakes a dense O(1) lookup slice indexed by `ArmorTypeId.0` across every registered armor.
    pub fn bake_dense_table(&self, registry: &ArmorRegistry) -> Vec<u16> {
        (0..registry.len())
            .map(|idx| self.multiplier_permille(ArmorTypeId(idx as u16), registry))
            .collect()
    }
}

fn is_percent_or_number(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return false;
    }
    let body = trimmed.strip_suffix('%').unwrap_or(trimmed);
    let body = body
        .strip_prefix('-')
        .or_else(|| body.strip_prefix('+'))
        .unwrap_or(body);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_200_plus_ares_armor_types_and_inheritance() {
        let mut ini = String::from("[ArmorTypes]\n");
        // Chain: custom_0 -> heavy, custom_k -> custom_{k-1} across 220 armors
        ini.push_str("mo_armor_0=heavy\n");
        for i in 1..220u16 {
            ini.push_str(&format!("mo_armor_{i}=mo_armor_{}\n", i - 1));
        }
        ini.push_str("mo_standalone=65%\n");
        ini.push_str(
            "[AP_WH]\n\
             Verses=20%,20%,20%,75%,100%,100%,50%,60%,30%,100%,100%\n\
             Versus.mo_armor_50=45%\n\
             Versus.mo_armor_50.PassiveAcquire=no\n\
             Versus.mo_armor_200=125%\n",
        );

        let doc = IniDocument::parse_str(&ini);
        let mut reg = ArmorRegistry::new();
        reg.compile_from_ini(&doc);
        assert!(reg.len() >= 232);

        let Some(wh_sec) = doc.section("AP_WH") else {
            panic!("missing AP_WH");
        };
        let versus = WarheadVersusTable::parse_from_section(wh_sec, &mut reg);

        let Some(id_10) = reg.get_id("mo_armor_10") else {
            panic!("missing mo_armor_10");
        };
        let Some(id_60) = reg.get_id("mo_armor_60") else {
            panic!("missing mo_armor_60");
        };
        let Some(id_219) = reg.get_id("mo_armor_219") else {
            panic!("missing mo_armor_219");
        };
        let Some(id_standalone) = reg.get_id("mo_standalone") else {
            panic!("missing mo_standalone");
        };

        // Inherits all the way to vanilla `heavy` (100% = 1000)
        assert_eq!(versus.multiplier_permille(id_10, &reg), 1000);
        // Inherits override at mo_armor_50 (45% = 450) and PassiveAcquire=no
        assert_eq!(versus.multiplier_permille(id_60, &reg), 450);
        assert!(!versus.targeting_flags(id_60, &reg).passive_acquire);
        // Inherits override at mo_armor_200 (125% = 1250)
        assert_eq!(versus.multiplier_permille(id_219, &reg), 1250);
        // Standalone armor default percent (65% = 650)
        assert_eq!(versus.multiplier_permille(id_standalone, &reg), 650);

        let dense = versus.bake_dense_table(&reg);
        assert_eq!(dense.len(), reg.len());
        assert_eq!(dense[id_219.0 as usize], 1250);
    }

    #[test]
    fn handles_forward_references_and_cycle_safe_armor_lookup() {
        let ini = "\
            [ArmorTypes]\n\
            child_before_parent=parent_later\n\
            parent_later=steel\n\
            cycle_a=cycle_b\n\
            cycle_b=cycle_a\n\
            [WH]\n\
            Verses=10%,20%,30%,40%,50%,60%,70%,80%,90%,100%,100%\n";
        let doc = IniDocument::parse_str(ini);
        let mut reg = ArmorRegistry::new();
        reg.compile_from_ini(&doc);

        let Some(wh_sec) = doc.section("WH") else {
            panic!("missing WH");
        };
        let versus = WarheadVersusTable::parse_from_section(wh_sec, &mut reg);

        let Some(child_id) = reg.get_id("child_before_parent") else {
            panic!("missing child_before_parent");
        };
        // steel is vanilla index 7 -> 80% = 800 permille
        assert_eq!(versus.multiplier_permille(child_id, &reg), 800);

        let Some(cycle_id) = reg.get_id("cycle_a") else {
            panic!("missing cycle_a");
        };
        // Cycle terminates cleanly with safe 1000 permille default
        assert_eq!(versus.multiplier_permille(cycle_id, &reg), 1000);
    }
}
