//! Pure-Rust Westwood `.MIX` archive parser supporting all 3 generations:
//! - Classic C&C1 / Tiberian Dawn / RoC `expand02.mix` unflagged MIX
//! - Extended Plain (RA1 / TS / RA2 / YR / MO, optional SHA-1 checksum flag `0x0001`)
//! - Extended Encrypted (flag `0x0002`: 80-byte RSA-319 keyblock + Blowfish ECB header)
//! - XCC `local mix database.dat` automatic filename resolution
//! - Mandatory Mental Omega `u32::MAX` (`0xFFFFFFFF`) anti-XCC poison sentinel quarantine
//! - Zero-copy sub-file slicing & recursive nested MIX parsing

use core::fmt;
use std::collections::BTreeMap;

use crate::crypto::{
    decrypt_westwood_keyblock, hash_filename_classic, hash_filename_crc32, Blowfish,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MixError {
    TooShort,
    InvalidHeader(&'static str),
    OutOfBounds {
        offset: usize,
        size: usize,
        len: usize,
    },
    Crypto(&'static str),
}

impl fmt::Display for MixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "MIX buffer too short"),
            Self::InvalidHeader(msg) => write!(f, "invalid MIX header: {msg}"),
            Self::OutOfBounds { offset, size, len } => {
                write!(f, "MIX entry [{offset}..+{size}] exceeds buffer len {len}")
            }
            Self::Crypto(msg) => write!(f, "MIX decryption failed: {msg}"),
        }
    }
}

impl std::error::Error for MixError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixFormat {
    Classic,
    ExtendedPlain,
    ExtendedEncrypted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixHashMode {
    Crc32,
    Classic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixEntry {
    pub id: u32,
    pub offset: u32,
    pub size: u32,
    pub name: Option<String>,
}

/// Zero-copy parsed view over a `.MIX` archive byte slice.
#[derive(Debug)]
pub struct MixArchive<'a> {
    data: &'a [u8],
    pub format: MixFormat,
    pub has_checksum: bool,
    pub data_start: usize,
    pub hash_mode: MixHashMode,
    pub skipped_poison_entries: usize,
    pub poisoned_ids: Vec<u32>,
    pub entries: Vec<MixEntry>,
    id_to_index: BTreeMap<u32, usize>,
    name_to_index: BTreeMap<String, usize>,
}

/// Parses XCC's `local mix database.dat` into a list of stored filenames.
pub fn parse_xcc_local_database(data: &[u8]) -> Option<Vec<String>> {
    if data.len() < 52 || !data.starts_with(b"XCC by Olaf van der Spek") {
        return None;
    }
    let count = u32::from_le_bytes([data[48], data[49], data[50], data[51]]) as usize;
    if count > 200_000 {
        return None;
    }
    let mut names = Vec::with_capacity(count.min(4096));
    let mut pos = 52usize;
    for _ in 0..count {
        if pos >= data.len() {
            break;
        }
        let start = pos;
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        if let Ok(s) = core::str::from_utf8(&data[start..pos]) {
            if !s.is_empty() {
                names.push(s.to_string());
            }
        }
        pos += 1;
    }
    Some(names)
}

/// Builds an XCC `local mix database.dat` blob from a list of filenames.
pub fn build_xcc_local_database(filenames: &[&str]) -> Vec<u8> {
    let payload_len: usize = filenames.iter().map(|s| s.len() + 1).sum();
    let total_size = (52 + payload_len) as u32;
    let mut out = Vec::with_capacity(total_size as usize);
    out.extend_from_slice(b"XCC by Olaf van der Spek");
    out.extend_from_slice(&[0x1A, 0x04, 0x17, 0x27, 0x10, 0x19, 0x80, 0x00]);
    out.extend_from_slice(&total_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(filenames.len() as u32).to_le_bytes());
    for name in filenames {
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }
    out
}

/// Common RA2 / RoC / YR / MO top-level and nested filenames for automatic hash resolution
/// even when an official Westwood `.MIX` omits `local mix database.dat`.
pub const KNOWN_RA2_FILENAMES: &[&str] = &[
    "local mix database.dat",
    "rules.ini",
    "rulesmd.ini",
    "rulesmo.ini",
    "art.ini",
    "artmd.ini",
    "artmo.ini",
    "ai.ini",
    "aimd.ini",
    "aimo.ini",
    "sound.ini",
    "soundmd.ini",
    "soundmo.ini",
    "eva.ini",
    "evamd.ini",
    "theme.ini",
    "thememd.ini",
    "ui.ini",
    "uimd.ini",
    "keyboard.ini",
    "keyboardmd.ini",
    "battle.ini",
    "battlemd.ini",
    "ra2.csf",
    "ra2md.csf",
    "audio.idx",
    "audio.bag",
    "audiomd.idx",
    "audiomd.bag",
    "local.mix",
    "localmd.mix",
    "conquer.mix",
    "conqmd.mix",
    "cache.mix",
    "cachemd.mix",
    "cameo.mix",
    "cameomd.mix",
    "audio.mix",
    "audiomd.mix",
    "generic.mix",
    "genermd.mix",
    "isogen.mix",
    "isogenmd.mix",
    "isotemp.mix",
    "isotempmd.mix",
    "isosnow.mix",
    "isosnowmd.mix",
    "isourb.mix",
    "isourbmd.mix",
    "isodes.mix",
    "isodesmd.mix",
    "isolun.mix",
    "isolunmd.mix",
    "isoubn.mix",
    "isoubnmd.mix",
    "temperat.mix",
    "tempmd.mix",
    "snow.mix",
    "snowmd.mix",
    "urban.mix",
    "urbanmd.mix",
    "desert.mix",
    "desmd.mix",
    "lunar.mix",
    "lunmd.mix",
    "urbann.mix",
    "ubnmd.mix",
    "load.mix",
    "loadmd.mix",
    "neutral.mix",
    "ntrlmd.mix",
    "sidec01.mix",
    "sidec02.mix",
    "sidec02md.mix",
    "sidec03md.mix",
    "multi.mix",
    "multimd.mix",
    "maps01.mix",
    "maps02.mix",
    "mapsmd03.mix",
    "movies01.mix",
    "movies02.mix",
    "movmd03.mix",
    "expand01.mix",
    "expand02.mix",
    "theme.mix",
    "unittem.pal",
    "unitsno.pal",
    "uniturb.pal",
    "unitdes.pal",
    "unitlun.pal",
    "unitubn.pal",
    "isotem.pal",
    "isosno.pal",
    "isourb.pal",
    "isodes.pal",
    "isolun.pal",
    "isoubn.pal",
    "anim.pal",
    "cameo.pal",
    "palette.pal",
    "temperat.pal",
    "sno.pal",
    "urb.pal",
    "mtnk.vxl",
    "mtnk.hva",
    "htnk.vxl",
    "htnk.hva",
    "apoc.vxl",
    "apoc.hva",
    "kirov.vxl",
    "kirov.hva",
    "gi.shp",
    "e2.shp",
    "gacnst.shp",
    "nacnst.shp",
    "mouse.shp",
    "all01t.map",
    "all02t.map",
    "all03u.map",
    "sov01u.map",
    "sov02t.map",
    "all01umd.map",
    "sov01tmd.map",
];

impl<'a> MixArchive<'a> {
    /// Parses a `.MIX` archive from a borrowed byte slice (zero-copy for all file payloads).
    pub fn parse(data: &'a [u8]) -> Result<Self, MixError> {
        Self::parse_with_dictionary(data, &[])
    }

    /// Parses a `.MIX` archive and resolves entry hashes using embedded `local mix database.dat`,
    /// built-in RA2/RoC/YR/MO filenames, and `extra_names`.
    pub fn parse_with_dictionary(data: &'a [u8], extra_names: &[&str]) -> Result<Self, MixError> {
        if data.len() < 6 {
            return Err(MixError::TooShort);
        }

        let first_u16 = u16::from_le_bytes([data[0], data[1]]);
        let (format, has_checksum, entries, data_start) = if first_u16 != 0 {
            let (entries, end) = parse_plain_header(data, 0)?;
            (MixFormat::Classic, false, entries, end)
        } else {
            let flags = u16::from_le_bytes([data[2], data[3]]);
            let has_checksum = (flags & 0x0001) != 0;
            let is_encrypted = (flags & 0x0002) != 0;
            if is_encrypted {
                let (entries, end) = parse_encrypted_header(data, 4)?;
                (MixFormat::ExtendedEncrypted, has_checksum, entries, end)
            } else {
                let (entries, end) = parse_plain_header(data, 4)?;
                (MixFormat::ExtendedPlain, has_checksum, entries, end)
            }
        };

        // Mandatory quarantine of Mental Omega anti-XCC sentinel entries (`offset == u32::MAX` or
        // `size == u32::MAX`, e.g. `expandmo95..99.mix` injecting `0x366e051f` to crash XCC Mixer).
        let raw_count = entries.len();
        let mut valid_entries = Vec::with_capacity(raw_count);
        let mut poisoned_ids = Vec::new();
        for e in entries {
            let is_sentinel = e.offset == u32::MAX || e.size == u32::MAX;
            let in_bounds = !is_sentinel
                && data_start
                    .checked_add(e.offset as usize)
                    .and_then(|s| s.checked_add(e.size as usize))
                    .is_some_and(|end| end <= data.len());
            if in_bounds {
                valid_entries.push(e);
            } else if is_sentinel {
                poisoned_ids.push(e.id);
            } else {
                return Err(MixError::OutOfBounds {
                    offset: data_start.saturating_add(e.offset as usize),
                    size: e.size as usize,
                    len: data.len(),
                });
            }
        }
        if raw_count > 0 && valid_entries.is_empty() {
            return Err(MixError::InvalidHeader(
                "all MIX entries are invalid sentinels",
            ));
        }

        let mut id_to_index = BTreeMap::new();
        for (idx, e) in valid_entries.iter().enumerate() {
            id_to_index.entry(e.id).or_insert(idx);
        }

        let mut archive = Self {
            data,
            format,
            has_checksum,
            data_start,
            hash_mode: MixHashMode::Crc32,
            skipped_poison_entries: poisoned_ids.len(),
            poisoned_ids,
            entries: valid_entries,
            id_to_index,
            name_to_index: BTreeMap::new(),
        };

        archive.resolve_filenames(extra_names);
        Ok(archive)
    }

    fn resolve_filenames(&mut self, extra_names: &[&str]) {
        let mut candidates: Vec<String> = Vec::new();

        let lmd_crc = hash_filename_crc32("local mix database.dat");
        let lmd_classic = hash_filename_classic("local mix database.dat");
        let lmd_idx = self
            .id_to_index
            .get(&lmd_crc)
            .or_else(|| self.id_to_index.get(&lmd_classic))
            .copied();

        if let Some(idx) = lmd_idx {
            if let Some(payload) = self.entry_bytes_by_index(idx) {
                if let Some(lmd_names) = parse_xcc_local_database(payload) {
                    candidates.extend(lmd_names);
                }
            }
        }

        for &n in KNOWN_RA2_FILENAMES {
            candidates.push(n.to_string());
        }
        for &n in extra_names {
            candidates.push(n.to_string());
        }

        let mut crc_hits = 0usize;
        let mut classic_hits = 0usize;
        for name in &candidates {
            if self.id_to_index.contains_key(&hash_filename_crc32(name)) {
                crc_hits += 1;
            }
            if self.id_to_index.contains_key(&hash_filename_classic(name)) {
                classic_hits += 1;
            }
        }

        self.hash_mode = if classic_hits > crc_hits {
            MixHashMode::Classic
        } else {
            MixHashMode::Crc32
        };

        for name in candidates {
            let h = match self.hash_mode {
                MixHashMode::Crc32 => hash_filename_crc32(&name),
                MixHashMode::Classic => hash_filename_classic(&name),
            };
            if let Some(&idx) = self.id_to_index.get(&h) {
                if self.entries[idx].name.is_none() {
                    self.entries[idx].name = Some(name.clone());
                }
                self.name_to_index
                    .entry(name.to_ascii_lowercase())
                    .or_insert(idx);
            }
        }
    }

    /// Returns a zero-copy byte slice for entry `index`.
    #[inline]
    pub fn entry_bytes_by_index(&self, index: usize) -> Option<&'a [u8]> {
        let e = self.entries.get(index)?;
        let start = self.data_start.checked_add(e.offset as usize)?;
        let end = start.checked_add(e.size as usize)?;
        self.data.get(start..end)
    }

    /// Looks up a file by case-insensitive filename (resolved names + direct hash fallback).
    pub fn get(&self, filename: &str) -> Option<&'a [u8]> {
        if let Some(&idx) = self.name_to_index.get(&filename.to_ascii_lowercase()) {
            return self.entry_bytes_by_index(idx);
        }
        let h_primary = match self.hash_mode {
            MixHashMode::Crc32 => hash_filename_crc32(filename),
            MixHashMode::Classic => hash_filename_classic(filename),
        };
        if let Some(&idx) = self.id_to_index.get(&h_primary) {
            return self.entry_bytes_by_index(idx);
        }
        let h_alt = match self.hash_mode {
            MixHashMode::Crc32 => hash_filename_classic(filename),
            MixHashMode::Classic => hash_filename_crc32(filename),
        };
        self.id_to_index
            .get(&h_alt)
            .and_then(|&idx| self.entry_bytes_by_index(idx))
    }

    /// Looks up a file directly by 32-bit Westwood file ID.
    pub fn get_by_id(&self, id: u32) -> Option<&'a [u8]> {
        self.id_to_index
            .get(&id)
            .and_then(|&idx| self.entry_bytes_by_index(idx))
    }

    /// Opens a nested `.MIX` sub-archive by filename without copying its backing bytes.
    pub fn open_nested(&self, filename: &str) -> Result<Option<MixArchive<'a>>, MixError> {
        match self.get(filename) {
            Some(bytes) => Ok(Some(MixArchive::parse(bytes)?)),
            None => Ok(None),
        }
    }

    pub fn resolved_name_count(&self) -> usize {
        self.entries.iter().filter(|e| e.name.is_some()).count()
    }
}

fn parse_plain_header(data: &[u8], offset: usize) -> Result<(Vec<MixEntry>, usize), MixError> {
    if offset + 6 > data.len() {
        return Err(MixError::TooShort);
    }
    let count = u16::from_le_bytes([data[offset], data[offset + 1]]) as usize;
    let index_bytes = count
        .checked_mul(12)
        .ok_or(MixError::InvalidHeader("entry count overflow"))?;
    let header_end = offset
        .checked_add(6)
        .and_then(|v| v.checked_add(index_bytes))
        .ok_or(MixError::InvalidHeader("header length overflow"))?;
    if header_end > data.len() {
        return Err(MixError::TooShort);
    }

    let mut entries = Vec::with_capacity(count);
    let mut pos = offset + 6;
    for _ in 0..count {
        let id = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let off = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]);
        let size =
            u32::from_le_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]);
        entries.push(MixEntry {
            id,
            offset: off,
            size,
            name: None,
        });
        pos += 12;
    }

    Ok((entries, header_end))
}

fn parse_encrypted_header(data: &[u8], offset: usize) -> Result<(Vec<MixEntry>, usize), MixError> {
    if offset + 88 > data.len() {
        return Err(MixError::TooShort);
    }
    let mut keyblock = [0u8; 80];
    keyblock.copy_from_slice(&data[offset..offset + 80]);
    let bf_key = decrypt_westwood_keyblock(&keyblock);
    let bf = Blowfish::new(&bf_key).map_err(|_| MixError::Crypto("invalid 56B Blowfish key"))?;

    let mut first_block = [0u8; 8];
    first_block.copy_from_slice(&data[offset + 80..offset + 88]);
    bf.decrypt_blocks_in_place(&mut first_block)
        .map_err(|_| MixError::Crypto("header block decrypt failed"))?;

    let count = u16::from_le_bytes([first_block[0], first_block[1]]) as usize;
    let raw_header_len = 6usize
        .checked_add(count * 12)
        .ok_or(MixError::InvalidHeader("encrypted entry count overflow"))?;
    let block_count = raw_header_len.div_ceil(8);
    let enc_bytes = block_count
        .checked_mul(8)
        .ok_or(MixError::InvalidHeader("encrypted header size overflow"))?;
    let header_end = offset
        .checked_add(80)
        .and_then(|v| v.checked_add(enc_bytes))
        .ok_or(MixError::InvalidHeader("encrypted header end overflow"))?;
    if header_end > data.len() {
        return Err(MixError::InvalidHeader(
            "decrypted MIX entry count exceeds archive size",
        ));
    }

    let mut decrypted = data[offset + 80..header_end].to_vec();
    bf.decrypt_blocks_in_place(&mut decrypted)
        .map_err(|_| MixError::Crypto("full header decrypt failed"))?;

    let (entries, _) = parse_plain_header(&decrypted, 0)?;
    Ok((entries, header_end))
}

/// Builds a Classic TD/RA1/RoC unflagged `.MIX` archive using Classic filename hashes.
pub fn build_classic_mix(files: &[(&str, &[u8])], include_lmd: bool) -> Vec<u8> {
    let mut all_files: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|(n, d)| ((*n).to_string(), d.to_vec()))
        .collect();
    if include_lmd {
        let mut names: Vec<&str> = files.iter().map(|(n, _)| *n).collect();
        names.push("local mix database.dat");
        all_files.push((
            "local mix database.dat".to_string(),
            build_xcc_local_database(&names),
        ));
    }

    let mut keyed: Vec<(u32, usize)> = all_files
        .iter()
        .enumerate()
        .map(|(i, (n, _))| (hash_filename_classic(n), i))
        .collect();
    keyed.sort_by_key(|&(id, _)| id as i32);

    let mut body = Vec::new();
    let mut index = Vec::with_capacity(keyed.len());
    for (id, idx) in keyed {
        let offset = body.len() as u32;
        let payload = &all_files[idx].1;
        body.extend_from_slice(payload);
        index.push((id, offset, payload.len() as u32));
    }

    let mut out = Vec::with_capacity(6 + index.len() * 12 + body.len());
    out.extend_from_slice(&(index.len() as u16).to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    for (id, off, sz) in index {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
    }
    out.extend_from_slice(&body);
    out
}

/// Builds an unencrypted Extended RA2/YR/MO `.MIX` archive (with optional XCC LMD).
pub fn build_plain_mix(files: &[(&str, &[u8])], include_lmd: bool) -> Vec<u8> {
    let mut all_files: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|(n, d)| ((*n).to_string(), d.to_vec()))
        .collect();
    if include_lmd {
        let mut names: Vec<&str> = files.iter().map(|(n, _)| *n).collect();
        names.push("local mix database.dat");
        all_files.push((
            "local mix database.dat".to_string(),
            build_xcc_local_database(&names),
        ));
    }

    let mut keyed: Vec<(u32, usize)> = all_files
        .iter()
        .enumerate()
        .map(|(i, (n, _))| (hash_filename_crc32(n), i))
        .collect();
    keyed.sort_by_key(|&(id, _)| id as i32);

    let mut body = Vec::new();
    let mut index = Vec::with_capacity(keyed.len());
    for (id, idx) in keyed {
        let offset = body.len() as u32;
        let payload = &all_files[idx].1;
        body.extend_from_slice(payload);
        index.push((id, offset, payload.len() as u32));
    }

    let mut out = Vec::with_capacity(10 + index.len() * 12 + body.len());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(index.len() as u16).to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    for (id, off, sz) in index {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
    }
    out.extend_from_slice(&body);
    out
}

/// Builds an encrypted Extended RA2/YR `.MIX` archive using an 80-byte RSA keyblock.
pub fn build_encrypted_mix(
    files: &[(&str, &[u8])],
    keyblock: &[u8; 80],
) -> Result<Vec<u8>, MixError> {
    let plain = build_plain_mix(files, true);
    let count = u16::from_le_bytes([plain[4], plain[5]]) as usize;
    let raw_header_len = 6 + count * 12;
    let padded_header_len = (raw_header_len + 7) & !7;

    let mut header_buf = vec![0u8; padded_header_len];
    header_buf[..raw_header_len].copy_from_slice(&plain[4..4 + raw_header_len]);

    let bf_key = decrypt_westwood_keyblock(keyblock);
    let bf = Blowfish::new(&bf_key).map_err(|_| MixError::Crypto("invalid key"))?;
    bf.encrypt_blocks_in_place(&mut header_buf)
        .map_err(|_| MixError::Crypto("header encrypt failed"))?;

    let body = &plain[4 + raw_header_len..];
    let mut out = Vec::with_capacity(4 + 80 + header_buf.len() + body.len());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0x0002u16.to_le_bytes());
    out.extend_from_slice(keyblock);
    out.extend_from_slice(&header_buf);
    out.extend_from_slice(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_three_mix_generations_and_nested_archive() {
        let files: &[(&str, &[u8])] = &[
            ("rulesmd.ini", b"[General]\nName=Yuri's Revenge\n"),
            ("unit_custom.shp", &[0x00, 0x00, 0x10, 0x00]),
        ];

        // 1. Classic TD / RoC expand02.mix format
        let classic = build_classic_mix(files, true);
        let arc_classic = MixArchive::parse(&classic).unwrap();
        assert_eq!(arc_classic.format, MixFormat::Classic);
        assert_eq!(arc_classic.hash_mode, MixHashMode::Classic);
        assert_eq!(arc_classic.get("RULESMD.INI").unwrap(), files[0].1);

        // 2. Extended Plain MIX
        let plain = build_plain_mix(files, true);
        let arc_plain = MixArchive::parse(&plain).unwrap();
        assert_eq!(arc_plain.format, MixFormat::ExtendedPlain);
        assert_eq!(arc_plain.resolved_name_count(), 3);
        assert_eq!(arc_plain.get("unit_custom.shp").unwrap(), files[1].1);

        // 3. Extended Encrypted MIX (RSA-319 keyblock + Blowfish ECB) containing nested plain MIX
        let mut kb = [0u8; 80];
        for (i, b) in kb.iter_mut().enumerate() {
            *b = ((i * 37 + 13) & 0xff) as u8;
        }
        let enc = build_encrypted_mix(&[("localmd.mix", &plain)], &kb).unwrap();
        let arc_enc = MixArchive::parse(&enc).unwrap();
        assert_eq!(arc_enc.format, MixFormat::ExtendedEncrypted);
        let nested = arc_enc.open_nested("LOCALMD.MIX").unwrap().unwrap();
        assert_eq!(nested.get("rulesmd.ini").unwrap(), files[0].1);
    }

    #[test]
    fn test_mental_omega_anti_xcc_poison_entries_quarantined() {
        let payload = b"[General]\nName=Mental Omega 3.3.6\n";
        let valid_id = hash_filename_crc32("rulesmo.ini");
        let poison_id = hash_filename_crc32("local mix database.dat");

        let mut mix = Vec::new();
        mix.extend_from_slice(&0u32.to_le_bytes());
        mix.extend_from_slice(&2u16.to_le_bytes());
        mix.extend_from_slice(&123u32.to_le_bytes());
        mix.extend_from_slice(&valid_id.to_le_bytes());
        mix.extend_from_slice(&0u32.to_le_bytes());
        mix.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        mix.extend_from_slice(&poison_id.to_le_bytes());
        mix.extend_from_slice(&u32::MAX.to_le_bytes());
        mix.extend_from_slice(&u32::MAX.to_le_bytes());
        mix.extend_from_slice(payload);

        let arc = MixArchive::parse(&mix).unwrap();
        assert_eq!(arc.skipped_poison_entries, 1);
        assert_eq!(arc.poisoned_ids, vec![poison_id]);
        assert_eq!(arc.entries.len(), 1);
        assert_eq!(arc.get("rulesmo.ini").unwrap(), payload);
    }
}
