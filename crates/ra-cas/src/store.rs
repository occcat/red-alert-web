//! Content-addressed blob store (BLAKE3 primary + SHA-256 secondary) and
//! cross-edition deduplication analytics.

use std::collections::{BTreeMap, BTreeSet};

use ra_core::{blake3_256, to_hex_lower, EditionId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::edition::EditionManifest;

/// Storage transport codec used for a CAS blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlobCodec {
    #[default]
    Raw,
    Zstd,
    Zlib,
}

/// Computes the raw 32-byte SHA-256 digest of `data`.
#[inline]
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Computes the lowercase 64-char hexadecimal SHA-256 digest of `data`.
#[inline]
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_bytes(data))
}

/// Computes the raw 32-byte BLAKE3 digest of `data`.
#[inline]
pub fn blake3_bytes(data: &[u8]) -> [u8; 32] {
    blake3_256(data)
}

/// Computes the lowercase 64-char hexadecimal BLAKE3 digest of `data`.
#[inline]
pub fn blake3_hex(data: &[u8]) -> String {
    to_hex_lower(&blake3_256(data))
}

/// Metadata associated with one deduplicated blob inside [`CasBlobStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CasBlobMeta {
    pub blake3: String,
    pub sha256: String,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub codec: BlobCodec,
}

/// Pure in-memory content-addressed store indexed by BLAKE3 (primary) and SHA-256 (secondary).
///
/// Uses `BTreeMap` exclusively for deterministic iteration across all targets (`x86_64`, `aarch64`, `wasm32`).
#[derive(Debug, Clone, Default)]
pub struct CasBlobStore {
    blobs: BTreeMap<String, Vec<u8>>,
    meta: BTreeMap<String, CasBlobMeta>,
    sha256_to_blake3: BTreeMap<String, String>,
}

impl CasBlobStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts uncompressed raw bytes and returns its lowercase BLAKE3 hash.
    ///
    /// Duplicate content is deduplicated automatically without overwriting existing metadata.
    pub fn insert_raw(&mut self, bytes: Vec<u8>) -> String {
        let b3 = blake3_hex(&bytes);
        if self.blobs.contains_key(&b3) {
            return b3;
        }
        let s256 = sha256_hex(&bytes);
        let len = bytes.len() as u64;
        self.sha256_to_blake3.insert(s256.clone(), b3.clone());
        self.meta.insert(
            b3.clone(),
            CasBlobMeta {
                blake3: b3.clone(),
                sha256: s256,
                raw_bytes: len,
                stored_bytes: len,
                codec: BlobCodec::Raw,
            },
        );
        self.blobs.insert(b3.clone(), bytes);
        b3
    }

    /// Inserts a pre-compressed blob alongside its verified uncompressed digests.
    pub fn insert_encoded(&mut self, meta: CasBlobMeta, stored_bytes: Vec<u8>) {
        if self.blobs.contains_key(&meta.blake3) {
            return;
        }
        self.sha256_to_blake3
            .insert(meta.sha256.clone(), meta.blake3.clone());
        let key = meta.blake3.clone();
        self.meta.insert(key.clone(), meta);
        self.blobs.insert(key, stored_bytes);
    }

    /// Retrieves blob payload by lowercase BLAKE3 hash.
    pub fn get_by_blake3(&self, blake3: &str) -> Option<&[u8]> {
        self.blobs.get(blake3).map(Vec::as_slice)
    }

    /// Retrieves blob payload by lowercase SHA-256 hash.
    pub fn get_by_sha256(&self, sha256: &str) -> Option<&[u8]> {
        let b3 = self.sha256_to_blake3.get(sha256)?;
        self.get_by_blake3(b3)
    }

    /// Returns stored metadata for a BLAKE3 hash.
    pub fn meta(&self, blake3: &str) -> Option<&CasBlobMeta> {
        self.meta.get(blake3)
    }

    /// Returns `true` if a blob with `blake3` exists in the store.
    pub fn contains_blake3(&self, blake3: &str) -> bool {
        self.blobs.contains_key(blake3)
    }

    /// Returns the number of unique deduplicated blobs stored.
    pub fn len(&self) -> usize {
        self.blobs.len()
    }

    /// Returns `true` if the store holds zero blobs.
    pub fn is_empty(&self) -> bool {
        self.blobs.is_empty()
    }

    /// Returns the sum of stored byte lengths across all unique blobs.
    pub fn total_unique_bytes(&self) -> u64 {
        self.blobs.values().map(|b| b.len() as u64).sum()
    }
}

/// Summary metrics for one edition inside a multi-edition deduplication report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditionCasSummary {
    pub edition: String,
    pub logical_files: usize,
    pub unique_blobs: usize,
    pub total_raw_bytes: u64,
    pub unique_raw_bytes: u64,
}

/// Shared asset overlap between a pair of editions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairwiseOverlap {
    pub edition_a: String,
    pub edition_b: String,
    pub shared_blobs: usize,
    pub shared_raw_bytes: u64,
}

/// Cross-edition deduplication report across RA2 / RoC / YR / MO manifests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CasDedupReport {
    pub editions: Vec<EditionCasSummary>,
    pub pairwise_overlaps: Vec<PairwiseOverlap>,
    pub combined_raw_bytes: u64,
    pub deduplicated_unique_blobs: usize,
    pub deduplicated_raw_bytes: u64,
    pub saved_bytes: u64,
    pub savings_ratio: f64,
}

/// Computes deterministic cross-edition deduplication statistics across `manifests`.
pub fn compute_dedup_report(manifests: &[EditionManifest]) -> CasDedupReport {
    let mut global_blobs: BTreeMap<String, u64> = BTreeMap::new();
    let mut per_edition_blobs: Vec<(EditionId, BTreeMap<String, u64>)> = Vec::new();
    let mut editions = Vec::with_capacity(manifests.len());
    let mut combined_raw_bytes = 0u64;

    for manifest in manifests {
        let mut unique_map: BTreeMap<String, u64> = BTreeMap::new();
        let mut total_raw = 0u64;
        for entry in manifest.entries.values() {
            total_raw = total_raw.saturating_add(entry.raw_bytes);
            unique_map
                .entry(entry.blake3.clone())
                .or_insert(entry.raw_bytes);
            global_blobs
                .entry(entry.blake3.clone())
                .or_insert(entry.raw_bytes);
        }
        let unique_raw_bytes: u64 = unique_map.values().copied().sum();
        combined_raw_bytes = combined_raw_bytes.saturating_add(total_raw);
        editions.push(EditionCasSummary {
            edition: manifest.edition.slug().to_owned(),
            logical_files: manifest.entries.len(),
            unique_blobs: unique_map.len(),
            total_raw_bytes: total_raw,
            unique_raw_bytes,
        });
        per_edition_blobs.push((manifest.edition, unique_map));
    }

    let mut pairwise_overlaps = Vec::new();
    for (i, (ed_a, map_a)) in per_edition_blobs.iter().enumerate() {
        for (ed_b, map_b) in per_edition_blobs.iter().skip(i + 1) {
            let mut shared_blobs = 0usize;
            let mut shared_raw_bytes = 0u64;
            let keys_a: BTreeSet<&String> = map_a.keys().collect();
            for key in keys_a {
                if let Some(&sz) = map_b.get(key) {
                    shared_blobs += 1;
                    shared_raw_bytes = shared_raw_bytes.saturating_add(sz);
                }
            }
            pairwise_overlaps.push(PairwiseOverlap {
                edition_a: ed_a.slug().to_owned(),
                edition_b: ed_b.slug().to_owned(),
                shared_blobs,
                shared_raw_bytes,
            });
        }
    }

    let deduplicated_unique_blobs = global_blobs.len();
    let deduplicated_raw_bytes: u64 = global_blobs.values().copied().sum();
    let saved_bytes = combined_raw_bytes.saturating_sub(deduplicated_raw_bytes);
    let savings_ratio = if combined_raw_bytes == 0 {
        0.0
    } else {
        (saved_bytes as f64) / (combined_raw_bytes as f64)
    };

    CasDedupReport {
        editions,
        pairwise_overlaps,
        combined_raw_bytes,
        deduplicated_unique_blobs,
        deduplicated_raw_bytes,
        saved_bytes,
        savings_ratio,
    }
}
