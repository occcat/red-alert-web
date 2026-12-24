//! Westwood RA2/YR integer lepton coordinates, cell coordinates, and isometric projection.

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

use crate::fixed::isqrt_u64;

/// Westwood lepton resolution: 256 leptons per isometric cell.
pub const LEPTONS_PER_CELL: i32 = 256;
/// Elevation increment per terrain cliff level in leptons.
pub const LEVEL_HEIGHT: i32 = 104;
/// Standard two-level cell height in leptons.
pub const CELL_HEIGHT: i32 = 208;
/// Bridge deck elevation above ground (4 levels = 416 leptons).
pub const BRIDGE_HEIGHT: i32 = 416;
/// Isometric diamond tile width in pixels (`60x30`).
pub const ISO_TILE_WIDTH: i32 = 60;
/// Isometric diamond tile height in pixels (`60x30`).
pub const ISO_TILE_HEIGHT: i32 = 30;
/// Screen vertical pixels corresponding to one `LEVEL_HEIGHT` (104 leptons -> 15 px).
pub const ISO_LEVEL_PX: i32 = 15;

/// Westwood 3D integer lepton coordinate (`12` bytes, `Pod`).
#[repr(C)]
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Pod, Zeroable, Serialize, Deserialize,
)]
pub struct CoordStruct {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

const _: () = assert!(core::mem::size_of::<CoordStruct>() == 12);

impl CoordStruct {
    pub const ZERO: Self = Self { x: 0, y: 0, z: 0 };

    #[inline]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Returns the lepton center of `cell` at elevation `z`.
    #[inline]
    pub const fn from_cell(cell: CellCoord, z: i32) -> Self {
        Self {
            x: (cell.x as i32) * LEPTONS_PER_CELL + (LEPTONS_PER_CELL / 2),
            y: (cell.y as i32) * LEPTONS_PER_CELL + (LEPTONS_PER_CELL / 2),
            z,
        }
    }

    /// Returns the isometric cell containing this lepton coordinate.
    #[inline]
    pub const fn to_cell(self) -> CellCoord {
        CellCoord {
            x: (self.x >> 8) as i16,
            y: (self.y >> 8) as i16,
        }
    }

    /// Returns the squared 2D Euclidean distance in leptons^2 (`i64`, overflow-safe).
    #[inline]
    pub const fn distance_sq_2d(self, other: Self) -> i64 {
        let dx = (self.x as i64) - (other.x as i64);
        let dy = (self.y as i64) - (other.y as i64);
        dx * dx + dy * dy
    }

    /// Returns the deterministic integer 2D Euclidean distance in leptons.
    #[inline]
    pub const fn distance_2d(self, other: Self) -> u32 {
        isqrt_u64(self.distance_sq_2d(other) as u64) as u32
    }

    #[inline]
    pub const fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            x: self.x.wrapping_add(dx),
            y: self.y.wrapping_add(dy),
            z: self.z.wrapping_add(dz),
        }
    }
}

/// Isometric map cell coordinate (`4` bytes, `Pod`).
#[repr(C)]
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Pod, Zeroable, Serialize, Deserialize,
)]
pub struct CellCoord {
    pub x: i16,
    pub y: i16,
}

const _: () = assert!(core::mem::size_of::<CellCoord>() == 4);

impl CellCoord {
    pub const ZERO: Self = Self { x: 0, y: 0 };

    #[inline]
    pub const fn new(x: i16, y: i16) -> Self {
        Self { x, y }
    }

    #[inline]
    pub const fn to_lepton_center(self, z: i32) -> CoordStruct {
        CoordStruct::from_cell(self, z)
    }

    #[inline]
    pub const fn manhattan_distance(self, other: Self) -> u32 {
        (self.x as i32 - other.x as i32).unsigned_abs()
            + (self.y as i32 - other.y as i32).unsigned_abs()
    }
}

/// 2D projected screen pixel coordinate (`8` bytes, `Pod`).
#[repr(C)]
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Pod, Zeroable, Serialize, Deserialize,
)]
pub struct ScreenPx {
    pub x: i32,
    pub y: i32,
}

impl ScreenPx {
    #[inline]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Projects a 3D lepton world coordinate onto 2D isometric screen pixels.
///
/// Uses Westwood's `60x30` isometric tile diamond (`256` leptons per cell) and
/// maps `LEVEL_HEIGHT` (`104` leptons) to `ISO_LEVEL_PX` (`15` screen pixels upward).
#[inline]
pub const fn world_to_screen_px(coord: CoordStruct) -> ScreenPx {
    let half_w = (ISO_TILE_WIDTH / 2) as i64;
    let half_h = (ISO_TILE_HEIGHT / 2) as i64;
    let x = coord.x as i64;
    let y = coord.y as i64;
    let z = coord.z as i64;

    let sx = ((x - y) * half_w).div_euclid(LEPTONS_PER_CELL as i64);
    let sy_ground = ((x + y) * half_h).div_euclid(LEPTONS_PER_CELL as i64);
    let sy_z = (z * ISO_LEVEL_PX as i64).div_euclid(LEVEL_HEIGHT as i64);

    ScreenPx {
        x: sx as i32,
        y: (sy_ground - sy_z) as i32,
    }
}

/// Inverse-projects a 2D isometric screen pixel back to world leptons at a known elevation `z`.
#[inline]
pub const fn screen_px_to_world(screen: ScreenPx, z: i32) -> CoordStruct {
    let sy_z = (z as i64 * ISO_LEVEL_PX as i64).div_euclid(LEVEL_HEIGHT as i64);
    let sy_ground = screen.y as i64 + sy_z;
    let sx = screen.x as i64;

    // From sx = (x - y) * 30 / 256 and sy_ground = (x + y) * 15 / 256:
    // x = (sx + 2 * sy_ground) * 64 / 15
    // y = (2 * sy_ground - sx) * 64 / 15
    let wx = ((sx + 2 * sy_ground) * 64).div_euclid(ISO_LEVEL_PX as i64);
    let wy = ((2 * sy_ground - sx) * 64).div_euclid(ISO_LEVEL_PX as i64);

    CoordStruct {
        x: wx as i32,
        y: wy as i32,
        z,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isometric_projection_and_inverse_roundtrip() {
        let origin = CoordStruct::ZERO;
        assert_eq!(world_to_screen_px(origin), ScreenPx::new(0, 0));
        assert_eq!(screen_px_to_world(ScreenPx::new(0, 0), 0), origin);

        let east_cell = CoordStruct::new(LEPTONS_PER_CELL, 0, 0);
        assert_eq!(world_to_screen_px(east_cell), ScreenPx::new(30, 15));
        assert_eq!(screen_px_to_world(ScreenPx::new(30, 15), 0), east_cell);

        let south_cell = CoordStruct::new(0, LEPTONS_PER_CELL, 0);
        assert_eq!(world_to_screen_px(south_cell), ScreenPx::new(-30, 15));
        assert_eq!(screen_px_to_world(ScreenPx::new(-30, 15), 0), south_cell);

        let elevated = CoordStruct::new(5 * LEPTONS_PER_CELL, 3 * LEPTONS_PER_CELL, BRIDGE_HEIGHT);
        let px = world_to_screen_px(elevated);
        assert_eq!(px, ScreenPx::new(60, 120 - 60));
        assert_eq!(screen_px_to_world(px, BRIDGE_HEIGHT), elevated);
    }

    #[test]
    fn cell_and_distance_helpers() {
        let cell = CellCoord::new(10, 20);
        let center = cell.to_lepton_center(LEVEL_HEIGHT);
        assert_eq!(center.to_cell(), cell);
        assert_eq!(
            CoordStruct::new(0, 0, 0).distance_2d(CoordStruct::new(300, 400, 0)),
            500
        );
        assert_eq!(cell.manhattan_distance(CellCoord::new(13, 16)), 7);
    }
}
