//! Camera frustum culling, dirty-chunk `16×16` isometric terrain cache, and 64-bucket `O(N)`
//! counting-sort isometric depth Y-sorter producing 3-pass `SpriteInstance` upload buffers.

use ra_core::{world_to_screen_px, CellCoord, CoordStruct, ISO_TILE_HEIGHT, ISO_TILE_WIDTH};

use crate::atlas::AtlasRegion;
use crate::instance::{SpriteFlags, SpriteInstance};

/// Number of `O(N)` counting-sort depth buckets for isometric painter's ordering.
pub const DEPTH_SORT_BUCKETS: usize = 64;
/// Isometric terrain chunk side length in cells (`16 × 16` cells per chunk).
pub const TERRAIN_CHUNK_CELLS: u16 = 16;

/// Active screen viewport in camera-relative pixel space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraViewport {
    /// World screen-space X pixel at the top-left corner of the viewport.
    pub origin_x: i32,
    /// World screen-space Y pixel at the top-left corner of the viewport.
    pub origin_y: i32,
    /// Viewport width in pixels.
    pub width: i32,
    /// Viewport height in pixels.
    pub height: i32,
    /// Extra culling margin in pixels around the viewport edges.
    pub cull_margin: i32,
}

impl CameraViewport {
    #[inline]
    pub const fn new(origin_x: i32, origin_y: i32, width: i32, height: i32) -> Self {
        Self {
            origin_x,
            origin_y,
            width,
            height,
            cull_margin: 0,
        }
    }

    #[inline]
    pub const fn with_margin(mut self, margin: i32) -> Self {
        self.cull_margin = margin;
        self
    }

    #[inline]
    pub const fn intersects_rect(self, sx: i32, sy: i32, w: i32, h: i32) -> bool {
        let m = self.cull_margin;
        !(sx + w <= -m || sx >= self.width + m || sy + h <= -m || sy >= self.height + m)
    }
}

/// Three-pass GPU instanced render pass classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RenderPass {
    /// Pass 1: Dirty-chunk `16×16` terrain tiles and ground overlays.
    Terrain = 0,
    /// Pass 2: Opaque R8 sprites (infantry/buildings/trees) & pre-baked VXL hulls.
    OpaqueEntity = 1,
    /// Pass 3: 50% shadows, translucent FX/lasers/beams, shroud/fog edges, & HUD selection bars.
    TranslucentAndHud = 2,
}

/// Sub-layer ordering inside Pass 3 so shadows never paint over FX or HUD selection brackets.
#[inline]
fn pass3_sublayer(flags: SpriteFlags) -> u8 {
    if flags.contains(SpriteFlags::SELECTION_HUD) {
        3
    } else if flags.contains(SpriteFlags::SHROUD_EDGE) {
        2
    } else if flags.contains(SpriteFlags::SHADOW_50) {
        0
    } else {
        1
    }
}

/// Single renderable sprite/tile/VXL-hull submission consumed by `SceneBatcher`.
#[derive(Clone, Copy, Debug)]
pub struct RenderableItem {
    /// World lepton coordinate used for isometric projection and depth sorting.
    pub world_coord: CoordStruct,
    /// Additional depth bias (`world_x + world_y + z_layer_bias`) for elevation/air/overlay sorting.
    pub z_layer_bias: i32,
    /// Packed `R8AtlasPacker` region (carries tight-bbox `offset_x/y`).
    pub region: AtlasRegion,
    /// Optional screen anchor offset applied before `region.offset_x/y` (e.g. `-canvas_w/2`).
    pub anchor_offset_px: [i16; 2],
    pub palette_id: u8,
    pub house_id: u8,
    pub shade_level: u8,
    pub flags: SpriteFlags,
    pub pass: RenderPass,
}

/// Three contiguous `SpriteInstance` upload buffers produced per frame for 3 GPU instanced draws.
#[derive(Clone, Debug, Default)]
pub struct FrameDrawBatch {
    /// Pass 1: Visible terrain chunks (`16×16` cell tiles).
    pub pass_terrain: Vec<SpriteInstance>,
    /// Pass 2: Isometric Y-sorted opaque sprites & pre-baked VXL hulls.
    pub pass_entities: Vec<SpriteInstance>,
    /// Pass 3: Shadows -> translucent FX -> shroud edges -> HUD selection bars.
    pub pass_fx_hud: Vec<SpriteInstance>,
    /// Total items submitted into the batcher this frame.
    pub submitted_count: usize,
    /// Items rejected by camera frustum culling.
    pub culled_count: usize,
}

impl FrameDrawBatch {
    pub fn with_capacity(terrain: usize, entities: usize, fx_hud: usize) -> Self {
        Self {
            pass_terrain: Vec::with_capacity(terrain),
            pass_entities: Vec::with_capacity(entities),
            pass_fx_hud: Vec::with_capacity(fx_hud),
            submitted_count: 0,
            culled_count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.pass_terrain.clear();
        self.pass_entities.clear();
        self.pass_fx_hud.clear();
        self.submitted_count = 0;
        self.culled_count = 0;
    }

    #[inline]
    pub fn visible_count(&self) -> usize {
        self.pass_terrain.len() + self.pass_entities.len() + self.pass_fx_hud.len()
    }
}

/// Cached world-space terrain sprite inside a `16×16` dirty-tracked chunk.
#[derive(Clone, Copy, Debug)]
pub struct TerrainTileSprite {
    /// World screen-space top-left pixel X (before subtracting camera origin).
    pub world_screen_x: i32,
    /// World screen-space top-left pixel Y (before subtracting camera origin).
    pub world_screen_y: i32,
    pub region: AtlasRegion,
    pub palette_id: u8,
    pub house_id: u8,
    pub shade_level: u8,
    pub flags: SpriteFlags,
}

#[derive(Clone, Debug)]
struct TerrainChunk {
    dirty: bool,
    min_sx: i32,
    min_sy: i32,
    max_sx: i32,
    max_sy: i32,
    tiles: Vec<TerrainTileSprite>,
}

impl Default for TerrainChunk {
    fn default() -> Self {
        Self {
            dirty: true,
            min_sx: i32::MAX,
            min_sy: i32::MAX,
            max_sx: i32::MIN,
            max_sy: i32::MIN,
            tiles: Vec::new(),
        }
    }
}

/// Dirty-tracked `16×16` isometric terrain chunk cache for Pass 1 (`pass_terrain`).
///
/// Steady-state frames perform chunk-level AABB culling and emit cached terrain tiles with zero
/// re-baking unless a cell is mutated (craters, ore growth, bridges).
#[derive(Clone, Debug)]
pub struct TerrainChunkGrid {
    map_width_cells: u16,
    map_height_cells: u16,
    chunks_x: u16,
    chunks_y: u16,
    chunks: Vec<TerrainChunk>,
    rebuilds_performed: u64,
}

impl TerrainChunkGrid {
    pub fn new(map_width_cells: u16, map_height_cells: u16) -> Self {
        let chunks_x = map_width_cells.div_ceil(TERRAIN_CHUNK_CELLS).max(1);
        let chunks_y = map_height_cells.div_ceil(TERRAIN_CHUNK_CELLS).max(1);
        let count = (chunks_x as usize) * (chunks_y as usize);
        Self {
            map_width_cells,
            map_height_cells,
            chunks_x,
            chunks_y,
            chunks: vec![TerrainChunk::default(); count],
            rebuilds_performed: 0,
        }
    }

    #[inline]
    pub fn chunk_dims(&self) -> (u16, u16) {
        (self.chunks_x, self.chunks_y)
    }

    #[inline]
    pub fn rebuilds_performed(&self) -> u64 {
        self.rebuilds_performed
    }

    /// Marks the `16×16` chunk containing `cell` dirty so it is rebuilt on the next frame.
    pub fn mark_cell_dirty(&mut self, cell: CellCoord) {
        if cell.x < 0 || cell.y < 0 {
            return;
        }
        let cx = (cell.x as u16) / TERRAIN_CHUNK_CELLS;
        let cy = (cell.y as u16) / TERRAIN_CHUNK_CELLS;
        if cx < self.chunks_x && cy < self.chunks_y {
            let idx = (cy as usize) * (self.chunks_x as usize) + (cx as usize);
            self.chunks[idx].dirty = true;
        }
    }

    /// Marks every terrain chunk dirty (e.g. on theater switch or full map load).
    pub fn mark_all_dirty(&mut self) {
        for chunk in &mut self.chunks {
            chunk.dirty = true;
        }
    }

    /// Returns the number of currently dirty chunks.
    pub fn dirty_chunk_count(&self) -> usize {
        self.chunks.iter().filter(|c| c.dirty).count()
    }

    /// Rebuilds only dirty chunks by calling `emit_cell(cell, &mut chunk_tiles)` for each cell in
    /// each dirty `16×16` region.
    pub fn rebuild_dirty_chunks<F>(&mut self, mut emit_cell: F)
    where
        F: FnMut(CellCoord, &mut Vec<TerrainTileSprite>),
    {
        for cy in 0..self.chunks_y {
            for cx in 0..self.chunks_x {
                let idx = (cy as usize) * (self.chunks_x as usize) + (cx as usize);
                if !self.chunks[idx].dirty {
                    continue;
                }
                let chunk = &mut self.chunks[idx];
                chunk.tiles.clear();
                let x0 = cx * TERRAIN_CHUNK_CELLS;
                let y0 = cy * TERRAIN_CHUNK_CELLS;
                let x1 = x0
                    .saturating_add(TERRAIN_CHUNK_CELLS)
                    .min(self.map_width_cells);
                let y1 = y0
                    .saturating_add(TERRAIN_CHUNK_CELLS)
                    .min(self.map_height_cells);

                for y in y0..y1 {
                    for x in x0..x1 {
                        emit_cell(CellCoord::new(x as i16, y as i16), &mut chunk.tiles);
                    }
                }

                let mut min_sx = i32::MAX;
                let mut min_sy = i32::MAX;
                let mut max_sx = i32::MIN;
                let mut max_sy = i32::MIN;
                for tile in &chunk.tiles {
                    let tx0 = tile.world_screen_x;
                    let ty0 = tile.world_screen_y;
                    let tx1 = tx0 + tile.region.width as i32;
                    let ty1 = ty0 + tile.region.height as i32;
                    min_sx = min_sx.min(tx0);
                    min_sy = min_sy.min(ty0);
                    max_sx = max_sx.max(tx1);
                    max_sy = max_sy.max(ty1);
                }
                chunk.min_sx = min_sx;
                chunk.min_sy = min_sy;
                chunk.max_sx = max_sx;
                chunk.max_sy = max_sy;
                chunk.dirty = false;
                self.rebuilds_performed = self.rebuilds_performed.saturating_add(1);
            }
        }
    }

    /// Emits all camera-visible tiles from resident chunks into `out_pass_terrain`.
    pub fn emit_visible(
        &self,
        viewport: CameraViewport,
        out_pass_terrain: &mut Vec<SpriteInstance>,
    ) -> usize {
        let mut culled = 0usize;
        for chunk in &self.chunks {
            if chunk.tiles.is_empty() {
                continue;
            }
            let chunk_sx = chunk.min_sx - viewport.origin_x;
            let chunk_sy = chunk.min_sy - viewport.origin_y;
            let chunk_w = chunk.max_sx - chunk.min_sx;
            let chunk_h = chunk.max_sy - chunk.min_sy;
            if !viewport.intersects_rect(chunk_sx, chunk_sy, chunk_w, chunk_h) {
                culled += chunk.tiles.len();
                continue;
            }
            for tile in &chunk.tiles {
                let sx = tile.world_screen_x - viewport.origin_x;
                let sy = tile.world_screen_y - viewport.origin_y;
                let w = tile.region.width as i32;
                let h = tile.region.height as i32;
                if !viewport.intersects_rect(sx, sy, w, h) {
                    culled += 1;
                    continue;
                }
                out_pass_terrain.push(SpriteInstance::pack(
                    sx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    sy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    tile.region.x,
                    tile.region.y,
                    tile.region.width,
                    tile.region.height,
                    tile.region.layer,
                    tile.palette_id,
                    tile.house_id,
                    tile.shade_level,
                    tile.flags,
                ));
            }
        }
        culled
    }

    /// Helper computing the canonical isometric diamond top-left world screen pixel for a map cell.
    #[inline]
    pub const fn cell_diamond_top_left_px(cell: CellCoord, elevation_leptons: i32) -> (i32, i32) {
        let center = world_to_screen_px(CoordStruct::from_cell(cell, elevation_leptons));
        (
            center.x - (ISO_TILE_WIDTH / 2),
            center.y - (ISO_TILE_HEIGHT / 2),
        )
    }
}

/// Reusable `O(N)` frustum-culling and 64-bucket isometric Y-sorting scene batcher.
///
/// Retains scratch staging buffers across frames so steady-state 20,000-entity preparation
/// performs zero heap allocations.
#[derive(Clone, Debug, Default)]
pub struct SceneBatcher {
    staged_entities: Vec<(i64, SpriteInstance)>,
    staged_fx: Vec<(u8, i64, SpriteInstance)>,
}

impl SceneBatcher {
    pub fn with_capacity(expected_entities: usize) -> Self {
        Self {
            staged_entities: Vec::with_capacity(expected_entities),
            staged_fx: Vec::with_capacity(expected_entities / 3),
        }
    }

    /// Computes Westwood isometric depth key `world_x + world_y + z_layer_bias`.
    #[inline]
    pub const fn isometric_depth_key(coord: CoordStruct, z_layer_bias: i32) -> i64 {
        (coord.x as i64) + (coord.y as i64) + (z_layer_bias as i64)
    }

    /// Culls, depth-sorts (`O(N)` 64-bucket counting sort), and packs terrain chunks + dynamic
    /// scene items into the 3-pass `FrameDrawBatch`.
    pub fn build_frame(
        &mut self,
        viewport: CameraViewport,
        terrain: Option<&TerrainChunkGrid>,
        items: &[RenderableItem],
        batch: &mut FrameDrawBatch,
    ) {
        batch.clear();
        self.staged_entities.clear();
        self.staged_fx.clear();

        if let Some(grid) = terrain {
            let terrain_culled = grid.emit_visible(viewport, &mut batch.pass_terrain);
            batch.submitted_count += batch.pass_terrain.len() + terrain_culled;
            batch.culled_count += terrain_culled;
        }

        batch.submitted_count += items.len();

        let mut min_ent_depth = i64::MAX;
        let mut max_ent_depth = i64::MIN;

        for item in items {
            if item.region.is_empty() && !item.flags.contains(SpriteFlags::SOLID_FILL) {
                batch.culled_count += 1;
                continue;
            }
            let screen = world_to_screen_px(item.world_coord);
            let sx = screen.x + item.anchor_offset_px[0] as i32 + item.region.offset_x as i32
                - viewport.origin_x;
            let sy = screen.y + item.anchor_offset_px[1] as i32 + item.region.offset_y as i32
                - viewport.origin_y;
            let w = item.region.width as i32;
            let h = item.region.height as i32;
            if !viewport.intersects_rect(sx, sy, w, h) {
                batch.culled_count += 1;
                continue;
            }

            let inst = SpriteInstance::pack(
                sx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                sy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                item.region.x,
                item.region.y,
                item.region.width,
                item.region.height,
                item.region.layer,
                item.palette_id,
                item.house_id,
                item.shade_level,
                item.flags,
            );
            let depth = Self::isometric_depth_key(item.world_coord, item.z_layer_bias);

            match item.pass {
                RenderPass::Terrain => batch.pass_terrain.push(inst),
                RenderPass::OpaqueEntity => {
                    min_ent_depth = min_ent_depth.min(depth);
                    max_ent_depth = max_ent_depth.max(depth);
                    self.staged_entities.push((depth, inst));
                }
                RenderPass::TranslucentAndHud => {
                    let sub = pass3_sublayer(item.flags);
                    self.staged_fx.push((sub, depth, inst));
                }
            }
        }

        // Pass 2: O(N) 64-bucket counting sort over [min_ent_depth, max_ent_depth].
        Self::counting_sort_64(
            &self.staged_entities,
            min_ent_depth,
            max_ent_depth,
            &mut batch.pass_entities,
        );

        // Pass 3: O(N) 4-sublayer × 16-depth-bucket = 64-bucket counting sort
        // (shadows -> translucent FX -> shroud edges -> HUD selection bars).
        Self::counting_sort_pass3(&self.staged_fx, &mut batch.pass_fx_hud);
    }

    fn counting_sort_64(
        staged: &[(i64, SpriteInstance)],
        min_depth: i64,
        max_depth: i64,
        out: &mut Vec<SpriteInstance>,
    ) {
        if staged.is_empty() {
            return;
        }
        let span = (max_depth as i128) - (min_depth as i128);
        if span <= 0 {
            out.extend(staged.iter().map(|(_, inst)| *inst));
            return;
        }

        let mut counts = [0usize; DEPTH_SORT_BUCKETS];
        let denom = span + 1;
        for &(depth, _) in staged {
            let bucket = bucket_index_64(depth, min_depth, denom);
            counts[bucket] += 1;
        }

        let mut offsets = [0usize; DEPTH_SORT_BUCKETS];
        let mut running = 0usize;
        for (offset, &count) in offsets.iter_mut().zip(counts.iter()) {
            *offset = running;
            running += count;
        }

        out.resize(running, SpriteInstance::default());
        for &(depth, inst) in staged {
            let bucket = bucket_index_64(depth, min_depth, denom);
            let dst = offsets[bucket];
            out[dst] = inst;
            offsets[bucket] = dst + 1;
        }
    }

    fn counting_sort_pass3(staged: &[(u8, i64, SpriteInstance)], out: &mut Vec<SpriteInstance>) {
        if staged.is_empty() {
            return;
        }
        let mut min_d = i64::MAX;
        let mut max_d = i64::MIN;
        for &(_, d, _) in staged {
            min_d = min_d.min(d);
            max_d = max_d.max(d);
        }
        let span = (max_d as i128) - (min_d as i128);
        let denom = (span + 1).max(1);

        let mut counts = [0usize; DEPTH_SORT_BUCKETS];
        for &(sub, d, _) in staged {
            let depth_slot = if span <= 0 {
                0
            } else {
                ((((d as i128) - (min_d as i128)) * 16) / denom).min(15) as usize
            };
            let bucket = ((sub as usize).min(3) * 16) + depth_slot;
            counts[bucket] += 1;
        }

        let mut offsets = [0usize; DEPTH_SORT_BUCKETS];
        let mut running = 0usize;
        for (offset, &count) in offsets.iter_mut().zip(counts.iter()) {
            *offset = running;
            running += count;
        }

        out.resize(running, SpriteInstance::default());
        for &(sub, d, inst) in staged {
            let depth_slot = if span <= 0 {
                0
            } else {
                ((((d as i128) - (min_d as i128)) * 16) / denom).min(15) as usize
            };
            let bucket = ((sub as usize).min(3) * 16) + depth_slot;
            let dst = offsets[bucket];
            out[dst] = inst;
            offsets[bucket] = dst + 1;
        }
    }
}

#[inline]
fn bucket_index_64(depth: i64, min_depth: i64, denom: i128) -> usize {
    let rel = (depth as i128) - (min_depth as i128);
    let idx = (rel * (DEPTH_SORT_BUCKETS as i128)) / denom;
    idx.clamp(0, (DEPTH_SORT_BUCKETS - 1) as i128) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_core::LEPTONS_PER_CELL;

    fn sample_region(w: u16, h: u16) -> AtlasRegion {
        AtlasRegion {
            layer: 0,
            x: 0,
            y: 0,
            width: w,
            height: h,
            offset_x: 0,
            offset_y: 0,
            generation: 1,
        }
    }

    #[test]
    fn terrain_chunk_dirty_rebuild_and_culling() {
        let mut grid = TerrainChunkGrid::new(32, 32);
        assert_eq!(grid.chunk_dims(), (2, 2));
        assert_eq!(grid.dirty_chunk_count(), 4);

        let tile_region = sample_region(60, 30);
        grid.rebuild_dirty_chunks(|cell, out| {
            let (wx, wy) = TerrainChunkGrid::cell_diamond_top_left_px(cell, 0);
            out.push(TerrainTileSprite {
                world_screen_x: wx,
                world_screen_y: wy,
                region: tile_region,
                palette_id: 0,
                house_id: 0,
                shade_level: 16,
                flags: SpriteFlags::NONE,
            });
        });
        assert_eq!(grid.dirty_chunk_count(), 0);
        assert_eq!(grid.rebuilds_performed(), 4);

        // Mutating one cell only dirties a single 16x16 chunk.
        grid.mark_cell_dirty(CellCoord::new(20, 5));
        assert_eq!(grid.dirty_chunk_count(), 1);
        grid.rebuild_dirty_chunks(|cell, out| {
            let (wx, wy) = TerrainChunkGrid::cell_diamond_top_left_px(cell, 0);
            out.push(TerrainTileSprite {
                world_screen_x: wx,
                world_screen_y: wy,
                region: tile_region,
                palette_id: 0,
                house_id: 0,
                shade_level: 16,
                flags: SpriteFlags::NONE,
            });
        });
        assert_eq!(grid.rebuilds_performed(), 5);

        let viewport = CameraViewport::new(-200, 0, 400, 300);
        let mut pass1 = Vec::new();
        let culled = grid.emit_visible(viewport, &mut pass1);
        assert!(!pass1.is_empty());
        assert!(culled > 0);
        assert_eq!(pass1.len() + culled, 32 * 32);
    }

    #[test]
    fn batcher_frustum_culls_and_sorts_64_buckets_in_painter_order() {
        let viewport = CameraViewport::new(-600, -100, 1200, 900);
        let reg = sample_region(32, 32);
        let mut items = Vec::new();

        // Back-to-front entities inserted in reverse order.
        for step in (0..40).rev() {
            let coord = CoordStruct::new(step * LEPTONS_PER_CELL, step * LEPTONS_PER_CELL, 0);
            items.push(RenderableItem {
                world_coord: coord,
                z_layer_bias: 0,
                region: reg,
                anchor_offset_px: [0, 0],
                palette_id: 0,
                house_id: (step % 8) as u8,
                shade_level: 16,
                flags: SpriteFlags::NONE,
                pass: RenderPass::OpaqueEntity,
            });
        }
        // Off-screen entity that must be frustum-culled.
        items.push(RenderableItem {
            world_coord: CoordStruct::new(500 * LEPTONS_PER_CELL, 0, 0),
            z_layer_bias: 0,
            region: reg,
            anchor_offset_px: [0, 0],
            palette_id: 0,
            house_id: 1,
            shade_level: 16,
            flags: SpriteFlags::NONE,
            pass: RenderPass::OpaqueEntity,
        });
        // Pass 3 items submitted out-of-layer order (HUD first, then FX, then Shadow).
        let center = CoordStruct::new(4 * LEPTONS_PER_CELL, 4 * LEPTONS_PER_CELL, 0);
        items.push(RenderableItem {
            world_coord: center,
            z_layer_bias: 0,
            region: reg,
            anchor_offset_px: [0, 0],
            palette_id: 0,
            house_id: 1,
            shade_level: 16,
            flags: SpriteFlags::SELECTION_HUD,
            pass: RenderPass::TranslucentAndHud,
        });
        items.push(RenderableItem {
            world_coord: center,
            z_layer_bias: 0,
            region: reg,
            anchor_offset_px: [0, 0],
            palette_id: 0,
            house_id: 1,
            shade_level: 16,
            flags: SpriteFlags::ADDITIVE_FX,
            pass: RenderPass::TranslucentAndHud,
        });
        items.push(RenderableItem {
            world_coord: center,
            z_layer_bias: 0,
            region: reg,
            anchor_offset_px: [0, 0],
            palette_id: 0,
            house_id: 1,
            shade_level: 16,
            flags: SpriteFlags::SHADOW_50,
            pass: RenderPass::TranslucentAndHud,
        });

        let mut batcher = SceneBatcher::with_capacity(64);
        let mut batch = FrameDrawBatch::default();
        batcher.build_frame(viewport, None, &items, &mut batch);

        assert!(batch.culled_count >= 1);
        assert!(batch.pass_entities.len() >= 10);
        for pair in batch.pass_entities.windows(2) {
            assert!(
                pair[0].screen_y() <= pair[1].screen_y(),
                "isometric Y order violated: {} > {}",
                pair[0].screen_y(),
                pair[1].screen_y()
            );
        }

        // Verify Pass 3 enforces Shadow -> FX -> HUD ordering.
        assert_eq!(batch.pass_fx_hud.len(), 3);
        assert!(batch.pass_fx_hud[0].has_flag(SpriteFlags::SHADOW_50));
        assert!(batch.pass_fx_hud[1].has_flag(SpriteFlags::ADDITIVE_FX));
        assert!(batch.pass_fx_hud[2].has_flag(SpriteFlags::SELECTION_HUD));
    }
}
