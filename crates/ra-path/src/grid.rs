//! 8 KiB L1 passability bitboards per `MovementZone`, dual-layer ground/bridge
//! elevation transitions, 5 infantry sub-cell masks (`0x01..=0x10`), and
//! deterministic vehicle/building reservation locks.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use ra_core::{CellCoord, GenerationalId};

/// Maximum supported map dimension along each axis (`256` cells).
pub const MAX_MAP_DIM: usize = 256;
/// Maximum addressable cells in a `256x256` map (`65,536`).
pub const MAX_MAP_CELLS: usize = MAX_MAP_DIM * MAX_MAP_DIM;
/// Number of `u64` words in a `256x256` bitboard (`65,536 / 64 = 1,024`, exact `8 KiB`).
pub const BITBOARD_WORDS: usize = MAX_MAP_CELLS / 64;

/// Infantry sub-cell bitmask: center spot (`0x01`).
pub const SUBCELL_CENTER: u8 = 0x01;
/// Infantry sub-cell bitmask: northwest spot (`0x02`).
pub const SUBCELL_NW: u8 = 0x02;
/// Infantry sub-cell bitmask: northeast spot (`0x04`).
pub const SUBCELL_NE: u8 = 0x04;
/// Infantry sub-cell bitmask: southwest spot (`0x08`).
pub const SUBCELL_SW: u8 = 0x08;
/// Infantry sub-cell bitmask: southeast spot (`0x10`).
pub const SUBCELL_SE: u8 = 0x10;
/// Bitmask covering all 5 Westwood infantry sub-cells (`0x1F`).
pub const SUBCELL_ALL_MASK: u8 = SUBCELL_CENTER | SUBCELL_NW | SUBCELL_NE | SUBCELL_SW | SUBCELL_SE;

/// 64-byte cache-line-aligned `8 KiB` bitboard covering up to `256x256` cells.
#[repr(C, align(64))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitboard256 {
    words: [u64; BITBOARD_WORDS],
}

const _: () = assert!(core::mem::size_of::<Bitboard256>() == 8192);

impl Default for Bitboard256 {
    fn default() -> Self {
        Self::empty()
    }
}

impl Bitboard256 {
    /// Creates an all-zero `8 KiB` bitboard.
    pub const fn empty() -> Self {
        Self {
            words: [0u64; BITBOARD_WORDS],
        }
    }

    /// Creates a heap-allocated zeroed `8 KiB` bitboard.
    pub fn boxed_empty() -> Box<Self> {
        Box::new(Self::empty())
    }

    /// Zeroes all 1,024 words in place without reallocating.
    #[inline]
    pub fn clear_all(&mut self) {
        self.words.fill(0);
    }

    /// Reads the bit at packed cell index `idx = (y << 8) | x`.
    #[inline(always)]
    pub const fn get_idx(&self, idx: usize) -> bool {
        if idx >= MAX_MAP_CELLS {
            return false;
        }
        ((self.words[idx >> 6] >> (idx & 63)) & 1) != 0
    }

    /// Sets the bit at packed cell index `idx`.
    #[inline(always)]
    pub fn set_idx(&mut self, idx: usize) {
        if idx < MAX_MAP_CELLS {
            self.words[idx >> 6] |= 1u64 << (idx & 63);
        }
    }

    /// Clears the bit at packed cell index `idx`.
    #[inline(always)]
    pub fn clear_idx(&mut self, idx: usize) {
        if idx < MAX_MAP_CELLS {
            self.words[idx >> 6] &= !(1u64 << (idx & 63));
        }
    }

    /// Sets or clears the bit at packed cell index `idx`.
    #[inline(always)]
    pub fn set_bit_idx(&mut self, idx: usize, value: bool) {
        if value {
            self.set_idx(idx);
        } else {
            self.clear_idx(idx);
        }
    }

    /// Returns the raw `1,024`-word slice (`8 KiB`).
    #[inline(always)]
    pub const fn words(&self) -> &[u64; BITBOARD_WORDS] {
        &self.words
    }

    /// Counts all set bits across the bitboard.
    pub fn count_ones(&self) -> u32 {
        let mut total = 0u32;
        for &w in &self.words {
            total += w.count_ones();
        }
        total
    }
}

/// Movement zone classifying which terrain and bridge layers a locomotor can traverse.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MovementZone {
    /// Wheeled and standard tracked land vehicles (dry land + intact bridges).
    Ground = 0,
    /// Naval vessels and submarines (water only; sails underneath elevated bridges).
    Water = 1,
    /// Amphibious transports and miners (dry land + water + bridges).
    Amphibious = 2,
    /// Hovercraft (dry land + water + bridges, ignores water boundaries).
    Hover = 3,
    /// Aircraft and jumpjets (passes over all terrain inside map bounds).
    Air = 4,
    /// Heavy tracked vehicles able to crush walls on ground + bridges.
    Crusher = 5,
    /// Subterranean burrowing vehicles (ground + under walls, blocked by water/cliff).
    Subterranean = 6,
    /// Foot infantry sharing 5 sub-cells per cell (ground + rough terrain + bridges).
    Infantry = 7,
}

impl MovementZone {
    pub const COUNT: usize = 8;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Ground,
        Self::Water,
        Self::Amphibious,
        Self::Hover,
        Self::Air,
        Self::Crusher,
        Self::Subterranean,
        Self::Infantry,
    ];

    #[inline(always)]
    pub const fn as_index(self) -> usize {
        self as usize
    }
}

/// Dual-layer elevation plane for a cell (`Ground` includes under-bridge water/road).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ElevationLayer {
    #[default]
    Ground = 0,
    Bridge = 1,
}

impl ElevationLayer {
    #[inline(always)]
    pub const fn from_on_bridge(on_bridge: bool) -> Self {
        if on_bridge {
            Self::Bridge
        } else {
            Self::Ground
        }
    }

    #[inline(always)]
    pub const fn as_index(self) -> usize {
        self as usize
    }

    #[inline(always)]
    pub const fn is_bridge(self) -> bool {
        matches!(self, Self::Bridge)
    }
}

/// Westwood 5-spot infantry sub-cell slot inside a single isometric cell.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SubCell {
    Center = 0,
    NorthWest = 1,
    NorthEast = 2,
    SouthWest = 3,
    SouthEast = 4,
}

impl SubCell {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Center,
        Self::NorthWest,
        Self::NorthEast,
        Self::SouthWest,
        Self::SouthEast,
    ];

    /// Returns the bitmask (`0x01`, `0x02`, `0x04`, `0x08`, `0x10`) for this sub-cell.
    #[inline(always)]
    pub const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }

    /// Converts a sub-cell index (`0..=4`) into a [`SubCell`].
    #[inline(always)]
    pub const fn from_index(idx: u8) -> Option<Self> {
        match idx {
            0 => Some(Self::Center),
            1 => Some(Self::NorthWest),
            2 => Some(Self::NorthEast),
            3 => Some(Self::SouthWest),
            4 => Some(Self::SouthEast),
            _ => None,
        }
    }

    /// Lepton offset relative to cell center (`±64` leptons for corner sub-cells).
    #[inline(always)]
    pub const fn lepton_offset(self) -> (i32, i32) {
        match self {
            Self::Center => (0, 0),
            Self::NorthWest => (-64, -64),
            Self::NorthEast => (64, -64),
            Self::SouthWest => (-64, 64),
            Self::SouthEast => (64, 64),
        }
    }
}

/// Base terrain class of a map cell on the ground layer.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TerrainKind {
    #[default]
    Clear = 0,
    Road = 1,
    Rough = 2,
    Water = 3,
    Cliff = 4,
    Wall = 5,
    Impassable = 6,
}

impl TerrainKind {
    /// Base integer movement cost (`1` = fast road, `2` = clear, `3` = rough, `255` = blocked).
    #[inline(always)]
    pub const fn base_cost(self) -> u8 {
        match self {
            Self::Road => 1,
            Self::Clear => 2,
            Self::Rough => 3,
            Self::Water => 2,
            Self::Wall => 4,
            Self::Cliff | Self::Impassable => 255,
        }
    }

    /// Returns whether `zone` can traverse this terrain on the ground layer.
    #[inline(always)]
    pub const fn passable_for(self, zone: MovementZone) -> bool {
        match zone {
            MovementZone::Air => true,
            MovementZone::Ground => matches!(self, Self::Clear | Self::Road | Self::Rough),
            MovementZone::Infantry => matches!(self, Self::Clear | Self::Road | Self::Rough),
            MovementZone::Water => matches!(self, Self::Water),
            MovementZone::Amphibious => {
                matches!(self, Self::Clear | Self::Road | Self::Rough | Self::Water)
            }
            MovementZone::Hover => {
                matches!(self, Self::Clear | Self::Road | Self::Rough | Self::Water)
            }
            MovementZone::Crusher => {
                matches!(self, Self::Clear | Self::Road | Self::Rough | Self::Wall)
            }
            MovementZone::Subterranean => {
                matches!(self, Self::Clear | Self::Road | Self::Rough | Self::Wall)
            }
        }
    }
}

/// Dual-layer bridge state on a cell.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BridgeKind {
    /// No bridge structure at this cell.
    #[default]
    None = 0,
    /// Elevated bridge deck (`on_bridge = true`), leaving underlying ground/water passable.
    Deck = 1,
    /// Bridge head / ramp transition cell connecting `on_bridge = false` and `on_bridge = true`.
    Ramp = 2,
}

impl BridgeKind {
    /// Returns whether `zone` can travel on an intact bridge deck.
    #[inline(always)]
    pub const fn deck_passable_for(zone: MovementZone) -> bool {
        matches!(
            zone,
            MovementZone::Ground
                | MovementZone::Amphibious
                | MovementZone::Hover
                | MovementZone::Air
                | MovementZone::Crusher
                | MovementZone::Infantry
        )
    }
}

/// Dual-layer `256x256` passability bitboard and occupancy grid.
///
/// Each `(MovementZone, on_bridge)` pair maps to an `8 KiB` L1-resident [`Bitboard256`].
/// Destroying/repairing bridges, placing/destroying walls, or changing building footprints
/// increments `topology_epoch` so cached flow fields invalidate automatically.
#[derive(Clone, Debug)]
pub struct PassabilityGrid {
    width: u16,
    height: u16,
    /// L1-resident `8 KiB` ground-layer passability bitboards indexed by `MovementZone`.
    ground_passable: Vec<Bitboard256>,
    /// L1-resident `8 KiB` bridge-layer passability bitboards indexed by `MovementZone`.
    bridge_passable: Vec<Bitboard256>,
    /// Intact bridge deck/ramp bitboard (`8 KiB`).
    bridge_intact: Box<Bitboard256>,
    /// Building footprint occupancy bitboard on ground layer (`8 KiB`).
    building_occupied: Box<Bitboard256>,
    /// Dynamic vehicle reservation bitboards (`[ground, bridge]`).
    vehicle_occupied: [Box<Bitboard256>; 2],
    /// Terrain class per cell (`65,536` bytes).
    terrain: Vec<TerrainKind>,
    /// Bridge role (`None` / `Deck` / `Ramp`) per cell (`65,536` bytes).
    bridge_kind: Vec<BridgeKind>,
    /// Compact movement cost (`1..=255`) per cell (`65,536` bytes).
    move_cost: Vec<u8>,
    /// Discrete terrain cliff level (`0..=15`) per cell (`65,536` bytes).
    elevation: Vec<u8>,
    /// Active vehicle reservation holder per `(layer, cell)`.
    vehicle_owners: [Vec<GenerationalId>; 2],
    /// 5-bit infantry sub-cell bitmask (`0x01..=0x10`) per `(layer, cell)`.
    infantry_subcells: [Vec<u8>; 2],
    /// Exact infantry owner per `(layer, cell, subcell)`.
    infantry_owners: [Vec<[GenerationalId; SubCell::COUNT]>; 2],
    /// Monotonic topology version incremented on bridge destruction, wall changes, or buildings.
    topology_epoch: u32,
}

impl PassabilityGrid {
    /// Creates a new dual-layer grid with dimensions clamped to `1..=256`.
    /// All in-bounds cells start as `TerrainKind::Clear` at elevation `0`.
    pub fn new(width: u16, height: u16) -> Self {
        let w = width.clamp(1, MAX_MAP_DIM as u16);
        let h = height.clamp(1, MAX_MAP_DIM as u16);
        let mut grid = Self {
            width: w,
            height: h,
            ground_passable: vec![Bitboard256::empty(); MovementZone::COUNT],
            bridge_passable: vec![Bitboard256::empty(); MovementZone::COUNT],
            bridge_intact: Bitboard256::boxed_empty(),
            building_occupied: Bitboard256::boxed_empty(),
            vehicle_occupied: [Bitboard256::boxed_empty(), Bitboard256::boxed_empty()],
            terrain: vec![TerrainKind::Impassable; MAX_MAP_CELLS],
            bridge_kind: vec![BridgeKind::None; MAX_MAP_CELLS],
            move_cost: vec![255u8; MAX_MAP_CELLS],
            elevation: vec![0u8; MAX_MAP_CELLS],
            vehicle_owners: [
                vec![GenerationalId::INVALID; MAX_MAP_CELLS],
                vec![GenerationalId::INVALID; MAX_MAP_CELLS],
            ],
            infantry_subcells: [vec![0u8; MAX_MAP_CELLS], vec![0u8; MAX_MAP_CELLS]],
            infantry_owners: [
                vec![[GenerationalId::INVALID; SubCell::COUNT]; MAX_MAP_CELLS],
                vec![[GenerationalId::INVALID; SubCell::COUNT]; MAX_MAP_CELLS],
            ],
            topology_epoch: 1,
        };

        for y in 0..usize::from(h) {
            for x in 0..usize::from(w) {
                let idx = (y << 8) | x;
                grid.terrain[idx] = TerrainKind::Clear;
                grid.move_cost[idx] = TerrainKind::Clear.base_cost();
                grid.recompute_cell_bits(idx);
            }
        }
        grid
    }

    /// Map width in cells (`1..=256`).
    #[inline(always)]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Map height in cells (`1..=256`).
    #[inline(always)]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// Current monotonic topology version (bumped whenever static passability changes).
    #[inline(always)]
    pub const fn topology_epoch(&self) -> u32 {
        self.topology_epoch
    }

    /// Returns `true` if `cell` lies within `[0..width) x [0..height)`.
    #[inline(always)]
    pub const fn in_bounds(&self, cell: CellCoord) -> bool {
        cell.x >= 0 && cell.y >= 0 && (cell.x as u16) < self.width && (cell.y as u16) < self.height
    }

    /// Converts an in-bounds [`CellCoord`] into its packed `(y << 8) | x` bitboard index.
    #[inline(always)]
    pub const fn cell_index(&self, cell: CellCoord) -> Option<usize> {
        if self.in_bounds(cell) {
            Some(((cell.y as usize) << 8) | (cell.x as usize))
        } else {
            None
        }
    }

    /// Converts a packed `(y << 8) | x` index back into a [`CellCoord`].
    #[inline(always)]
    pub const fn cell_from_index(idx: usize) -> CellCoord {
        CellCoord::new((idx & 255) as i16, ((idx >> 8) & 255) as i16)
    }

    /// Returns the `8 KiB` L1 passability bitboard for `(zone, on_bridge)`.
    #[inline(always)]
    pub fn passable_bitboard(&self, zone: MovementZone, on_bridge: bool) -> &Bitboard256 {
        if on_bridge {
            &self.bridge_passable[zone.as_index()]
        } else {
            &self.ground_passable[zone.as_index()]
        }
    }

    /// Returns the `8 KiB` bitboard of intact bridge cells.
    #[inline(always)]
    pub fn bridge_intact_bitboard(&self) -> &Bitboard256 {
        &self.bridge_intact
    }

    /// Returns the `8 KiB` bitboard of building footprints.
    #[inline(always)]
    pub fn building_bitboard(&self) -> &Bitboard256 {
        &self.building_occupied
    }

    /// Returns the `8 KiB` bitboard of dynamically reserved vehicle cells on `on_bridge`.
    #[inline(always)]
    pub fn vehicle_occupied_bitboard(&self, on_bridge: bool) -> &Bitboard256 {
        &self.vehicle_occupied[ElevationLayer::from_on_bridge(on_bridge).as_index()]
    }

    /// Checks static passability at `(cell, on_bridge)` for `zone`.
    #[inline(always)]
    pub fn is_passable(&self, cell: CellCoord, zone: MovementZone, on_bridge: bool) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        self.is_passable_idx(idx, zone, on_bridge)
    }

    /// Checks static passability by packed index `(y << 8) | x`.
    #[inline(always)]
    pub fn is_passable_idx(&self, idx: usize, zone: MovementZone, on_bridge: bool) -> bool {
        self.passable_bitboard(zone, on_bridge).get_idx(idx)
    }

    /// Returns the terrain kind of `cell` (or `TerrainKind::Impassable` out of bounds).
    #[inline(always)]
    pub fn terrain_at(&self, cell: CellCoord) -> TerrainKind {
        match self.cell_index(cell) {
            Some(idx) => self.terrain[idx],
            None => TerrainKind::Impassable,
        }
    }

    /// Returns the bridge role at `cell` (`None`, `Deck`, or `Ramp`).
    #[inline(always)]
    pub fn bridge_kind_at(&self, cell: CellCoord) -> BridgeKind {
        match self.cell_index(cell) {
            Some(idx) => self.bridge_kind[idx],
            None => BridgeKind::None,
        }
    }

    /// Returns `true` if `cell` has an intact bridge deck or ramp.
    #[inline(always)]
    pub fn is_bridge_intact(&self, cell: CellCoord) -> bool {
        match self.cell_index(cell) {
            Some(idx) => self.bridge_intact.get_idx(idx),
            None => false,
        }
    }

    /// Returns terrain elevation (`0..=15`) at `cell`.
    #[inline(always)]
    pub fn elevation_at(&self, cell: CellCoord) -> u8 {
        match self.cell_index(cell) {
            Some(idx) => self.elevation[idx],
            None => 0,
        }
    }

    /// Returns movement cost (`1` for intact bridge deck/road, `2` clear, `3` rough, `255` blocked).
    #[inline(always)]
    pub fn move_cost_at(&self, cell: CellCoord, on_bridge: bool) -> u8 {
        let Some(idx) = self.cell_index(cell) else {
            return 255;
        };
        if on_bridge {
            if self.bridge_intact.get_idx(idx) {
                1
            } else {
                255
            }
        } else {
            self.move_cost[idx]
        }
    }

    /// Evaluates whether a unit in `zone` can step from `(from, from_bridge)` to adjacent `to`.
    ///
    /// Returns `Some(next_on_bridge)` on a valid step, enforcing:
    /// - Dual-layer elevation transitions (`false -> true` only from an intact `Ramp` onto an
    ///   intact `Deck`; `true -> false` only from a `Deck` onto an intact `Ramp`).
    /// - Diagonal corner-cutting prevention on orthogonal walls/cliffs.
    /// - Air units freely flying over any in-bounds cell on the ground plane (`false`).
    #[inline]
    pub fn can_step(
        &self,
        from: CellCoord,
        from_bridge: bool,
        to: CellCoord,
        zone: MovementZone,
    ) -> Option<bool> {
        let from_idx = self.cell_index(from)?;
        let to_idx = self.cell_index(to)?;
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        if dx == 0 && dy == 0 {
            return None;
        }
        if dx.abs() > 1 || dy.abs() > 1 {
            return None;
        }

        if zone == MovementZone::Air {
            return Some(false);
        }

        let from_bk = self.bridge_kind[from_idx];
        let to_bk = self.bridge_kind[to_idx];
        let from_intact = self.bridge_intact.get_idx(from_idx);
        let to_intact = self.bridge_intact.get_idx(to_idx);
        let is_diag = dx != 0 && dy != 0;

        if !from_bridge {
            // Transitioning from Ramp (ground layer) onto elevated bridge Deck.
            if from_bk == BridgeKind::Ramp
                && from_intact
                && to_bk == BridgeKind::Deck
                && to_intact
                && self.is_passable_idx(to_idx, zone, true)
            {
                if is_diag {
                    let c1 = CellCoord::new(from.x + dx, from.y);
                    let c2 = CellCoord::new(from.x, from.y + dy);
                    let ok1 = self.is_passable(c1, zone, false) || self.is_passable(c1, zone, true);
                    let ok2 = self.is_passable(c2, zone, false) || self.is_passable(c2, zone, true);
                    if !ok1 || !ok2 {
                        return None;
                    }
                }
                return Some(true);
            }

            // Standard ground/water-layer movement (including ships sailing beneath bridges).
            if !self.is_passable_idx(to_idx, zone, false) {
                return None;
            }
            if is_diag {
                let c1 = CellCoord::new(from.x + dx, from.y);
                let c2 = CellCoord::new(from.x, from.y + dy);
                if !self.is_passable(c1, zone, false) || !self.is_passable(c2, zone, false) {
                    return None;
                }
            }
            Some(false)
        } else {
            // Currently on an elevated bridge Deck: may continue onto intact Deck or descend onto intact Ramp.
            if to_bk == BridgeKind::Deck && to_intact && self.is_passable_idx(to_idx, zone, true) {
                if is_diag {
                    let c1 = CellCoord::new(from.x + dx, from.y);
                    let c2 = CellCoord::new(from.x, from.y + dy);
                    if !self.is_passable(c1, zone, true) || !self.is_passable(c2, zone, true) {
                        return None;
                    }
                }
                return Some(true);
            }

            if to_bk == BridgeKind::Ramp && to_intact && self.is_passable_idx(to_idx, zone, false) {
                if is_diag {
                    let c1 = CellCoord::new(from.x + dx, from.y);
                    let c2 = CellCoord::new(from.x, from.y + dy);
                    let ok1 = self.is_passable(c1, zone, true) || self.is_passable(c1, zone, false);
                    let ok2 = self.is_passable(c2, zone, true) || self.is_passable(c2, zone, false);
                    if !ok1 || !ok2 {
                        return None;
                    }
                }
                return Some(false);
            }

            None
        }
    }

    /// Updates a cell's base terrain and elevation, recomputing L1 bitboards and bumping `topology_epoch`.
    pub fn set_terrain(&mut self, cell: CellCoord, terrain: TerrainKind, elevation: u8) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        self.terrain[idx] = terrain;
        self.elevation[idx] = elevation.min(15);
        self.move_cost[idx] = terrain.base_cost();
        self.recompute_cell_bits(idx);
        self.bump_epoch();
        true
    }

    /// Configures a bridge deck or ramp at `cell` and marks it intact, bumping `topology_epoch`.
    ///
    /// Underlying ground/water passability is preserved so ships can pass underneath `BridgeKind::Deck`.
    pub fn set_bridge(&mut self, cell: CellCoord, kind: BridgeKind) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        self.bridge_kind[idx] = kind;
        self.bridge_intact
            .set_bit_idx(idx, !matches!(kind, BridgeKind::None));
        self.recompute_cell_bits(idx);
        self.bump_epoch();
        true
    }

    /// Destroys an intact bridge cell, clearing its elevated passability and bumping `topology_epoch`.
    /// Underlying water/ground passability remains intact.
    pub fn destroy_bridge_cell(&mut self, cell: CellCoord) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        if !self.bridge_intact.get_idx(idx) {
            return false;
        }
        self.bridge_intact.clear_idx(idx);
        // Clear any vehicle/infantry reservations on the collapsed deck layer.
        self.vehicle_occupied[ElevationLayer::Bridge.as_index()].clear_idx(idx);
        self.vehicle_owners[ElevationLayer::Bridge.as_index()][idx] = GenerationalId::INVALID;
        self.infantry_subcells[ElevationLayer::Bridge.as_index()][idx] = 0;
        self.infantry_owners[ElevationLayer::Bridge.as_index()][idx] =
            [GenerationalId::INVALID; SubCell::COUNT];
        self.recompute_cell_bits(idx);
        self.bump_epoch();
        true
    }

    /// Repairs a previously destroyed bridge cell (restoring `Deck` or `Ramp` passability)
    /// and bumps `topology_epoch`.
    pub fn repair_bridge_cell(&mut self, cell: CellCoord, kind: BridgeKind) -> bool {
        if matches!(kind, BridgeKind::None) {
            return false;
        }
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        self.bridge_kind[idx] = kind;
        self.bridge_intact.set_idx(idx);
        self.recompute_cell_bits(idx);
        self.bump_epoch();
        true
    }

    /// Places a crushable wall on `cell` and bumps `topology_epoch`.
    pub fn place_wall(&mut self, cell: CellCoord) -> bool {
        self.set_terrain(cell, TerrainKind::Wall, self.elevation_at(cell))
    }

    /// Removes a wall on `cell` back to `TerrainKind::Clear` and bumps `topology_epoch`.
    pub fn destroy_wall(&mut self, cell: CellCoord) -> bool {
        if self.terrain_at(cell) != TerrainKind::Wall {
            return false;
        }
        self.set_terrain(cell, TerrainKind::Clear, self.elevation_at(cell))
    }

    /// Places a `w x h` building footprint on the ground layer, blocking non-air passability
    /// and bumping `topology_epoch`. Fails cleanly without partial mutation if any cell is
    /// out of bounds or already occupied by a building or vehicle.
    pub fn place_building(
        &mut self,
        origin: CellCoord,
        w: u16,
        h: u16,
        building_id: GenerationalId,
    ) -> bool {
        if w == 0 || h == 0 || !building_id.is_valid() {
            return false;
        }
        for dy in 0..h {
            for dx in 0..w {
                let c = CellCoord::new(origin.x + dx as i16, origin.y + dy as i16);
                let Some(idx) = self.cell_index(c) else {
                    return false;
                };
                if self.building_occupied.get_idx(idx)
                    || self.vehicle_occupied[ElevationLayer::Ground.as_index()].get_idx(idx)
                {
                    return false;
                }
            }
        }
        for dy in 0..h {
            for dx in 0..w {
                let c = CellCoord::new(origin.x + dx as i16, origin.y + dy as i16);
                if let Some(idx) = self.cell_index(c) {
                    self.building_occupied.set_idx(idx);
                    self.vehicle_owners[ElevationLayer::Ground.as_index()][idx] = building_id;
                    self.recompute_cell_bits(idx);
                }
            }
        }
        self.bump_epoch();
        true
    }

    /// Removes a `w x h` building footprint and bumps `topology_epoch`.
    pub fn remove_building(&mut self, origin: CellCoord, w: u16, h: u16) -> bool {
        if w == 0 || h == 0 {
            return false;
        }
        let mut changed = false;
        for dy in 0..h {
            for dx in 0..w {
                let c = CellCoord::new(origin.x + dx as i16, origin.y + dy as i16);
                if let Some(idx) = self.cell_index(c) {
                    if self.building_occupied.get_idx(idx) {
                        self.building_occupied.clear_idx(idx);
                        self.vehicle_owners[ElevationLayer::Ground.as_index()][idx] =
                            GenerationalId::INVALID;
                        self.recompute_cell_bits(idx);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.bump_epoch();
        }
        changed
    }

    /// Atomically reserves a cell for vehicle/unit occupancy on `(cell, on_bridge)`.
    ///
    /// Re-reserving a cell already owned by the same `entity` succeeds idempotently.
    /// Fails if out of bounds, blocked by a building on the ground layer, or held by another entity.
    pub fn try_reserve_cell(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        entity: GenerationalId,
    ) -> bool {
        if !entity.is_valid() {
            return false;
        }
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        if !on_bridge && self.building_occupied.get_idx(idx) {
            return false;
        }
        let layer = ElevationLayer::from_on_bridge(on_bridge).as_index();
        if self.vehicle_occupied[layer].get_idx(idx) {
            return self.vehicle_owners[layer][idx] == entity;
        }
        self.vehicle_occupied[layer].set_idx(idx);
        self.vehicle_owners[layer][idx] = entity;
        true
    }

    /// Releases a vehicle cell reservation iff currently owned by `entity`.
    pub fn release_cell(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        entity: GenerationalId,
    ) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        let layer = ElevationLayer::from_on_bridge(on_bridge).as_index();
        if !self.vehicle_occupied[layer].get_idx(idx) || self.vehicle_owners[layer][idx] != entity {
            return false;
        }
        self.vehicle_occupied[layer].clear_idx(idx);
        self.vehicle_owners[layer][idx] = GenerationalId::INVALID;
        true
    }

    /// Returns the entity currently reserving `(cell, on_bridge)`, if any.
    #[inline]
    pub fn cell_reservation(&self, cell: CellCoord, on_bridge: bool) -> Option<GenerationalId> {
        let idx = self.cell_index(cell)?;
        let layer = ElevationLayer::from_on_bridge(on_bridge).as_index();
        if self.vehicle_occupied[layer].get_idx(idx)
            || (!on_bridge && self.building_occupied.get_idx(idx))
        {
            Some(self.vehicle_owners[layer][idx])
        } else {
            None
        }
    }

    /// Reserves one of the 5 infantry sub-cells (`0x01..=0x10`) at `(cell, on_bridge)`.
    ///
    /// If `preferred` is specified and free (or already owned by `entity`), uses it;
    /// otherwise selects the lowest available sub-cell bit deterministically via `trailing_zeros()`.
    pub fn try_reserve_subcell(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        preferred: Option<SubCell>,
        entity: GenerationalId,
    ) -> Option<SubCell> {
        if !entity.is_valid() {
            return None;
        }
        let idx = self.cell_index(cell)?;
        if !on_bridge && self.building_occupied.get_idx(idx) {
            return None;
        }
        let layer = ElevationLayer::from_on_bridge(on_bridge).as_index();
        let mask = self.infantry_subcells[layer][idx];
        let owners = &mut self.infantry_owners[layer][idx];

        // Idempotent if this entity already holds a sub-cell here.
        for sc in SubCell::ALL {
            if (mask & sc.bit()) != 0 && owners[sc as usize] == entity {
                return Some(sc);
            }
        }

        if let Some(pref) = preferred {
            if (mask & pref.bit()) == 0 {
                self.infantry_subcells[layer][idx] = mask | pref.bit();
                owners[pref as usize] = entity;
                return Some(pref);
            }
        }

        let free_bits = (!mask) & SUBCELL_ALL_MASK;
        if free_bits == 0 {
            return None;
        }
        let slot = free_bits.trailing_zeros() as u8;
        let chosen = SubCell::from_index(slot)?;
        self.infantry_subcells[layer][idx] = mask | chosen.bit();
        owners[chosen as usize] = entity;
        Some(chosen)
    }

    /// Releases an infantry sub-cell reservation iff held by `entity`.
    pub fn release_subcell(
        &mut self,
        cell: CellCoord,
        on_bridge: bool,
        subcell: SubCell,
        entity: GenerationalId,
    ) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return false;
        };
        let layer = ElevationLayer::from_on_bridge(on_bridge).as_index();
        let bit = subcell.bit();
        if (self.infantry_subcells[layer][idx] & bit) == 0
            || self.infantry_owners[layer][idx][subcell as usize] != entity
        {
            return false;
        }
        self.infantry_subcells[layer][idx] &= !bit;
        self.infantry_owners[layer][idx][subcell as usize] = GenerationalId::INVALID;
        true
    }

    /// Returns the 5-bit infantry sub-cell occupancy bitmask (`0x00..=0x1F`) at `(cell, on_bridge)`.
    #[inline(always)]
    pub fn infantry_subcell_mask(&self, cell: CellCoord, on_bridge: bool) -> u8 {
        match self.cell_index(cell) {
            Some(idx) => {
                self.infantry_subcells[ElevationLayer::from_on_bridge(on_bridge).as_index()][idx]
            }
            None => SUBCELL_ALL_MASK,
        }
    }

    /// Returns `true` if a building or vehicle currently occupies `(cell, on_bridge)`.
    #[inline(always)]
    pub fn is_vehicle_or_building_occupied(&self, cell: CellCoord, on_bridge: bool) -> bool {
        let Some(idx) = self.cell_index(cell) else {
            return true;
        };
        let layer = ElevationLayer::from_on_bridge(on_bridge).as_index();
        self.vehicle_occupied[layer].get_idx(idx)
            || (!on_bridge && self.building_occupied.get_idx(idx))
    }

    #[inline(always)]
    fn bump_epoch(&mut self) {
        self.topology_epoch = self.topology_epoch.wrapping_add(1).max(1);
    }

    fn recompute_cell_bits(&mut self, idx: usize) {
        let terrain = self.terrain[idx];
        let has_building = self.building_occupied.get_idx(idx);
        let bridge_intact = self.bridge_intact.get_idx(idx);
        let bridge_kind = self.bridge_kind[idx];

        for zone in MovementZone::ALL {
            let z = zone.as_index();
            let ground_ok = if has_building {
                zone == MovementZone::Air
            } else {
                terrain.passable_for(zone)
            };
            self.ground_passable[z].set_bit_idx(idx, ground_ok);

            let bridge_ok = bridge_intact
                && !matches!(bridge_kind, BridgeKind::None)
                && BridgeKind::deck_passable_for(zone);
            self.bridge_passable[z].set_bit_idx(idx, bridge_ok);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitboard_is_exact_8kib_and_dual_layer_bridge_works() {
        assert_eq!(core::mem::size_of::<Bitboard256>(), 8192);
        let mut grid = PassabilityGrid::new(32, 32);
        assert_eq!(grid.topology_epoch(), 1);

        // Build a horizontal river at y = 10, x in 0..32
        for x in 0..32i16 {
            assert!(grid.set_terrain(CellCoord::new(x, 10), TerrainKind::Water, 0));
        }
        // Build a north-south bridge crossing x = 15: ramps at y=9,11 and deck at y=10
        assert!(grid.set_terrain(CellCoord::new(15, 9), TerrainKind::Road, 0));
        assert!(grid.set_terrain(CellCoord::new(15, 11), TerrainKind::Road, 0));
        assert!(grid.set_bridge(CellCoord::new(15, 9), BridgeKind::Ramp));
        assert!(grid.set_bridge(CellCoord::new(15, 10), BridgeKind::Deck));
        assert!(grid.set_bridge(CellCoord::new(15, 11), BridgeKind::Ramp));

        let ramp_n = CellCoord::new(15, 9);
        let deck = CellCoord::new(15, 10);
        let ramp_s = CellCoord::new(15, 11);

        // Ground tank enters deck from ramp and exits onto south ramp.
        assert_eq!(
            grid.can_step(ramp_n, false, deck, MovementZone::Ground),
            Some(true)
        );
        assert_eq!(
            grid.can_step(deck, true, ramp_s, MovementZone::Ground),
            Some(false)
        );
        // Tank cannot step laterally off deck into river or walk onto deck from non-ramp bank.
        assert_eq!(
            grid.can_step(deck, true, CellCoord::new(16, 10), MovementZone::Ground),
            None
        );
        assert_eq!(
            grid.can_step(CellCoord::new(14, 10), false, deck, MovementZone::Ground),
            None
        );

        // Naval ship sails underneath the bridge deck on ground/water layer!
        assert!(grid.is_passable(deck, MovementZone::Water, false));
        assert!(!grid.is_passable(deck, MovementZone::Water, true));
        assert_eq!(
            grid.can_step(CellCoord::new(14, 10), false, deck, MovementZone::Water),
            Some(false)
        );
        assert_eq!(
            grid.can_step(deck, false, CellCoord::new(16, 10), MovementZone::Water),
            Some(false)
        );

        // Destroying bridge deck cuts ground route, bumps topology_epoch, keeps ships moving!
        let epoch_before = grid.topology_epoch();
        assert!(grid.destroy_bridge_cell(deck));
        assert!(grid.topology_epoch() > epoch_before);
        assert!(!grid.is_passable(deck, MovementZone::Ground, true));
        assert_eq!(
            grid.can_step(ramp_n, false, deck, MovementZone::Ground),
            None
        );
        assert!(grid.is_passable(deck, MovementZone::Water, false));

        // Repair restores bridge deck passability and bumps topology_epoch again.
        let epoch_broken = grid.topology_epoch();
        assert!(grid.repair_bridge_cell(deck, BridgeKind::Deck));
        assert!(grid.topology_epoch() > epoch_broken);
        assert_eq!(
            grid.can_step(ramp_n, false, deck, MovementZone::Ground),
            Some(true)
        );
    }

    #[test]
    fn walls_buildings_vehicle_locks_and_five_infantry_subcells() {
        let mut grid = PassabilityGrid::new(32, 32);
        let wall_cell = CellCoord::new(8, 8);
        let epoch0 = grid.topology_epoch();
        assert!(grid.place_wall(wall_cell));
        assert!(grid.topology_epoch() > epoch0);
        assert!(!grid.is_passable(wall_cell, MovementZone::Ground, false));
        assert!(grid.is_passable(wall_cell, MovementZone::Crusher, false));
        assert!(grid.is_passable(wall_cell, MovementZone::Subterranean, false));
        assert!(grid.is_passable(wall_cell, MovementZone::Air, false));

        // Vehicle reservation lock on ground cell.
        let v1 = GenerationalId::new(1, 1);
        let v2 = GenerationalId::new(2, 1);
        let c = CellCoord::new(4, 4);
        assert!(grid.try_reserve_cell(c, false, v1));
        assert!(grid.try_reserve_cell(c, false, v1)); // idempotent
        assert!(!grid.try_reserve_cell(c, false, v2));
        assert_eq!(grid.cell_reservation(c, false), Some(v1));
        assert!(!grid.release_cell(c, false, v2));
        assert!(grid.release_cell(c, false, v1));
        assert!(grid.try_reserve_cell(c, false, v2));

        // Building footprint blocks non-air zones and vehicle reservations.
        let bld = GenerationalId::new(100, 1);
        assert!(grid.place_building(CellCoord::new(12, 12), 3, 2, bld));
        assert!(!grid.is_passable(CellCoord::new(13, 13), MovementZone::Ground, false));
        assert!(grid.is_passable(CellCoord::new(13, 13), MovementZone::Air, false));
        assert!(!grid.try_reserve_cell(CellCoord::new(13, 13), false, v1));
        assert!(grid.remove_building(CellCoord::new(12, 12), 3, 2));
        assert!(grid.is_passable(CellCoord::new(13, 13), MovementZone::Ground, false));

        // 5 infantry sub-cells (0x01..=0x10)
        let inf_cell = CellCoord::new(6, 6);
        let mut assigned = Vec::new();
        for i in 0..5u32 {
            let id = GenerationalId::new(20 + i, 1);
            let sc = grid.try_reserve_subcell(inf_cell, false, None, id);
            assert!(sc.is_some());
            if let Some(s) = sc {
                assigned.push((id, s));
            }
        }
        assert_eq!(
            grid.infantry_subcell_mask(inf_cell, false),
            SUBCELL_ALL_MASK
        );
        // 6th infantry unit rejected because all 5 sub-cells are full.
        assert_eq!(
            grid.try_reserve_subcell(inf_cell, false, None, GenerationalId::new(99, 1)),
            None
        );
        // Releasing center sub-cell allows a new unit to take bit 0x01.
        let (first_id, first_sc) = assigned[0];
        assert!(grid.release_subcell(inf_cell, false, first_sc, first_id));
        assert_eq!(
            grid.infantry_subcell_mask(inf_cell, false),
            SUBCELL_ALL_MASK & !first_sc.bit()
        );
        assert_eq!(
            grid.try_reserve_subcell(inf_cell, false, Some(first_sc), GenerationalId::new(99, 1)),
            Some(first_sc)
        );
    }
}
