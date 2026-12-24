//! High-performance lossless Westwood/Ares INI parser with `[$Include]`,
//! `[Child]:[Base]` prototype section inheritance, `+`/`+=` list append,
//! and multi-layer overlay merging.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ra_core::{MemoryVfs, LEPTONS_PER_CELL};
use serde::{Deserialize, Serialize};

/// Error returned while parsing or resolving Westwood/Ares INI documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IniError {
    /// An `[$Include]` target was referenced but not found by the loader callback.
    MissingInclude { path: String, included_by: String },
    /// A cyclic `[$Include]` chain (`A -> B -> A`) was detected.
    IncludeCycle { path: String, chain: Vec<String> },
    /// Recursive `[$Include]` depth exceeded [`IniOptions::max_include_depth`].
    IncludeDepthExceeded { max_depth: usize, path: String },
    /// A cyclic `[Child]:[Base]` inheritance chain (`A -> B -> A`) was detected.
    InheritanceCycle { section: String, chain: Vec<String> },
    /// Recursive `[Child]:[Base]` inheritance depth exceeded [`IniOptions::max_inheritance_depth`].
    InheritanceDepthExceeded { max_depth: usize, section: String },
}

impl fmt::Display for IniError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInclude { path, included_by } => {
                write!(
                    f,
                    "missing INI include '{path}' referenced by '{included_by}'"
                )
            }
            Self::IncludeCycle { path, chain } => {
                write!(
                    f,
                    "cyclic INI include detected for '{path}': {}",
                    chain.join(" -> ")
                )
            }
            Self::IncludeDepthExceeded { max_depth, path } => {
                write!(
                    f,
                    "INI include depth exceeded limit ({max_depth}) at '{path}'"
                )
            }
            Self::InheritanceCycle { section, chain } => {
                write!(
                    f,
                    "cyclic INI section inheritance detected for '[{section}]': {}",
                    chain.join(" -> ")
                )
            }
            Self::InheritanceDepthExceeded { max_depth, section } => {
                write!(
                    f,
                    "INI section inheritance depth exceeded limit ({max_depth}) at '[{section}]'"
                )
            }
        }
    }
}

impl std::error::Error for IniError {}

/// Controls safety limits and include behavior for [`IniDocument`] parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IniOptions {
    /// Maximum recursive `[$Include]` nesting depth (default: `16`).
    pub max_include_depth: usize,
    /// Maximum recursive `[Child]:[Base]` inheritance depth (default: `32`).
    pub max_inheritance_depth: usize,
    /// When `true`, missing `[$Include]` targets return [`IniError::MissingInclude`].
    /// When `false` (default, matching Ares), missing optional includes are recorded in
    /// `missing_includes` and skipped without aborting compilation.
    pub strict_includes: bool,
}

impl Default for IniOptions {
    fn default() -> Self {
        Self {
            max_include_depth: 16,
            max_inheritance_depth: 32,
            strict_includes: false,
        }
    }
}

/// A single key/value entry inside an [`IniSection`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IniEntry {
    /// Canonical key text (auto-assigned numeric string for `+`/`+=` list entries).
    pub key: String,
    /// Trimmed value text (with `;` inline comments stripped).
    pub value: String,
    /// `true` when originally parsed from a Westwood/Ares `+` / `+=` append line.
    pub is_append: bool,
}

/// A deterministic, insertion-order-preserving INI section.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IniSection {
    /// Original canonical section header casing (e.g., `"BuildingTypes"`, `"MTNK"`).
    pub name: String,
    /// Pending `[Child]:[Base]` parent section names awaiting resolution.
    pub bases: Vec<String>,
    /// Historical parent section names preserved after inheritance resolution.
    pub resolved_bases: Vec<String>,
    /// Entries in deterministic insertion order.
    entries: Vec<IniEntry>,
    /// Case-insensitive lookup table mapping lowercased ASCII key -> index in `entries`.
    key_index: BTreeMap<String, usize>,
    /// Next candidate auto-generated numeric key for `+` / `+=` list appends.
    next_auto_key: u32,
}

impl IniSection {
    /// Creates a new empty section preserving `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            bases: Vec::new(),
            resolved_bases: Vec::new(),
            entries: Vec::new(),
            key_index: BTreeMap::new(),
            next_auto_key: 0,
        }
    }

    /// Returns all entries in deterministic insertion order.
    #[inline]
    pub fn entries(&self) -> &[IniEntry] {
        &self.entries
    }

    /// Returns the number of entries in this section.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the section has no key-value entries.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks up a value by case-insensitive key.
    #[inline]
    pub fn get(&self, key: &str) -> Option<&str> {
        let norm = key.to_ascii_lowercase();
        let &idx = self.key_index.get(&norm)?;
        self.entries.get(idx).map(|e| e.value.as_str())
    }

    /// Returns `true` if the section contains `key` (case-insensitive).
    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.key_index.contains_key(&key.to_ascii_lowercase())
    }

    /// Inserts or updates a keyed entry in place, preserving original slot order on override.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if let Ok(num) = key.parse::<u32>() {
            if num >= self.next_auto_key {
                self.next_auto_key = num.saturating_add(1);
            }
        }
        let norm = key.to_ascii_lowercase();
        if let Some(&idx) = self.key_index.get(&norm) {
            if let Some(entry) = self.entries.get_mut(idx) {
                entry.value = value;
                entry.is_append = false;
            }
        } else {
            let idx = self.entries.len();
            self.entries.push(IniEntry {
                key,
                value,
                is_append: false,
            });
            self.key_index.insert(norm, idx);
        }
    }

    /// Appends a Westwood/Ares `+` / `+=` entry with a collision-free auto-numbered key.
    pub fn push_append(&mut self, value: impl Into<String>) -> String {
        let value = value.into();
        let mut candidate = self.next_auto_key;
        loop {
            let key = candidate.to_string();
            if !self.key_index.contains_key(&key) {
                self.next_auto_key = candidate.saturating_add(1);
                let idx = self.entries.len();
                self.entries.push(IniEntry {
                    key: key.clone(),
                    value,
                    is_append: true,
                });
                self.key_index.insert(key.clone(), idx);
                return key;
            }
            candidate = candidate.saturating_add(1);
        }
    }

    /// Adds a base prototype section name if not already listed.
    pub fn add_base(&mut self, base: impl Into<String>) {
        let base = base.into();
        if base.is_empty() {
            return;
        }
        if !self.bases.iter().any(|b| b.eq_ignore_ascii_case(&base)) {
            self.bases.push(base);
        }
    }

    /// Collects all non-empty values in deterministic insertion order.
    pub fn values_list(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|e| {
                let v = e.value.trim();
                if v.is_empty() {
                    None
                } else {
                    Some(v.to_owned())
                }
            })
            .collect()
    }

    /// Parses a Westwood boolean value (`yes`/`true`/`1`/`on` vs `no`/`false`/`0`/`off`).
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        parse_ini_bool(self.get(key)?)
    }

    /// Parses a signed 32-bit integer value.
    pub fn get_i32(&self, key: &str) -> Option<i32> {
        parse_ini_i32(self.get(key)?)
    }

    /// Parses an unsigned 32-bit integer value.
    pub fn get_u32(&self, key: &str) -> Option<u32> {
        parse_ini_u32(self.get(key)?)
    }

    /// Parses a percentage or decimal multiplier as deterministic permille (`100%` / `1.0` -> `1000`).
    pub fn get_permille(&self, key: &str) -> Option<i32> {
        parse_permille(self.get(key)?)
    }

    /// Parses a cell distance (e.g. `"4.5"`) into deterministic integer leptons (`1152`).
    pub fn get_leptons(&self, key: &str) -> Option<i32> {
        parse_cells_to_leptons(self.get(key)?)
    }

    /// Parses a comma-separated list of trimmed non-empty strings.
    pub fn get_list(&self, key: &str) -> Vec<String> {
        self.get(key).map(parse_csv_list).unwrap_or_default()
    }

    /// Merges all entries and pending bases from `overlay` on top of `self`.
    pub fn merge_from(&mut self, overlay: &IniSection) {
        for base in &overlay.bases {
            self.add_base(base.clone());
        }
        for entry in &overlay.entries {
            if entry.is_append {
                self.push_append(entry.value.clone());
            } else {
                self.set(entry.key.clone(), entry.value.clone());
            }
        }
    }
}

/// Complete deterministic Westwood/Ares INI document supporting recursive `[$Include]`,
/// `[Child]:[Base]` prototype inheritance, and multi-layer overlay merging.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IniDocument {
    /// Lowercased section keys in deterministic first-seen order.
    section_order: Vec<String>,
    /// Case-insensitive section map (`lowercased_name -> IniSection`).
    sections: BTreeMap<String, IniSection>,
    /// Normalized paths loaded via `[$Include]` in exact load order.
    pub included_files: Vec<String>,
    /// Normalized paths referenced in `[$Include]` that were missing in non-strict mode.
    pub missing_includes: Vec<String>,
}

impl IniDocument {
    /// Creates an empty INI document.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses raw INI bytes (UTF-8, Latin-1, or GBK-tolerant) without resolving external includes.
    pub fn parse_bytes(bytes: &[u8]) -> Self {
        let mut doc = Self::new();
        doc.parse_bytes_into(bytes);
        doc
    }

    /// Parses a UTF-8 INI string without resolving external includes.
    pub fn parse_str(text: &str) -> Self {
        Self::parse_bytes(text.as_bytes())
    }

    /// Parses raw INI bytes and recursively loads all Ares `[$Include]` directives via `lookup`.
    ///
    /// Includes are guarded against cyclic references (`A -> B -> A`) and excessive nesting depth,
    /// while diamond includes (`A -> B -> D` and `A -> C -> D`) are deduplicated safely.
    pub fn parse_bytes_with_includes<F>(
        bytes: &[u8],
        root_name: &str,
        options: &IniOptions,
        mut lookup: F,
    ) -> Result<Self, IniError>
    where
        F: FnMut(&str) -> Option<Vec<u8>>,
    {
        let mut doc = Self::new();
        let root_norm = normalize_include_path(root_name);
        let mut active_stack = vec![root_norm.clone()];
        let mut loaded = BTreeSet::new();
        loaded.insert(root_norm);

        doc.load_bytes_recursive(
            bytes,
            root_name,
            0,
            options,
            &mut active_stack,
            &mut loaded,
            &mut lookup,
        )?;
        Ok(doc)
    }

    /// Loads an INI file and all its Ares `[$Include]` dependencies from a [`MemoryVfs`].
    pub fn parse_from_vfs(
        vfs: &MemoryVfs,
        path: &str,
        options: &IniOptions,
    ) -> Result<Self, IniError> {
        let norm = normalize_include_path(path);
        let root_bytes = vfs.resolve(&norm).ok_or_else(|| IniError::MissingInclude {
            path: norm.clone(),
            included_by: String::from("<root>"),
        })?;
        Self::parse_bytes_with_includes(root_bytes, &norm, options, |inc_path| {
            vfs.resolve(inc_path).map(|b| b.to_vec())
        })
    }

    /// Merges a higher-priority overlay document onto `self`.
    ///
    /// - Existing keys are overwritten in place while keeping deterministic order.
    /// - `+`/`+=` append entries always receive fresh collision-free keys.
    /// - New sections are appended in deterministic order.
    pub fn merge_overlay(&mut self, overlay: &IniDocument) {
        for key in &overlay.section_order {
            if let Some(overlay_sec) = overlay.sections.get(key) {
                let target = self.section_mut(&overlay_sec.name);
                target.merge_from(overlay_sec);
            }
        }
        for inc in &overlay.included_files {
            if !self.included_files.contains(inc) {
                self.included_files.push(inc.clone());
            }
        }
        for miss in &overlay.missing_includes {
            if !self.missing_includes.contains(miss) {
                self.missing_includes.push(miss.clone());
            }
        }
    }

    /// Merges an ordered slice of overlay layers (lowest priority first, highest priority last),
    /// e.g. `[base_rules, edition_expansion, game_mode, map_embedded_ini]`.
    pub fn merge_layers(layers: &[&IniDocument]) -> Self {
        let mut merged = Self::new();
        for layer in layers {
            merged.merge_overlay(layer);
        }
        merged
    }

    /// Resolves all Ares `[Child]:[Base]` prototype section inheritance chains in place.
    ///
    /// Base keys are materialized first and overridden by child keys; child `+=` entries append
    /// after base entries. Cycles and excessive chain depths return structured [`IniError`]s.
    pub fn resolve_inheritance(&mut self, options: &IniOptions) -> Result<(), IniError> {
        let keys: Vec<String> = self.section_order.clone();
        let mut resolved_cache: BTreeMap<String, IniSection> = BTreeMap::new();
        let mut visiting: Vec<String> = Vec::new();

        for key in &keys {
            self.resolve_section_recursive(key, 0, options, &mut visiting, &mut resolved_cache)?;
        }

        for key in keys {
            if let Some(resolved) = resolved_cache.remove(&key) {
                self.sections.insert(key, resolved);
            }
        }
        Ok(())
    }

    /// Returns a section by case-insensitive name.
    #[inline]
    pub fn section(&self, name: &str) -> Option<&IniSection> {
        self.sections.get(&name.to_ascii_lowercase())
    }

    /// Returns or creates a mutable section by case-insensitive name.
    pub fn section_mut(&mut self, name: &str) -> &mut IniSection {
        let norm = name.to_ascii_lowercase();
        if !self.sections.contains_key(&norm) {
            self.section_order.push(norm.clone());
            self.sections.insert(norm.clone(), IniSection::new(name));
        }
        // Safe because we just inserted `norm` if absent; avoid `unwrap()` per workspace lints.
        self.sections
            .entry(norm)
            .or_insert_with(|| IniSection::new(name))
    }

    /// Returns `true` if `name` exists as a section (case-insensitive).
    #[inline]
    pub fn contains_section(&self, name: &str) -> bool {
        self.sections.contains_key(&name.to_ascii_lowercase())
    }

    /// Returns the number of sections in this document.
    #[inline]
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// Iterates over all sections in deterministic first-seen order.
    pub fn sections(&self) -> impl Iterator<Item = &IniSection> {
        self.section_order
            .iter()
            .filter_map(|k| self.sections.get(k))
    }

    /// Convenience lookup for `section[key]` (case-insensitive).
    #[inline]
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.section(section)?.get(key)
    }

    /// Convenience boolean lookup for `section[key]`.
    #[inline]
    pub fn get_bool(&self, section: &str, key: &str) -> Option<bool> {
        self.section(section)?.get_bool(key)
    }

    /// Convenience `i32` lookup for `section[key]`.
    #[inline]
    pub fn get_i32(&self, section: &str, key: &str) -> Option<i32> {
        self.section(section)?.get_i32(key)
    }

    /// Convenience `u32` lookup for `section[key]`.
    #[inline]
    pub fn get_u32(&self, section: &str, key: &str) -> Option<u32> {
        self.section(section)?.get_u32(key)
    }

    /// Convenience permille lookup for `section[key]` (`100%` / `1.0` -> `1000`).
    #[inline]
    pub fn get_permille(&self, section: &str, key: &str) -> Option<i32> {
        self.section(section)?.get_permille(key)
    }

    /// Convenience cell-to-lepton lookup for `section[key]`.
    #[inline]
    pub fn get_leptons(&self, section: &str, key: &str) -> Option<i32> {
        self.section(section)?.get_leptons(key)
    }

    /// Convenience CSV list lookup for `section[key]`.
    pub fn get_list(&self, section: &str, key: &str) -> Vec<String> {
        self.section(section)
            .map(|s| s.get_list(key))
            .unwrap_or_default()
    }

    /// Returns all non-empty values of a list section (e.g., `[InfantryTypes]`).
    pub fn section_values(&self, section: &str) -> Vec<String> {
        self.section(section)
            .map(IniSection::values_list)
            .unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    fn load_bytes_recursive<F>(
        &mut self,
        bytes: &[u8],
        current_name: &str,
        depth: usize,
        options: &IniOptions,
        active_stack: &mut Vec<String>,
        loaded: &mut BTreeSet<String>,
        lookup: &mut F,
    ) -> Result<(), IniError>
    where
        F: FnMut(&str) -> Option<Vec<u8>>,
    {
        let mut local_doc = Self::new();
        local_doc.parse_bytes_into(bytes);

        let includes: Vec<String> = local_doc
            .section("$Include")
            .map(IniSection::values_list)
            .unwrap_or_default();

        // Remove `$Include` directive metadata before merging sections into the target document.
        local_doc.remove_section("$Include");
        self.merge_overlay(&local_doc);

        for raw_inc in includes {
            let inc_norm = normalize_include_path(&raw_inc);
            if inc_norm.is_empty() {
                continue;
            }
            if active_stack.iter().any(|p| p == &inc_norm) {
                let mut chain = active_stack.clone();
                chain.push(inc_norm.clone());
                return Err(IniError::IncludeCycle {
                    path: inc_norm,
                    chain,
                });
            }
            if depth >= options.max_include_depth {
                return Err(IniError::IncludeDepthExceeded {
                    max_depth: options.max_include_depth,
                    path: inc_norm,
                });
            }
            if loaded.contains(&inc_norm) {
                continue;
            }

            let Some(inc_bytes) = lookup(&inc_norm) else {
                if options.strict_includes {
                    return Err(IniError::MissingInclude {
                        path: inc_norm,
                        included_by: current_name.to_owned(),
                    });
                }
                if !self.missing_includes.contains(&inc_norm) {
                    self.missing_includes.push(inc_norm);
                }
                continue;
            };

            loaded.insert(inc_norm.clone());
            self.included_files.push(inc_norm.clone());
            active_stack.push(inc_norm.clone());
            let res = self.load_bytes_recursive(
                &inc_bytes,
                &inc_norm,
                depth + 1,
                options,
                active_stack,
                loaded,
                lookup,
            );
            active_stack.pop();
            res?;
        }
        Ok(())
    }

    fn remove_section(&mut self, name: &str) {
        let norm = name.to_ascii_lowercase();
        if self.sections.remove(&norm).is_some() {
            self.section_order.retain(|k| k != &norm);
        }
    }

    fn resolve_section_recursive(
        &self,
        sec_key: &str,
        depth: usize,
        options: &IniOptions,
        visiting: &mut Vec<String>,
        cache: &mut BTreeMap<String, IniSection>,
    ) -> Result<(), IniError> {
        if cache.contains_key(sec_key) {
            return Ok(());
        }
        let Some(orig) = self.sections.get(sec_key) else {
            return Ok(());
        };
        if orig.bases.is_empty() {
            cache.insert(sec_key.to_owned(), orig.clone());
            return Ok(());
        }
        if visiting.iter().any(|v| v == sec_key) {
            let mut chain: Vec<String> = visiting.clone();
            chain.push(sec_key.to_owned());
            return Err(IniError::InheritanceCycle {
                section: orig.name.clone(),
                chain,
            });
        }
        if depth > options.max_inheritance_depth {
            return Err(IniError::InheritanceDepthExceeded {
                max_depth: options.max_inheritance_depth,
                section: orig.name.clone(),
            });
        }

        visiting.push(sec_key.to_owned());

        let mut merged = IniSection::new(orig.name.clone());
        merged.resolved_bases = orig.resolved_bases.clone();

        for base_name in &orig.bases {
            let base_key = base_name.to_ascii_lowercase();
            if base_key == sec_key {
                let mut chain = visiting.clone();
                chain.push(base_key);
                visiting.pop();
                return Err(IniError::InheritanceCycle {
                    section: orig.name.clone(),
                    chain,
                });
            }
            if self.sections.contains_key(&base_key) {
                self.resolve_section_recursive(&base_key, depth + 1, options, visiting, cache)?;
                if let Some(resolved_base) = cache.get(&base_key) {
                    merged.merge_from(resolved_base);
                }
            }
            if !merged
                .resolved_bases
                .iter()
                .any(|b| b.eq_ignore_ascii_case(base_name))
            {
                merged.resolved_bases.push(base_name.clone());
            }
        }

        // Overlay child's own entries last so child keys override base keys.
        for entry in &orig.entries {
            if entry.is_append {
                merged.push_append(entry.value.clone());
            } else {
                merged.set(entry.key.clone(), entry.value.clone());
            }
        }
        merged.bases.clear();

        visiting.pop();
        cache.insert(sec_key.to_owned(), merged);
        Ok(())
    }

    fn parse_bytes_into(&mut self, bytes: &[u8]) {
        // Strip optional UTF-8 BOM.
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        let mut current_section: Option<String> = None;

        for raw_line in bytes.split(|&b| b == b'\n') {
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            // `;` (0x3B) is never a UTF-8 continuation byte nor a GBK/Big5 trail byte (0x40..=0xFE).
            let without_comment = match raw_line.iter().position(|&b| b == b';') {
                Some(pos) => &raw_line[..pos],
                None => raw_line,
            };
            let trimmed_bytes = trim_ascii_whitespace_bytes(without_comment);
            if trimmed_bytes.is_empty() {
                continue;
            }

            if trimmed_bytes.first() == Some(&b'[') {
                let header_text = decode_tolerant_line(trimmed_bytes);
                if let Some((sec_name, bases)) = parse_section_header(&header_text) {
                    let sec = self.section_mut(&sec_name);
                    for base in bases {
                        sec.add_base(base);
                    }
                    current_section = Some(sec_name);
                    continue;
                }
            }

            // `=` (0x3D) is also < 0x40 so splitting at byte level is UTF-8/GBK/Latin-1 safe.
            if let Some(eq_pos) = trimmed_bytes.iter().position(|&b| b == b'=') {
                let Some(ref sec_name) = current_section else {
                    continue;
                };
                let key_bytes = trim_ascii_whitespace_bytes(&trimmed_bytes[..eq_pos]);
                let val_bytes = trim_ascii_whitespace_bytes(&trimmed_bytes[eq_pos + 1..]);
                if key_bytes.is_empty() {
                    continue;
                }
                let key = decode_tolerant_line(key_bytes);
                let value = decode_tolerant_line(val_bytes);
                let sec = self.section_mut(sec_name);
                if key == "+" {
                    sec.push_append(value);
                } else {
                    sec.set(key, value);
                }
            }
        }
    }
}

/// Normalizes Windows/Westwood relative include paths (`\` -> `/`, trims quotes & leading `./`).
pub fn normalize_include_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_slash = false;
    for ch in trimmed.chars() {
        let c = if ch == '\\' { '/' } else { ch };
        if c == '/' {
            if !prev_slash && !out.is_empty() {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(c.to_ascii_lowercase());
            prev_slash = false;
        }
    }
    let stripped = out.strip_prefix("./").unwrap_or(&out);
    stripped.to_owned()
}

/// Parses a section header `[Section]` or Ares prototype inheritance `[Child]:[Base]` /
/// `[Child]:[BaseA],[BaseB]`.
fn parse_section_header(line: &str) -> Option<(String, Vec<String>)> {
    let rest = line.strip_prefix('[')?;
    let close_idx = rest.find(']')?;
    let name = rest[..close_idx].trim();
    if name.is_empty() {
        return None;
    }

    let after = rest[close_idx + 1..].trim();
    let mut bases = Vec::new();
    if let Some(inherit_part) = after.strip_prefix(':') {
        for token in inherit_part.split(',') {
            let token = token.trim();
            let base = token
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(token)
                .trim();
            if !base.is_empty() {
                bases.push(base.to_owned());
            }
        }
    }
    Some((name.to_owned(), bases))
}

#[inline]
fn trim_ascii_whitespace_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first.is_ascii_whitespace() {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = bytes.last() {
        if last.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Decodes a line slice as UTF-8 when valid, falling back to lossless Latin-1 byte-to-char
/// preservation for legacy Windows-1252 / GBK Westwood INI strings.
fn decode_tolerant_line(bytes: &[u8]) -> String {
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    let mut s = String::with_capacity(bytes.len());
    for &b in bytes {
        s.push(b as char);
    }
    s
}

/// Parses Westwood boolean strings (`yes`/`true`/`1`/`on` -> `true`, `no`/`false`/`0`/`off` -> `false`).
pub fn parse_ini_bool(raw: &str) -> Option<bool> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("yes")
        || s.eq_ignore_ascii_case("true")
        || s.eq_ignore_ascii_case("1")
        || s.eq_ignore_ascii_case("on")
    {
        return Some(true);
    }
    if s.eq_ignore_ascii_case("no")
        || s.eq_ignore_ascii_case("false")
        || s.eq_ignore_ascii_case("0")
        || s.eq_ignore_ascii_case("off")
    {
        return Some(false);
    }
    match s.as_bytes().first().copied() {
        Some(b'y' | b'Y' | b't' | b'T' | b'1') => Some(true),
        Some(b'n' | b'N' | b'f' | b'F' | b'0') => Some(false),
        _ => None,
    }
}

/// Parses a signed integer, tolerating trailing decimal fractions (truncating toward zero).
pub fn parse_ini_i32(raw: &str) -> Option<i32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<i32>() {
        return Some(v);
    }
    let int_part = s.split('.').next()?;
    int_part.parse::<i32>().ok()
}

/// Parses an unsigned integer, tolerating trailing decimal fractions.
pub fn parse_ini_u32(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<u32>() {
        return Some(v);
    }
    let int_part = s.split('.').next()?;
    int_part.parse::<u32>().ok()
}

/// Parses a comma-separated list of trimmed non-empty strings.
pub fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| {
            !s.is_empty() && !s.eq_ignore_ascii_case("none") && !s.eq_ignore_ascii_case("<none>")
        })
        .map(str::to_owned)
        .collect()
}

/// Deterministic zero-float decimal parser returning `round(value * scale)` as `i64`.
///
/// Examples:
/// - `parse_scaled_decimal("1.25", 1000) == Some(1250)`
/// - `parse_scaled_decimal("4.5", 256) == Some(1152)`
/// - `parse_scaled_decimal("-0.5", 1000) == Some(-500)`
pub fn parse_scaled_decimal(raw: &str, scale: i64) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() || scale <= 0 {
        return None;
    }
    let (neg, body) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest.trim())
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest.trim())
    } else {
        (false, s)
    };
    if body.is_empty() {
        return None;
    }

    let (int_str, frac_str) = match body.split_once('.') {
        Some((i, f)) => (i, f),
        None => (body, ""),
    };
    if int_str.is_empty() && frac_str.is_empty() {
        return None;
    }

    let int_val: i64 = if int_str.is_empty() {
        0
    } else {
        int_str.parse::<i64>().ok()?
    };

    // Parse up to 6 fractional digits with deterministic integer rounding.
    let mut frac_num: i64 = 0;
    let mut frac_den: i64 = 1;
    let mut parsed_digits = 0usize;
    for ch in frac_str.chars() {
        if !ch.is_ascii_digit() {
            return None;
        }
        if parsed_digits < 6 {
            frac_num = frac_num * 10 + i64::from(ch as u8 - b'0');
            frac_den *= 10;
            parsed_digits += 1;
        }
    }

    let int_scaled = int_val.checked_mul(scale)?;
    let frac_scaled = if frac_den > 1 {
        (frac_num.checked_mul(scale)? + (frac_den / 2)) / frac_den
    } else {
        0
    };
    let total = int_scaled.checked_add(frac_scaled)?;
    Some(if neg { -total } else { total })
}

/// Parses a Westwood percentage (`"100%"` -> `1000`, `"33.5%"` -> `335`) or ratio
/// (`"0.75"` -> `750`, `"1.5"` -> `1500`) into deterministic integer permille (`1000 = 100%`).
pub fn parse_permille(raw: &str) -> Option<i32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let scaled = if let Some(pct) = s.strip_suffix('%') {
        parse_scaled_decimal(pct, 10)?
    } else {
        parse_scaled_decimal(s, 1000)?
    };
    i32::try_from(scaled).ok()
}

/// Parses a Westwood cell distance (`"4.5"` cells) into integer leptons (`1152`).
pub fn parse_cells_to_leptons(raw: &str) -> Option<i32> {
    let scaled = parse_scaled_decimal(raw, i64::from(LEPTONS_PER_CELL))?;
    i32::try_from(scaled).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_bom_append_and_preserves_order() {
        let raw = "\u{FEFF}; header comment\r\n\
            [InfantryTypes] ; inline comment\r\n\
            0=E1 ; GI\r\n\
            1=E2\r\n\
            +=PLA ; China PLA\r\n\
            + = CDOG\r\n\
            [E1]\r\n\
            Cost = 200 ; credits\r\n\
            Crushable=yes\r\n\
            Range=4.5\r\n\
            ArmorMult=75%\r\n";

        let doc = IniDocument::parse_bytes(raw.as_bytes());
        assert_eq!(doc.section_count(), 2);
        assert_eq!(
            doc.section_values("infantrytypes"),
            vec!["E1", "E2", "PLA", "CDOG"]
        );
        assert_eq!(doc.get_i32("e1", "cost"), Some(200));
        assert_eq!(doc.get_bool("E1", "CRUSHABLE"), Some(true));
        assert_eq!(doc.get_leptons("E1", "Range"), Some(1152));
        assert_eq!(doc.get_permille("E1", "ArmorMult"), Some(750));
    }

    #[test]
    fn handles_gbk_and_latin1_bytes_losslessly() {
        // Contains GBK Chinese comment after `;` and non-UTF8 bytes in Name=
        let mut raw = Vec::new();
        raw.extend_from_slice(b"[Confederation]\r\nName=");
        raw.extend_from_slice(&[0xD6, 0xD0, 0xB9, 0xFA]); // GBK for China
        raw.extend_from_slice(b" ; ");
        raw.extend_from_slice(&[0xB9, 0xB2, 0xBA, 0xCD, 0xB9, 0xFA]);
        raw.extend_from_slice(b"\r\nSide=Nod\r\nCost=1000\r\n");

        let doc = IniDocument::parse_bytes(&raw);
        assert_eq!(doc.get("Confederation", "Side"), Some("Nod"));
        assert_eq!(doc.get_i32("Confederation", "Cost"), Some(1000));
        assert!(doc.get("Confederation", "Name").is_some());
    }

    #[test]
    fn resolves_ares_includes_and_guards_cycles() -> Result<(), IniError> {
        let mut vfs = MemoryVfs::new();
        let mount_res = vfs.mount_layer(
            "mo",
            10,
            vec![
                (
                    String::from("rulesmo.ini"),
                    b"[$Include]\n1=ini\\common.ini\n2=ini/foehn.ini\n[General]\nBase=1\n".to_vec(),
                ),
                (
                    String::from("ini/common.ini"),
                    b"[Shared]\nArmor=steel\n".to_vec(),
                ),
                (
                    String::from("ini/foehn.ini"),
                    b"[$Include]\n1=ini/common.ini\n[FOEHN_UNIT]:[Shared]\nCost=1400\n".to_vec(),
                ),
            ],
        );
        assert!(mount_res.is_ok());

        let opts = IniOptions {
            strict_includes: true,
            ..IniOptions::default()
        };
        let mut doc = IniDocument::parse_from_vfs(&vfs, "rulesmo.ini", &opts)?;
        doc.resolve_inheritance(&opts)?;

        assert_eq!(doc.included_files, vec!["ini/common.ini", "ini/foehn.ini"]);
        assert_eq!(doc.get("FOEHN_UNIT", "Armor"), Some("steel"));
        assert_eq!(doc.get_i32("FOEHN_UNIT", "Cost"), Some(1400));

        // Cycle detection: a.ini -> b.ini -> a.ini
        let cycle_err = IniDocument::parse_bytes_with_includes(
            b"[$Include]\n1=b.ini\n",
            "a.ini",
            &opts,
            |path| match path {
                "b.ini" => Some(b"[$Include]\n1=a.ini\n".to_vec()),
                _ => None,
            },
        );
        assert!(matches!(cycle_err, Err(IniError::IncludeCycle { .. })));
        Ok(())
    }

    #[test]
    fn resolves_chained_inheritance_overlays_and_cycle_guard() -> Result<(), IniError> {
        let base = IniDocument::parse_str(
            "[BaseTank]\nCost=800\nStrength=300\nArmor=heavy\n\
             [SuperTank]:[BaseTank]\nCost=1500\n\
             [BuildingTypes]\n0=GACNST\n1=GAPOWR\n",
        );
        let expansion = IniDocument::parse_str(
            "[BaseTank]\nStrength=350\n\
             [EpicTank]:[SuperTank]\nArmor=epic_heavy\n\
             [BuildingTypes]\n+=CACNST\n",
        );
        let map_override = IniDocument::parse_str(
            "[EpicTank]\nCost=2000\n\
             [BuildingTypes]\n+=MAP_SPECIAL\n",
        );

        let mut merged = IniDocument::merge_layers(&[&base, &expansion, &map_override]);
        let opts = IniOptions::default();
        merged.resolve_inheritance(&opts)?;

        assert_eq!(merged.get_i32("EpicTank", "Strength"), Some(350));
        assert_eq!(merged.get_i32("EpicTank", "Cost"), Some(2000));
        assert_eq!(merged.get("EpicTank", "Armor"), Some("epic_heavy"));
        assert_eq!(
            merged.section_values("BuildingTypes"),
            vec!["GACNST", "GAPOWR", "CACNST", "MAP_SPECIAL"]
        );

        // Inheritance cycle guard
        let mut cyclic = IniDocument::parse_str("[A]:[B]\nX=1\n[B]:[A]\nY=2\n");
        assert!(matches!(
            cyclic.resolve_inheritance(&opts),
            Err(IniError::InheritanceCycle { .. })
        ));
        Ok(())
    }

    #[test]
    fn deterministic_scaled_parsers() {
        assert_eq!(parse_permille("100%"), Some(1000));
        assert_eq!(parse_permille("33.5%"), Some(335));
        assert_eq!(parse_permille("0.25"), Some(250));
        assert_eq!(parse_permille("1.5"), Some(1500));
        assert_eq!(parse_permille("0%"), Some(0));
        assert_eq!(parse_cells_to_leptons("1"), Some(256));
        assert_eq!(parse_cells_to_leptons("4.5"), Some(1152));
        assert_eq!(parse_cells_to_leptons("-0.5"), Some(-128));
    }

    #[test]
    fn enforces_include_depth_missing_policy_and_multibase_clearing() -> Result<(), IniError> {
        // Non-strict mode records missing includes instead of failing.
        let non_strict = IniOptions::default();
        let doc = IniDocument::parse_bytes_with_includes(
            b"[$Include]\n1=missing_mod.ini\n[UnitA]\nPrimary=Gun\nSecondary=Missile\n",
            "root.ini",
            &non_strict,
            |_| None,
        )?;
        assert_eq!(doc.missing_includes, vec!["missing_mod.ini"]);

        // Strict mode fails cleanly with MissingInclude.
        let strict = IniOptions {
            strict_includes: true,
            max_include_depth: 1,
            max_inheritance_depth: 2,
        };
        assert!(matches!(
            IniDocument::parse_bytes_with_includes(
                b"[$Include]\n1=missing.ini\n",
                "root.ini",
                &strict,
                |_| None,
            ),
            Err(IniError::MissingInclude { .. })
        ));

        // Depth limit exceeded guard for includes.
        let depth_err = IniDocument::parse_bytes_with_includes(
            b"[$Include]\n1=l1.ini\n",
            "root.ini",
            &strict,
            |path| match path {
                "l1.ini" => Some(b"[$Include]\n1=l2.ini\n".to_vec()),
                "l2.ini" => Some(b"[Done]\nOk=1\n".to_vec()),
                _ => None,
            },
        );
        assert!(matches!(
            depth_err,
            Err(IniError::IncludeDepthExceeded { .. })
        ));

        // Multi-base inheritance + explicit key clearing (`Secondary=`).
        let mut multi = IniDocument::parse_str(
            "[BaseA]\nPrimary=Cannon\nSecondary=AA\n\
             [BaseB]\nArmor=heavy\n\
             [Child]:[BaseA],[BaseB]\nSecondary=\n",
        );
        multi.resolve_inheritance(&non_strict)?;
        assert_eq!(multi.get("Child", "Primary"), Some("Cannon"));
        assert_eq!(multi.get("Child", "Armor"), Some("heavy"));
        assert_eq!(multi.get("Child", "Secondary"), Some(""));
        Ok(())
    }
}
