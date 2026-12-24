//! Four-edition differential manifests (`ra2`, `roc`, `yr`, `mo`) and incremental
//! switch diff calculator (`compute_manifest_diff`).

use std::collections::{BTreeMap, BTreeSet};

use ra_core::{sanitize_vfs_path, EditionId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{CasError, CasResult};
use crate::store::BlobCodec;

/// Canonical schema string for differential edition manifests.
pub const EDITION_MANIFEST_SCHEMA: &str = "ra2.edition.v1";

mod edition_slug_serde {
    use super::*;

    pub fn serialize<S>(edition: &EditionId, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(edition.slug())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<EditionId, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        EditionId::from_slug(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown edition slug '{raw}'")))
    }
}

/// One logical asset binding inside an [`EditionManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditionAssetEntry {
    pub logical_path: String,
    pub blake3: String,
    pub sha256: String,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    #[serde(default)]
    pub codec: BlobCodec,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub media_kind: String,
}

/// Differential asset manifest for one edition (`ra2`, `roc`, `yr`, `mo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditionManifest {
    pub schema: String,
    #[serde(with = "edition_slug_serde")]
    pub edition: EditionId,
    pub version: String,
    #[serde(default)]
    pub fallback_chain: Vec<String>,
    /// Keyed by sanitized lowercase POSIX logical path for deterministic ordering.
    pub entries: BTreeMap<String, EditionAssetEntry>,
}

impl EditionManifest {
    /// Creates an empty edition manifest with canonical fallback metadata.
    pub fn new(edition: EditionId, version: impl Into<String>) -> Self {
        Self {
            schema: EDITION_MANIFEST_SCHEMA.to_owned(),
            edition,
            version: version.into(),
            fallback_chain: edition
                .fallback_chain()
                .iter()
                .map(|ed| ed.slug().to_owned())
                .collect(),
            entries: BTreeMap::new(),
        }
    }

    /// Inserts or replaces an asset binding after Layer-1 path sanitization.
    pub fn insert_entry(&mut self, mut entry: EditionAssetEntry) -> CasResult<()> {
        let clean =
            sanitize_vfs_path(&entry.logical_path).map_err(|e| CasError::PathViolation {
                path: entry.logical_path.clone(),
                reason: e.to_string(),
            })?;
        entry.logical_path = clean.clone();
        self.entries.insert(clean, entry);
        Ok(())
    }

    /// Validates schema version, path safety, and hexadecimal hash lengths for every entry.
    pub fn validate(&self) -> CasResult<()> {
        if self.schema != EDITION_MANIFEST_SCHEMA {
            return Err(CasError::InvalidSchema(self.schema.clone()));
        }
        for (key, entry) in &self.entries {
            let clean_key = sanitize_vfs_path(key).map_err(|e| CasError::PathViolation {
                path: key.clone(),
                reason: e.to_string(),
            })?;
            if clean_key != *key || clean_key != entry.logical_path {
                return Err(CasError::PathViolation {
                    path: key.clone(),
                    reason: format!(
                        "manifest key '{key}' does not match sanitized logical_path '{}'",
                        entry.logical_path
                    ),
                });
            }
            validate_hex_64("blake3", &entry.blake3)?;
            validate_hex_64("sha256", &entry.sha256)?;
        }
        Ok(())
    }

    /// Parses and validates an [`EditionManifest`] from JSON bytes.
    pub fn from_json_slice(bytes: &[u8]) -> CasResult<Self> {
        let parsed: Self =
            serde_json::from_slice(bytes).map_err(|e| CasError::JsonError(e.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Serializes the manifest to pretty deterministic JSON.
    pub fn to_json_pretty(&self) -> CasResult<String> {
        serde_json::to_string_pretty(self).map_err(|e| CasError::JsonError(e.to_string()))
    }

    /// Total uncompressed bytes referenced by all logical entries.
    pub fn total_raw_bytes(&self) -> u64 {
        self.entries.values().map(|e| e.raw_bytes).sum()
    }

    /// Total stored bytes referenced by all logical entries.
    pub fn total_stored_bytes(&self) -> u64 {
        self.entries.values().map(|e| e.stored_bytes).sum()
    }
}

/// Incremental transition plan when switching between two edition manifests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestDiff {
    pub from_edition: String,
    pub to_edition: String,
    /// Logical paths to unmount (removed or replaced with a different blob hash).
    pub to_unmount: Vec<String>,
    /// Logical asset entries to mount/fetch in the target edition.
    pub to_fetch: Vec<EditionAssetEntry>,
    /// Unique BLAKE3 blob hashes not already present anywhere in `from`.
    pub to_fetch_unique_blobs: Vec<String>,
    /// Logical paths whose content hash is identical and requires zero network transfer.
    pub retained_paths: Vec<String>,
    /// Uncompressed bytes reused without transfer.
    pub retained_bytes: u64,
    /// Uncompressed bytes represented by `to_fetch`.
    pub fetch_bytes: u64,
}

/// Computes the exact incremental diff for switching from `from` to `to`.
///
/// Paths with identical `blake3` hashes stay mounted (`retained_paths`); paths removed or
/// whose content hash changed are placed in `to_unmount`; new or changed entries appear in
/// `to_fetch`, while `to_fetch_unique_blobs` further excludes blobs already cached under a
/// different logical path in `from`.
pub fn compute_manifest_diff(from: &EditionManifest, to: &EditionManifest) -> ManifestDiff {
    let mut from_blobs: BTreeSet<&str> = BTreeSet::new();
    for entry in from.entries.values() {
        from_blobs.insert(entry.blake3.as_str());
    }

    let mut to_unmount = Vec::new();
    let mut retained_paths = Vec::new();
    let mut retained_bytes = 0u64;

    for (path, old_entry) in &from.entries {
        match to.entries.get(path) {
            Some(new_entry) if new_entry.blake3 == old_entry.blake3 => {
                retained_paths.push(path.clone());
                retained_bytes = retained_bytes.saturating_add(old_entry.raw_bytes);
            }
            _ => {
                to_unmount.push(path.clone());
            }
        }
    }

    let mut to_fetch = Vec::new();
    let mut unique_fetch_set: BTreeSet<String> = BTreeSet::new();
    let mut fetch_bytes = 0u64;

    for (path, new_entry) in &to.entries {
        let unchanged = from
            .entries
            .get(path)
            .is_some_and(|old| old.blake3 == new_entry.blake3);
        if !unchanged {
            fetch_bytes = fetch_bytes.saturating_add(new_entry.raw_bytes);
            if !from_blobs.contains(new_entry.blake3.as_str()) {
                unique_fetch_set.insert(new_entry.blake3.clone());
            }
            to_fetch.push(new_entry.clone());
        }
    }

    ManifestDiff {
        from_edition: from.edition.slug().to_owned(),
        to_edition: to.edition.slug().to_owned(),
        to_unmount,
        to_fetch,
        to_fetch_unique_blobs: unique_fetch_set.into_iter().collect(),
        retained_paths,
        retained_bytes,
        fetch_bytes,
    }
}

pub(crate) fn validate_hex_64(field: &str, value: &str) -> CasResult<[u8; 32]> {
    if value.len() != 64 {
        return Err(CasError::InvalidHex {
            field: field.to_owned(),
            reason: format!("expected 64 hex chars, got {}", value.len()),
        });
    }
    let bytes = hex::decode(value).map_err(|e| CasError::InvalidHex {
        field: field.to_owned(),
        reason: e.to_string(),
    })?;
    let mut out = [0u8; 32];
    if bytes.len() != 32 {
        return Err(CasError::InvalidHex {
            field: field.to_owned(),
            reason: format!("expected 32 decoded bytes, got {}", bytes.len()),
        });
    }
    out.copy_from_slice(&bytes);
    Ok(out)
}
