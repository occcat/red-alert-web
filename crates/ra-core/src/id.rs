//! Generational entity identifiers and supported Red Alert 2 edition metadata.

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

/// 64-bit generational handle eliminating O(N) global pointer-expiry scans.
#[repr(C)]
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Pod,
    Zeroable,
    Serialize,
    Deserialize,
)]
pub struct GenerationalId {
    pub index: u32,
    pub generation: u32,
}

const _: () = assert!(core::mem::size_of::<GenerationalId>() == 8);

impl GenerationalId {
    pub const INVALID: Self = Self {
        index: u32::MAX,
        generation: 0,
    };

    #[inline]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.index != u32::MAX && self.generation != 0
    }

    #[inline]
    pub const fn to_u64(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }

    #[inline]
    pub const fn from_u64(raw: u64) -> Self {
        Self {
            index: raw as u32,
            generation: (raw >> 32) as u32,
        }
    }
}

/// Supported Red Alert 2 family editions unified in a single engine binary.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EditionId {
    /// Red Alert 2 Vanilla v1.006 (`ra2`).
    Ra2 = 0,
    /// Republic of China MOD (`roc`).
    Roc = 1,
    /// Yuri's Revenge v1.001 (`yr`).
    Yr = 2,
    /// Mental Omega 3.3.6 (`mo`).
    Mo = 3,
}

impl EditionId {
    pub const ALL: [Self; 4] = [Self::Ra2, Self::Roc, Self::Yr, Self::Mo];

    /// Short URL/CLI identifier (`?edition=ra2|roc|yr|mo`).
    #[inline]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Ra2 => "ra2",
            Self::Roc => "roc",
            Self::Yr => "yr",
            Self::Mo => "mo",
        }
    }

    /// Canonical local resource directory name under `resources/`.
    #[inline]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Ra2 => "ra2-vanilla",
            Self::Roc => "republic-of-china",
            Self::Yr => "yuris-revenge",
            Self::Mo => "mental-omega",
        }
    }

    /// Human-readable Chinese edition name for UI menus and diagnostics.
    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Ra2 => "红警原版",
            Self::Roc => "共和国之辉",
            Self::Yr => "尤里的复仇",
            Self::Mo => "心灵终结",
        }
    }

    /// Ordered asset/rule lookup fallback chain (highest priority first).
    #[inline]
    pub const fn fallback_chain(self) -> &'static [Self] {
        match self {
            Self::Ra2 => &[Self::Ra2],
            Self::Roc => &[Self::Roc, Self::Ra2],
            Self::Yr => &[Self::Yr, Self::Ra2],
            Self::Mo => &[Self::Mo, Self::Yr, Self::Ra2],
        }
    }

    /// Parses either short slug (`ra2`/`roc`/`yr`/`mo`) or directory name (case-insensitive).
    pub fn from_slug(input: &str) -> Option<Self> {
        if input.eq_ignore_ascii_case("ra2") || input.eq_ignore_ascii_case("ra2-vanilla") {
            Some(Self::Ra2)
        } else if input.eq_ignore_ascii_case("roc")
            || input.eq_ignore_ascii_case("republic-of-china")
        {
            Some(Self::Roc)
        } else if input.eq_ignore_ascii_case("yr") || input.eq_ignore_ascii_case("yuris-revenge") {
            Some(Self::Yr)
        } else if input.eq_ignore_ascii_case("mo") || input.eq_ignore_ascii_case("mental-omega") {
            Some(Self::Mo)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generational_id_roundtrip() {
        assert!(!GenerationalId::INVALID.is_valid());
        let id = GenerationalId::new(42, 7);
        assert!(id.is_valid());
        assert_eq!(GenerationalId::from_u64(id.to_u64()), id);
    }

    #[test]
    fn edition_slugs_and_fallbacks() {
        for ed in EditionId::ALL {
            assert_eq!(EditionId::from_slug(ed.slug()), Some(ed));
            assert_eq!(EditionId::from_slug(ed.dir_name()), Some(ed));
            assert!(!ed.display_name().is_empty());
        }
        assert_eq!(EditionId::from_slug("MO"), Some(EditionId::Mo));
        assert_eq!(EditionId::from_slug("unknown"), None);
        assert_eq!(
            EditionId::Mo.fallback_chain(),
            &[EditionId::Mo, EditionId::Yr, EditionId::Ra2]
        );
    }
}
