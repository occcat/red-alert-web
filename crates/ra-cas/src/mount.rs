//! Verified pack assembly and lock-free `ArcSwap<MountedAssetDb>` tick-boundary RCU mounting.

use std::collections::BTreeMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use ed25519_dalek::VerifyingKey;
use ra_core::{EditionId, MemoryVfs};

use crate::edition::{compute_manifest_diff, EditionAssetEntry, EditionManifest, ManifestDiff};
use crate::error::{CasError, CasResult};
use crate::manifest::{
    AssetCodec, PackManifest, DEFAULT_MAX_ASSET_RAW_BYTES, DEFAULT_MAX_PACK_RAW_BYTES,
};
use crate::security::{
    decode_asset_blob, validate_vfs_path, BasicLuaPreflight, LuaPreflightValidator,
};
use crate::store::CasBlobStore;

/// Security and budget policy enforced during pack verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountPolicy {
    pub max_asset_raw_bytes: u64,
    pub max_pack_raw_bytes: u64,
    pub require_signature: bool,
}

impl Default for MountPolicy {
    fn default() -> Self {
        Self {
            max_asset_raw_bytes: DEFAULT_MAX_ASSET_RAW_BYTES,
            max_pack_raw_bytes: DEFAULT_MAX_PACK_RAW_BYTES,
            require_signature: true,
        }
    }
}

/// One decoded, fully verified asset ready to be mounted into [`MountedAssetDb`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedAsset {
    pub logical_path: String,
    pub codec: AssetCodec,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

/// Fully verified remote pack that passed all 4 security layers off the simulation thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPack {
    pub pack_id: String,
    pub version: String,
    pub priority: i32,
    pub root_sha256: String,
    pub assets: Vec<DecodedAsset>,
}

/// Runs all 4 security layers on `manifest` and its fetched blobs before returning a
/// [`VerifiedPack`] safe to enqueue for atomic tick-boundary mounting.
pub fn verify_and_assemble_pack<F, L>(
    manifest: &PackManifest,
    trusted_public_key: Option<&VerifyingKey>,
    policy: MountPolicy,
    lua_validator: &L,
    mut fetch_blob: F,
) -> CasResult<VerifiedPack>
where
    F: FnMut(&str) -> Option<Vec<u8>>,
    L: LuaPreflightValidator,
{
    if policy.require_signature && trusted_public_key.is_none() {
        return Err(CasError::MissingSignature);
    }

    // Layer 1 + Layer 2 (manifest paths, root_sha256, and Ed25519 signature).
    manifest.validate(trusted_public_key)?;

    // Layer 3 pre-check: enforce aggregate uncompressed pack budget before decompressing anything.
    let mut total_raw = 0u64;
    for entry in &manifest.assets {
        total_raw = total_raw.saturating_add(entry.raw_bytes);
        if total_raw > policy.max_pack_raw_bytes {
            return Err(CasError::PackBudgetExceeded {
                total_raw_bytes: total_raw,
                cap_bytes: policy.max_pack_raw_bytes,
            });
        }
    }

    let mut decoded_assets = Vec::with_capacity(manifest.assets.len());
    for entry in &manifest.assets {
        let clean_path = validate_vfs_path(&entry.logical_path)?;
        let wire_blob = fetch_blob(&entry.sha256).ok_or_else(|| CasError::MissingBlob {
            path: clean_path.clone(),
            hash: entry.sha256.clone(),
        })?;

        // Layer 2 (blob digest) + Layer 3 (capped decompression & codec decoding).
        let decoded = decode_asset_blob(entry, &wire_blob, policy.max_asset_raw_bytes)?;

        // Layer 4: Lua pre-flight check on explicit Lua codec or any `.lua` path.
        if entry.codec == AssetCodec::Lua || clean_path.ends_with(".lua") {
            lua_validator.validate_lua(&clean_path, &decoded)?;
        }

        decoded_assets.push(DecodedAsset {
            logical_path: clean_path,
            codec: entry.codec,
            sha256: entry.sha256.to_ascii_lowercase(),
            bytes: decoded,
        });
    }

    Ok(VerifiedPack {
        pack_id: manifest.pack_id.clone(),
        version: manifest.version.clone(),
        priority: manifest.priority,
        root_sha256: manifest.root_sha256.to_ascii_lowercase(),
        assets: decoded_assets,
    })
}

/// Convenience wrapper using [`BasicLuaPreflight`] as Layer 4 validator.
pub fn verify_and_assemble_pack_default<F>(
    manifest: &PackManifest,
    trusted_public_key: Option<&VerifyingKey>,
    policy: MountPolicy,
    fetch_blob: F,
) -> CasResult<VerifiedPack>
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    verify_and_assemble_pack(
        manifest,
        trusted_public_key,
        policy,
        &BasicLuaPreflight,
        fetch_blob,
    )
}

/// Immutable RCU snapshot of all mounted edition assets and verified mod packs.
#[derive(Debug, Clone, Default)]
pub struct MountedAssetDb {
    generation: u64,
    active_edition: Option<EditionId>,
    active_manifest: Option<EditionManifest>,
    mounted_packs: BTreeMap<String, i32>,
    vfs: MemoryVfs,
}

impl MountedAssetDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Monotonic RCU generation counter incremented on each atomic tick-boundary swap.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Currently active edition, if an [`EditionManifest`] has been mounted.
    pub fn active_edition(&self) -> Option<EditionId> {
        self.active_edition
    }

    /// Returns a reference to the currently mounted [`EditionManifest`], if any.
    pub fn active_manifest(&self) -> Option<&EditionManifest> {
        self.active_manifest.as_ref()
    }

    /// Resolves a logical asset path case-insensitively from highest-priority layer downwards.
    pub fn resolve(&self, path: &str) -> Option<&[u8]> {
        self.vfs.resolve(path)
    }

    /// Returns `true` if `path` exists in any mounted edition or mod pack layer.
    pub fn contains(&self, path: &str) -> bool {
        self.vfs.contains(path)
    }

    /// Lists all mounted logical paths in deterministic lexicographical order.
    pub fn list_paths(&self) -> Vec<String> {
        self.vfs.list_paths()
    }

    /// Returns `true` if `pack_id` is currently mounted.
    pub fn has_pack(&self, pack_id: &str) -> bool {
        self.mounted_packs.contains_key(pack_id)
    }

    /// Returns the number of mounted remote mod packs (excluding the base edition layer).
    pub fn pack_count(&self) -> usize {
        self.mounted_packs.len()
    }

    /// Returns the logical entry metadata from the active edition manifest if present.
    pub fn edition_entry(&self, path: &str) -> Option<&EditionAssetEntry> {
        let clean = validate_vfs_path(path).ok()?;
        self.active_manifest.as_ref()?.entries.get(&clean)
    }
}

enum PendingMountOp {
    MountPack(VerifiedPack),
    UnmountPack(String),
}

/// Lock-free tick-boundary RCU mounter backed by `ArcSwap<MountedAssetDb>`.
///
/// Background/network tasks assemble [`VerifiedPack`] instances asynchronously and enqueue them;
/// the deterministic simulation loop calls [`DynamicMountQueue::mount_at_tick_boundary`] between
/// ticks to atomically publish a new snapshot with zero reader locking or mid-tick tearing.
pub struct DynamicMountQueue {
    db: Arc<ArcSwap<MountedAssetDb>>,
    pending: Vec<PendingMountOp>,
}

impl Default for DynamicMountQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl DynamicMountQueue {
    pub fn new() -> Self {
        Self {
            db: Arc::new(ArcSwap::from_pointee(MountedAssetDb::new())),
            pending: Vec::new(),
        }
    }

    /// Returns a shareable handle to the underlying `ArcSwap` for lock-free reader threads.
    pub fn shared_db(&self) -> Arc<ArcSwap<MountedAssetDb>> {
        Arc::clone(&self.db)
    }

    /// Loads an immutable RCU snapshot without blocking writers or other readers.
    pub fn snapshot(&self) -> Arc<MountedAssetDb> {
        self.db.load_full()
    }

    /// Queues a fully verified pack to be published at the next tick boundary.
    pub fn enqueue_pack(&mut self, pack: VerifiedPack) {
        self.pending.push(PendingMountOp::MountPack(pack));
    }

    /// Queues removal of a previously mounted pack at the next tick boundary.
    pub fn enqueue_unmount_pack(&mut self, pack_id: impl Into<String>) {
        self.pending
            .push(PendingMountOp::UnmountPack(pack_id.into()));
    }

    /// Returns the number of queued mount/unmount operations awaiting tick boundary commit.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Atomically applies all queued pack mount/unmount operations via `ArcSwap` RCU swap.
    ///
    /// Returns the number of applied operations (`0` if queue was empty).
    pub fn mount_at_tick_boundary(&mut self) -> CasResult<usize> {
        if self.pending.is_empty() {
            return Ok(0);
        }

        let current = self.db.load();
        let mut next = (**current).clone();
        let ops = std::mem::take(&mut self.pending);
        let applied = ops.len();

        for op in ops {
            match op {
                PendingMountOp::MountPack(pack) => {
                    let layer_name = format!("pack:{}", pack.pack_id);
                    let entries = pack
                        .assets
                        .into_iter()
                        .map(|a| (a.logical_path, a.bytes))
                        .collect::<Vec<_>>();
                    next.vfs
                        .mount_layer(&layer_name, pack.priority, entries)
                        .map_err(|e| CasError::PathViolation {
                            path: layer_name.clone(),
                            reason: e.to_string(),
                        })?;
                    next.mounted_packs.insert(pack.pack_id, pack.priority);
                }
                PendingMountOp::UnmountPack(pack_id) => {
                    let layer_name = format!("pack:{pack_id}");
                    next.vfs.unmount_layer(&layer_name);
                    next.mounted_packs.remove(&pack_id);
                }
            }
        }

        next.generation = next.generation.saturating_add(1);
        self.db.store(Arc::new(next));
        Ok(applied)
    }

    /// Switches or initializes the active edition layer (`priority = 0`) from `manifest` and
    /// `store`, publishing the updated snapshot atomically via `ArcSwap`.
    ///
    /// Returns the incremental [`ManifestDiff`] against the previously mounted edition (or an
    /// empty baseline manifest if none was mounted yet).
    pub fn apply_edition_manifest(
        &mut self,
        manifest: &EditionManifest,
        store: &CasBlobStore,
    ) -> CasResult<ManifestDiff> {
        manifest.validate()?;

        let current = self.db.load();
        let empty_baseline = EditionManifest::new(manifest.edition, "0");
        let prev_manifest = current.active_manifest.as_ref().unwrap_or(&empty_baseline);
        let diff = compute_manifest_diff(prev_manifest, manifest);

        let mut layer_entries = Vec::with_capacity(manifest.entries.len());
        for (path, entry) in &manifest.entries {
            let bytes =
                store
                    .get_by_blake3(&entry.blake3)
                    .ok_or_else(|| CasError::MissingBlob {
                        path: path.clone(),
                        hash: entry.blake3.clone(),
                    })?;
            layer_entries.push((path.clone(), bytes.to_vec()));
        }

        let mut next = (**current).clone();
        next.vfs
            .mount_layer("edition:base", 0, layer_entries)
            .map_err(|e| CasError::PathViolation {
                path: "edition:base".to_owned(),
                reason: e.to_string(),
            })?;
        next.active_edition = Some(manifest.edition);
        next.active_manifest = Some(manifest.clone());
        next.generation = next.generation.saturating_add(1);
        self.db.store(Arc::new(next));

        Ok(diff)
    }
}
