//! Pure-Rust Westwood `.MAP` / `.MPR` / `.MMX` / `.YRO` / `.YRM` parser.
//!
//! Handles INI sections, `[Map]` bounds/theater, `[IsoMapPack5]` (Base64 + chunked LZO1X ->
//! 11-byte isometric terrain cells), and `[OverlayPack]` + `[OverlayDataPack]` (Base64 +
//! chunked Format80/LCW).

use core::fmt;
use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;

use crate::compression::{
    decode_chunked_lcw, decode_chunked_lzo1x, encode_lcw, encode_lzo1x_simple, CompressionError,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapError {
    Base64Error(String),
    Compression(CompressionError),
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Base64Error(s) => write!(f, "map Base64 decode error: {s}"),
            Self::Compression(e) => write!(f, "map compression error: {e}"),
        }
    }
}

impl std::error::Error for MapError {}

impl From<CompressionError> for MapError {
    fn from(e: CompressionError) -> Self {
        Self::Compression(e)
    }
}

/// One decoded 11-byte isometric tile entry from `[IsoMapPack5]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoMapCell {
    pub rx: u16,
    pub ry: u16,
    pub tile_num: u16,
    pub sub_tile: u8,
    pub level: u8,
    pub ice_growth: u8,
}

/// Tolerant deterministic Westwood INI document preserving key/value lists per section.
#[derive(Debug, Clone, Default)]
pub struct IniDocument {
    pub sections: BTreeMap<String, Vec<(String, String)>>,
}

impl IniDocument {
    pub fn parse_lossy(data: &[u8]) -> Self {
        let text = String::from_utf8_lossy(data);
        let mut sections: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        let mut cur_section = String::new();

        for raw_line in text.lines() {
            let line = match raw_line.find(';') {
                Some(idx) => &raw_line[..idx],
                None => raw_line,
            }
            .trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                if let Some(end) = line.find(']') {
                    cur_section = line[1..end].trim().to_string();
                    sections.entry(cur_section.clone()).or_default();
                    continue;
                }
            }
            if let Some(eq) = line.find('=') {
                let k = line[..eq].trim().to_string();
                let v = line[eq + 1..].trim().to_string();
                sections
                    .entry(cur_section.clone())
                    .or_default()
                    .push((k, v));
            }
        }
        Self { sections }
    }

    pub fn get_value(&self, section: &str, key: &str) -> Option<&str> {
        let entries = self.sections.get(section)?;
        for (k, v) in entries.iter().rev() {
            if k.eq_ignore_ascii_case(key) {
                return Some(v.as_str());
            }
        }
        None
    }

    pub fn concat_section_values(&self, section: &str) -> Option<String> {
        let entries = self.sections.get(section)?;
        let total: usize = entries.iter().map(|(_, v)| v.len()).sum();
        let mut out = String::with_capacity(total);
        for (_, v) in entries {
            out.push_str(v);
        }
        Some(out)
    }
}

#[derive(Debug, Clone)]
pub struct ParsedMap {
    pub name: String,
    pub theater: String,
    pub size: [u32; 4],
    pub iso_cells: Vec<IsoMapCell>,
    pub overlay_pack: Vec<u8>,
    pub overlay_data_pack: Vec<u8>,
    pub overlay_non_empty: usize,
    pub trigger_count: usize,
    pub event_count: usize,
    pub action_count: usize,
    pub team_type_count: usize,
    pub script_type_count: usize,
}

fn decode_overlay_section(ini: &IniDocument, section: &str) -> Result<Vec<u8>, MapError> {
    let Some(b64) = ini.concat_section_values(section) else {
        return Ok(Vec::new());
    };
    let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let raw_lcw = BASE64
        .decode(clean.as_bytes())
        .map_err(|e| MapError::Base64Error(e.to_string()))?;
    Ok(decode_chunked_lcw(&raw_lcw, 1 << 18)?)
}

impl ParsedMap {
    pub fn parse(data: &[u8]) -> Result<Self, MapError> {
        let ini = IniDocument::parse_lossy(data);
        let name = ini
            .get_value("Basic", "Name")
            .unwrap_or("Unnamed")
            .to_string();
        let theater = ini
            .get_value("Map", "Theater")
            .unwrap_or("TEMPERATE")
            .to_string();

        let mut size = [0u32; 4];
        if let Some(sz) = ini.get_value("Map", "Size") {
            for (i, part) in sz.split(',').take(4).enumerate() {
                size[i] = part.trim().parse::<u32>().unwrap_or(0);
            }
        }

        let mut iso_cells = Vec::new();
        if let Some(b64) = ini.concat_section_values("IsoMapPack5") {
            let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            if !clean.is_empty() {
                let raw_lzo = BASE64
                    .decode(clean.as_bytes())
                    .map_err(|e| MapError::Base64Error(e.to_string()))?;
                let unpacked = decode_chunked_lzo1x(&raw_lzo)?;
                let cell_count = unpacked.len() / 11;
                iso_cells.reserve(cell_count);
                for chunk in unpacked.chunks_exact(11) {
                    iso_cells.push(IsoMapCell {
                        rx: u16::from_le_bytes([chunk[0], chunk[1]]),
                        ry: u16::from_le_bytes([chunk[2], chunk[3]]),
                        tile_num: u16::from_le_bytes([chunk[4], chunk[5]]),
                        sub_tile: chunk[8],
                        level: chunk[9],
                        ice_growth: chunk[10],
                    });
                }
            }
        }

        let overlay_pack = decode_overlay_section(&ini, "OverlayPack")?;
        let overlay_data_pack = decode_overlay_section(&ini, "OverlayDataPack")?;
        let overlay_non_empty = overlay_pack.iter().filter(|&&b| b != 0xff).count();
        let section_len = |s: &str| ini.sections.get(s).map_or(0, Vec::len);

        Ok(Self {
            name,
            theater,
            size,
            iso_cells,
            overlay_pack,
            overlay_data_pack,
            overlay_non_empty,
            trigger_count: section_len("Triggers"),
            event_count: section_len("Events"),
            action_count: section_len("Actions"),
            team_type_count: section_len("TeamTypes"),
            script_type_count: section_len("ScriptTypes"),
        })
    }

    /// Builds a valid synthetic RA2 `.MAP` containing `[IsoMapPack5]` (LZO1X),
    /// `[OverlayPack]` (LCW), and `[OverlayDataPack]` (LCW) for tests.
    pub fn build_synthetic(width: u16, height: u16) -> Vec<u8> {
        let mut cell_bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let mut cell = [0u8; 11];
                cell[0..2].copy_from_slice(&x.to_le_bytes());
                cell[2..4].copy_from_slice(&y.to_le_bytes());
                let tile_id = if (x + y).is_multiple_of(16) {
                    12u16
                } else {
                    0u16
                };
                cell[4..6].copy_from_slice(&tile_id.to_le_bytes());
                cell[8] = ((x + y) & 3) as u8;
                cell[9] = if x > width / 2 { 2 } else { 0 };
                cell_bytes.extend_from_slice(&cell);
            }
        }

        let mut lzo_stream = Vec::new();
        for chunk in cell_bytes.chunks(8192) {
            let comp = encode_lzo1x_simple(chunk);
            lzo_stream.extend_from_slice(&(comp.len() as u16).to_le_bytes());
            lzo_stream.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
            lzo_stream.extend_from_slice(&comp);
        }
        let iso_b64 = BASE64.encode(&lzo_stream);

        let mut overlay_raw = vec![0xffu8; 32768];
        let mut overlay_data_raw = vec![0u8; 32768];
        for i in 1000..1600 {
            overlay_raw[i] = 0x1b;
            overlay_data_raw[i] = (i & 0x0b) as u8;
        }
        let encode_overlay = |raw: &[u8]| -> String {
            let mut lcw_stream = Vec::new();
            for chunk in raw.chunks(8192) {
                let comp = encode_lcw(chunk);
                lcw_stream.extend_from_slice(&(comp.len() as u16).to_le_bytes());
                lcw_stream.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
                lcw_stream.extend_from_slice(&comp);
            }
            BASE64.encode(&lcw_stream)
        };
        let ovl_b64 = encode_overlay(&overlay_raw);
        let ovl_data_b64 = encode_overlay(&overlay_data_raw);

        let mut text = format!(
            "[Basic]\nName=Synthetic Campaign Mission 01\nPlayer=Americans\n\n\
             [Map]\nTheater=TEMPERATE\nSize=0,0,{width},{height}\n\n\
             [Triggers]\n01000001=Americans,<none>,Reinforce,0,1,1,1,0\n\n\
             [Events]\n01000001=1,13,0,15\n\n\
             [Actions]\n01000001=1,4,0,01000002,0,0,0,0,A\n\n\
             [IsoMapPack5]\n"
        );
        for (i, line) in iso_b64.as_bytes().chunks(70).enumerate() {
            if let Ok(s) = core::str::from_utf8(line) {
                text.push_str(&format!("{}={s}\n", i + 1));
            }
        }
        text.push_str("\n[OverlayPack]\n");
        for (i, line) in ovl_b64.as_bytes().chunks(70).enumerate() {
            if let Ok(s) = core::str::from_utf8(line) {
                text.push_str(&format!("{}={s}\n", i + 1));
            }
        }
        text.push_str("\n[OverlayDataPack]\n");
        for (i, line) in ovl_data_b64.as_bytes().chunks(70).enumerate() {
            if let Ok(s) = core::str::from_utf8(line) {
                text.push_str(&format!("{}={s}\n", i + 1));
            }
        }
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_map_isomappack5_lzo1x_and_overlay_packs_lcw() {
        let raw = ParsedMap::build_synthetic(64, 64);
        let parsed = ParsedMap::parse(&raw).unwrap();
        assert_eq!(parsed.name, "Synthetic Campaign Mission 01");
        assert_eq!(parsed.theater, "TEMPERATE");
        assert_eq!(parsed.iso_cells.len(), 64 * 64);
        assert_eq!(parsed.iso_cells[0].tile_num, 12);
        assert_eq!(parsed.overlay_pack.len(), 32768);
        assert_eq!(parsed.overlay_data_pack.len(), 32768);
        assert_eq!(parsed.overlay_non_empty, 600);
        assert_eq!(parsed.overlay_pack[1000], 0x1b);
        assert_eq!(parsed.overlay_data_pack[1001], (1001 & 0x0b) as u8);
        assert_eq!(parsed.trigger_count, 1);
    }
}
