//! Room edition and Mod pack manifest verification (`RoomManifestGuard`).
//!
//! Ensures all peers in a multiplayer room agree on `EditionId`, rules/map BLAKE3 hashes,
//! and sorted active Mod pack root hashes before a match is permitted to start.

use ra_core::{Blake3Hasher, EditionId};
use serde::{Deserialize, Serialize};

use crate::lockstep::MAX_PLAYERS;

/// Active Mod pack identifier and content-addressed root BLAKE3 hash.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModPackHash {
    pub root_blake3: [u8; 32],
    pub name: String,
}

impl ModPackHash {
    pub fn new(name: impl Into<String>, root_blake3: [u8; 32]) -> Self {
        Self {
            root_blake3,
            name: name.into(),
        }
    }
}

/// Canonical manifest fingerprint describing a room's exact edition, rules, map, and Mod packs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomManifest {
    pub edition: EditionId,
    pub rules_blake3: [u8; 32],
    pub map_blake3: [u8; 32],
    /// Active Mod pack hashes sorted canonically by `(root_blake3, name)`.
    pub mod_packs: Vec<ModPackHash>,
}

impl RoomManifest {
    /// Builds a canonically sorted [`RoomManifest`].
    pub fn new(
        edition: EditionId,
        rules_blake3: [u8; 32],
        map_blake3: [u8; 32],
        mut mod_packs: Vec<ModPackHash>,
    ) -> Self {
        mod_packs.sort();
        mod_packs.dedup();
        Self {
            edition,
            rules_blake3,
            map_blake3,
            mod_packs,
        }
    }

    /// Returns the sorted list of active Mod pack BLAKE3 root hashes.
    pub fn sorted_mod_root_hashes(&self) -> Vec<[u8; 32]> {
        let mut hashes: Vec<[u8; 32]> = self.mod_packs.iter().map(|m| m.root_blake3).collect();
        hashes.sort_unstable();
        hashes
    }

    /// Computes a single deterministic BLAKE3-256 digest over edition, rules, map, and sorted mod packs.
    pub fn canonical_digest(&self) -> [u8; 32] {
        let mut h = Blake3Hasher::new();
        h.update(b"RA-ROOM-MANIFEST-V1");
        h.update(&[self.edition as u8]);
        h.update(&self.rules_blake3);
        h.update(&self.map_blake3);
        let hashes = self.sorted_mod_root_hashes();
        h.update(&(hashes.len() as u32).to_le_bytes());
        for digest in hashes {
            h.update(&digest);
        }
        h.finalize()
    }
}

/// Diagnostic reason why a peer's manifest failed room alignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestMismatch {
    InvalidSlot(u8),
    EditionMismatch {
        expected: EditionId,
        actual: EditionId,
    },
    RulesHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    MapHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    ModPackMismatch {
        expected_hashes: Vec<[u8; 32]>,
        actual_hashes: Vec<[u8; 32]>,
    },
}

/// Enforces pre-match manifest alignment across all `2..=8` player slots in a room.
#[derive(Clone, Debug)]
pub struct RoomManifestGuard {
    expected: RoomManifest,
    player_count: u8,
    verified_slots: [bool; MAX_PLAYERS],
}

impl RoomManifestGuard {
    /// Creates a guard requiring `player_count` (`1..=8`) slots to match `expected`.
    pub fn new(expected: RoomManifest, player_count: u8) -> Self {
        Self {
            expected,
            player_count: player_count.clamp(1, MAX_PLAYERS as u8),
            verified_slots: [false; MAX_PLAYERS],
        }
    }

    /// Returns the canonical room manifest expected from all peers.
    #[inline]
    pub fn expected(&self) -> &RoomManifest {
        &self.expected
    }

    /// Number of player slots tracked by this room guard.
    #[inline]
    pub const fn player_count(&self) -> u8 {
        self.player_count
    }

    /// Verifies a peer's reported [`RoomManifest`] against the room's canonical manifest.
    ///
    /// Mod pack order is canonicalized before comparison so two clients that mounted the
    /// same Mod packs in different load orders still pass if their sorted root hashes match.
    pub fn verify_peer(
        &mut self,
        slot: u8,
        peer_manifest: &RoomManifest,
    ) -> Result<(), ManifestMismatch> {
        if slot >= self.player_count {
            return Err(ManifestMismatch::InvalidSlot(slot));
        }
        if peer_manifest.edition != self.expected.edition {
            return Err(ManifestMismatch::EditionMismatch {
                expected: self.expected.edition,
                actual: peer_manifest.edition,
            });
        }
        if peer_manifest.rules_blake3 != self.expected.rules_blake3 {
            return Err(ManifestMismatch::RulesHashMismatch {
                expected: self.expected.rules_blake3,
                actual: peer_manifest.rules_blake3,
            });
        }
        if peer_manifest.map_blake3 != self.expected.map_blake3 {
            return Err(ManifestMismatch::MapHashMismatch {
                expected: self.expected.map_blake3,
                actual: peer_manifest.map_blake3,
            });
        }
        let expected_hashes = self.expected.sorted_mod_root_hashes();
        let actual_hashes = peer_manifest.sorted_mod_root_hashes();
        if actual_hashes != expected_hashes {
            return Err(ManifestMismatch::ModPackMismatch {
                expected_hashes,
                actual_hashes,
            });
        }
        self.verified_slots[slot as usize] = true;
        Ok(())
    }

    /// Returns `true` only once every player slot `0..player_count` has passed verification.
    pub fn all_verified(&self) -> bool {
        (0..usize::from(self.player_count)).all(|s| self.verified_slots[s])
    }

    /// Clears verification state for `slot` (e.g., when a peer disconnects and must re-verify on reconnect).
    pub fn invalidate_slot(&mut self, slot: u8) {
        if usize::from(slot) < MAX_PLAYERS {
            self.verified_slots[slot as usize] = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_guard_enforces_edition_and_sorted_mod_hashes() {
        let pack_a = ModPackHash::new("balance", [0x11; 32]);
        let pack_b = ModPackHash::new("extra-units", [0x22; 32]);
        let host = RoomManifest::new(
            EditionId::Yr,
            [0xAA; 32],
            [0xBB; 32],
            vec![pack_a.clone(), pack_b.clone()],
        );
        let mut guard = RoomManifestGuard::new(host.clone(), 2);
        assert!(!guard.all_verified());

        // Host matches.
        assert_eq!(guard.verify_peer(0, &host), Ok(()));
        assert!(!guard.all_verified());

        // Different edition rejected.
        let wrong_edition = RoomManifest::new(
            EditionId::Mo,
            [0xAA; 32],
            [0xBB; 32],
            vec![pack_a.clone(), pack_b.clone()],
        );
        assert_eq!(
            guard.verify_peer(1, &wrong_edition),
            Err(ManifestMismatch::EditionMismatch {
                expected: EditionId::Yr,
                actual: EditionId::Mo,
            })
        );

        // Different mod pack root hash rejected.
        let wrong_mod = RoomManifest::new(
            EditionId::Yr,
            [0xAA; 32],
            [0xBB; 32],
            vec![pack_a.clone(), ModPackHash::new("extra-units", [0x33; 32])],
        );
        assert!(matches!(
            guard.verify_peer(1, &wrong_mod),
            Err(ManifestMismatch::ModPackMismatch { .. })
        ));

        // Reversed mod pack list with identical hashes succeeds!
        let reordered =
            RoomManifest::new(EditionId::Yr, [0xAA; 32], [0xBB; 32], vec![pack_b, pack_a]);
        assert_eq!(reordered.canonical_digest(), host.canonical_digest());
        assert_eq!(guard.verify_peer(1, &reordered), Ok(()));
        assert!(guard.all_verified());
    }
}
