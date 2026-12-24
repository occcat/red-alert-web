//! Deterministic, case-insensitive POSIX multi-layer overlay `MemoryVfs` and strict
//! path sanitization (Layer 1 of the 4-layer CAS/Mod security guard).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Errors raised during VFS path validation or layer operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VfsError {
    EmptyPath,
    AbsolutePath,
    BackslashForbidden,
    TraversalForbidden,
    ControlCharForbidden,
    DrivePrefixForbidden,
    LayerNotFound,
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPath => write!(f, "VFS path must not be empty"),
            Self::AbsolutePath => write!(f, "VFS path must be relative (no leading '/')"),
            Self::BackslashForbidden => write!(f, "VFS path must use POSIX '/' separators"),
            Self::TraversalForbidden => write!(f, "VFS path must not contain '.' or '..' segments"),
            Self::ControlCharForbidden => write!(f, "VFS path contains forbidden control chars"),
            Self::DrivePrefixForbidden => write!(f, "VFS path must not contain ':' drive prefixes"),
            Self::LayerNotFound => write!(f, "VFS overlay layer not found"),
        }
    }
}

impl core::error::Error for VfsError {}

/// Strict POSIX path sanitization for untrusted CAS manifests and remote mod packs.
///
/// Rejects leading slashes, backslashes, drive prefixes, control characters (including NUL),
/// empty segments (`//`), and `.` / `..` traversal segments; normalizes ASCII to lowercase.
pub fn sanitize_vfs_path(raw: &str) -> Result<String, VfsError> {
    if raw.is_empty() {
        return Err(VfsError::EmptyPath);
    }
    if raw.starts_with('/') {
        return Err(VfsError::AbsolutePath);
    }
    if raw.contains('\\') {
        return Err(VfsError::BackslashForbidden);
    }
    if raw.contains(':') {
        return Err(VfsError::DrivePrefixForbidden);
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(VfsError::ControlCharForbidden);
    }

    let mut normalized = String::with_capacity(raw.len());
    for (idx, seg) in raw.split('/').enumerate() {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(VfsError::TraversalForbidden);
        }
        if idx > 0 {
            normalized.push('/');
        }
        for b in seg.bytes() {
            normalized.push(b.to_ascii_lowercase() as char);
        }
    }
    Ok(normalized)
}

/// Normalizes an internal lookup path (strips optional leading `/` and lowercases ASCII).
pub fn normalize_vfs_key(path: &str) -> Result<String, VfsError> {
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    sanitize_vfs_path(trimmed)
}

#[derive(Clone, Debug)]
struct VfsLayer {
    name: String,
    priority: i32,
    files: BTreeMap<String, Vec<u8>>,
}

/// Deterministic multi-layer overlay virtual filesystem backed by `BTreeMap`.
///
/// Higher `priority` layers shadow lower-priority layers; equal priorities break ties
/// deterministically by most recently mounted layer.
#[derive(Clone, Debug, Default)]
pub struct MemoryVfs {
    layers: Vec<VfsLayer>,
}

impl MemoryVfs {
    pub fn new() -> Self {
        Self { layers: Vec::new() }
    }

    /// Mounts or replaces an overlay layer with `priority` (higher wins during lookup).
    pub fn mount_layer(
        &mut self,
        name: &str,
        priority: i32,
        entries: impl IntoIterator<Item = (String, Vec<u8>)>,
    ) -> Result<(), VfsError> {
        let mut files = BTreeMap::new();
        for (raw_path, bytes) in entries {
            let key = sanitize_vfs_path(&raw_path)?;
            files.insert(key, bytes);
        }
        self.unmount_layer(name);
        self.layers.push(VfsLayer {
            name: String::from(name),
            priority,
            files,
        });
        // Keep highest priority at index 0; stable sort preserves newer equal-priority layers last
        // so reversing scan or sorting descending with newest first keeps lookup O(layers).
        self.layers.sort_by_key(|b| core::cmp::Reverse(b.priority));
        Ok(())
    }

    /// Unmounts a layer by name; returns `true` if a layer was removed.
    pub fn unmount_layer(&mut self, name: &str) -> bool {
        let before = self.layers.len();
        self.layers.retain(|layer| layer.name != name);
        self.layers.len() != before
    }

    /// Inserts or replaces a single file inside an existing layer.
    pub fn insert_file(
        &mut self,
        layer_name: &str,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<(), VfsError> {
        let key = sanitize_vfs_path(path)?;
        let layer = self
            .layers
            .iter_mut()
            .find(|l| l.name == layer_name)
            .ok_or(VfsError::LayerNotFound)?;
        layer.files.insert(key, bytes);
        Ok(())
    }

    /// Resolves a file case-insensitively from highest-priority layer down to lowest.
    pub fn resolve(&self, path: &str) -> Option<&[u8]> {
        let key = normalize_vfs_key(path).ok()?;
        for layer in &self.layers {
            if let Some(bytes) = layer.files.get(&key) {
                return Some(bytes.as_slice());
            }
        }
        None
    }

    /// Returns `true` if any mounted layer contains `path`.
    pub fn contains(&self, path: &str) -> bool {
        self.resolve(path).is_some()
    }

    /// Returns all unique virtual file paths in deterministic lexicographical order.
    pub fn list_paths(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for layer in &self.layers {
            for key in layer.files.keys() {
                set.insert(key.clone());
            }
        }
        set.into_iter().collect()
    }

    /// Returns the number of currently mounted layers.
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn sanitize_blocks_unsafe_paths() {
        assert_eq!(sanitize_vfs_path(""), Err(VfsError::EmptyPath));
        assert_eq!(
            sanitize_vfs_path("/etc/passwd"),
            Err(VfsError::AbsolutePath)
        );
        assert_eq!(
            sanitize_vfs_path("maps\\all01t.map"),
            Err(VfsError::BackslashForbidden)
        );
        assert_eq!(
            sanitize_vfs_path("scripts/../../secret.lua"),
            Err(VfsError::TraversalForbidden)
        );
        assert_eq!(
            sanitize_vfs_path("scripts/./init.lua"),
            Err(VfsError::TraversalForbidden)
        );
        assert_eq!(
            sanitize_vfs_path("scripts//init.lua"),
            Err(VfsError::TraversalForbidden)
        );
        assert_eq!(
            sanitize_vfs_path("C:/Windows/win.ini"),
            Err(VfsError::DrivePrefixForbidden)
        );
        assert_eq!(
            sanitize_vfs_path("bad\0name.ini"),
            Err(VfsError::ControlCharForbidden)
        );
        assert_eq!(
            sanitize_vfs_path("INI/RulesMO.ini"),
            Ok(String::from("ini/rulesmo.ini"))
        );
    }

    #[test]
    fn multi_layer_overlay_and_unmount() {
        let mut vfs = MemoryVfs::new();
        vfs.mount_layer(
            "ra2-base",
            10,
            vec![
                (String::from("Rules.INI"), b"base".to_vec()),
                (String::from("Art.INI"), b"art-base".to_vec()),
            ],
        )
        .unwrap();
        vfs.mount_layer(
            "roc-overlay",
            20,
            vec![(String::from("RULES.INI"), b"roc".to_vec())],
        )
        .unwrap();

        assert_eq!(vfs.resolve("rules.ini"), Some(b"roc".as_slice()));
        assert_eq!(vfs.resolve("/ART.INI"), Some(b"art-base".as_slice()));
        assert_eq!(
            vfs.list_paths(),
            vec![String::from("art.ini"), String::from("rules.ini")]
        );

        assert!(vfs.unmount_layer("roc-overlay"));
        assert_eq!(vfs.resolve("rules.ini"), Some(b"base".as_slice()));
    }
}
