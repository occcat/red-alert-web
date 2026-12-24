//! Pure-Rust Westwood `.CSF` (Compiled String Format) decoder, encoder, and multi-CSF overlay table.
//!
//! Decodes `" FSC"` header, `" LBL"` keys, and `" RTS"`/`"WRTS"` (`" STR"`/`"STRW"`) bitwise-NOT
//! (`~byte`) UTF-16LE localized strings with full CJK/Unicode support across all four editions.

use core::fmt;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsfError {
    TooShort,
    InvalidMagic([u8; 4]),
    InvalidLabelMagic(usize),
    InvalidStringMagic(usize),
    OutOfBounds,
}

impl fmt::Display for CsfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "CSF buffer too short"),
            Self::InvalidMagic(m) => write!(f, "invalid CSF magic {m:?} (expected b\" FSC\")"),
            Self::InvalidLabelMagic(i) => write!(f, "invalid LBL magic at label {i}"),
            Self::InvalidStringMagic(i) => write!(f, "invalid STR/STRW magic at label {i}"),
            Self::OutOfBounds => write!(f, "CSF entry exceeds buffer length"),
        }
    }
}

impl std::error::Error for CsfError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsfEntry {
    pub value: String,
    pub extra: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CsfFile {
    pub version: u32,
    pub language: u32,
    pub entries: BTreeMap<String, CsfEntry>,
}

impl CsfFile {
    pub fn parse(data: &[u8]) -> Result<Self, CsfError> {
        if data.len() < 24 {
            return Err(CsfError::TooShort);
        }
        let magic = [data[0], data[1], data[2], data[3]];
        if &magic != b" FSC" {
            return Err(CsfError::InvalidMagic(magic));
        }
        let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        let num_labels = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        let language = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);

        let mut entries = BTreeMap::new();
        let mut pos = 24usize;

        for idx in 0..num_labels {
            if pos + 12 > data.len() {
                break;
            }
            if &data[pos..pos + 4] != b" LBL" {
                return Err(CsfError::InvalidLabelMagic(idx));
            }
            let num_pairs =
                u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
                    as usize;
            let key_len =
                u32::from_le_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]])
                    as usize;
            pos += 12;
            if pos.saturating_add(key_len) > data.len() {
                return Err(CsfError::OutOfBounds);
            }
            let key = String::from_utf8_lossy(&data[pos..pos + key_len]).into_owned();
            pos += key_len;

            for pair_idx in 0..num_pairs {
                if pos + 8 > data.len() {
                    return Err(CsfError::OutOfBounds);
                }
                let smagic = &data[pos..pos + 4];
                let has_extra = if smagic == b" RTS" || smagic == b" STR" {
                    false
                } else if smagic == b"WRTS" || smagic == b"STRW" {
                    true
                } else {
                    return Err(CsfError::InvalidStringMagic(idx));
                };
                let char_count = u32::from_le_bytes([
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ]) as usize;
                pos += 8;

                let byte_len = char_count.checked_mul(2).ok_or(CsfError::OutOfBounds)?;
                if pos.saturating_add(byte_len) > data.len() {
                    return Err(CsfError::OutOfBounds);
                }
                let mut u16_units = Vec::with_capacity(char_count);
                for c in 0..char_count {
                    let lo = !data[pos + c * 2];
                    let hi = !data[pos + c * 2 + 1];
                    u16_units.push(u16::from_le_bytes([lo, hi]));
                }
                pos += byte_len;
                let value = String::from_utf16_lossy(&u16_units);

                let extra = if has_extra {
                    if pos + 4 > data.len() {
                        return Err(CsfError::OutOfBounds);
                    }
                    let extra_len = u32::from_le_bytes([
                        data[pos],
                        data[pos + 1],
                        data[pos + 2],
                        data[pos + 3],
                    ]) as usize;
                    pos += 4;
                    if pos.saturating_add(extra_len) > data.len() {
                        return Err(CsfError::OutOfBounds);
                    }
                    let s = String::from_utf8_lossy(&data[pos..pos + extra_len]).into_owned();
                    pos += extra_len;
                    Some(s)
                } else {
                    None
                };

                if pair_idx == 0 {
                    entries.insert(key.clone(), CsfEntry { value, extra });
                }
            }
        }

        Ok(Self {
            version,
            language,
            entries,
        })
    }

    /// Encodes `(key, value, optional_extra)` entries into authentic RA2 `.CSF` format.
    pub fn build(language: u32, items: &[(&str, &str, Option<&str>)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b" FSC");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&(items.len() as u32).to_le_bytes());
        out.extend_from_slice(&(items.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&language.to_le_bytes());

        for &(key, value, extra) in items {
            out.extend_from_slice(b" LBL");
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&(key.len() as u32).to_le_bytes());
            out.extend_from_slice(key.as_bytes());

            let utf16: Vec<u16> = value.encode_utf16().collect();
            if let Some(ext) = extra {
                out.extend_from_slice(b"WRTS");
                out.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
                for unit in utf16 {
                    let b = unit.to_le_bytes();
                    out.push(!b[0]);
                    out.push(!b[1]);
                }
                out.extend_from_slice(&(ext.len() as u32).to_le_bytes());
                out.extend_from_slice(ext.as_bytes());
            } else {
                out.extend_from_slice(b" RTS");
                out.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
                for unit in utf16 {
                    let b = unit.to_le_bytes();
                    out.push(!b[0]);
                    out.push(!b[1]);
                }
            }
        }
        out
    }
}

/// Case-insensitive multi-CSF overlay table (e.g. `ra2.csf` base shadowed by `ra2md.csf` / mod CSF).
#[derive(Debug, Clone, Default)]
pub struct CsfTable {
    entries: BTreeMap<String, CsfEntry>,
}

impl CsfTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Overlays all entries from `csf` on top of existing strings (newer overrides older).
    pub fn merge_overlay(&mut self, csf: &CsfFile) {
        for (k, v) in &csf.entries {
            self.entries.insert(k.to_ascii_lowercase(), v.clone());
        }
    }

    /// Parses and merges raw `.CSF` bytes as a higher-priority overlay.
    pub fn merge_bytes(&mut self, data: &[u8]) -> Result<usize, CsfError> {
        let parsed = CsfFile::parse(data)?;
        let count = parsed.entries.len();
        self.merge_overlay(&parsed);
        Ok(count)
    }

    /// Case-insensitive string lookup.
    pub fn get(&self, key: &str) -> Option<&CsfEntry> {
        self.entries.get(&key.to_ascii_lowercase())
    }

    /// Convenience lookup returning the localized string text directly.
    pub fn get_text(&self, key: &str) -> Option<&str> {
        self.get(key).map(|e| e.value.as_str())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_csf_cjk_and_multi_layer_overlay() {
        let base_raw = CsfFile::build(
            8,
            &[
                ("Name:APOC", "天启坦克", Some("vapo_sel")),
                ("Name:E1", "美国大兵", None),
                ("Mission:ALL01", "Operation: Lone Guardian", Some("eva_01")),
            ],
        );
        let roc_overlay = CsfFile::build(8, &[("name:e1", "解放军战士", None)]);

        let base = CsfFile::parse(&base_raw).unwrap();
        assert_eq!(base.language, 8);
        assert_eq!(base.entries["Name:APOC"].value, "天启坦克");
        assert_eq!(base.entries["Name:APOC"].extra.as_deref(), Some("vapo_sel"));

        let mut table = CsfTable::new();
        table.merge_overlay(&base);
        table.merge_bytes(&roc_overlay).unwrap();
        assert_eq!(table.len(), 3);
        assert_eq!(table.get_text("NAME:E1"), Some("解放军战士"));
        assert_eq!(table.get_text("name:apoc"), Some("天启坦克"));
    }
}
