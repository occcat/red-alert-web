//! Dual Pathfinding Engine:
//! 1. Bounded zero-float integer octile A* (`10/14` cost) for short-range single-unit micro (`<= 16` cells).
//! 2. HPA* `16x16` macro-chunk reachability graph + LRU-cached `64 KiB` (`1 B/cell`) multi-unit
//!    Flow-Field vector fields keyed by `(dest_cell, move_zone, dest_on_bridge, topology_epoch)`
//!    for `O(1)` per-unit steering of 2,000+ units across bridges and chokepoints.

use alloc::collections::{BTreeMap, BinaryHeap};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Reverse;

use ra_core::{CellCoord, Dir256};

use crate::grid::{
    BridgeKind, ElevationLayer, MovementZone, PassabilityGrid, MAX_MAP_CELLS, MAX_MAP_DIM,
};
use crate::spatial::{MacroBitset, CHUNKS_PER_AXIS, CHUNK_DIM, NUM_CHUNKS};

/// Total dual-layer states (`ground` + `bridge` = `131,072`).
const DUAL_STATES: usize = MAX_MAP_CELLS * 2;

/// Flow-field sentinel: cell is the destination.
pub const FLOW_REACHED: u8 = 254;
/// Flow-field sentinel: cell cannot reach the destination.
pub const FLOW_UNREACHABLE: u8 = 255;

/// 8-way cardinal and diagonal neighbor table: `(dx, dy, octile_cost_10_14, Dir256)`.
pub const DIRS8: [(i16, i16, u16, Dir256); 8] = [
    (1, 0, 10, Dir256::new(0)),
    (1, 1, 14, Dir256::new(32)),
    (0, 1, 10, Dir256::new(64)),
    (-1, 1, 14, Dir256::new(96)),
    (-1, 0, 10, Dir256::new(128)),
    (-1, -1, 14, Dir256::new(160)),
    (0, -1, 10, Dir256::new(192)),
    (1, -1, 14, Dir256::new(224)),
];

#[inline(always)]
const fn pack_state(cell_idx: usize, on_bridge: bool) -> u32 {
    (cell_idx as u32) | if on_bridge { MAX_MAP_CELLS as u32 } else { 0 }
}

#[inline(always)]
const fn unpack_state(state: u32) -> (usize, bool) {
    let idx = (state as usize) & (MAX_MAP_CELLS - 1);
    let on_bridge = (state as usize) >= MAX_MAP_CELLS;
    (idx, on_bridge)
}

/// Checks whether `(idx, on_bridge)` is a valid navigable destination/seed state.
///
/// Elevated states (`on_bridge = true`) are only valid on intact `BridgeKind::Deck` cells
/// because `PassabilityGrid::can_step` transitions onto `Ramp` cells on the ground layer (`false`).
#[inline]
fn is_seedable_state(
    grid: &PassabilityGrid,
    idx: usize,
    cell: CellCoord,
    zone: MovementZone,
    on_bridge: bool,
) -> bool {
    if !on_bridge {
        grid.is_passable_idx(idx, zone, false)
    } else {
        zone != MovementZone::Air
            && grid.bridge_kind_at(cell) == BridgeKind::Deck
            && grid.is_bridge_intact(cell)
            && grid.is_passable_idx(idx, zone, true)
    }
}

/// Resolves exact goal state if passable, otherwise checks the opposite elevation layer at `r = 0`
/// and then deterministically scans Chebyshev rings `r = 1..=8` around `dest_cell`, enqueueing
/// all passable ground and intact-bridge-deck states in the closest non-empty ring.
fn collect_goal_seed_states(
    grid: &PassabilityGrid,
    dest_cell: CellCoord,
    dest_on_bridge: bool,
    zone: MovementZone,
    out: &mut Vec<u32>,
) {
    out.clear();
    let goal_bridge = if zone == MovementZone::Air {
        false
    } else {
        dest_on_bridge
    };

    if let Some(goal_idx) = grid.cell_index(dest_cell) {
        if is_seedable_state(grid, goal_idx, dest_cell, zone, goal_bridge) {
            out.push(pack_state(goal_idx, goal_bridge));
            return;
        }
        if is_seedable_state(grid, goal_idx, dest_cell, zone, !goal_bridge) {
            out.push(pack_state(goal_idx, !goal_bridge));
            return;
        }
    }

    for r in 1i16..=8 {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dy.abs()) != r {
                    continue;
                }
                let c = CellCoord::new(dest_cell.x + dx, dest_cell.y + dy);
                let Some(idx) = grid.cell_index(c) else {
                    continue;
                };
                if is_seedable_state(grid, idx, c, zone, false) {
                    out.push(pack_state(idx, false));
                }
                if is_seedable_state(grid, idx, c, zone, true) {
                    out.push(pack_state(idx, true));
                }
            }
        }
        if !out.is_empty() {
            break;
        }
    }
}

/// Pure-integer octile distance heuristic (`10` cardinal, `14` diagonal).
#[inline(always)]
pub const fn octile_heuristic(a: CellCoord, b: CellCoord) -> u32 {
    let dx = (a.x as i32 - b.x as i32).unsigned_abs();
    let dy = (a.y as i32 - b.y as i32).unsigned_abs();
    let (mn, mx) = if dx < dy { (dx, dy) } else { (dy, dx) };
    14 * mn + 10 * (mx - mn)
}

/// Chebyshev distance in cells (`max(|dx|, |dy|)`).
#[inline(always)]
pub const fn chebyshev_distance(a: CellCoord, b: CellCoord) -> u32 {
    let dx = (a.x as i32 - b.x as i32).unsigned_abs();
    let dy = (a.y as i32 - b.y as i32).unsigned_abs();
    if dx > dy {
        dx
    } else {
        dy
    }
}

/// One dual-layer step along a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PathNode {
    pub cell: CellCoord,
    pub on_bridge: bool,
}

/// Result of a bounded integer octile A* query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AStarPath {
    /// Ordered waypoints excluding the start cell and ending at the goal (or closest reached cell).
    pub steps: Vec<PathNode>,
    pub reached_goal: bool,
    pub expansions: u32,
}

/// Reusable zero-float bounded integer octile A* solver (`10/14` cost) for short-range
/// single-unit micro (`<= 16` cells). Uses stamp-generation scratch tables for `O(1)` reset.
#[derive(Clone, Debug)]
pub struct BoundedAStar {
    seen_stamp: Vec<u32>,
    closed_stamp: Vec<u32>,
    g_score: Vec<u32>,
    came_from: Vec<u32>,
    stamp: u32,
    open: BinaryHeap<Reverse<(u32, u32, u32)>>,
}

impl Default for BoundedAStar {
    fn default() -> Self {
        Self::new()
    }
}

impl BoundedAStar {
    /// Default short-range micro radius (`16` cells).
    pub const DEFAULT_MAX_RANGE_CELLS: u32 = 16;
    /// Default node expansion budget for short-range micro.
    pub const DEFAULT_MAX_EXPANSIONS: u32 = 512;

    pub fn new() -> Self {
        Self {
            seen_stamp: vec![0u32; DUAL_STATES],
            closed_stamp: vec![0u32; DUAL_STATES],
            g_score: vec![u32::MAX; DUAL_STATES],
            came_from: vec![u32::MAX; DUAL_STATES],
            stamp: 1,
            open: BinaryHeap::with_capacity(512),
        }
    }

    fn next_stamp(&mut self) -> u32 {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen_stamp.fill(0);
            self.closed_stamp.fill(0);
            self.stamp = 1;
        }
        self.stamp
    }

    /// Finds a deterministic short-range dual-layer path from `(start, start_on_bridge)`
    /// to `(goal, goal_on_bridge)` using `10/14` integer octile A*.
    ///
    /// When the requested goal cell is statically impassable (e.g., building footprint, water,
    /// cliff), automatically targets the closest passable Chebyshev perimeter ring (`r = 1..=8`).
    #[allow(clippy::too_many_arguments)]
    pub fn find_path(
        &mut self,
        grid: &PassabilityGrid,
        start: CellCoord,
        start_on_bridge: bool,
        goal: CellCoord,
        goal_on_bridge: bool,
        zone: MovementZone,
        avoid_occupied: bool,
        max_expansions: u32,
    ) -> AStarPath {
        self.find_path_with_occupancy(
            grid,
            start,
            start_on_bridge,
            goal,
            goal_on_bridge,
            zone,
            avoid_occupied,
            max_expansions,
            |c, b| grid.is_vehicle_or_building_occupied(c, b),
        )
    }

    /// Variant of [`Self::find_path`] accepting a custom dynamic occupancy predicate so callers
    /// keeping rollback-fast external cell reservations avoid mutating `PassabilityGrid`.
    #[allow(clippy::too_many_arguments)]
    pub fn find_path_with_occupancy<F>(
        &mut self,
        grid: &PassabilityGrid,
        start: CellCoord,
        start_on_bridge: bool,
        goal: CellCoord,
        goal_on_bridge: bool,
        zone: MovementZone,
        avoid_occupied: bool,
        max_expansions: u32,
        is_occupied: F,
    ) -> AStarPath
    where
        F: Fn(CellCoord, bool) -> bool,
    {
        let Some(start_idx) = grid.cell_index(start) else {
            return AStarPath {
                steps: Vec::new(),
                reached_goal: false,
                expansions: 0,
            };
        };

        let mut goal_seeds = Vec::new();
        collect_goal_seed_states(grid, goal, goal_on_bridge, zone, &mut goal_seeds);
        if goal_seeds.is_empty() {
            return AStarPath {
                steps: Vec::new(),
                reached_goal: false,
                expansions: 0,
            };
        }

        let start_state = pack_state(start_idx, start_on_bridge);
        if goal_seeds.contains(&start_state) {
            return AStarPath {
                steps: Vec::new(),
                reached_goal: true,
                expansions: 0,
            };
        }

        let multi_seed = goal_seeds.len() > 1;
        let stamp = self.next_stamp();
        self.open.clear();

        let start_h = octile_heuristic(start, goal);
        self.seen_stamp[start_state as usize] = stamp;
        self.g_score[start_state as usize] = 0;
        self.came_from[start_state as usize] = u32::MAX;
        self.open.push(Reverse((start_h, start_h, start_state)));

        let mut expansions = 0u32;
        let mut best_state = start_state;
        let mut best_h = start_h;
        let mut reached_goal = false;
        let limit = max_expansions.max(1);

        while let Some(Reverse((_f, _h, cur_state))) = self.open.pop() {
            let cur_u = cur_state as usize;
            if self.closed_stamp[cur_u] == stamp {
                continue;
            }
            self.closed_stamp[cur_u] = stamp;

            let (cur_idx, cur_bridge) = unpack_state(cur_state);
            let cur_cell = PassabilityGrid::cell_from_index(cur_idx);

            if goal_seeds.contains(&cur_state)
                && (!avoid_occupied || !multi_seed || !is_occupied(cur_cell, cur_bridge))
            {
                best_state = cur_state;
                reached_goal = true;
                break;
            }

            expansions += 1;
            if expansions >= limit {
                break;
            }

            let cur_g = self.g_score[cur_u];

            for &(dx, dy, base_step, _) in &DIRS8 {
                let next_cell = CellCoord::new(cur_cell.x + dx, cur_cell.y + dy);
                let Some(next_bridge) = grid.can_step(cur_cell, cur_bridge, next_cell, zone) else {
                    continue;
                };
                let Some(next_idx) = grid.cell_index(next_cell) else {
                    continue;
                };
                let next_state = pack_state(next_idx, next_bridge);
                let next_u = next_state as usize;
                if self.closed_stamp[next_u] == stamp {
                    continue;
                }

                let terrain_mult = (grid.move_cost_at(next_cell, next_bridge) as u32).clamp(1, 4);
                let is_single_goal = !multi_seed && goal_seeds[0] == next_state;
                let occupied_penalty =
                    if avoid_occupied && !is_single_goal && is_occupied(next_cell, next_bridge) {
                        80
                    } else {
                        0
                    };
                let tentative_g = cur_g
                    .saturating_add((base_step as u32) * terrain_mult)
                    .saturating_add(occupied_penalty);

                let prev_g = if self.seen_stamp[next_u] == stamp {
                    self.g_score[next_u]
                } else {
                    u32::MAX
                };
                if tentative_g < prev_g {
                    self.seen_stamp[next_u] = stamp;
                    self.g_score[next_u] = tentative_g;
                    self.came_from[next_u] = cur_state;
                    let h = octile_heuristic(next_cell, goal);
                    if h < best_h && (!avoid_occupied || !is_occupied(next_cell, next_bridge)) {
                        best_h = h;
                        best_state = next_state;
                    }
                    self.open
                        .push(Reverse((tentative_g.saturating_add(h), h, next_state)));
                }
            }
        }

        let mut steps = Vec::new();
        let mut trace = best_state;
        let mut guard = 0usize;
        while trace != start_state && trace != u32::MAX && guard < 1024 {
            let (idx, on_bridge) = unpack_state(trace);
            steps.push(PathNode {
                cell: PassabilityGrid::cell_from_index(idx),
                on_bridge,
            });
            trace = self.came_from[trace as usize];
            guard += 1;
        }
        steps.reverse();

        AStarPath {
            steps,
            reached_goal,
            expansions,
        }
    }
}

/// 256-node HPA* `16x16` macro-chunk connectivity graph cached per `(MovementZone, topology_epoch)`.
#[derive(Clone, Debug)]
pub struct HpaMacroGraph {
    epoch: u32,
    portals: [[u8; NUM_CHUNKS]; MovementZone::COUNT],
}

impl Default for HpaMacroGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl HpaMacroGraph {
    pub fn new() -> Self {
        Self {
            epoch: 0,
            portals: [[0u8; NUM_CHUNKS]; MovementZone::COUNT],
        }
    }

    /// Rebuilds the 256-node border portal graph whenever `grid.topology_epoch()` changes.
    pub fn sync_with_grid(&mut self, grid: &PassabilityGrid) {
        if self.epoch == grid.topology_epoch() {
            return;
        }
        let max_cx = usize::from(grid.width())
            .div_ceil(CHUNK_DIM)
            .min(CHUNKS_PER_AXIS);
        let max_cy = usize::from(grid.height())
            .div_ceil(CHUNK_DIM)
            .min(CHUNKS_PER_AXIS);

        for zone in MovementZone::ALL {
            let z = zone.as_index();
            self.portals[z].fill(0);

            for cy in 0..max_cy {
                for cx in 0..max_cx {
                    let cid = (cy << 4) | cx;
                    let mut edges = 0u8;

                    if cx + 1 < max_cx {
                        let bx = (cx * CHUNK_DIM + (CHUNK_DIM - 1)) as i16;
                        for dy in 0..CHUNK_DIM {
                            let y = (cy * CHUNK_DIM + dy) as i16;
                            if Self::cells_connected(
                                grid,
                                CellCoord::new(bx, y),
                                CellCoord::new(bx + 1, y),
                                zone,
                            ) {
                                edges |= 1 << 0;
                                break;
                            }
                        }
                    }
                    if cy + 1 < max_cy {
                        let by = (cy * CHUNK_DIM + (CHUNK_DIM - 1)) as i16;
                        for dx in 0..CHUNK_DIM {
                            let x = (cx * CHUNK_DIM + dx) as i16;
                            if Self::cells_connected(
                                grid,
                                CellCoord::new(x, by),
                                CellCoord::new(x, by + 1),
                                zone,
                            ) {
                                edges |= 1 << 1;
                                break;
                            }
                        }
                    }
                    if cx > 0 {
                        let bx = (cx * CHUNK_DIM) as i16;
                        for dy in 0..CHUNK_DIM {
                            let y = (cy * CHUNK_DIM + dy) as i16;
                            if Self::cells_connected(
                                grid,
                                CellCoord::new(bx, y),
                                CellCoord::new(bx - 1, y),
                                zone,
                            ) {
                                edges |= 1 << 2;
                                break;
                            }
                        }
                    }
                    if cy > 0 {
                        let by = (cy * CHUNK_DIM) as i16;
                        for dx in 0..CHUNK_DIM {
                            let x = (cx * CHUNK_DIM + dx) as i16;
                            if Self::cells_connected(
                                grid,
                                CellCoord::new(x, by),
                                CellCoord::new(x, by - 1),
                                zone,
                            ) {
                                edges |= 1 << 3;
                                break;
                            }
                        }
                    }
                    self.portals[z][cid] = edges;
                }
            }
        }
        self.epoch = grid.topology_epoch();
    }

    #[inline]
    fn cells_connected(
        grid: &PassabilityGrid,
        a: CellCoord,
        b: CellCoord,
        zone: MovementZone,
    ) -> bool {
        grid.can_step(a, false, b, zone).is_some() || grid.can_step(a, true, b, zone).is_some()
    }

    /// Computes a macro-chunk corridor bitmask connecting `start` and `goal` for `zone`.
    pub fn macro_corridor(
        &mut self,
        grid: &PassabilityGrid,
        start: CellCoord,
        goal: CellCoord,
        zone: MovementZone,
    ) -> Option<MacroBitset> {
        self.sync_with_grid(grid);
        if !grid.in_bounds(start) || !grid.in_bounds(goal) {
            return None;
        }
        let start_chunk = (((start.y as usize) >> 4) << 4) | ((start.x as usize) >> 4);
        let goal_chunk = (((goal.y as usize) >> 4) << 4) | ((goal.x as usize) >> 4);
        if start_chunk == goal_chunk {
            let mut b = MacroBitset::empty();
            b.set(start_chunk);
            return Some(b);
        }

        let portals = &self.portals[zone.as_index()];
        let mut g = [u16::MAX; NUM_CHUNKS];
        let mut f = [u16::MAX; NUM_CHUNKS];
        let mut parent = [u16::MAX; NUM_CHUNKS];
        let mut visited = [false; NUM_CHUNKS];

        let gx = (goal_chunk & 15) as i32;
        let gy = (goal_chunk >> 4) as i32;
        g[start_chunk] = 0;
        f[start_chunk] = ((start_chunk & 15) as i32 - gx).unsigned_abs() as u16
            + ((start_chunk >> 4) as i32 - gy).unsigned_abs() as u16;

        let mut reached = false;
        for _ in 0..NUM_CHUNKS {
            let mut best = usize::MAX;
            let mut best_f = u16::MAX;
            for i in 0..NUM_CHUNKS {
                if !visited[i] && f[i] < best_f {
                    best_f = f[i];
                    best = i;
                }
            }
            if best == usize::MAX {
                break;
            }
            if best == goal_chunk {
                reached = true;
                break;
            }
            visited[best] = true;
            let edges = portals[best];
            let next_g = g[best].saturating_add(1);
            let neighbors = [
                ((edges & 1) != 0, best + 1),
                ((edges & 2) != 0, best + 16),
                ((edges & 4) != 0, best.wrapping_sub(1)),
                ((edges & 8) != 0, best.wrapping_sub(16)),
            ];
            for (ok, nb) in neighbors {
                if !ok || nb >= NUM_CHUNKS || visited[nb] {
                    continue;
                }
                if next_g < g[nb] {
                    g[nb] = next_g;
                    parent[nb] = best as u16;
                    let nx = (nb & 15) as i32;
                    let ny = (nb >> 4) as i32;
                    let h = (nx - gx).unsigned_abs() as u16 + (ny - gy).unsigned_abs() as u16;
                    f[nb] = next_g.saturating_add(h);
                }
            }
        }

        if !reached {
            return None;
        }
        let mut corridor = MacroBitset::empty();
        let mut cur = goal_chunk;
        while cur < NUM_CHUNKS {
            corridor.set(cur);
            if cur == start_chunk {
                break;
            }
            cur = parent[cur] as usize;
        }
        Some(corridor)
    }
}

/// Cache key uniquely identifying a multi-unit Flow-Field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FlowFieldKey {
    pub dest_cell: CellCoord,
    pub move_zone: MovementZone,
    pub dest_on_bridge: bool,
    pub topology_epoch: u32,
}

impl Ord for FlowFieldKey {
    #[inline]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        (
            self.topology_epoch,
            self.move_zone,
            self.dest_on_bridge,
            self.dest_cell.y,
            self.dest_cell.x,
        )
            .cmp(&(
                other.topology_epoch,
                other.move_zone,
                other.dest_on_bridge,
                other.dest_cell.y,
                other.dest_cell.x,
            ))
    }
}

impl PartialOrd for FlowFieldKey {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// `64 KiB` (`1 B/cell`) 8-direction vector field for `O(1)` steering of arbitrarily many units.
#[derive(Clone, Debug)]
pub struct FlowField {
    pub key: FlowFieldKey,
    /// Ground-layer direction table (`65,536` bytes = exact `64 KiB`, `0..=7` into `DIRS8`,
    /// `254` = reached, `255` = unreachable).
    ground_dirs: Vec<u8>,
    /// Compact sorted `(packed_cell_idx, dir_byte)` table for elevated bridge deck cells.
    bridge_dirs: Vec<(u16, u8)>,
}

/// Concrete single-cell steering decision returned by [`FlowField::sample_step`] or [`PathfindingEngine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SteeringStep {
    pub next_cell: CellCoord,
    pub next_on_bridge: bool,
    pub facing: Dir256,
}

impl FlowField {
    /// Size in bytes of the ground vector grid (`65,536` = exact `64 KiB`).
    #[inline(always)]
    pub fn ground_grid_bytes(&self) -> usize {
        self.ground_dirs.len()
    }

    /// Samples the `1 B` direction code (`0..=7`, `FLOW_REACHED`, or `FLOW_UNREACHABLE`) in `O(1)`.
    #[inline]
    pub fn sample_dir(&self, cell: CellCoord, on_bridge: bool) -> u8 {
        if cell.x < 0
            || cell.y < 0
            || (cell.x as usize) >= MAX_MAP_DIM
            || (cell.y as usize) >= MAX_MAP_DIM
        {
            return FLOW_UNREACHABLE;
        }
        let idx = ((cell.y as usize) << 8) | (cell.x as usize);
        if !on_bridge {
            self.ground_dirs[idx]
        } else {
            let key = idx as u16;
            match self.bridge_dirs.binary_search_by_key(&key, |&(k, _)| k) {
                Ok(pos) => self.bridge_dirs[pos].1,
                Err(_) => FLOW_UNREACHABLE,
            }
        }
    }

    /// Resolves the next dual-layer cell and heading from `(cell, on_bridge)` in `O(1)`.
    #[inline]
    pub fn sample_step(
        &self,
        cell: CellCoord,
        on_bridge: bool,
        grid: &PassabilityGrid,
    ) -> Option<SteeringStep> {
        let code = self.sample_dir(cell, on_bridge);
        if code >= 8 {
            return None;
        }
        let (dx, dy, _, facing) = DIRS8[code as usize];
        let next_cell = CellCoord::new(cell.x + dx, cell.y + dy);
        let next_on_bridge = grid.can_step(cell, on_bridge, next_cell, self.key.move_zone)?;
        Some(SteeringStep {
            next_cell,
            next_on_bridge,
            facing,
        })
    }
}

#[derive(Clone, Debug)]
struct CacheEntry {
    field: FlowField,
    last_used: u64,
}

/// Deterministic LRU cache of `64 KiB` multi-unit Flow-Fields keyed by
/// `(dest_cell, move_zone, dest_on_bridge, topology_epoch)`.
#[derive(Clone, Debug)]
pub struct FlowFieldCache {
    max_entries: usize,
    clock: u64,
    entries: BTreeMap<FlowFieldKey, CacheEntry>,
    /// Reusable dual-layer integration distance scratch buffer (`131,072 * 2 B`).
    dist_scratch: Vec<u16>,
    /// Reusable flat dual-layer BFS queue (`131,072 * 4 B`).
    queue_scratch: Vec<u32>,
    cache_hits: u64,
    cache_misses: u64,
}

impl Default for FlowFieldCache {
    fn default() -> Self {
        Self::new(32)
    }
}

impl FlowFieldCache {
    /// Creates an LRU Flow-Field cache holding up to `max_entries` cached fields (minimum `1`).
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            clock: 0,
            entries: BTreeMap::new(),
            dist_scratch: vec![u16::MAX; DUAL_STATES],
            queue_scratch: vec![0u32; DUAL_STATES],
            cache_hits: 0,
            cache_misses: 0,
        }
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline(always)]
    pub fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    #[inline(always)]
    pub fn cache_misses(&self) -> u64 {
        self.cache_misses
    }

    /// Removes all cached fields from superseded topology epochs.
    pub fn purge_stale_epochs(&mut self, current_epoch: u32) {
        self.entries
            .retain(|k, _| k.topology_epoch == current_epoch);
    }

    /// Clears the entire Flow-Field cache.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Retrieves a cached Flow-Field or builds and inserts it, evicting the LRU entry when full.
    pub fn get_or_build(
        &mut self,
        grid: &PassabilityGrid,
        dest_cell: CellCoord,
        move_zone: MovementZone,
        dest_on_bridge: bool,
    ) -> &FlowField {
        let key = FlowFieldKey {
            dest_cell,
            move_zone,
            dest_on_bridge,
            topology_epoch: grid.topology_epoch(),
        };
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;

        if self.entries.contains_key(&key) {
            self.cache_hits += 1;
            let entry = self.entries.entry(key).and_modify(|slot| {
                slot.last_used = now;
            });
            return &entry
                .or_insert_with(|| CacheEntry {
                    field: FlowField {
                        key,
                        ground_dirs: Vec::new(),
                        bridge_dirs: Vec::new(),
                    },
                    last_used: now,
                })
                .field;
        }

        self.cache_misses += 1;
        if self.entries.len() >= self.max_entries {
            self.evict_lru();
        }
        let field =
            Self::build_flow_field(&mut self.dist_scratch, &mut self.queue_scratch, grid, key);
        let slot = self.entries.entry(key).or_insert(CacheEntry {
            field,
            last_used: now,
        });
        &slot.field
    }

    fn evict_lru(&mut self) {
        let mut oldest_key: Option<FlowFieldKey> = None;
        let mut oldest_clock = u64::MAX;
        for (&k, entry) in &self.entries {
            if entry.last_used < oldest_clock {
                oldest_clock = entry.last_used;
                oldest_key = Some(k);
            }
        }
        if let Some(k) = oldest_key {
            self.entries.remove(&k);
        }
    }

    fn build_flow_field(
        dist: &mut [u16],
        queue: &mut [u32],
        grid: &PassabilityGrid,
        key: FlowFieldKey,
    ) -> FlowField {
        dist.fill(u16::MAX);
        let mut head = 0usize;
        let mut tail = 0usize;

        let zone = key.move_zone;
        let mut seeds = Vec::new();
        collect_goal_seed_states(grid, key.dest_cell, key.dest_on_bridge, zone, &mut seeds);
        for seed_state in seeds {
            if dist[seed_state as usize] == u16::MAX {
                dist[seed_state as usize] = 0;
                queue[tail] = seed_state;
                tail += 1;
            }
        }

        // Cardinal 4-connected reverse BFS over dual-layer passability bitboards.
        // Reverse edges are exact inverses of `PassabilityGrid::can_step`!
        const CARDINAL: [(i16, i16); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut bridge_cells: Vec<u16> = Vec::new();

        while head < tail {
            let cur_state = queue[head];
            head += 1;
            let cur_d = dist[cur_state as usize];
            let next_d = cur_d.saturating_add(1);
            let (cur_idx, cur_bridge) = unpack_state(cur_state);
            let cur_cell = PassabilityGrid::cell_from_index(cur_idx);
            if cur_bridge {
                bridge_cells.push(cur_idx as u16);
            }

            let cur_bk = grid.bridge_kind_at(cur_cell);
            for &(dx, dy) in &CARDINAL {
                let nb_cell = CellCoord::new(cur_cell.x + dx, cur_cell.y + dy);
                let Some(nb_idx) = grid.cell_index(nb_cell) else {
                    continue;
                };

                // Candidate predecessor on ground layer (false):
                if grid.can_step(nb_cell, false, cur_cell, zone) == Some(cur_bridge) {
                    let nb_state = pack_state(nb_idx, false);
                    if dist[nb_state as usize] == u16::MAX {
                        dist[nb_state as usize] = next_d;
                        queue[tail] = nb_state;
                        tail += 1;
                    }
                }

                // Candidate predecessor on bridge layer (true) when cur is a Deck or Ramp:
                if zone != MovementZone::Air
                    && !matches!(cur_bk, BridgeKind::None)
                    && grid.bridge_kind_at(nb_cell) == BridgeKind::Deck
                    && grid.is_bridge_intact(nb_cell)
                    && grid.can_step(nb_cell, true, cur_cell, zone) == Some(cur_bridge)
                {
                    let nb_state = pack_state(nb_idx, true);
                    if dist[nb_state as usize] == u16::MAX {
                        dist[nb_state as usize] = next_d;
                        queue[tail] = nb_state;
                        tail += 1;
                    }
                }
            }
        }

        // Derive 64 KiB ground vector field (`1 B/cell`) using exact 8-way `can_step` checks.
        let mut ground_dirs = vec![FLOW_UNREACHABLE; MAX_MAP_CELLS];
        let w = usize::from(grid.width());
        let h = usize::from(grid.height());

        for y in 0..h {
            let row = y << 8;
            for x in 0..w {
                let idx = row | x;
                let my_d = dist[idx];
                if my_d == u16::MAX {
                    continue;
                }
                if my_d == 0 {
                    ground_dirs[idx] = FLOW_REACHED;
                    continue;
                }
                let cell = CellCoord::new(x as i16, y as i16);
                let mut best_d = my_d;
                let mut best_dir = FLOW_UNREACHABLE;
                for (dir_idx, &(dx, dy, _, _)) in DIRS8.iter().enumerate() {
                    let nb = CellCoord::new(cell.x + dx, cell.y + dy);
                    let Some(nb_bridge) = grid.can_step(cell, false, nb, zone) else {
                        continue;
                    };
                    if let Some(nb_idx) = grid.cell_index(nb) {
                        let nb_d = dist[pack_state(nb_idx, nb_bridge) as usize];
                        if nb_d < best_d {
                            best_d = nb_d;
                            best_dir = dir_idx as u8;
                        }
                    }
                }
                ground_dirs[idx] = best_dir;
            }
        }

        // Derive compact sorted bridge-deck vector entries.
        bridge_cells.sort_unstable();
        bridge_cells.dedup();
        let mut bridge_dirs = Vec::with_capacity(bridge_cells.len());
        for idx16 in bridge_cells {
            let idx = idx16 as usize;
            let state = pack_state(idx, true);
            let my_d = dist[state as usize];
            if my_d == 0 {
                bridge_dirs.push((idx16, FLOW_REACHED));
                continue;
            }
            let cell = PassabilityGrid::cell_from_index(idx);
            let mut best_d = my_d;
            let mut best_dir = FLOW_UNREACHABLE;
            for (dir_idx, &(dx, dy, _, _)) in DIRS8.iter().enumerate() {
                let nb = CellCoord::new(cell.x + dx, cell.y + dy);
                let Some(nb_bridge) = grid.can_step(cell, true, nb, zone) else {
                    continue;
                };
                if let Some(nb_idx) = grid.cell_index(nb) {
                    let nb_d = dist[pack_state(nb_idx, nb_bridge) as usize];
                    if nb_d < best_d {
                        best_d = nb_d;
                        best_dir = dir_idx as u8;
                    }
                }
            }
            bridge_dirs.push((idx16, best_dir));
        }

        FlowField {
            key,
            ground_dirs,
            bridge_dirs,
        }
    }
}

/// Unified pathfinding facade combining short-range integer octile A*, HPA* macro graph,
/// and LRU-cached multi-unit Flow-Fields.
#[derive(Clone, Debug)]
pub struct PathfindingEngine {
    pub astar: BoundedAStar,
    pub macro_graph: HpaMacroGraph,
    pub flow_cache: FlowFieldCache,
}

impl Default for PathfindingEngine {
    fn default() -> Self {
        Self::new(32)
    }
}

impl PathfindingEngine {
    pub fn new(flow_cache_capacity: usize) -> Self {
        Self {
            astar: BoundedAStar::new(),
            macro_graph: HpaMacroGraph::new(),
            flow_cache: FlowFieldCache::new(flow_cache_capacity),
        }
    }

    /// Computes the next deterministic steering step for a unit, automatically selecting:
    /// - Bounded integer octile A* for single-unit short-range micro (`group_size <= 1` and
    ///   Chebyshev distance `<= 16` cells)
    /// - Cached `64 KiB` Flow-Field for group movement or long-range navigation (`O(1)` lookup!).
    #[allow(clippy::too_many_arguments)]
    pub fn steer_unit(
        &mut self,
        grid: &PassabilityGrid,
        start: CellCoord,
        start_on_bridge: bool,
        dest: CellCoord,
        dest_on_bridge: bool,
        zone: MovementZone,
        group_size: usize,
        avoid_occupied: bool,
    ) -> Option<SteeringStep> {
        if start == dest && start_on_bridge == dest_on_bridge {
            return None;
        }
        let dist = chebyshev_distance(start, dest);
        if group_size <= 1 && dist <= BoundedAStar::DEFAULT_MAX_RANGE_CELLS {
            let path = self.astar.find_path(
                grid,
                start,
                start_on_bridge,
                dest,
                dest_on_bridge,
                zone,
                avoid_occupied,
                BoundedAStar::DEFAULT_MAX_EXPANSIONS,
            );
            if path.reached_goal {
                let first = path.steps.first()?;
                let dx = first.cell.x - start.x;
                let dy = first.cell.y - start.y;
                let facing = dir_from_delta(dx, dy);
                return Some(SteeringStep {
                    next_cell: first.cell,
                    next_on_bridge: first.on_bridge,
                    facing,
                });
            }
            if path.expansions < BoundedAStar::DEFAULT_MAX_EXPANSIONS {
                let first = path.steps.first()?;
                let dx = first.cell.x - start.x;
                let dy = first.cell.y - start.y;
                let facing = dir_from_delta(dx, dy);
                return Some(SteeringStep {
                    next_cell: first.cell,
                    next_on_bridge: first.on_bridge,
                    facing,
                });
            }
            // Budget exhausted on a long river/wall detour -> fall through to full FlowField!
        }

        let ff = self
            .flow_cache
            .get_or_build(grid, dest, zone, dest_on_bridge);
        ff.sample_step(start, start_on_bridge, grid)
    }

    /// Returns `true` if `(cell, on_bridge)` is already a `FLOW_REACHED` destination or
    /// closest-perimeter cell for `(dest, dest_on_bridge, zone)`.
    pub fn is_at_flow_goal(
        &mut self,
        grid: &PassabilityGrid,
        cell: CellCoord,
        on_bridge: bool,
        dest: CellCoord,
        dest_on_bridge: bool,
        zone: MovementZone,
    ) -> bool {
        let ff = self
            .flow_cache
            .get_or_build(grid, dest, zone, dest_on_bridge);
        ff.sample_dir(cell, on_bridge) == FLOW_REACHED
    }

    /// Traces up to `max_steps` cells along the cached flow field to compute a local detour target
    /// across chokepoints and bridge approaches without letting bounded A* wander into dead-ends.
    #[allow(clippy::too_many_arguments)]
    pub fn trace_flow_waypoint(
        &mut self,
        grid: &PassabilityGrid,
        start: CellCoord,
        start_on_bridge: bool,
        dest: CellCoord,
        dest_on_bridge: bool,
        zone: MovementZone,
        max_steps: usize,
    ) -> Option<PathNode> {
        let ff = self
            .flow_cache
            .get_or_build(grid, dest, zone, dest_on_bridge);
        let start_dir = ff.sample_dir(start, start_on_bridge);
        if start_dir == FLOW_UNREACHABLE {
            return None;
        }
        let mut cur = start;
        let mut cur_bridge = start_on_bridge;
        for _ in 0..max_steps.max(1) {
            let Some(step) = ff.sample_step(cur, cur_bridge, grid) else {
                break;
            };
            cur = step.next_cell;
            cur_bridge = step.next_on_bridge;
        }
        Some(PathNode {
            cell: cur,
            on_bridge: cur_bridge,
        })
    }

    /// Returns the elevation layer enum for a cell on `on_bridge`.
    #[inline(always)]
    pub const fn layer(on_bridge: bool) -> ElevationLayer {
        ElevationLayer::from_on_bridge(on_bridge)
    }
}

#[inline]
const fn dir_from_delta(dx: i16, dy: i16) -> Dir256 {
    match (dx.signum(), dy.signum()) {
        (1, 0) => Dir256::new(0),
        (1, 1) => Dir256::new(32),
        (0, 1) => Dir256::new(64),
        (-1, 1) => Dir256::new(96),
        (-1, 0) => Dir256::new(128),
        (-1, -1) => Dir256::new(160),
        (0, -1) => Dir256::new(192),
        (1, -1) => Dir256::new(224),
        _ => Dir256::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use ra_core::GenerationalId;

    use super::*;
    use crate::grid::TerrainKind;

    fn build_bridge_battlefield() -> PassabilityGrid {
        let mut grid = PassabilityGrid::new(64, 64);
        // Horizontal river across y = 30..=33
        for y in 30..=33i16 {
            for x in 0..64i16 {
                grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
            }
        }
        // Bridge 1 at x = 20..=21 (ramps at y=29 and y=34, decks at y=30..=33)
        for x in 20..=21i16 {
            grid.set_terrain(CellCoord::new(x, 29), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(x, 34), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(x, 29), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(x, 34), BridgeKind::Ramp);
            for y in 30..=33i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }
        // Bridge 2 at x = 48..=49
        for x in 48..=49i16 {
            grid.set_terrain(CellCoord::new(x, 29), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(x, 34), TerrainKind::Road, 0);
            grid.set_bridge(CellCoord::new(x, 29), BridgeKind::Ramp);
            grid.set_bridge(CellCoord::new(x, 34), BridgeKind::Ramp);
            for y in 30..=33i16 {
                grid.set_bridge(CellCoord::new(x, y), BridgeKind::Deck);
            }
        }
        grid
    }

    #[test]
    fn bounded_astar_crosses_bridge_and_avoids_obstacles() {
        let mut grid = build_bridge_battlefield();
        let mut astar = BoundedAStar::new();

        // Short-range single tank crossing bridge 1 (distance 10 cells <= 16)
        let start = CellCoord::new(20, 26);
        let goal = CellCoord::new(20, 36);
        let path = astar.find_path(
            &grid,
            start,
            false,
            goal,
            false,
            MovementZone::Ground,
            true,
            512,
        );
        assert!(path.reached_goal);
        assert!(path.steps.iter().any(|n| n.on_bridge));
        assert_eq!(path.steps.last().map(|n| n.cell), Some(goal));
        assert_eq!(path.steps.last().map(|n| n.on_bridge), Some(false));

        // Parked vehicle on a narrow road forces micro detour when avoid_occupied = true.
        assert!(grid.try_reserve_cell(CellCoord::new(20, 27), false, GenerationalId::new(1, 1)));
        let detour = astar.find_path(
            &grid,
            start,
            false,
            goal,
            false,
            MovementZone::Ground,
            true,
            512,
        );
        assert!(detour.reached_goal);
        assert!(!detour
            .steps
            .iter()
            .any(|n| n.cell == CellCoord::new(20, 27) && !n.on_bridge));
    }

    #[test]
    fn flow_field_cache_steers_2000_tanks_and_invalidates_on_bridge_destruction() {
        let mut grid = build_bridge_battlefield();
        let mut engine = PathfindingEngine::new(2);
        let dest = CellCoord::new(20, 50);

        // Verify HPA* macro corridor exists across the river.
        let corridor = engine.macro_graph.macro_corridor(
            &grid,
            CellCoord::new(10, 10),
            dest,
            MovementZone::Ground,
        );
        assert!(corridor.is_some());

        // Steer 2,000 tanks to the same destination -> 1 cache miss + 1,999 cache hits!
        for i in 0..2000usize {
            let sx = (4 + (i % 56)) as i16;
            let sy = (4 + ((i / 56) % 24)) as i16;
            let step = engine.steer_unit(
                &grid,
                CellCoord::new(sx, sy),
                false,
                dest,
                false,
                MovementZone::Ground,
                2000,
                false,
            );
            assert!(step.is_some());
        }
        assert_eq!(engine.flow_cache.cache_misses(), 1);
        assert_eq!(engine.flow_cache.cache_hits(), 1999);

        // Verify exact 64 KiB ground direction table & full end-to-end bridge walk.
        let ff = engine
            .flow_cache
            .get_or_build(&grid, dest, MovementZone::Ground, false);
        assert_eq!(ff.ground_grid_bytes(), 65_536);

        let mut cur = CellCoord::new(12, 18);
        let mut on_bridge = false;
        let mut crossed_bridge = false;
        for _ in 0..200 {
            if cur == dest && !on_bridge {
                break;
            }
            let Some(step) = ff.sample_step(cur, on_bridge, &grid) else {
                panic!("tank stranded at {cur:?} on_bridge={on_bridge}");
            };
            cur = step.next_cell;
            on_bridge = step.next_on_bridge;
            if on_bridge {
                crossed_bridge = true;
            }
        }
        assert_eq!(cur, dest);
        assert!(crossed_bridge);

        // Destroy Bridge 1 -> topology_epoch increments -> FlowField automatically rebuilds and
        // routes tanks across Bridge 2 (x = 48..=49)!
        for x in 20..=21i16 {
            assert!(grid.destroy_bridge_cell(CellCoord::new(x, 31)));
        }
        let ff2 = engine
            .flow_cache
            .get_or_build(&grid, dest, MovementZone::Ground, false);
        assert_eq!(ff2.key.topology_epoch, grid.topology_epoch());

        let mut cur2 = CellCoord::new(20, 25);
        let mut on_bridge2 = false;
        let mut used_bridge2 = false;
        for _ in 0..300 {
            if cur2 == dest && !on_bridge2 {
                break;
            }
            let Some(step) = ff2.sample_step(cur2, on_bridge2, &grid) else {
                panic!("rerouted tank stranded at {cur2:?} on_bridge={on_bridge2}");
            };
            cur2 = step.next_cell;
            on_bridge2 = step.next_on_bridge;
            if on_bridge2 && cur2.x >= 48 {
                used_bridge2 = true;
            }
        }
        assert_eq!(cur2, dest);
        assert!(used_bridge2);

        // LRU eviction honors max_entries = 2.
        let _ = engine.flow_cache.get_or_build(
            &grid,
            CellCoord::new(5, 5),
            MovementZone::Ground,
            false,
        );
        let _ = engine.flow_cache.get_or_build(
            &grid,
            CellCoord::new(55, 55),
            MovementZone::Ground,
            false,
        );
        assert_eq!(engine.flow_cache.len(), 2);
    }

    #[test]
    fn flow_field_and_astar_converge_to_impassable_building_water_cliff_and_bridge_deck() {
        let mut grid = build_bridge_battlefield();
        // Place a 4x4 enemy Construction Yard south of the river at (42..=45, 42..=45).
        assert!(grid.place_building(CellCoord::new(42, 42), 4, 4, GenerationalId::new(10, 1)));
        // Place a cliff landmark north of the river.
        grid.set_terrain(CellCoord::new(10, 10), TerrainKind::Cliff, 2);

        let mut engine = PathfindingEngine::new(8);
        let cy_interior = CellCoord::new(43, 43);
        assert!(!grid.is_passable(cy_interior, MovementZone::Ground, false));

        // 1. FlowField to impassable 4x4 CY interior routes across bridge onto outer perimeter!
        let ff = engine
            .flow_cache
            .get_or_build(&grid, cy_interior, MovementZone::Ground, false);
        let mut cur = CellCoord::new(18, 22);
        let mut on_bridge = false;
        let mut crossed_bridge = false;
        for _ in 0..250 {
            if ff.sample_dir(cur, on_bridge) == FLOW_REACHED {
                break;
            }
            let Some(step) = ff.sample_step(cur, on_bridge, &grid) else {
                panic!("unit stranded at {cur:?} on_bridge={on_bridge}");
            };
            cur = step.next_cell;
            on_bridge = step.next_on_bridge;
            if on_bridge {
                crossed_bridge = true;
            }
        }
        assert!(crossed_bridge);
        assert_eq!(ff.sample_dir(cur, on_bridge), FLOW_REACHED);
        assert!(chebyshev_distance(cur, cy_interior) <= 2);

        // 2. FlowField to mid-river water tile converges to shoreline instead of FLOW_UNREACHABLE.
        let water_goal = CellCoord::new(30, 31);
        let ff_water =
            engine
                .flow_cache
                .get_or_build(&grid, water_goal, MovementZone::Ground, false);
        assert_ne!(
            ff_water.sample_dir(CellCoord::new(30, 25), false),
            FLOW_UNREACHABLE
        );

        // 3. FlowField to cliff tile converges to adjacent clear ring.
        let cliff_goal = CellCoord::new(10, 10);
        let ff_cliff =
            engine
                .flow_cache
                .get_or_build(&grid, cliff_goal, MovementZone::Ground, false);
        assert_ne!(
            ff_cliff.sample_dir(CellCoord::new(15, 15), false),
            FLOW_UNREACHABLE
        );

        // 4. Clicking an intact bridge deck with `dest_on_bridge = false` routes onto deck layer.
        let deck_goal = CellCoord::new(20, 31);
        let astar_deck = engine.astar.find_path(
            &grid,
            CellCoord::new(20, 27),
            false,
            deck_goal,
            false,
            MovementZone::Ground,
            false,
            256,
        );
        assert!(astar_deck.reached_goal);
        assert_eq!(
            astar_deck.steps.last(),
            Some(&PathNode {
                cell: deck_goal,
                on_bridge: true,
            })
        );

        // 5. BoundedAStar to impassable 4x4 building interior stops cleanly at r=2 perimeter.
        let astar_cy = engine.astar.find_path(
            &grid,
            CellCoord::new(38, 43),
            false,
            cy_interior,
            false,
            MovementZone::Ground,
            false,
            256,
        );
        assert!(astar_cy.reached_goal);
        let last = astar_cy.steps.last().copied().unwrap();
        assert!(!last.on_bridge);
        assert_eq!(chebyshev_distance(last.cell, cy_interior), 2);
    }
}
