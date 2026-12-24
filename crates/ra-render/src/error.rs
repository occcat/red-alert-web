//! Structured error types for `ra-render` boundary validation.

use std::fmt;

/// Error returned when renderer inputs violate size, capacity, or format invariants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// Palette input buffer did not match expected 6-bit/8-bit byte length.
    InvalidPaletteLength { actual: usize, expected: usize },
    /// House slot count outside valid `1..=32` range.
    InvalidHouseSlotCount(u32),
    /// Atlas dimensions or page budget invalid.
    InvalidAtlasConfig { page_size: u16, max_pages: u16 },
    /// Sprite pixel buffer length did not match `width * height`.
    SpriteBufferMismatch {
        width: u16,
        height: u16,
        actual_len: usize,
    },
    /// Sprite exceeds atlas page dimensions or no unpinned page could be evicted.
    AtlasAllocationFailed { width: u16, height: u16 },
    /// Voxel volume dimensions or `RG8` byte length invalid.
    InvalidVoxelVolume {
        dims: [u8; 3],
        actual_len: usize,
        expected_len: usize,
    },
    /// 3D voxel atlas cannot fit requested volume dimensions.
    VoxelAtlasFull { dims: [u8; 3] },
    /// Target surface or radar dimensions are zero or overflow buffer limits.
    InvalidSurfaceDimensions { width: u32, height: u32 },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPaletteLength { actual, expected } => {
                write!(
                    f,
                    "invalid palette length {actual} bytes (expected at least {expected})"
                )
            }
            Self::InvalidHouseSlotCount(n) => {
                write!(f, "invalid house slot count {n} (expected 1..=32)")
            }
            Self::InvalidAtlasConfig {
                page_size,
                max_pages,
            } => {
                write!(
                    f,
                    "invalid atlas config: page_size={page_size}, max_pages={max_pages}"
                )
            }
            Self::SpriteBufferMismatch {
                width,
                height,
                actual_len,
            } => {
                write!(
                    f,
                    "sprite pixel length {actual_len} does not match {width}x{height}"
                )
            }
            Self::AtlasAllocationFailed { width, height } => {
                write!(f, "failed to allocate {width}x{height} rect in R8 atlas")
            }
            Self::InvalidVoxelVolume {
                dims,
                actual_len,
                expected_len,
            } => {
                write!(
                    f,
                    "voxel volume {dims:?} buffer length {actual_len} does not match expected {expected_len}"
                )
            }
            Self::VoxelAtlasFull { dims } => {
                write!(f, "3D voxel atlas cannot allocate volume {dims:?}")
            }
            Self::InvalidSurfaceDimensions { width, height } => {
                write!(f, "invalid surface dimensions {width}x{height}")
            }
        }
    }
}

impl std::error::Error for RenderError {}
