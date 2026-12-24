//! 2-level 64-bit hierarchical spatial bitsets (`16x16` macro blocks + `32x32` fine
//! `8x8`-cell CSR buckets) with hardware `trailing_zeros()` (`tzcnt`) masked threat scans.

use alloc::vec::Vec;

use ra_core::{isqrt_u64, CoordStruct, GenerationalId};

use crate::grid::{Bitboard256, MAX_MAP_DIM};

/// `2^4 = 16` cells per HPA* macro chunk.
pub const CHUNK_SHIFT: u32 = 4;
pub const CHUNK_DIM: usize = 16;
pub const CHUNKS_PER_AXIS: usize = MAX_MAP_DIM / CHUNK_DIM; // 16
pub const NUM_CHUNKS: usize = CHUNKS_PER_AXIS * CHUNKS_PER_AXIS; // 256

/// `2^3 = 8` cells (`2,048` leptons) per fine spatial bucket.
pub const FINE_SHIFT: u32 = 3;
pub const FINE_PER_AXIS: usize = MAX_MAP_DIM >> FINE_SHIFT; // 32
pub const NUM_FINE: usize = FINE_PER_AXIS * FINE_PER_AXIS; // 1,024
pub const FINE_WORDS: usize = NUM_FINE / 64; // 16 u64 words = 128 B
pub const MAX_HOUSES: usize = 8;

/// Target filter flag: ground unit/vehicle/infantry.
pub const TARGET_GROUND: u16 = 1 << 0;
/// Target filter flag: airborne aircraft or jumpjet.
pub const TARGET_AIR: u16 = 1 << 1;
/// Target filter flag: naval vessel or submarine.
pub const TARGET_NAVAL: u16 = 1 << 2;
/// Target filter flag: structure / defense building.
pub const TARGET_BUILDING: u16 = 1 << 3;
/// Target filter flag: stealthed / cloaked unit.
pub const TARGET_STEALTHED: u16 = 1 << 4;

/// 256-bit Level-1 macro-block bitset (`16x16` chunks = `32` bytes).
#[repr(C, align(32))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MacroBitset(pub [u64; 4]);

impl MacroBitset {
    #[inline(always)]
    pub const fn empty() -> Self {
        Self([0; 4])
    }

    #[inline(always)]
    pub fn set(&mut self, chunk_id: usize) {
        if chunk_id < NUM_CHUNKS {
            self.0[chunk_id >> 6] |= 1u64 << (chunk_id & 63);
        }
    }

    #[inline(always)]
    pub const fn get(&self, chunk_id: usize) -> bool {
        if chunk_id >= NUM_CHUNKS {
            return false;
        }
        ((self.0[chunk_id >> 6] >> (chunk_id & 63)) & 1) != 0
    }

    #[inline(always)]
    pub fn or_assign(&mut self, other: &Self) {
        for i in 0..4 {
            self.0[i] |= other.0[i];
        }
    }
}

/// 1,024-bit Level-2 fine (`8x8`-cell) spatial bucket bitset (`[u64; 16]` = `128` bytes).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FineBitset(pub [u64; FINE_WORDS]);

impl Default for FineBitset {
    fn default() -> Self {
        Self::empty()
    }
}

impl FineBitset {
    #[inline(always)]
    pub const fn empty() -> Self {
        Self([0; FINE_WORDS])
    }

    #[inline(always)]
    pub fn set(&mut self, fine_id: usize) {
        if fine_id < NUM_FINE {
            self.0[fine_id >> 6] |= 1u64 << (fine_id & 63);
        }
    }

    #[inline(always)]
    pub const fn get(&self, fine_id: usize) -> bool {
        if fine_id >= NUM_FINE {
            return false;
        }
        ((self.0[fine_id >> 6] >> (fine_id & 63)) & 1) != 0
    }

    #[inline(always)]
    pub fn or_assign(&mut self, other: &Self) {
        for i in 0..FINE_WORDS {
            self.0[i] |= other.0[i];
        }
    }
}

/// Entity input record indexed into [`SpatialBitsetIndex::rebuild`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialEntry {
    pub id: GenerationalId,
    pub coord: CoordStruct,
    pub house: u8,
    /// Westwood-style threat priority (higher values prioritized over lower-threat targets).
    pub threat_value: u16,
    /// Target classification bitmask (`TARGET_GROUND`, `TARGET_AIR`, etc.).
    pub target_flags: u16,
    pub alive: bool,
}

/// Query parameters for masked enemy threat scans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreatQuery {
    pub origin: CoordStruct,
    pub attacker_house: u8,
    pub range_leptons: i32,
    pub min_range_leptons: i32,
    /// If non-zero, target must have at least one overlapping bit in `target_flags`.
    pub required_flags: u16,
    /// Target is ignored if it shares any bit with `excluded_flags` (e.g. `TARGET_STEALTHED`).
    pub excluded_flags: u16,
    /// When `true`, scores candidates by Westwood threat/distance priority;
    /// when `false`, picks strictly nearest enemy.
    pub prefer_high_threat: bool,
}

impl ThreatQuery {
    /// Constructs a standard weapon acquisition query using Westwood threat/distance priority.
    #[inline]
    pub const fn new(origin: CoordStruct, attacker_house: u8, range_leptons: i32) -> Self {
        Self {
            origin,
            attacker_house,
            range_leptons,
            min_range_leptons: 0,
            required_flags: 0,
            excluded_flags: TARGET_STEALTHED,
            prefer_high_threat: true,
        }
    }
}

/// Deterministic enemy target selected by [`SpatialBitsetIndex::query_enemies_in_range`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreatCandidate {
    pub id: GenerationalId,
    pub coord: CoordStruct,
    pub house: u8,
    pub distance_sq: i64,
    pub threat_value: u16,
    pub score: i64,
}

/// Cache-line-aligned 2-level 64-bit spatial index rebuilt via `O(N)` counting sort into CSR arrays.
#[derive(Clone, Debug)]
pub struct SpatialBitsetIndex {
    cell_occupied: alloc::boxed::Box<Bitboard256>,
    /// Level-1 (`16x16` macro blocks) per-house occupancy.
    house_macro: [MacroBitset; MAX_HOUSES],
    /// Level-2 (`32x32` fine `8x8`-cell buckets) per-house occupancy (`[u64; 16]`).
    house_fine: [FineBitset; MAX_HOUSES],
    /// Hostility bitmask per house (bit `h` = 1 means house `h` is hostile).
    hostile_mask: [u8; MAX_HOUSES],
    /// Pre-ORed hostile Level-1 macro bitsets per house.
    enemy_macro: [MacroBitset; MAX_HOUSES],
    /// Pre-ORed hostile Level-2 fine bitsets per house.
    enemy_fine: [FineBitset; MAX_HOUSES],
    /// CSR offsets into contiguous bucketed arrays (`bucket b` spans `offsets[b]..offsets[b+1]`).
    offsets: [u32; NUM_FINE + 1],
    cursors: [u32; NUM_FINE],
    /// Contiguous CSR entity arrays sorted by fine `8x8` bucket.
    ids: Vec<GenerationalId>,
    pos_x: Vec<i32>,
    pos_y: Vec<i32>,
    pos_z: Vec<i32>,
    houses: Vec<u8>,
    threats: Vec<u16>,
    flags: Vec<u16>,
}

impl Default for SpatialBitsetIndex {
    fn default() -> Self {
        Self::with_capacity(0)
    }
}

impl SpatialBitsetIndex {
    /// Creates an empty 2-level spatial index pre-sized for `capacity` entities.
    /// By default all distinct houses (`0..8`) are mutually hostile.
    pub fn with_capacity(capacity: usize) -> Self {
        let mut hostile_mask = [0u8; MAX_HOUSES];
        for (h, slot) in hostile_mask.iter_mut().enumerate() {
            *slot = !(1u8 << h);
        }
        Self {
            cell_occupied: Bitboard256::boxed_empty(),
            house_macro: [MacroBitset::empty(); MAX_HOUSES],
            house_fine: [FineBitset::empty(); MAX_HOUSES],
            hostile_mask,
            enemy_macro: [MacroBitset::empty(); MAX_HOUSES],
            enemy_fine: [FineBitset::empty(); MAX_HOUSES],
            offsets: [0u32; NUM_FINE + 1],
            cursors: [0u32; NUM_FINE],
            ids: Vec::with_capacity(capacity),
            pos_x: Vec::with_capacity(capacity),
            pos_y: Vec::with_capacity(capacity),
            pos_z: Vec::with_capacity(capacity),
            houses: Vec::with_capacity(capacity),
            threats: Vec::with_capacity(capacity),
            flags: Vec::with_capacity(capacity),
        }
    }

    /// Configures diplomatic alliance between `house_a` and `house_b` and refreshes hostile masks.
    pub fn set_allied(&mut self, house_a: u8, house_b: u8, allied: bool) {
        let a = (house_a as usize) & (MAX_HOUSES - 1);
        let b = (house_b as usize) & (MAX_HOUSES - 1);
        if a == b {
            return;
        }
        if allied {
            self.hostile_mask[a] &= !(1u8 << b);
            self.hostile_mask[b] &= !(1u8 << a);
        } else {
            self.hostile_mask[a] |= 1u8 << b;
            self.hostile_mask[b] |= 1u8 << a;
        }
        self.recompute_enemy_bitsets();
    }

    /// Returns `true` if `other_house` is hostile to `my_house`.
    #[inline(always)]
    pub const fn is_hostile(&self, my_house: u8, other_house: u8) -> bool {
        let a = (my_house as usize) & (MAX_HOUSES - 1);
        let b = (other_house as usize) & (MAX_HOUSES - 1);
        ((self.hostile_mask[a] >> b) & 1) != 0
    }

    #[inline(always)]
    const fn clamp_cell(v: i32) -> usize {
        if v < 0 {
            0
        } else if v > 255 {
            255
        } else {
            v as usize
        }
    }

    /// Converts world lepton coordinates `(x, y)` into a fine `32x32` bucket ID (`0..1024`).
    #[inline(always)]
    pub const fn fine_id_from_leptons(x: i32, y: i32) -> usize {
        let cx = Self::clamp_cell(x >> 8);
        let cy = Self::clamp_cell(y >> 8);
        ((cy >> FINE_SHIFT) << 5) | (cx >> FINE_SHIFT)
    }

    /// Converts world lepton coordinates `(x, y)` into a macro `16x16` block ID (`0..256`).
    #[inline(always)]
    pub const fn macro_id_from_leptons(x: i32, y: i32) -> usize {
        let cx = Self::clamp_cell(x >> 8);
        let cy = Self::clamp_cell(y >> 8);
        ((cy >> CHUNK_SHIFT) << 4) | (cx >> CHUNK_SHIFT)
    }

    /// Rebuilds the 2-level 64-bit occupancy bitsets and contiguous CSR arrays in `O(N)` time.
    pub fn rebuild(&mut self, entries: &[SpatialEntry]) {
        self.cell_occupied.clear_all();
        self.house_macro.fill(MacroBitset::empty());
        self.house_fine.fill(FineBitset::empty());
        let mut counts = [0u32; NUM_FINE];

        for e in entries {
            if !e.alive || !e.id.is_valid() {
                continue;
            }
            let cx = (e.coord.x >> 8).clamp(0, 255) as usize;
            let cy = (e.coord.y >> 8).clamp(0, 255) as usize;
            let cell_idx = (cy << 8) | cx;
            self.cell_occupied.set_idx(cell_idx);

            let h = (e.house as usize) & (MAX_HOUSES - 1);
            let mid = ((cy >> CHUNK_SHIFT) << 4) | (cx >> CHUNK_SHIFT);
            self.house_macro[h].set(mid);

            let fid = ((cy >> FINE_SHIFT) << 5) | (cx >> FINE_SHIFT);
            self.house_fine[h].set(fid);
            counts[fid] += 1;
        }

        self.recompute_enemy_bitsets();

        let mut acc = 0u32;
        for (b, &cnt) in counts.iter().enumerate() {
            self.offsets[b] = acc;
            self.cursors[b] = acc;
            acc += cnt;
        }
        self.offsets[NUM_FINE] = acc;
        let alive_total = acc as usize;

        self.ids.resize(alive_total, GenerationalId::INVALID);
        self.pos_x.resize(alive_total, 0);
        self.pos_y.resize(alive_total, 0);
        self.pos_z.resize(alive_total, 0);
        self.houses.resize(alive_total, 0);
        self.threats.resize(alive_total, 0);
        self.flags.resize(alive_total, 0);

        for e in entries {
            if !e.alive || !e.id.is_valid() {
                continue;
            }
            let fid = Self::fine_id_from_leptons(e.coord.x, e.coord.y);
            let dst = self.cursors[fid] as usize;
            self.cursors[fid] = (dst + 1) as u32;
            self.ids[dst] = e.id;
            self.pos_x[dst] = e.coord.x;
            self.pos_y[dst] = e.coord.y;
            self.pos_z[dst] = e.coord.z;
            self.houses[dst] = (e.house) & ((MAX_HOUSES - 1) as u8);
            self.threats[dst] = e.threat_value;
            self.flags[dst] = e.target_flags;
        }
    }

    fn recompute_enemy_bitsets(&mut self) {
        for h in 0..MAX_HOUSES {
            let mut m = MacroBitset::empty();
            let mut f = FineBitset::empty();
            let hostile = self.hostile_mask[h];
            for other in 0..MAX_HOUSES {
                if ((hostile >> other) & 1) != 0 {
                    m.or_assign(&self.house_macro[other]);
                    f.or_assign(&self.house_fine[other]);
                }
            }
            self.enemy_macro[h] = m;
            self.enemy_fine[h] = f;
        }
    }

    /// Returns total live entities stored in the CSR arrays.
    #[inline(always)]
    pub fn alive_count(&self) -> usize {
        self.ids.len()
    }

    /// Returns the Level-1 `16x16` macro occupancy bitset for `house`.
    #[inline(always)]
    pub fn house_macro_bitset(&self, house: u8) -> &MacroBitset {
        &self.house_macro[(house as usize) & (MAX_HOUSES - 1)]
    }

    /// Returns the Level-2 `32x32` fine occupancy bitset (`[u64; 16]`) for `house`.
    #[inline(always)]
    pub fn house_fine_bitset(&self, house: u8) -> &FineBitset {
        &self.house_fine[(house as usize) & (MAX_HOUSES - 1)]
    }

    /// Returns `true` if any enemy of `attacker_house` occupies macro block `(mx, my)`.
    #[inline(always)]
    pub fn has_enemy_in_macro_block(&self, attacker_house: u8, mx: usize, my: usize) -> bool {
        if mx >= CHUNKS_PER_AXIS || my >= CHUNKS_PER_AXIS {
            return false;
        }
        let h = (attacker_house as usize) & (MAX_HOUSES - 1);
        self.enemy_macro[h].get((my << 4) | mx)
    }

    /// Hardware `trailing_zeros()` (`tzcnt`) masked enemy scan returning the deterministic
    /// highest-priority target within `[min_range_leptons, range_leptons]`.
    ///
    /// Priority matches Westwood threat-minus-distance ordering (`score DESC`, tie-broken by
    /// `distance_sq ASC` and `GenerationalId ASC` for bit-exact determinism).
    pub fn query_enemies_in_range(&self, query: &ThreatQuery) -> Option<ThreatCandidate> {
        if query.range_leptons <= 0 {
            return None;
        }
        let qx = query.origin.x;
        let qy = query.origin.y;
        let range = query.range_leptons;
        let min_x = qx.saturating_sub(range).clamp(0, 65_535);
        let max_x = qx.saturating_add(range).clamp(0, 65_535);
        let min_y = qy.saturating_sub(range).clamp(0, 65_535);
        let max_y = qy.saturating_add(range).clamp(0, 65_535);

        let fx0 = (min_x >> 11) as usize;
        let fx1 = (max_x >> 11) as usize;
        let fy0 = (min_y >> 11) as usize;
        let fy1 = (max_y >> 11) as usize;

        let width = fx1 - fx0 + 1;
        let row_mask: u32 = if width >= 32 {
            u32::MAX
        } else {
            ((1u32 << width) - 1) << fx0
        };

        let my_h = (query.attacker_house as usize) & (MAX_HOUSES - 1);
        let hostile_bits = self.hostile_mask[my_h];
        let enemy_words = &self.enemy_fine[my_h].0;

        let max_d2 = (range as i64) * (range as i64);
        let min_r = query.min_range_leptons.max(0) as i64;
        let min_d2 = min_r * min_r;

        let mut best: Option<ThreatCandidate> = None;

        for fy in fy0..=fy1 {
            // Each u64 word packs 2 rows of 32 fine buckets (64 bits).
            let word = enemy_words[fy >> 1];
            let shift = (fy & 1) << 5;
            let mut active = ((word >> shift) as u32) & row_mask;
            while active != 0 {
                let fx = active.trailing_zeros() as usize;
                active &= active - 1;
                let bucket = (fy << 5) | fx;
                let start = self.offsets[bucket] as usize;
                let end = self.offsets[bucket + 1] as usize;
                for k in start..end {
                    let target_house = self.houses[k];
                    if ((hostile_bits >> target_house) & 1) == 0 {
                        continue;
                    }
                    let tflags = self.flags[k];
                    if (tflags & query.excluded_flags) != 0 {
                        continue;
                    }
                    if query.required_flags != 0 && (tflags & query.required_flags) == 0 {
                        continue;
                    }
                    let dx = (self.pos_x[k] as i64) - (qx as i64);
                    let dy = (self.pos_y[k] as i64) - (qy as i64);
                    let d2 = dx * dx + dy * dy;
                    if d2 > max_d2 || d2 < min_d2 {
                        continue;
                    }
                    let threat = self.threats[k];
                    let score = if query.prefer_high_threat {
                        let dist = isqrt_u64(d2 as u64) as i64;
                        (threat as i64) * 1024 - dist
                    } else {
                        -d2
                    };
                    let cand = ThreatCandidate {
                        id: self.ids[k],
                        coord: CoordStruct::new(self.pos_x[k], self.pos_y[k], self.pos_z[k]),
                        house: target_house,
                        distance_sq: d2,
                        threat_value: threat,
                        score,
                    };
                    let better = match best {
                        None => true,
                        Some(cur) => {
                            cand.score > cur.score
                                || (cand.score == cur.score
                                    && (cand.distance_sq < cur.distance_sq
                                        || (cand.distance_sq == cur.distance_sq
                                            && cand.id.to_u64() < cur.id.to_u64())))
                        }
                    };
                    if better {
                        best = Some(cand);
                    }
                }
            }
        }
        best
    }

    /// Collects all hostile targets matching `query` in deterministic priority order
    /// (`score DESC`, `distance_sq ASC`, `id ASC`).
    pub fn collect_enemies_in_range(&self, query: &ThreatQuery, out: &mut Vec<ThreatCandidate>) {
        out.clear();
        if query.range_leptons <= 0 {
            return;
        }
        let qx = query.origin.x;
        let qy = query.origin.y;
        let range = query.range_leptons;
        let min_x = qx.saturating_sub(range).clamp(0, 65_535);
        let max_x = qx.saturating_add(range).clamp(0, 65_535);
        let min_y = qy.saturating_sub(range).clamp(0, 65_535);
        let max_y = qy.saturating_add(range).clamp(0, 65_535);

        let fx0 = (min_x >> 11) as usize;
        let fx1 = (max_x >> 11) as usize;
        let fy0 = (min_y >> 11) as usize;
        let fy1 = (max_y >> 11) as usize;

        let width = fx1 - fx0 + 1;
        let row_mask: u32 = if width >= 32 {
            u32::MAX
        } else {
            ((1u32 << width) - 1) << fx0
        };

        let my_h = (query.attacker_house as usize) & (MAX_HOUSES - 1);
        let hostile_bits = self.hostile_mask[my_h];
        let enemy_words = &self.enemy_fine[my_h].0;

        let max_d2 = (range as i64) * (range as i64);
        let min_r = query.min_range_leptons.max(0) as i64;
        let min_d2 = min_r * min_r;

        for fy in fy0..=fy1 {
            let word = enemy_words[fy >> 1];
            let shift = (fy & 1) << 5;
            let mut active = ((word >> shift) as u32) & row_mask;
            while active != 0 {
                let fx = active.trailing_zeros() as usize;
                active &= active - 1;
                let bucket = (fy << 5) | fx;
                let start = self.offsets[bucket] as usize;
                let end = self.offsets[bucket + 1] as usize;
                for k in start..end {
                    let target_house = self.houses[k];
                    if ((hostile_bits >> target_house) & 1) == 0 {
                        continue;
                    }
                    let tflags = self.flags[k];
                    if (tflags & query.excluded_flags) != 0 {
                        continue;
                    }
                    if query.required_flags != 0 && (tflags & query.required_flags) == 0 {
                        continue;
                    }
                    let dx = (self.pos_x[k] as i64) - (qx as i64);
                    let dy = (self.pos_y[k] as i64) - (qy as i64);
                    let d2 = dx * dx + dy * dy;
                    if d2 > max_d2 || d2 < min_d2 {
                        continue;
                    }
                    let threat = self.threats[k];
                    let score = if query.prefer_high_threat {
                        let dist = isqrt_u64(d2 as u64) as i64;
                        (threat as i64) * 1024 - dist
                    } else {
                        -d2
                    };
                    out.push(ThreatCandidate {
                        id: self.ids[k],
                        coord: CoordStruct::new(self.pos_x[k], self.pos_y[k], self.pos_z[k]),
                        house: target_house,
                        distance_sq: d2,
                        threat_value: threat,
                        score,
                    });
                }
            }
        }

        out.sort_unstable_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.distance_sq.cmp(&b.distance_sq))
                .then_with(|| a.id.to_u64().cmp(&b.id.to_u64()))
        });
    }

    /// Tight 1..4 fine-bucket projectile hit detection probing only overlapping enemy buckets.
    pub fn find_first_hit(
        &self,
        origin: CoordStruct,
        owner_house: u8,
        hit_radius_leptons: i32,
    ) -> Option<GenerationalId> {
        if hit_radius_leptons < 0 {
            return None;
        }
        let px = origin.x;
        let py = origin.y;
        let fx0 = (px.saturating_sub(hit_radius_leptons).clamp(0, 65_535) >> 11) as usize;
        let fx1 = (px.saturating_add(hit_radius_leptons).clamp(0, 65_535) >> 11) as usize;
        let fy0 = (py.saturating_sub(hit_radius_leptons).clamp(0, 65_535) >> 11) as usize;
        let fy1 = (py.saturating_add(hit_radius_leptons).clamp(0, 65_535) >> 11) as usize;

        let width = fx1 - fx0 + 1;
        let row_mask: u32 = if width >= 32 {
            u32::MAX
        } else {
            ((1u32 << width) - 1) << fx0
        };

        let my_h = (owner_house as usize) & (MAX_HOUSES - 1);
        let hostile_bits = self.hostile_mask[my_h];
        let enemy_words = &self.enemy_fine[my_h].0;
        let r2 = (hit_radius_leptons as i64) * (hit_radius_leptons as i64);

        let mut best: Option<(i64, GenerationalId)> = None;

        for fy in fy0..=fy1 {
            let word = enemy_words[fy >> 1];
            let shift = (fy & 1) << 5;
            let mut active = ((word >> shift) as u32) & row_mask;
            while active != 0 {
                let fx = active.trailing_zeros() as usize;
                active &= active - 1;
                let bucket = (fy << 5) | fx;
                let start = self.offsets[bucket] as usize;
                let end = self.offsets[bucket + 1] as usize;
                for k in start..end {
                    if ((hostile_bits >> self.houses[k]) & 1) == 0 {
                        continue;
                    }
                    let dx = (self.pos_x[k] as i64) - (px as i64);
                    let dy = (self.pos_y[k] as i64) - (py as i64);
                    let d2 = dx * dx + dy * dy;
                    if d2 <= r2 {
                        let cand = (d2, self.ids[k]);
                        let better = match best {
                            None => true,
                            Some((bd2, bid)) => {
                                d2 < bd2 || (d2 == bd2 && cand.1.to_u64() < bid.to_u64())
                            }
                        };
                        if better {
                            best = Some(cand);
                        }
                    }
                }
            }
        }
        best.map(|(_, id)| id)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use ra_core::LEPTONS_PER_CELL;

    use super::*;

    #[test]
    fn spatial_bitset_threat_priority_alliance_and_determinism() {
        let mut idx = SpatialBitsetIndex::with_capacity(16);
        let origin = CoordStruct::new(20 * LEPTONS_PER_CELL, 20 * LEPTONS_PER_CELL, 0);

        let low_threat_near = SpatialEntry {
            id: GenerationalId::new(1, 1),
            coord: CoordStruct::new(22 * LEPTONS_PER_CELL, 20 * LEPTONS_PER_CELL, 0),
            house: 1,
            threat_value: 2,
            target_flags: TARGET_GROUND,
            alive: true,
        };
        let high_threat_mid = SpatialEntry {
            id: GenerationalId::new(2, 1),
            coord: CoordStruct::new(25 * LEPTONS_PER_CELL, 20 * LEPTONS_PER_CELL, 0),
            house: 1,
            threat_value: 20,
            target_flags: TARGET_GROUND,
            alive: true,
        };
        let stealthed_close = SpatialEntry {
            id: GenerationalId::new(3, 1),
            coord: CoordStruct::new(21 * LEPTONS_PER_CELL, 20 * LEPTONS_PER_CELL, 0),
            house: 1,
            threat_value: 100,
            target_flags: TARGET_GROUND | TARGET_STEALTHED,
            alive: true,
        };
        let ally_unit = SpatialEntry {
            id: GenerationalId::new(4, 1),
            coord: CoordStruct::new(21 * LEPTONS_PER_CELL, 21 * LEPTONS_PER_CELL, 0),
            house: 2,
            threat_value: 50,
            target_flags: TARGET_GROUND,
            alive: true,
        };
        let dead_unit = SpatialEntry {
            id: GenerationalId::new(5, 1),
            coord: CoordStruct::new(20 * LEPTONS_PER_CELL, 21 * LEPTONS_PER_CELL, 0),
            house: 1,
            threat_value: 200,
            target_flags: TARGET_GROUND,
            alive: false,
        };

        idx.set_allied(0, 2, true);
        idx.rebuild(&[
            low_threat_near,
            high_threat_mid,
            stealthed_close,
            ally_unit,
            dead_unit,
        ]);

        assert_eq!(idx.alive_count(), 4);
        assert!(idx.has_enemy_in_macro_block(0, 1, 1));

        // Threat/distance priority selects high_threat_mid over low_threat_near, ignoring ally/stealthed/dead.
        let q = ThreatQuery::new(origin, 0, 8 * LEPTONS_PER_CELL);
        let picked = idx.query_enemies_in_range(&q);
        assert_eq!(picked.map(|c| c.id), Some(high_threat_mid.id));

        // Nearest-only mode selects low_threat_near.
        let mut q_near = q;
        q_near.prefer_high_threat = false;
        assert_eq!(
            idx.query_enemies_in_range(&q_near).map(|c| c.id),
            Some(low_threat_near.id)
        );

        // Detector query (excluded_flags = 0) detects stealthed_close!
        let mut q_detect = q;
        q_detect.excluded_flags = 0;
        assert_eq!(
            idx.query_enemies_in_range(&q_detect).map(|c| c.id),
            Some(stealthed_close.id)
        );

        // Reversed input order yields the exact same deterministic result.
        idx.rebuild(&[
            dead_unit,
            ally_unit,
            stealthed_close,
            high_threat_mid,
            low_threat_near,
        ]);
        assert_eq!(
            idx.query_enemies_in_range(&q).map(|c| c.id),
            Some(high_threat_mid.id)
        );

        // Projectile hit detection hits only hostile inside radius.
        assert_eq!(
            idx.find_first_hit(low_threat_near.coord, 0, 64),
            Some(low_threat_near.id)
        );
        assert_eq!(idx.find_first_hit(ally_unit.coord, 0, 64), None);

        // Full area collection returns sorted deterministic list.
        let mut list = vec![];
        idx.collect_enemies_in_range(&q, &mut list);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, high_threat_mid.id);
        assert_eq!(list[1].id, low_threat_near.id);
    }

    #[test]
    fn spatial_bitset_matches_bruteforce_over_2000_entities() {
        let mut entries = Vec::with_capacity(2000);
        let mut seed = 0x1234_5678u32;
        for i in 0..2000u32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = ((seed >> 8) as i32) & 65_535;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = ((seed >> 8) as i32) & 65_535;
            entries.push(SpatialEntry {
                id: GenerationalId::new(i, 1),
                coord: CoordStruct::new(x, y, 0),
                house: (i % 4) as u8,
                threat_value: ((i * 7) % 100) as u16,
                target_flags: TARGET_GROUND,
                alive: true,
            });
        }
        let mut idx = SpatialBitsetIndex::with_capacity(2000);
        idx.rebuild(&entries);

        let range = 10 * LEPTONS_PER_CELL;
        let max_d2 = (range as i64) * (range as i64);
        for probe in entries.iter().take(64) {
            let q = ThreatQuery::new(probe.coord, probe.house, range);
            let fast = idx.query_enemies_in_range(&q);

            let mut brute: Option<(i64, i64, GenerationalId)> = None;
            for e in &entries {
                if e.house == probe.house {
                    continue;
                }
                let dx = (e.coord.x as i64) - (probe.coord.x as i64);
                let dy = (e.coord.y as i64) - (probe.coord.y as i64);
                let d2 = dx * dx + dy * dy;
                if d2 > max_d2 {
                    continue;
                }
                let score = (e.threat_value as i64) * 1024 - (isqrt_u64(d2 as u64) as i64);
                let better = match brute {
                    None => true,
                    Some((bs, bd2, bid)) => {
                        score > bs
                            || (score == bs
                                && (d2 < bd2 || (d2 == bd2 && e.id.to_u64() < bid.to_u64())))
                    }
                };
                if better {
                    brute = Some((score, d2, e.id));
                }
            }
            assert_eq!(fast.map(|c| c.id), brute.map(|(_, _, id)| id));
        }
    }
}
