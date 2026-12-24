//! Unified tactical visual renderer driving `R8AtlasPacker`, multi-palette `PaletteLightingLut`,
//! `TerrainChunkGrid`, `SceneBatcher`, `HeadlessSoftwareRenderer`, `RadarMinimapSynthesizer`,
//! Mode-A 32-direction `.VXL`+`.HVA` voxel baking, real `.TMP` terrain, `.SHP` buildings/anims/
//! infantry sequences, and crisp procedural fallback sprites for zero-asset tests.

use std::collections::BTreeMap;

use ra_core::{
    lerp_angle_256, world_to_screen_px, CellCoord, CoordStruct, Dir256, EditionId, GenerationalId,
    MemoryVfs, ISO_TILE_HEIGHT, ISO_TILE_WIDTH, LEPTONS_PER_CELL,
};
use ra_formats::{HvaFile, NormalMode, ShpFile, TmpFile, VxlFile};
use ra_ini::{ArtRegistry, InfantrySequence, ResolvedArt, TechnoCategory};
use ra_path::{BridgeKind, MovementZone, TerrainKind};
use ra_render::{
    bake_voxel_limbs_32_directions, build_westwood_normal_table, AtlasRegion, CameraViewport,
    FrameDrawBatch, HeadlessSoftwareRenderer, HouseColorPreset, HvaTransform3x4, LaserBeamCmd,
    PackedVoxelHull32, PaletteData, PaletteLightingLut, R8AtlasPacker, R8SpriteInput, RadarBlip,
    RadarMinimapSynthesizer, RadarPing, RadarPowerState, RadarSize, RadarTerrainCell,
    RadarViewportBox, RadarVisibility, RenderPass, RenderableItem, SceneBatcher, SelectionBoxCmd,
    SpriteFlags, SpriteInstance, TacticalCamera, TerrainChunkGrid, TerrainTileSprite, VoxelCell,
    VoxelNormalMode, VoxelSpanVolume, NEUTRAL_SHADE_LEVEL,
};
use ra_sim::{
    SimWorld, UNIT_FLAG_AIRBORNE, UNIT_FLAG_BUILDING, UNIT_FLAG_CHRONO_FROZEN, UNIT_FLAG_CLOAKED,
    UNIT_FLAG_DEPLOYED, UNIT_FLAG_FORCE_SHIELD, UNIT_FLAG_HARVESTER, UNIT_FLAG_IRON_CURTAIN,
    UNIT_FLAG_MIND_CONTROLLED, UNIT_FLAG_PRONE, UNIT_FLAG_REPAIRING,
};

use crate::editions::edition_ambient_tint;

/// Empirically verified uniform Westwood `.VXL` voxel scale producing crisp, gap-free RA2 tanks.
const VOXEL_BAKE_SCALE: f32 = 0.62;
/// Canonical Westwood isometric sun vector for voxel directional shading and ground shadows.
const VOXEL_SUN_DIR: [f32; 3] = [0.577_350_3, -0.577_350_3, 0.577_350_3];

/// Interactive building placement cursor preview passed from `GameApp` into `TacticalVisuals`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementPreview {
    pub origin: CellCoord,
    pub width: u8,
    pub height: u8,
    pub valid: bool,
    pub in_build_radius: bool,
}

/// Short-lived visual impact/explosion flash rendered over recent combat detonations.
#[derive(Clone, Copy, Debug)]
struct CombatImpactFx {
    coord: CoordStruct,
    owner_house: u8,
    age_ticks: u16,
    max_ticks: u16,
    big: bool,
}

/// Active procedural fallback sprite handles packed into `R8AtlasPacker`.
#[derive(Clone, Copy, Debug, Default)]
struct SpriteCatalog {
    tile_grass: AtlasRegion,
    tile_road: AtlasRegion,
    tile_water: AtlasRegion,
    tile_ore: AtlasRegion,
    tile_gem: AtlasRegion,
    tile_bridge: AtlasRegion,
    tile_placement_ok: AtlasRegion,
    tile_placement_bad: AtlasRegion,
    infantry: AtlasRegion,
    tank: AtlasRegion,
    heavy_tank: AtlasRegion,
    harvester: AtlasRegion,
    aircraft: AtlasRegion,
    ship: AtlasRegion,
    building_cy: AtlasRegion,
    building_power: AtlasRegion,
    building_factory: AtlasRegion,
    building_defense: AtlasRegion,
    crate_box: AtlasRegion,
    projectile: AtlasRegion,
    shadow_oval: AtlasRegion,
}

/// Packed real `.TMP` isometric diamond tile plus optional cliff/bridge overhang & radar colors.
#[derive(Clone, Copy, Debug)]
struct PackedTmpTile {
    diamond: AtlasRegion,
    extra: Option<(AtlasRegion, i16, i16)>,
    radar_left: [u8; 3],
    radar_right: [u8; 3],
}

/// Real `.TMP` terrain tiles, `.SHP` ore/gem overlays, and crate/projectile FX loaded from VFS.
#[derive(Clone, Debug, Default)]
struct TerrainAssetBank {
    grass: Vec<PackedTmpTile>,
    water: Vec<PackedTmpTile>,
    road: Vec<PackedTmpTile>,
    bridge: Vec<PackedTmpTile>,
    cliff: Vec<PackedTmpTile>,
    ore_frames: Vec<AtlasRegion>,
    gem_frames: Vec<AtlasRegion>,
    crate_region: Option<AtlasRegion>,
    projectile_region: Option<AtlasRegion>,
}

impl TerrainAssetBank {
    #[inline]
    fn has_authentic_terrain(&self) -> bool {
        !self.grass.is_empty()
            || !self.water.is_empty()
            || !self.road.is_empty()
            || !self.bridge.is_empty()
            || !self.cliff.is_empty()
    }
}

/// Packed looping building animation (e.g. `ggcnst_a.shp`, `ggpowr_a.shp`, `ggweap_a.shp`).
#[derive(Clone, Debug)]
struct CachedShpAnim {
    frames: Vec<AtlasRegion>,
}

/// Cached authentic Westwood visual art entry packed into `R8AtlasPacker` on demand.
#[derive(Clone, Debug)]
enum CachedTechnoArt {
    Voxel {
        hull: Box<PackedVoxelHull32>,
        turret: Option<Box<PackedVoxelHull32>>,
        turret_lift_px: i16,
        is_remappable: bool,
    },
    BuildingShp {
        healthy: AtlasRegion,
        healthy_shadow: Option<AtlasRegion>,
        damaged: Option<AtlasRegion>,
        damaged_shadow: Option<AtlasRegion>,
        active_anims: Vec<CachedShpAnim>,
        is_remappable: bool,
    },
    InfantryShp {
        shp: ShpFile,
        body_count: usize,
        has_shadow_half: bool,
        sequence: InfantrySequence,
        packed_body: BTreeMap<usize, AtlasRegion>,
        packed_shadow: BTreeMap<usize, AtlasRegion>,
        is_remappable: bool,
    },
    VehicleShp {
        shp: ShpFile,
        body_count: usize,
        has_shadow_half: bool,
        packed_body: BTreeMap<usize, AtlasRegion>,
        packed_shadow: BTreeMap<usize, AtlasRegion>,
        is_remappable: bool,
    },
    ProceduralFallback,
}

/// Zero-allocation numeric key identifying a techno's sprite cache slot `(edition, category, type_id)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TechnoCacheKey {
    edition: u8,
    category: u8,
    type_id: u16,
}

impl TechnoCacheKey {
    #[inline]
    const fn new(edition: u8, category: TechnoCategory, type_id: u16) -> Self {
        let cat = match category {
            TechnoCategory::Infantry => 0,
            TechnoCategory::Vehicle => 1,
            TechnoCategory::Aircraft => 2,
            TechnoCategory::Building => 3,
        };
        Self {
            edition,
            category: cat,
            type_id,
        }
    }

    #[inline]
    const fn cat_index(self) -> usize {
        (self.category as usize) & 3
    }

    #[inline]
    const fn type_index(self) -> usize {
        self.type_id as usize
    }
}

/// Pre-indexed cache slot avoiding per-frame string formatting, `BTreeMap` lookups, and
/// `RulesRegistry::techno` case-folding allocations in the steady-state render loop.
#[derive(Clone, Debug)]
struct CachedTechnoSlot {
    edition: u8,
    name_sig: u64,
    art: CachedTechnoArt,
    is_power_consumer: bool,
    is_factory: bool,
    is_primary_cap: bool,
    fallback_region: AtlasRegion,
    fallback_anchor: [i16; 2],
}

/// Non-allocating FNV-1a 64-bit hash of an ASCII-lowercased techno type identifier.
#[inline]
fn hash_ascii_lower_u64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Complete per-app rendering state producing GPU `SpriteInstance` batches, `RGBA8` framebuffers,
/// and `128×128` isometric diamond radar minimaps.
#[derive(Clone, Debug)]
pub struct TacticalVisuals {
    pub width: u32,
    pub height: u32,
    pub map_w: u16,
    pub map_h: u16,
    pub atlas: R8AtlasPacker,
    pub lut: PaletteLightingLut,
    /// Primary faction-remapped unit/building palette (`unit{th}.pal`).
    pub palette_id: u8,
    /// Unremapped terrain/ore/gem palette (`iso{th}.pal`) preserving indices `16..=31`.
    pub iso_palette_id: u8,
    /// Unremapped fire/FX/muzzle palette (`anim.pal`) preserving indices `16..=31`.
    pub anim_palette_id: u8,
    /// Unremapped unit palette for `Remapable=no` civilian buildings & props.
    pub unit_unremapped_palette_id: u8,
    /// Fixed unremapped tactical HUD overlay palette (green/red placement grid & UI markers).
    pub hud_palette_id: u8,
    /// Active Westwood theater code (`TEMPERATE`, `SNOW`, `URBAN`, `NEWURBAN`, `DESERT`, `LUNAR`).
    pub theater: String,
    pub terrain_chunks: TerrainChunkGrid,
    pub batcher: SceneBatcher,
    pub batch: FrameDrawBatch,
    pub flat_instances: Vec<SpriteInstance>,
    pub software: HeadlessSoftwareRenderer,
    pub radar: RadarMinimapSynthesizer,
    pub camera: TacticalCamera,
    pub radar_pings: Vec<RadarPing>,
    combat_fx: Vec<CombatImpactFx>,
    cameo_palette: PaletteData,
    house_color_slots: BTreeMap<u8, u8>,
    sprites: SpriteCatalog,
    terrain_bank: TerrainAssetBank,
    /// Pre-indexed zero-allocation sprite art cache partitioned by `TechnoCategory` (`0..4`)
    /// and indexed directly by `world.cold.type_id[idx]`.
    techno_slots: [Vec<Option<CachedTechnoSlot>>; 4],
    /// Telemetry counter incremented strictly on cache miss / lazy init (zero in steady state).
    techno_cache_misses: u64,
    frame_counter: u64,
    last_radar_tick: Option<u32>,
    last_radar_origin: [i32; 2],
    last_radar_shroud: bool,
    radar_terrain_scratch: Vec<RadarTerrainCell>,
    radar_blips_scratch: Vec<RadarBlip>,
    items_scratch: Vec<RenderableItem>,
    lasers_scratch: Vec<LaserBeamCmd>,
    selections_scratch: Vec<SelectionBoxCmd>,
}

impl TacticalVisuals {
    /// Initializes all rendering buffers for `(width, height)` and `edition`.
    pub fn new(
        edition: EditionId,
        width: u32,
        height: u32,
        map_w: u16,
        map_h: u16,
        vfs: &MemoryVfs,
    ) -> Self {
        let w = width.clamp(160, 2560);
        let h = height.clamp(120, 1440);
        let theater = String::from("TEMPERATE");
        let mut atlas = new_main_atlas();
        let sprites = pack_procedural_sprites(&mut atlas);

        let (
            lut,
            unit_pal_id,
            iso_pal_id,
            anim_pal_id,
            unit_unremapped_pal_id,
            hud_pal_id,
            cameo_palette,
            terrain_bank,
        ) = build_theater_resources(edition, &theater, &mut atlas, vfs);

        let software = HeadlessSoftwareRenderer::new(w, h).unwrap_or_else(|_| {
            HeadlessSoftwareRenderer::new(640, 400).unwrap_or_else(|_| unreachable_fallback())
        });
        let radar = RadarMinimapSynthesizer::new(RadarSize::Size128)
            .unwrap_or_else(|_| unreachable_radar_fallback());

        let (min_px, max_px) = map_pixel_bounds(map_w, map_h);
        let mut camera = TacticalCamera::new(w as i32, h as i32, min_px, max_px);
        camera.center_on_world(
            CellCoord::new((map_w / 3) as i16, (map_h / 3) as i16).to_lepton_center(0),
        );
        camera.snap_to_target();

        Self {
            width: w,
            height: h,
            map_w,
            map_h,
            atlas,
            lut,
            palette_id: unit_pal_id,
            iso_palette_id: iso_pal_id,
            anim_palette_id: anim_pal_id,
            unit_unremapped_palette_id: unit_unremapped_pal_id,
            hud_palette_id: hud_pal_id,
            theater,
            terrain_chunks: TerrainChunkGrid::new(map_w, map_h),
            batcher: SceneBatcher::with_capacity(512),
            batch: FrameDrawBatch::with_capacity(2048, 512, 512),
            flat_instances: Vec::with_capacity(3072),
            software,
            radar,
            camera,
            radar_pings: Vec::new(),
            combat_fx: Vec::new(),
            cameo_palette,
            house_color_slots: BTreeMap::new(),
            sprites,
            terrain_bank,
            techno_slots: core::array::from_fn(|_| Vec::new()),
            techno_cache_misses: 0,
            frame_counter: 0,
            last_radar_tick: None,
            last_radar_origin: [i32::MIN, i32::MIN],
            last_radar_shroud: false,
            radar_terrain_scratch: Vec::with_capacity(usize::from(map_w) * usize::from(map_h)),
            radar_blips_scratch: Vec::with_capacity(256),
            items_scratch: Vec::with_capacity(512),
            lasers_scratch: Vec::with_capacity(64),
            selections_scratch: Vec::with_capacity(128),
        }
    }

    /// Returns the active Westwood `cameo.pal` (falling back to the active unit palette) for `60×48` cameo decoding.
    #[inline]
    pub fn cameo_palette(&self) -> &PaletteData {
        &self.cameo_palette
    }

    /// Returns `true` when authentic Westwood `.TMP` terrain tiles are loaded from VFS.
    #[inline]
    pub fn has_authentic_terrain(&self) -> bool {
        self.terrain_bank.has_authentic_terrain()
    }

    /// Returns the number of cached technos currently backed by authentic `.SHP` or `.VXL` assets.
    pub fn authentic_techno_cache_count(&self) -> usize {
        self.techno_slots
            .iter()
            .flat_map(|slots| slots.iter())
            .filter_map(|slot| slot.as_ref())
            .filter(|slot| !matches!(slot.art, CachedTechnoArt::ProceduralFallback))
            .count()
    }

    /// Returns total techno sprite cache misses since creation or last theme reset (steady-state = 0/frame).
    #[inline]
    pub const fn techno_cache_misses(&self) -> u64 {
        self.techno_cache_misses
    }

    /// Updates active theater (`TEMPERATE`/`SNOW`/`URBAN`/`NEWURBAN`/`DESERT`/`LUNAR`) and reloads assets.
    pub fn set_theater(
        &mut self,
        theater: &str,
        edition: EditionId,
        map_w: u16,
        map_h: u16,
        vfs: &MemoryVfs,
    ) {
        self.theater = if theater.trim().is_empty() {
            String::from("TEMPERATE")
        } else {
            theater.trim().to_ascii_uppercase()
        };
        self.apply_edition_theme(edition, map_w, map_h, vfs);
    }

    /// Refreshes multi-palette LUTs, `.TMP` terrain bank, and dynamic `.SHP`/`.VXL` cache
    /// when switching editions or mounting VFS assets.
    pub fn apply_edition_theme(
        &mut self,
        edition: EditionId,
        map_w: u16,
        map_h: u16,
        vfs: &MemoryVfs,
    ) {
        let mut atlas = new_main_atlas();
        let sprites = pack_procedural_sprites(&mut atlas);
        let (
            mut lut,
            unit_pal_id,
            iso_pal_id,
            anim_pal_id,
            unit_unremapped_pal_id,
            hud_pal_id,
            cameo_palette,
            terrain_bank,
        ) = build_theater_resources(edition, &self.theater, &mut atlas, vfs);

        // Preserve configured house colors across live VFS asset reloads.
        for (&house_id, &color_slot) in &self.house_color_slots {
            let preset =
                HouseColorPreset::ALL[usize::from(color_slot) % HouseColorPreset::ALL.len()];
            let rgb = preset.rgb();
            lut.set_house_color(house_id, rgb);
            self.radar.set_house_color(house_id, rgb);
        }

        self.atlas = atlas;
        self.sprites = sprites;
        self.lut = lut;
        self.palette_id = unit_pal_id;
        self.iso_palette_id = iso_pal_id;
        self.anim_palette_id = anim_pal_id;
        self.unit_unremapped_palette_id = unit_unremapped_pal_id;
        self.hud_palette_id = hud_pal_id;
        self.cameo_palette = cameo_palette;
        self.terrain_bank = terrain_bank;
        for slots in &mut self.techno_slots {
            slots.clear();
        }
        self.combat_fx.clear();

        self.map_w = map_w;
        self.map_h = map_h;
        self.terrain_chunks = TerrainChunkGrid::new(map_w, map_h);
        self.terrain_chunks.mark_all_dirty();
        let (min_px, max_px) = map_pixel_bounds(map_w, map_h);
        let prev_origin = self.camera.origin_px();
        self.camera = TacticalCamera::new(self.width as i32, self.height as i32, min_px, max_px);
        self.camera.pan_delta_px(
            prev_origin[0] - self.camera.origin_px()[0],
            prev_origin[1] - self.camera.origin_px()[1],
        );
        self.camera.snap_to_target();
        self.radar_pings.clear();
        self.last_radar_tick = None;
    }

    /// Resizes the active software framebuffer and camera viewport (`320..=1600` × `200..=1080`,
    /// even-aligned) while preserving the camera center and without resetting the live match.
    pub fn resize_viewport(&mut self, width: u32, height: u32) -> (u32, u32) {
        let w = (width.clamp(320, 1600) & !1).max(320);
        let h = (height.clamp(200, 1080) & !1).max(200);
        if w == self.width && h == self.height {
            return (w, h);
        }
        let old_w = self.width as i32;
        let old_h = self.height as i32;
        if let Ok(fb) = HeadlessSoftwareRenderer::new(w, h) {
            self.software = fb;
        }
        self.width = w;
        self.height = h;
        self.camera.set_viewport_size(w as i32, h as i32);
        self.camera
            .pan_delta_px((old_w - w as i32) / 2, (old_h - h as i32) / 2);
        self.camera.snap_to_target();
        self.last_radar_tick = None;
        (w, h)
    }

    /// Records a transient impact/explosion starburst flash at `coord`.
    pub fn push_impact_fx(&mut self, coord: CoordStruct, owner_house: u8, big: bool) {
        if self.combat_fx.len() >= 48 {
            self.combat_fx.remove(0);
        }
        self.combat_fx.push(CombatImpactFx {
            coord,
            owner_house,
            age_ticks: 0,
            max_ticks: if big { 10 } else { 6 },
            big,
        });
    }

    /// Forces the radar minimap to resynthesize on the next `render_world` call.
    #[inline]
    pub fn invalidate_radar(&mut self) {
        self.last_radar_tick = None;
    }

    /// Updates house faction colors on both the palette LUT and radar minimap synthesizer.
    pub fn configure_house_color(&mut self, house_id: u8, color_slot: u8) {
        self.house_color_slots.insert(house_id, color_slot);
        let preset = HouseColorPreset::ALL[usize::from(color_slot) % HouseColorPreset::ALL.len()];
        let rgb = preset.rgb();
        self.lut.set_house_color(house_id, rgb);
        self.radar.set_house_color(house_id, rgb);
        self.last_radar_tick = None;
    }

    /// Adds an animated radar ping beacon (e.g., attack alert or superweapon fire).
    pub fn push_radar_ping(&mut self, cell: CellCoord, color_rgba: [u8; 4], max_ticks: u16) {
        if self.radar_pings.len() >= 16 {
            self.radar_pings.remove(0);
        }
        self.radar_pings.push(RadarPing {
            cell,
            color_rgba,
            age_ticks: 0,
            max_ticks: max_ticks.max(10),
        });
    }

    /// Advances ping and combat impact animations by one simulation tick.
    pub fn step_visual_pings(&mut self) {
        for p in &mut self.radar_pings {
            p.age_ticks = p.age_ticks.saturating_add(1);
        }
        self.radar_pings.retain(|p| p.age_ticks < p.max_ticks);
        for fx in &mut self.combat_fx {
            fx.age_ticks = fx.age_ticks.saturating_add(1);
        }
        self.combat_fx.retain(|fx| fx.age_ticks < fx.max_ticks);
    }

    /// Builds the 3-pass `SpriteInstance` batch, rasterizes the RGBA8 battlefield framebuffer
    /// (including lasers, selections, drag marquee, placement footprint, and optional F10 debug
    /// overlays), and updates the `128×128` isometric diamond radar minimap.
    #[allow(clippy::too_many_arguments)]
    pub fn render_world(
        &mut self,
        world: &SimWorld,
        player_house: u8,
        selected_units: &[GenerationalId],
        marquee: Option<([i32; 2], [i32; 2])>,
        placement: Option<PlacementPreview>,
        alpha_q16: u16,
        shroud_revealed: bool,
        debug_overlay: bool,
        vfs: &MemoryVfs,
        art: &ArtRegistry,
    ) {
        self.frame_counter = self.frame_counter.saturating_add(1);

        // 1. Rebuild any dirty 16x16 isometric terrain chunks using real `.TMP` tiles & `.SHP` ore/gems.
        let sprites = self.sprites;
        let iso_pal = self.iso_palette_id;
        let has_real_terrain = self.terrain_bank.has_authentic_terrain();
        let terrain_bank = &self.terrain_bank;

        self.terrain_chunks.rebuild_dirty_chunks(|cell, out_tiles| {
            let terrain = world.grid.terrain_at(cell);
            let bridge = world.grid.bridge_kind_at(cell);
            let ore = world.ore.get(cell);
            let elev_lvl = i32::from(world.grid.elevation_at(cell));
            let (wx, wy) = TerrainChunkGrid::cell_diamond_top_left_px(cell, elev_lvl * 104);
            let cell_hash = cell_variant_hash(cell);

            let picked_real: Option<&PackedTmpTile> = if bridge != BridgeKind::None {
                pick_slice(&terrain_bank.bridge, cell_hash)
                    .or_else(|| pick_slice(&terrain_bank.road, cell_hash))
            } else {
                match terrain {
                    TerrainKind::Water => pick_slice(&terrain_bank.water, cell_hash),
                    TerrainKind::Road => pick_slice(&terrain_bank.road, cell_hash),
                    TerrainKind::Cliff => pick_slice(&terrain_bank.cliff, cell_hash)
                        .or_else(|| pick_slice(&terrain_bank.grass, cell_hash)),
                    _ => pick_slice(&terrain_bank.grass, cell_hash),
                }
            };

            if let Some(real_tile) = picked_real {
                out_tiles.push(TerrainTileSprite {
                    world_screen_x: wx,
                    world_screen_y: wy,
                    region: real_tile.diamond,
                    palette_id: iso_pal,
                    house_id: 0,
                    shade_level: NEUTRAL_SHADE_LEVEL,
                    flags: SpriteFlags::NONE,
                });
                if let Some((extra_reg, dx, dy)) = real_tile.extra {
                    out_tiles.push(TerrainTileSprite {
                        world_screen_x: wx + i32::from(dx),
                        world_screen_y: wy + i32::from(dy),
                        region: extra_reg,
                        palette_id: iso_pal,
                        house_id: 0,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::NONE,
                    });
                }
            } else {
                let region = if bridge != BridgeKind::None {
                    sprites.tile_bridge
                } else if ore.amount > 0 && !has_real_terrain {
                    if ore.is_gem {
                        sprites.tile_gem
                    } else {
                        sprites.tile_ore
                    }
                } else {
                    match terrain {
                        TerrainKind::Water => sprites.tile_water,
                        TerrainKind::Road => sprites.tile_road,
                        _ => sprites.tile_grass,
                    }
                };
                let shade = if has_real_terrain {
                    NEUTRAL_SHADE_LEVEL
                } else {
                    (NEUTRAL_SHADE_LEVEL as i32 + ((cell.x + cell.y) & 1) as i32 - 1).clamp(8, 24)
                        as u8
                };
                out_tiles.push(TerrainTileSprite {
                    world_screen_x: wx,
                    world_screen_y: wy,
                    region,
                    palette_id: iso_pal,
                    house_id: 0,
                    shade_level: shade,
                    flags: SpriteFlags::NONE,
                });
            }

            // Overlay authentic `.SHP` gold ore (`tib01.tem`) or gems (`gem01.tem`) on top of base tile.
            if ore.amount > 0 {
                let shp_frames = if ore.is_gem {
                    &terrain_bank.gem_frames
                } else {
                    &terrain_bank.ore_frames
                };
                if !shp_frames.is_empty() {
                    let f_idx =
                        (usize::from(ore.amount).saturating_sub(1)).min(shp_frames.len() - 1);
                    let reg = shp_frames[f_idx];
                    out_tiles.push(TerrainTileSprite {
                        world_screen_x: wx + (ISO_TILE_WIDTH / 2) + i32::from(reg.offset_x),
                        world_screen_y: wy + (ISO_TILE_HEIGHT / 2) + i32::from(reg.offset_y),
                        region: reg,
                        palette_id: iso_pal,
                        house_id: 0,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::NONE,
                    });
                } else if picked_real.is_some() {
                    // Real terrain TMP loaded without tib01/gem01 SHP -> keep ore visible with procedural diamond.
                    let proc_ore = if ore.is_gem {
                        sprites.tile_gem
                    } else {
                        sprites.tile_ore
                    };
                    out_tiles.push(TerrainTileSprite {
                        world_screen_x: wx,
                        world_screen_y: wy,
                        region: proc_ore,
                        palette_id: iso_pal,
                        house_id: 0,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::NONE,
                    });
                }
            }
        });

        // 2. Collect dynamic units, buildings, crates, projectiles, lasers, and selection brackets.
        let viewport = self.camera.to_viewport(128);
        self.items_scratch.clear();
        self.lasers_scratch.clear();
        self.selections_scratch.clear();
        self.radar_blips_scratch.clear();

        let house_vis = world.house(player_house);
        let unit_pal_id = self.palette_id;
        let unit_unremapped_pal_id = self.unit_unremapped_palette_id;
        let anim_pal_id = self.anim_palette_id;
        let (th_char, th_ext) = theater_char_and_ext(&self.theater);

        // Crates
        let crate_reg = self.terrain_bank.crate_region.unwrap_or(sprites.crate_box);
        let crate_anchor = if self.terrain_bank.crate_region.is_some() {
            [0, 0]
        } else {
            [-8, -10]
        };
        let crate_pal = if self.terrain_bank.crate_region.is_some() {
            unit_unremapped_pal_id
        } else {
            unit_pal_id
        };
        for cr in &world.crates {
            let coord = cr.cell.to_lepton_center(0);
            self.items_scratch.push(RenderableItem {
                world_coord: coord,
                z_layer_bias: 32,
                region: crate_reg,
                anchor_offset_px: crate_anchor,
                palette_id: crate_pal,
                house_id: 1,
                shade_level: NEUTRAL_SHADE_LEVEL,
                flags: SpriteFlags::NONE,
                pass: RenderPass::OpaqueEntity,
            });
        }

        // Units & buildings
        let unit_count = world.units.len();
        for idx in 0..unit_count {
            if !world.units.is_alive(idx) {
                continue;
            }
            let id = world.units.id_at(idx);
            let house = world.units.house_id[idx];
            let curr = world.units.coord_at(idx);
            let prev = CoordStruct::new(
                world.interp.prev_pos_x.get(idx).copied().unwrap_or(curr.x),
                world.interp.prev_pos_y.get(idx).copied().unwrap_or(curr.y),
                world.interp.prev_pos_z.get(idx).copied().unwrap_or(curr.z),
            );
            let interp_coord = ra_render::interpolate_coord_q16(prev, curr, alpha_q16);
            let cell = interp_coord.to_cell();

            let is_enemy = house != player_house;
            let visible = shroud_revealed
                || !is_enemy
                || house_vis.is_some_and(|h| h.fog_visible.is_set(cell));

            let is_building = world.units.has_flag(idx, UNIT_FLAG_BUILDING);
            let fw = world
                .cold
                .foundation_w
                .get(idx)
                .copied()
                .unwrap_or(1)
                .max(1);
            let fh = world
                .cold
                .foundation_h
                .get(idx)
                .copied()
                .unwrap_or(1)
                .max(1);

            if visible {
                self.radar_blips_scratch.push(RadarBlip {
                    cell,
                    house_id: house,
                    footprint: [fw, fh],
                    is_building,
                    is_ally: !is_enemy,
                    under_attack: false,
                });
            }
            if !visible {
                continue;
            }

            let category = world.units.category_at(idx);
            let raw_type_id = world.cold.type_id.get(idx).copied().unwrap_or(0);
            let cache_key = TechnoCacheKey::new(world.edition as u8, category, raw_type_id);
            let type_name = world.entity_type_name(id).unwrap_or("");
            let name_sig = hash_ascii_lower_u64(type_name);
            self.ensure_techno_cached(
                cache_key, name_sig, type_name, category, idx, world, vfs, art, th_char, th_ext,
            );

            let mut flags = SpriteFlags::NONE;
            if world.units.has_flag(idx, UNIT_FLAG_CLOAKED) {
                flags = flags.union(SpriteFlags::STEALTH_ALPHA);
            }
            if world.units.has_flag(idx, UNIT_FLAG_CHRONO_FROZEN) {
                flags = flags.union(SpriteFlags::CHRONOSHIFT);
            }
            if world.units.has_flag(idx, UNIT_FLAG_IRON_CURTAIN)
                || world.units.has_flag(idx, UNIT_FLAG_FORCE_SHIELD)
            {
                flags = flags.union(SpriteFlags::IRON_CURTAIN);
            }
            if world.units.has_flag(idx, UNIT_FLAG_MIND_CONTROLLED) {
                flags = flags.union(SpriteFlags::PSYCHIC_PULSE);
            }
            if world
                .extensions
                .shields
                .get(&id.to_u64())
                .is_some_and(|s| s.current > 0 && !s.broken)
            {
                flags = flags.union(SpriteFlags::SHIELD_RIM);
            }

            let z_bias = if world.units.has_flag(idx, UNIT_FLAG_AIRBORNE) {
                1024
            } else if is_building {
                64
            } else {
                128
            };
            let ground_coord = CoordStruct::new(interp_coord.x, interp_coord.y, 0);

            let hp = world.units.hp[idx].max(0);
            let max_hp = world.cold.max_hp.get(idx).copied().unwrap_or(100).max(1);
            let is_damaged = hp.saturating_mul(2) < max_hp;

            let curr_body_dir = Dir256::new(world.units.body_facing[idx]);
            let prev_body_dir = Dir256::new(
                world
                    .interp
                    .prev_body_facing
                    .get(idx)
                    .copied()
                    .unwrap_or(curr_body_dir.raw()),
            );
            let body_dir =
                lerp_angle_256(prev_body_dir, curr_body_dir, i32::from(alpha_q16), 65_536);

            let curr_tur_dir = Dir256::new(world.units.turret_facing[idx]);
            let prev_tur_dir = Dir256::new(
                world
                    .interp
                    .prev_turret_facing
                    .get(idx)
                    .copied()
                    .unwrap_or(curr_tur_dir.raw()),
            );
            let tur_dir = lerp_angle_256(prev_tur_dir, curr_tur_dir, i32::from(alpha_q16), 65_536);

            // Emit authentic `.VXL`/`.SHP` sprites (or pre-resolved procedural fallback) via O(1)
            // flat slice lookup with zero per-entity heap allocations in the steady-state loop.
            let (is_infantry_shp, is_vehicle_shp, is_power_consumer, is_factory, is_primary_cap) =
                match self.get_techno_slot(cache_key) {
                    Some(slot) => (
                        matches!(slot.art, CachedTechnoArt::InfantryShp { .. }),
                        matches!(slot.art, CachedTechnoArt::VehicleShp { .. }),
                        slot.is_power_consumer,
                        slot.is_factory,
                        slot.is_primary_cap,
                    ),
                    None => (false, false, false, false, false),
                };
            let (sel_region, sel_anchor) = if is_infantry_shp {
                let is_deployed = world.units.has_flag(idx, UNIT_FLAG_DEPLOYED);
                let is_prone = world.units.has_flag(idx, UNIT_FLAG_PRONE);
                let is_firing = world.units.cooldown[idx] > 0
                    && world.units.target_id[idx] != GenerationalId::INVALID.to_u64();
                let is_moving = prev.x != curr.x
                    || prev.y != curr.y
                    || world.cold.has_move_order.get(idx).copied().unwrap_or(0) != 0;

                let (body_reg, shadow_reg, is_remappable) = self.fetch_infantry_shp_frame(
                    cache_key,
                    body_dir,
                    world.tick,
                    is_deployed,
                    is_prone,
                    is_firing,
                    is_moving,
                );
                let pal = if is_remappable {
                    unit_pal_id
                } else {
                    unit_unremapped_pal_id
                };

                if let Some(sh) = shadow_reg.filter(|r| !r.is_empty()) {
                    self.items_scratch.push(RenderableItem {
                        world_coord: ground_coord,
                        z_layer_bias: -16,
                        region: sh,
                        anchor_offset_px: [0, 0],
                        palette_id: pal,
                        house_id: house,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::SHADOW_50,
                        pass: RenderPass::TranslucentAndHud,
                    });
                } else {
                    self.items_scratch.push(RenderableItem {
                        world_coord: ground_coord,
                        z_layer_bias: -16,
                        region: sprites.shadow_oval,
                        anchor_offset_px: [-8, -3],
                        palette_id: pal,
                        house_id: house,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::SHADOW_50,
                        pass: RenderPass::TranslucentAndHud,
                    });
                }

                self.items_scratch.push(RenderableItem {
                    world_coord: interp_coord,
                    z_layer_bias: z_bias,
                    region: body_reg,
                    anchor_offset_px: [0, 0],
                    palette_id: pal,
                    house_id: house,
                    shade_level: NEUTRAL_SHADE_LEVEL,
                    flags,
                    pass: RenderPass::OpaqueEntity,
                });

                (body_reg, [0, 0])
            } else if is_vehicle_shp {
                let (body_reg, shadow_reg, is_remappable) =
                    self.fetch_vehicle_shp_frame(cache_key, body_dir);
                let pal = if is_remappable {
                    unit_pal_id
                } else {
                    unit_unremapped_pal_id
                };

                if let Some(sh) = shadow_reg.filter(|r| !r.is_empty()) {
                    self.items_scratch.push(RenderableItem {
                        world_coord: ground_coord,
                        z_layer_bias: -16,
                        region: sh,
                        anchor_offset_px: [0, 0],
                        palette_id: pal,
                        house_id: house,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::SHADOW_50,
                        pass: RenderPass::TranslucentAndHud,
                    });
                } else {
                    self.items_scratch.push(RenderableItem {
                        world_coord: ground_coord,
                        z_layer_bias: -16,
                        region: sprites.shadow_oval,
                        anchor_offset_px: [-10, -4],
                        palette_id: pal,
                        house_id: house,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::SHADOW_50,
                        pass: RenderPass::TranslucentAndHud,
                    });
                }

                self.items_scratch.push(RenderableItem {
                    world_coord: interp_coord,
                    z_layer_bias: z_bias,
                    region: body_reg,
                    anchor_offset_px: [0, 0],
                    palette_id: pal,
                    house_id: house,
                    shade_level: NEUTRAL_SHADE_LEVEL,
                    flags,
                    pass: RenderPass::OpaqueEntity,
                });

                (body_reg, [0, 0])
            } else {
                let slot_opt = self.techno_slots[cache_key.cat_index()]
                    .get(cache_key.type_index())
                    .and_then(|s| s.as_ref());
                match slot_opt.map(|s| &s.art) {
                    Some(CachedTechnoArt::Voxel {
                        hull,
                        turret,
                        turret_lift_px,
                        is_remappable,
                    }) => {
                        let pal = if *is_remappable {
                            unit_pal_id
                        } else {
                            unit_unremapped_pal_id
                        };
                        let (hull_reg, hull_shadow, raw_shade) = hull.for_dir256(body_dir);
                        self.atlas.touch_page(hull_reg.layer, self.frame_counter);
                        let hull_shade = ((u16::from(raw_shade) / 2) + 8).clamp(11, 21) as u8;

                        if !hull_shadow.is_empty() {
                            self.atlas.touch_page(hull_shadow.layer, self.frame_counter);
                            self.items_scratch.push(RenderableItem {
                                world_coord: ground_coord,
                                z_layer_bias: -16,
                                region: hull_shadow,
                                anchor_offset_px: [0, 2],
                                palette_id: pal,
                                house_id: house,
                                shade_level: NEUTRAL_SHADE_LEVEL,
                                flags: SpriteFlags::SHADOW_50,
                                pass: RenderPass::TranslucentAndHud,
                            });
                        }

                        self.items_scratch.push(RenderableItem {
                            world_coord: interp_coord,
                            z_layer_bias: z_bias,
                            region: hull_reg,
                            anchor_offset_px: [0, 0],
                            palette_id: pal,
                            house_id: house,
                            shade_level: hull_shade,
                            flags,
                            pass: RenderPass::OpaqueEntity,
                        });

                        if let Some(tur) = turret.as_deref() {
                            let (tur_reg, _tur_shadow, tur_raw_shade) = tur.for_dir256(tur_dir);
                            if !tur_reg.is_empty() {
                                self.atlas.touch_page(tur_reg.layer, self.frame_counter);
                                let tur_shade =
                                    ((u16::from(tur_raw_shade) / 2) + 8).clamp(11, 21) as u8;
                                self.items_scratch.push(RenderableItem {
                                    world_coord: interp_coord,
                                    z_layer_bias: z_bias + 4,
                                    region: tur_reg,
                                    anchor_offset_px: [0, -*turret_lift_px],
                                    palette_id: pal,
                                    house_id: house,
                                    shade_level: tur_shade,
                                    flags,
                                    pass: RenderPass::OpaqueEntity,
                                });
                            }
                        }

                        (hull_reg, [0, 0])
                    }
                    Some(CachedTechnoArt::BuildingShp {
                        healthy,
                        healthy_shadow,
                        damaged,
                        damaged_shadow,
                        active_anims,
                        is_remappable,
                    }) => {
                        let pal = if *is_remappable {
                            unit_pal_id
                        } else {
                            unit_unremapped_pal_id
                        };
                        let anchor = building_top_cell_anchor_px(fw, fh);
                        let (body_reg, shadow_opt) = if is_damaged {
                            (
                                damaged.unwrap_or(*healthy),
                                damaged_shadow.or(*healthy_shadow),
                            )
                        } else {
                            (*healthy, *healthy_shadow)
                        };
                        self.atlas.touch_page(body_reg.layer, self.frame_counter);

                        if let Some(sh) = shadow_opt {
                            if !sh.is_empty() {
                                self.atlas.touch_page(sh.layer, self.frame_counter);
                                self.items_scratch.push(RenderableItem {
                                    world_coord: ground_coord,
                                    z_layer_bias: -16,
                                    region: sh,
                                    anchor_offset_px: anchor,
                                    palette_id: pal,
                                    house_id: house,
                                    shade_level: NEUTRAL_SHADE_LEVEL,
                                    flags: SpriteFlags::SHADOW_50,
                                    pass: RenderPass::TranslucentAndHud,
                                });
                            }
                        }

                        self.items_scratch.push(RenderableItem {
                            world_coord: interp_coord,
                            z_layer_bias: z_bias,
                            region: body_reg,
                            anchor_offset_px: anchor,
                            palette_id: pal,
                            house_id: house,
                            shade_level: NEUTRAL_SHADE_LEVEL,
                            flags,
                            pass: RenderPass::OpaqueEntity,
                        });

                        // Overlay cycling Westwood building ActiveAnim / IdleAnim frames at the exact same top-cell anchor.
                        for (anim_i, anim) in active_anims.iter().enumerate() {
                            if anim.frames.is_empty() {
                                continue;
                            }
                            let af = (world.tick as usize / 3) % anim.frames.len();
                            let areg = anim.frames[af];
                            if !areg.is_empty() && self.atlas.is_region_valid(areg) {
                                self.atlas.touch_page(areg.layer, self.frame_counter);
                                self.items_scratch.push(RenderableItem {
                                    world_coord: interp_coord,
                                    z_layer_bias: z_bias + 8 + anim_i as i32,
                                    region: areg,
                                    anchor_offset_px: anchor,
                                    palette_id: pal,
                                    house_id: house,
                                    shade_level: NEUTRAL_SHADE_LEVEL,
                                    flags,
                                    pass: RenderPass::OpaqueEntity,
                                });
                            }
                        }

                        (body_reg, anchor)
                    }
                    _ => {
                        // Pre-resolved procedural zero-asset fallback (zero per-frame string allocs).
                        let (region, anchor) = match slot_opt {
                            Some(slot) => (slot.fallback_region, slot.fallback_anchor),
                            None => (sprites.tank, [-12, -13]),
                        };
                        self.items_scratch.push(RenderableItem {
                            world_coord: ground_coord,
                            z_layer_bias: -16,
                            region: sprites.shadow_oval,
                            anchor_offset_px: [-10, -4],
                            palette_id: unit_pal_id,
                            house_id: house,
                            shade_level: NEUTRAL_SHADE_LEVEL,
                            flags: SpriteFlags::SHADOW_50,
                            pass: RenderPass::TranslucentAndHud,
                        });
                        self.items_scratch.push(RenderableItem {
                            world_coord: interp_coord,
                            z_layer_bias: z_bias,
                            region,
                            anchor_offset_px: anchor,
                            palette_id: unit_pal_id,
                            house_id: house,
                            shade_level: NEUTRAL_SHADE_LEVEL,
                            flags,
                            pass: RenderPass::OpaqueEntity,
                        });
                        (region, anchor)
                    }
                }
            };

            // Selection brackets & HP bar strictly for selected, damaged, or debug-overlay entities.
            let is_selected = selected_units.contains(&id);
            let hp_q8 = ((i64::from(hp) * 255) / i64::from(max_hp)).clamp(0, 255) as u8;
            let sp = world_to_screen_px(interp_coord);

            let is_repairing = is_building && world.units.has_flag(idx, UNIT_FLAG_REPAIRING);
            let house_low_power = !is_enemy && house_vis.is_some_and(|h| h.low_power);
            let is_power_consumer = is_building && is_power_consumer;

            if is_selected || hp < max_hp || is_repairing || debug_overlay {
                let raw_w = sel_region.width.max(14);
                let raw_h = sel_region.height.max(12);
                let box_w = if is_building {
                    raw_w.min(160)
                } else {
                    raw_w.min(96)
                };
                let box_h = if is_building {
                    raw_h.min(128)
                } else {
                    raw_h.min(84)
                };
                let sprite_x = sp.x - viewport.origin_x
                    + i32::from(sel_anchor[0])
                    + i32::from(sel_region.offset_x);
                let sprite_y = sp.y - viewport.origin_y
                    + i32::from(sel_anchor[1])
                    + i32::from(sel_region.offset_y);
                let sx = sprite_x + (i32::from(raw_w) - i32::from(box_w)) / 2;
                let sy = sprite_y + (i32::from(raw_h) - i32::from(box_h)) / 2;

                let bracket_rgba = if is_repairing {
                    [72, 236, 255, 255]
                } else if is_selected && is_enemy {
                    [255, 84, 84, 255]
                } else if is_selected && house_low_power && is_power_consumer {
                    [255, 168, 48, 255]
                } else if is_selected {
                    [255, 240, 80, 255]
                } else if is_enemy {
                    [240, 80, 80, 190]
                } else {
                    [90, 220, 160, 180]
                };
                let pip_count = if is_selected {
                    if is_building {
                        u8::from(is_primary_cap)
                    } else {
                        3
                    }
                } else {
                    0
                };
                let pips_filled = if is_building {
                    u8::from(pip_count > 0 && !house_low_power)
                } else {
                    world.cold.veterancy.get(idx).copied().unwrap_or(0)
                };
                self.selections_scratch.push(SelectionBoxCmd {
                    x: sx - 2,
                    y: sy - 2,
                    width: box_w.saturating_add(4),
                    height: box_h.saturating_add(4),
                    hp_ratio_q8: hp_q8,
                    bracket_rgba,
                    show_hp_bar: is_selected || hp < max_hp || is_repairing,
                    pip_count,
                    pips_filled,
                });

                // Repairing status indicator (pulsing wrench/cross above selected or repairing building).
                if is_repairing && (world.tick / 4).is_multiple_of(2) {
                    let cx = sx + i32::from(box_w) / 2;
                    let cy = sy - 14;
                    self.lasers_scratch.push(LaserBeamCmd {
                        start_px: [cx - 5, cy],
                        end_px: [cx + 5, cy],
                        inner_rgba: [220, 255, 255, 255],
                        outer_rgba: [48, 210, 255, 190],
                        thickness: 2,
                        additive: false,
                    });
                    self.lasers_scratch.push(LaserBeamCmd {
                        start_px: [cx, cy - 5],
                        end_px: [cx, cy + 5],
                        inner_rgba: [220, 255, 255, 255],
                        outer_rgba: [48, 210, 255, 190],
                        thickness: 2,
                        additive: false,
                    });
                }

                // Selected friendly factory rally line & beacon.
                if is_selected && is_building && !is_enemy && is_factory {
                    if let Some(rally_cell) = house_vis.and_then(|h| h.rally_point) {
                        let rp = world_to_screen_px(rally_cell.to_lepton_center(0));
                        let start = [sp.x - viewport.origin_x, sp.y - viewport.origin_y];
                        let end = [rp.x - viewport.origin_x, rp.y - viewport.origin_y];
                        self.lasers_scratch.push(LaserBeamCmd {
                            start_px: start,
                            end_px: end,
                            inner_rgba: [120, 255, 160, 230],
                            outer_rgba: [32, 180, 80, 140],
                            thickness: 1,
                            additive: false,
                        });
                        self.lasers_scratch.push(LaserBeamCmd {
                            start_px: [end[0], end[1]],
                            end_px: [end[0], end[1] - 12],
                            inner_rgba: [255, 240, 96, 255],
                            outer_rgba: [64, 220, 120, 180],
                            thickness: 2,
                            additive: false,
                        });
                        self.lasers_scratch.push(LaserBeamCmd {
                            start_px: [end[0], end[1] - 12],
                            end_px: [end[0] + 8, end[1] - 9],
                            inner_rgba: [255, 240, 96, 255],
                            outer_rgba: [64, 220, 120, 180],
                            thickness: 2,
                            additive: false,
                        });
                    }
                }
            }

            // Active firing tracer / Prism / Tesla beam visual when unit has live target & just fired.
            let tid_raw = world.units.target_id[idx];
            if tid_raw != GenerationalId::INVALID.to_u64() && world.units.cooldown[idx] > 0 {
                let tgt_id = GenerationalId::from_u64(tid_raw);
                if let Some(t_idx) = world.units.resolve_index(tgt_id) {
                    let target_px = world_to_screen_px(world.units.coord_at(t_idx));
                    let start = [sp.x - viewport.origin_x, sp.y - viewport.origin_y - 6];
                    let end = [
                        target_px.x - viewport.origin_x,
                        target_px.y - viewport.origin_y - 6,
                    ];
                    let (inner, outer) = if house == player_house {
                        ([230, 255, 255, 245], [56, 206, 255, 175])
                    } else {
                        ([255, 228, 180, 245], [255, 68, 56, 175])
                    };
                    if world.units.cooldown[idx] % 3 != 1 {
                        self.lasers_scratch.push(LaserBeamCmd {
                            start_px: start,
                            end_px: end,
                            inner_rgba: inner,
                            outer_rgba: outer,
                            thickness: 2,
                            additive: true,
                        });
                    }
                }
            }

            // F10 Debug Overlay: draw movement vectors.
            if debug_overlay && world.cold.has_move_order.get(idx).copied().unwrap_or(0) != 0 {
                let dest = CoordStruct::new(
                    world.cold.move_dest_x.get(idx).copied().unwrap_or(curr.x),
                    world.cold.move_dest_y.get(idx).copied().unwrap_or(curr.y),
                    0,
                );
                let dest_px = world_to_screen_px(dest);
                self.lasers_scratch.push(LaserBeamCmd {
                    start_px: [sp.x - viewport.origin_x, sp.y - viewport.origin_y],
                    end_px: [dest_px.x - viewport.origin_x, dest_px.y - viewport.origin_y],
                    inner_rgba: [74, 222, 128, 220],
                    outer_rgba: [22, 163, 74, 120],
                    thickness: 1,
                    additive: false,
                });
            }
        }

        // In-flight projectiles (authentic `.SHP` shell/muzzle with `anim_palette_id` if present).
        let proj_reg = self
            .terrain_bank
            .projectile_region
            .unwrap_or(sprites.projectile);
        let proj_anchor = if self.terrain_bank.projectile_region.is_some() {
            [0, 0]
        } else {
            [-3, -3]
        };
        let proj_pal = if self.terrain_bank.projectile_region.is_some() {
            anim_pal_id
        } else {
            unit_pal_id
        };
        for p_idx in 0..world.projectiles.alive.len() {
            if world.projectiles.alive[p_idx] == 0 {
                continue;
            }
            let pcoord = CoordStruct::new(
                world.projectiles.pos_x[p_idx],
                world.projectiles.pos_y[p_idx],
                world.projectiles.pos_z[p_idx],
            );
            let owner_h = world.projectiles.owner_house[p_idx];
            self.items_scratch.push(RenderableItem {
                world_coord: pcoord,
                z_layer_bias: 2048,
                region: proj_reg,
                anchor_offset_px: proj_anchor,
                palette_id: proj_pal,
                house_id: owner_h,
                shade_level: 28,
                flags: SpriteFlags::ADDITIVE_FX,
                pass: RenderPass::TranslucentAndHud,
            });
            // Visible ballistic shell / missile tracer streak so artillery & tank rounds read clearly.
            let tail_coord = CoordStruct::new(
                pcoord
                    .x
                    .saturating_sub(world.projectiles.vel_x[p_idx].saturating_mul(2)),
                pcoord
                    .y
                    .saturating_sub(world.projectiles.vel_y[p_idx].saturating_mul(2)),
                (pcoord.z - world.projectiles.vel_z[p_idx]).max(0),
            );
            let head_px = world_to_screen_px(pcoord);
            let tail_px = world_to_screen_px(tail_coord);
            let (inner, outer) = if owner_h == player_house {
                ([255, 250, 190, 255], [255, 176, 48, 200])
            } else {
                ([255, 210, 180, 255], [255, 72, 48, 200])
            };
            self.lasers_scratch.push(LaserBeamCmd {
                start_px: [tail_px.x - viewport.origin_x, tail_px.y - viewport.origin_y],
                end_px: [head_px.x - viewport.origin_x, head_px.y - viewport.origin_y],
                inner_rgba: inner,
                outer_rgba: outer,
                thickness: 2,
                additive: true,
            });
        }

        // Recent combat detonation starbursts.
        for fx in &self.combat_fx {
            let p = world_to_screen_px(fx.coord);
            let sx = p.x - viewport.origin_x;
            let sy = p.y - viewport.origin_y;
            let radius = if fx.big {
                6 + i32::from(fx.age_ticks) * 2
            } else {
                4 + i32::from(fx.age_ticks)
            };
            let fade = 255u8.saturating_sub((fx.age_ticks.min(fx.max_ticks) * 24) as u8);
            let inner = if fx.big {
                [255, 240, 160, fade]
            } else if fx.owner_house == player_house {
                [220, 250, 255, fade]
            } else {
                [255, 200, 140, fade]
            };
            let outer = if fx.big {
                [255, 96, 32, fade / 2]
            } else {
                [255, 140, 40, fade / 2]
            };
            for (dx, dy) in [
                (radius, 0),
                (0, radius),
                (radius * 2 / 3, radius * 2 / 3),
                (radius * 2 / 3, -radius * 2 / 3),
            ] {
                self.lasers_scratch.push(LaserBeamCmd {
                    start_px: [sx - dx, sy - dy],
                    end_px: [sx + dx, sy + dy],
                    inner_rgba: inner,
                    outer_rgba: outer,
                    thickness: if fx.big { 2 } else { 1 },
                    additive: true,
                });
            }
        }

        // Interactive building placement isometric `fw × fh` footprint preview (green valid / red blocked).
        if let Some(preview) = placement {
            let hud_pal = self.hud_palette_id;
            let fw = preview.width.max(1);
            let fh = preview.height.max(1);
            for dy in 0..i16::from(fh) {
                for dx in 0..i16::from(fw) {
                    let cell = CellCoord::new(preview.origin.x + dx, preview.origin.y + dy);
                    let cell_ok = preview.in_build_radius
                        && world.grid.in_bounds(cell)
                        && world.grid.is_passable(cell, MovementZone::Ground, false);
                    let elev = if world.grid.in_bounds(cell) {
                        i32::from(world.grid.elevation_at(cell)) * 104
                    } else {
                        0
                    };
                    let region = if cell_ok {
                        sprites.tile_placement_ok
                    } else {
                        sprites.tile_placement_bad
                    };
                    self.items_scratch.push(RenderableItem {
                        world_coord: cell.to_lepton_center(elev),
                        z_layer_bias: 3072,
                        region,
                        anchor_offset_px: [
                            -(ISO_TILE_WIDTH / 2) as i16,
                            -(ISO_TILE_HEIGHT / 2) as i16,
                        ],
                        palette_id: hud_pal,
                        house_id: 0,
                        shade_level: NEUTRAL_SHADE_LEVEL,
                        flags: SpriteFlags::STEALTH_ALPHA.union(SpriteFlags::SELECTION_HUD),
                        pass: RenderPass::TranslucentAndHud,
                    });

                    let center = world_to_screen_px(cell.to_lepton_center(elev));
                    let cx = center.x - viewport.origin_x;
                    let cy = center.y - viewport.origin_y;
                    let top = [cx, cy - ISO_TILE_HEIGHT / 2];
                    let right = [cx + ISO_TILE_WIDTH / 2, cy];
                    let bottom = [cx, cy + ISO_TILE_HEIGHT / 2];
                    let left = [cx - ISO_TILE_WIDTH / 2, cy];
                    let (inner, outer) = if cell_ok && preview.valid {
                        ([110, 255, 145, 245], [32, 196, 84, 165])
                    } else if cell_ok {
                        ([245, 220, 96, 230], [200, 140, 32, 150])
                    } else {
                        ([255, 96, 96, 245], [210, 32, 32, 175])
                    };
                    for (a, b) in [(top, right), (right, bottom), (bottom, left), (left, top)] {
                        self.lasers_scratch.push(LaserBeamCmd {
                            start_px: a,
                            end_px: b,
                            inner_rgba: inner,
                            outer_rgba: outer,
                            thickness: 1,
                            additive: false,
                        });
                    }
                }
            }
        }

        // 3. Build 3-pass SpriteInstance batches.
        self.batcher.build_frame(
            viewport,
            Some(&self.terrain_chunks),
            &self.items_scratch,
            &mut self.batch,
        );

        // Flatten for single-call WebGL2/Wasm instance pointer export.
        self.flat_instances.clear();
        self.flat_instances
            .extend_from_slice(&self.batch.pass_terrain);
        self.flat_instances
            .extend_from_slice(&self.batch.pass_entities);
        self.flat_instances
            .extend_from_slice(&self.batch.pass_fx_hud);

        // 4. Rasterize software reference RGBA8 frame (matches GPU shader contract).
        self.software.clear([10, 14, 20, 255]);
        let time_sec = (world.tick as f32) / 30.0;
        self.software
            .render_frame_batch(&self.batch, &self.atlas, &self.lut, time_sec);
        self.software.render_lasers(&self.lasers_scratch);
        self.software.render_selections(&self.selections_scratch);

        // Optional drag-selection marquee box
        if let Some((a, b)) = marquee {
            let x0 = a[0].min(b[0]);
            let y0 = a[1].min(b[1]);
            let w = (a[0] - b[0]).unsigned_abs().min(u16::MAX as u32) as u16;
            let h = (a[1] - b[1]).unsigned_abs().min(u16::MAX as u32) as u16;
            if w >= 4 && h >= 4 {
                self.software.render_selections(&[SelectionBoxCmd {
                    x: x0,
                    y: y0,
                    width: w,
                    height: h,
                    hp_ratio_q8: 255,
                    bracket_rgba: [250, 250, 255, 255],
                    show_hp_bar: false,
                    pip_count: 0,
                    pips_filled: 0,
                }]);
            }
        }

        // 5. Synthesize 128x128 isometric diamond radar minimap (throttled to simulation ticks,
        //    camera pans, or shroud changes so 60 FPS sub-tick interpolation avoids redundant work).
        let radar_origin = [viewport.origin_x, viewport.origin_y];
        if self.last_radar_tick != Some(world.tick)
            || self.last_radar_origin != radar_origin
            || self.last_radar_shroud != shroud_revealed
        {
            self.synthesize_radar(world, player_house, viewport, shroud_revealed);
            self.last_radar_tick = Some(world.tick);
            self.last_radar_origin = radar_origin;
            self.last_radar_shroud = shroud_revealed;
        }
    }

    #[inline]
    fn get_techno_slot(&self, key: TechnoCacheKey) -> Option<&CachedTechnoSlot> {
        self.techno_slots[key.cat_index()]
            .get(key.type_index())
            .and_then(|s| s.as_ref())
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_techno_cached(
        &mut self,
        cache_key: TechnoCacheKey,
        name_sig: u64,
        type_name: &str,
        category: TechnoCategory,
        entity_idx: usize,
        world: &SimWorld,
        vfs: &MemoryVfs,
        art: &ArtRegistry,
        th_char: char,
        th_ext: &str,
    ) {
        if let Some(existing) = self.get_techno_slot(cache_key) {
            if existing.edition == cache_key.edition && existing.name_sig == name_sig {
                let valid = match &existing.art {
                    CachedTechnoArt::Voxel { hull, .. } => {
                        self.atlas.is_region_valid(hull.body_regions[0])
                    }
                    CachedTechnoArt::BuildingShp { healthy, .. } => {
                        self.atlas.is_region_valid(*healthy)
                    }
                    CachedTechnoArt::InfantryShp { .. }
                    | CachedTechnoArt::VehicleShp { .. }
                    | CachedTechnoArt::ProceduralFallback => true,
                };
                if valid {
                    return;
                }
            }
        }

        self.techno_cache_misses = self.techno_cache_misses.saturating_add(1);
        let techno_opt = world.rules.techno(type_name);
        let is_power_consumer = techno_opt.is_some_and(|t| t.power < 0);
        let is_factory = techno_opt.is_some_and(|t| t.factory.is_some());
        let is_primary_cap = techno_opt.is_some_and(|t| t.factory.is_some() || t.construction_yard);
        let resolved: ResolvedArt = match techno_opt {
            Some(tr) => art.resolve_for_techno(tr),
            None => art.resolve_by_id(type_name),
        };
        let (fallback_region, fallback_anchor) =
            pick_sprite_for_unit(&self.sprites, category, type_name, entity_idx, world);

        let entry = match category {
            TechnoCategory::Building => {
                self.load_building_art(type_name, &resolved, vfs, th_char, th_ext)
            }
            TechnoCategory::Infantry => self.load_infantry_art(type_name, &resolved, vfs, art),
            TechnoCategory::Vehicle | TechnoCategory::Aircraft => {
                self.load_vehicle_or_aircraft_art(type_name, &resolved, vfs)
            }
        };

        let slots = &mut self.techno_slots[cache_key.cat_index()];
        let tid = cache_key.type_index();
        if tid >= slots.len() {
            slots.resize_with(tid + 1, || None);
        }
        slots[tid] = Some(CachedTechnoSlot {
            edition: cache_key.edition,
            name_sig,
            art: entry,
            is_power_consumer,
            is_factory,
            is_primary_cap,
            fallback_region,
            fallback_anchor,
        });
    }

    fn load_building_art(
        &mut self,
        type_name: &str,
        resolved: &ResolvedArt,
        vfs: &MemoryVfs,
        th_char: char,
        th_ext: &str,
    ) -> CachedTechnoArt {
        let mut stems = Vec::new();
        push_unique_lower(&mut stems, &resolved.image);
        match type_name.to_ascii_uppercase().as_str() {
            "CACNST" => push_unique_lower(&mut stems, "nacnst"),
            "GARADA" => push_unique_lower(&mut stems, "gaairc"),
            "NARADR" => push_unique_lower(&mut stems, "naradr"),
            _ => {}
        }
        push_unique_lower(&mut stems, type_name);

        let mut loaded_shp: Option<ShpFile> = None;
        for stem in &stems {
            if let Some(bytes) = resolve_building_shp_bytes(vfs, stem, th_char, th_ext) {
                if let Ok(shp) = ShpFile::parse(bytes) {
                    if !shp.frames.is_empty() {
                        loaded_shp = Some(shp);
                        break;
                    }
                }
            }
        }

        let Some(shp) = loaded_shp else {
            return CachedTechnoArt::ProceduralFallback;
        };

        let (body_count, has_shadow) = shp_body_and_shadow_info(&shp);
        if body_count == 0 {
            return CachedTechnoArt::ProceduralFallback;
        }

        let healthy = pack_shp_frame(&mut self.atlas, &shp, 0, self.frame_counter)
            .unwrap_or(AtlasRegion::EMPTY);
        if healthy.is_empty() {
            return CachedTechnoArt::ProceduralFallback;
        }

        let healthy_shadow = if has_shadow {
            pack_shp_frame(&mut self.atlas, &shp, body_count, self.frame_counter)
                .filter(|r| !r.is_empty())
        } else {
            None
        };

        let damaged = if body_count >= 2 {
            pack_shp_frame(&mut self.atlas, &shp, 1, self.frame_counter).filter(|r| !r.is_empty())
        } else {
            None
        };
        let damaged_shadow = if has_shadow && body_count >= 2 {
            pack_shp_frame(&mut self.atlas, &shp, body_count + 1, self.frame_counter)
                .filter(|r| !r.is_empty())
        } else {
            None
        };

        // Resolve & pack building ActiveAnim / IdleAnim looping SHP animations.
        let mut active_anims = Vec::new();
        for anim_name in &resolved.active_anims {
            let anim_bytes = resolve_building_shp_bytes(vfs, anim_name, th_char, th_ext)
                .or_else(|| resolve_plain_shp_bytes(vfs, anim_name));
            let Some(bytes) = anim_bytes else {
                continue;
            };
            let Ok(anim_shp) = ShpFile::parse(bytes) else {
                continue;
            };
            let (anim_body_count, _) = shp_body_and_shadow_info(&anim_shp);
            let frame_cap = anim_body_count.min(32);
            let mut frames = Vec::with_capacity(frame_cap);
            for fi in 0..frame_cap {
                if let Some(reg) =
                    pack_shp_frame(&mut self.atlas, &anim_shp, fi, self.frame_counter)
                {
                    if !reg.is_empty() {
                        frames.push(reg);
                    }
                }
            }
            if !frames.is_empty() {
                active_anims.push(CachedShpAnim { frames });
            }
        }

        CachedTechnoArt::BuildingShp {
            healthy,
            healthy_shadow,
            damaged,
            damaged_shadow,
            active_anims,
            is_remappable: resolved.remapable,
        }
    }

    fn load_infantry_art(
        &mut self,
        type_name: &str,
        resolved: &ResolvedArt,
        vfs: &MemoryVfs,
        art: &ArtRegistry,
    ) -> CachedTechnoArt {
        let mut stems = Vec::new();
        push_unique_lower(&mut stems, &resolved.image);
        match type_name.to_ascii_uppercase().as_str() {
            "E1" => push_unique_lower(&mut stems, "gi"),
            "E2" => push_unique_lower(&mut stems, "cons"),
            "PLA" => {
                push_unique_lower(&mut stems, "pla");
                push_unique_lower(&mut stems, "cons");
            }
            _ => {}
        }
        push_unique_lower(&mut stems, type_name);

        for stem in &stems {
            if let Some(bytes) = resolve_plain_shp_bytes(vfs, stem) {
                if let Ok(shp) = ShpFile::parse(bytes) {
                    let (body_count, has_shadow_half) = shp_body_and_shadow_info(&shp);
                    if body_count > 0
                        && shp.frames[..body_count]
                            .iter()
                            .any(|f| !f.pixels.is_empty())
                    {
                        let sequence = resolved
                            .sequence
                            .as_deref()
                            .and_then(|name| art.sequence(name))
                            .cloned()
                            .unwrap_or_default();
                        return CachedTechnoArt::InfantryShp {
                            shp,
                            body_count,
                            has_shadow_half,
                            sequence,
                            packed_body: BTreeMap::new(),
                            packed_shadow: BTreeMap::new(),
                            is_remappable: resolved.remapable,
                        };
                    }
                }
            }
        }

        CachedTechnoArt::ProceduralFallback
    }

    fn load_vehicle_or_aircraft_art(
        &mut self,
        type_name: &str,
        resolved: &ResolvedArt,
        vfs: &MemoryVfs,
    ) -> CachedTechnoArt {
        let mut stems = Vec::new();
        let upper_id = type_name.to_ascii_uppercase();
        let upper_img = resolved.image.to_ascii_uppercase();

        // In vanilla RA2 rules without art.ini mounted, Grizzly `[MTNK]` uses `gtnk.vxl`
        // while Apocalypse `[APOC]` uses `mtnk.vxl`.
        if upper_id == "MTNK" && upper_img == "MTNK" {
            push_unique_lower(&mut stems, "gtnk");
        }
        push_unique_lower(&mut stems, &resolved.image);

        match upper_id.as_str() {
            "APOC" => {
                push_unique_lower(&mut stems, "mtnk");
                push_unique_lower(&mut stems, "htnk");
            }
            "AMCV" => push_unique_lower(&mut stems, "mcv"),
            "CMCV" => {
                push_unique_lower(&mut stems, "smcv");
                push_unique_lower(&mut stems, "mcv");
            }
            "LTNK" => {
                push_unique_lower(&mut stems, "ltank");
                push_unique_lower(&mut stems, "htnk");
            }
            "HOWI" => {
                push_unique_lower(&mut stems, "cmmtk");
                push_unique_lower(&mut stems, "htnk");
            }
            "CHAR" => {
                push_unique_lower(&mut stems, "cminer");
                push_unique_lower(&mut stems, "harv");
            }
            "FOEHNTNK" => {
                push_unique_lower(&mut stems, "msaw");
                push_unique_lower(&mut stems, "jackal");
                push_unique_lower(&mut stems, "mtnk");
            }
            "ORCA" => {
                push_unique_lower(&mut stems, "falc");
                push_unique_lower(&mut stems, "beag");
            }
            _ => {}
        }
        push_unique_lower(&mut stems, type_name);

        // 1. Try authentic `.VXL` + optional `.HVA` + optional `<stem>tur.vxl` + `<stem>barl.vxl`.
        for stem in &stems {
            if let Some(vxl_bytes) = resolve_vxl_bytes(vfs, stem) {
                if let Ok(hull_vxl) = VxlFile::parse(vxl_bytes) {
                    if hull_vxl.total_voxels() > 0 {
                        let hull_hva =
                            resolve_hva_bytes(vfs, stem).and_then(|b| HvaFile::parse(b).ok());
                        if let Some((hull_packed, hull_sz)) = bake_vxl_into_atlas(
                            &mut self.atlas,
                            &hull_vxl,
                            hull_hva.as_ref(),
                            None,
                            0.0,
                            self.frame_counter,
                        ) {
                            // Try independently rotating turret + barrel assembly!
                            let tur_stem = format!("{stem}tur");
                            let barl_stem = format!("{stem}barl");
                            let turret_packed = resolve_vxl_bytes(vfs, &tur_stem)
                                .and_then(|tb| VxlFile::parse(tb).ok())
                                .filter(|tv| tv.total_voxels() > 0)
                                .and_then(|tur_vxl| {
                                    let tur_hva = resolve_hva_bytes(vfs, &tur_stem)
                                        .and_then(|b| HvaFile::parse(b).ok());
                                    let barl_vxl = resolve_vxl_bytes(vfs, &barl_stem)
                                        .and_then(|bb| VxlFile::parse(bb).ok())
                                        .filter(|bv| bv.total_voxels() > 0);
                                    let tur_off_x =
                                        (resolved.turret_offset as f32 / 16.0).clamp(-10.0, 10.0);
                                    bake_vxl_into_atlas(
                                        &mut self.atlas,
                                        &tur_vxl,
                                        tur_hva.as_ref(),
                                        barl_vxl.as_ref(),
                                        tur_off_x,
                                        self.frame_counter,
                                    )
                                    .map(|(p, _)| p)
                                });

                            let turret_lift_px = ((f32::from(hull_sz) * 0.45 * VOXEL_BAKE_SCALE)
                                .round() as i16)
                                .clamp(2, 18);
                            return CachedTechnoArt::Voxel {
                                hull: Box::new(hull_packed),
                                turret: turret_packed.map(Box::new),
                                turret_lift_px,
                                is_remappable: resolved.remapable,
                            };
                        }
                    }
                }
            }
        }

        // 2. Fallback to `.SHP` vehicle/walker/drone sprites (e.g. YR/MO `Voxel=no` vehicles).
        for stem in &stems {
            if let Some(shp_bytes) = resolve_plain_shp_bytes(vfs, stem) {
                if let Ok(shp) = ShpFile::parse(shp_bytes) {
                    let (body_count, has_shadow_half) = shp_body_and_shadow_info(&shp);
                    if body_count > 0
                        && shp.frames[..body_count]
                            .iter()
                            .any(|f| !f.pixels.is_empty())
                    {
                        return CachedTechnoArt::VehicleShp {
                            shp,
                            body_count,
                            has_shadow_half,
                            packed_body: BTreeMap::new(),
                            packed_shadow: BTreeMap::new(),
                            is_remappable: resolved.remapable,
                        };
                    }
                }
            }
        }

        CachedTechnoArt::ProceduralFallback
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch_infantry_shp_frame(
        &mut self,
        cache_key: TechnoCacheKey,
        body_dir: Dir256,
        tick: u32,
        is_deployed: bool,
        is_prone: bool,
        is_firing: bool,
        is_moving: bool,
    ) -> (AtlasRegion, Option<AtlasRegion>, bool) {
        let cat_idx = cache_key.cat_index();
        let type_idx = cache_key.type_index();
        let Some(Some(CachedTechnoSlot {
            art:
                CachedTechnoArt::InfantryShp {
                    shp,
                    body_count,
                    has_shadow_half,
                    sequence,
                    packed_body,
                    packed_shadow,
                    is_remappable,
                },
            ..
        })) = self.techno_slots[cat_idx].get_mut(type_idx)
        else {
            return (self.sprites.infantry, None, true);
        };

        let span = if is_firing {
            if is_deployed {
                sequence.deployed_fire
            } else if is_prone {
                sequence.fire_prone
            } else {
                sequence.fire_up
            }
        } else if is_moving {
            if is_prone {
                sequence.crawl
            } else {
                sequence.walk
            }
        } else if is_deployed {
            sequence.deployed
        } else if is_prone {
            sequence.prone
        } else {
            sequence.ready
        };

        let dir8 = westwood_dir8_from_dir256(body_dir);
        let step = ((tick as usize) / 2) % usize::from(span.count.max(1));
        let candidate = usize::from(span.start)
            .saturating_add(usize::from(dir8).saturating_mul(usize::from(span.facing_stride)))
            .saturating_add(step);
        let frame_idx = if candidate < *body_count {
            candidate
        } else {
            usize::from(dir8) % (*body_count).max(1)
        };

        let body_reg = get_or_pack_lazy_shp(
            &mut self.atlas,
            shp,
            packed_body,
            frame_idx,
            self.frame_counter,
        )
        .filter(|r| !r.is_empty())
        .or_else(|| {
            get_or_pack_lazy_shp(&mut self.atlas, shp, packed_body, 0, self.frame_counter)
                .filter(|r| !r.is_empty())
        })
        .unwrap_or(self.sprites.infantry);

        let shadow_reg = if *has_shadow_half {
            get_or_pack_lazy_shp(
                &mut self.atlas,
                shp,
                packed_shadow,
                frame_idx + *body_count,
                self.frame_counter,
            )
            .filter(|r| !r.is_empty())
        } else {
            None
        };

        (body_reg, shadow_reg, *is_remappable)
    }

    fn fetch_vehicle_shp_frame(
        &mut self,
        cache_key: TechnoCacheKey,
        body_dir: Dir256,
    ) -> (AtlasRegion, Option<AtlasRegion>, bool) {
        let cat_idx = cache_key.cat_index();
        let type_idx = cache_key.type_index();
        let Some(Some(CachedTechnoSlot {
            art:
                CachedTechnoArt::VehicleShp {
                    shp,
                    body_count,
                    has_shadow_half,
                    packed_body,
                    packed_shadow,
                    is_remappable,
                },
            ..
        })) = self.techno_slots[cat_idx].get_mut(type_idx)
        else {
            return (self.sprites.tank, None, true);
        };

        let dir32 = usize::from(body_dir.to_facing_32());
        let frame_idx = if *body_count >= 32 {
            dir32 % *body_count
        } else if *body_count >= 8 {
            usize::from(westwood_dir8_from_dir256(body_dir)) % *body_count
        } else {
            0
        };

        let body_reg = get_or_pack_lazy_shp(
            &mut self.atlas,
            shp,
            packed_body,
            frame_idx,
            self.frame_counter,
        )
        .filter(|r| !r.is_empty())
        .unwrap_or(self.sprites.tank);

        let shadow_reg = if *has_shadow_half {
            get_or_pack_lazy_shp(
                &mut self.atlas,
                shp,
                packed_shadow,
                frame_idx + *body_count,
                self.frame_counter,
            )
            .filter(|r| !r.is_empty())
        } else {
            None
        };

        (body_reg, shadow_reg, *is_remappable)
    }

    fn synthesize_radar(
        &mut self,
        world: &SimWorld,
        player_house: u8,
        viewport: CameraViewport,
        shroud_revealed: bool,
    ) {
        let mw = world.grid.width();
        let mh = world.grid.height();
        self.radar_terrain_scratch.clear();
        let house_opt = world.house(player_house);

        for y in 0..mh {
            for x in 0..mw {
                let cell = CellCoord::new(x as i16, y as i16);
                let vis = if shroud_revealed {
                    RadarVisibility::Visible
                } else if let Some(h) = house_opt {
                    if h.fog_visible.is_set(cell) {
                        RadarVisibility::Visible
                    } else if h.shroud_explored.is_set(cell) {
                        RadarVisibility::ExploredFog
                    } else {
                        RadarVisibility::UnexploredShroud
                    }
                } else {
                    RadarVisibility::Visible
                };

                let ore = world.ore.get(cell);
                let h = cell_variant_hash(cell);
                let (left_rgb, right_rgb) = if world.grid.bridge_kind_at(cell) != BridgeKind::None {
                    tmp_radar_rgb(&self.terrain_bank.bridge, h)
                        .unwrap_or(([148, 138, 122], [134, 124, 108]))
                } else if ore.amount > 0 {
                    if ore.is_gem {
                        ([215, 110, 240], [180, 90, 220])
                    } else {
                        ([224, 184, 52], [198, 158, 40])
                    }
                } else {
                    match world.grid.terrain_at(cell) {
                        TerrainKind::Water => tmp_radar_rgb(&self.terrain_bank.water, h)
                            .unwrap_or(([22, 68, 124], [18, 56, 108])),
                        TerrainKind::Road => tmp_radar_rgb(&self.terrain_bank.road, h)
                            .unwrap_or(([94, 98, 106], [82, 86, 94])),
                        TerrainKind::Cliff => tmp_radar_rgb(&self.terrain_bank.cliff, h)
                            .unwrap_or(([76, 68, 58], [62, 54, 46])),
                        _ => tmp_radar_rgb(&self.terrain_bank.grass, h)
                            .unwrap_or(([46, 86, 48], [38, 76, 42])),
                    }
                };
                self.radar_terrain_scratch.push(RadarTerrainCell {
                    left_rgb,
                    right_rgb,
                    elevation: world.grid.elevation_at(cell),
                    visibility: vis,
                });
            }
        }

        let power_state = match house_opt {
            Some(h) if h.low_power && !shroud_revealed => RadarPowerState::PoweringDown {
                progress_q8: 160,
                frame_seed: world.tick.wrapping_mul(2654435761),
            },
            _ => RadarPowerState::Online,
        };
        let vp_box = RadarViewportBox::from_camera_viewport(viewport);
        let _ = self.radar.synthesize(
            mw,
            mh,
            &self.radar_terrain_scratch,
            &self.radar_blips_scratch,
            &self.radar_pings,
            Some(vp_box),
            power_state,
            world.tick,
        );
    }
}

/// Computes the exact Westwood building top-cell screen anchor offset relative to `building_center_coord`.
///
/// Westwood building `.SHP` files (and all their `ActiveAnim`/`IdleAnim` overlays) align
/// `(canvas_w / 2, canvas_h / 2)` onto the top-most cell `(origin.x, origin.y)` center.
#[inline]
pub const fn building_top_cell_anchor_px(fw: u8, fh: u8) -> [i16; 2] {
    let w = fw as i16;
    let h = fh as i16;
    let dx = (h - w) * 15;
    let dy = -((w + h - 2) * 15) / 2;
    [dx, dy]
}

/// Maps `Dir256` (`0=+X/SE, 32=S, 64=SW, 96=W, 128=NW, 160=N, 192=NE, 224=E`) into Westwood's
/// canonical 8-direction infantry `.SHP` order (`0=N, 1=NW, 2=W, 3=SW, 4=S, 5=SE, 6=E, 7=NE`).
#[inline]
pub const fn westwood_dir8_from_dir256(dir: Dir256) -> u8 {
    (160u8.wrapping_sub(dir.raw()).wrapping_add(16)) >> 5
}

fn new_main_atlas() -> R8AtlasPacker {
    R8AtlasPacker::new(2048, 12).unwrap_or_default()
}

fn theater_char_and_ext(theater: &str) -> (char, &'static str) {
    match theater.to_ascii_uppercase().as_str() {
        "SNOW" => ('s', "sno"),
        "URBAN" => ('u', "urb"),
        "NEWURBAN" => ('n', "ubn"),
        "DESERT" => ('d', "des"),
        "LUNAR" => ('l', "lun"),
        _ => ('t', "tem"),
    }
}

fn build_theater_resources(
    edition: EditionId,
    theater: &str,
    atlas: &mut R8AtlasPacker,
    vfs: &MemoryVfs,
) -> (
    PaletteLightingLut,
    u8,
    u8,
    u8,
    u8,
    u8,
    PaletteData,
    TerrainAssetBank,
) {
    let (_, th_ext) = theater_char_and_ext(theater);
    let mut lut = PaletteLightingLut::with_default_factions(edition_ambient_tint(edition));

    let unit_pal_candidates = [
        format!("unit{th_ext}.pal"),
        format!("pal/unit{th_ext}.pal"),
        String::from("unittem.pal"),
        String::from("pal/unittem.pal"),
        String::from("modunittem.pal"),
        String::from("palette.pal"),
    ];
    let unit_pal = load_palette_from_vfs(vfs, &unit_pal_candidates)
        .unwrap_or_else(|| build_procedural_palette(edition));

    let iso_pal_candidates = [
        format!("iso{th_ext}.pal"),
        format!("pal/iso{th_ext}.pal"),
        String::from("isotem.pal"),
        String::from("pal/isotem.pal"),
        String::from("temperat.pal"),
        String::from("pal/temperat.pal"),
    ];
    let iso_pal =
        load_palette_from_vfs(vfs, &iso_pal_candidates).unwrap_or_else(|| unit_pal.clone());

    let anim_pal_candidates = [String::from("anim.pal"), String::from("pal/anim.pal")];
    let anim_pal =
        load_palette_from_vfs(vfs, &anim_pal_candidates).unwrap_or_else(|| unit_pal.clone());

    let cameo_pal_candidates = [
        String::from("cameo.pal"),
        String::from("pal/cameo.pal"),
        String::from("cameo/cameo.pal"),
    ];
    let cameo_palette =
        load_palette_from_vfs(vfs, &cameo_pal_candidates).unwrap_or_else(|| unit_pal.clone());

    let unit_pal_id = lut.add_palette(unit_pal.clone());
    let iso_pal_id = lut.add_unremapped_palette(iso_pal);
    let anim_pal_id = lut.add_unremapped_palette(anim_pal);
    let unit_unremapped_pal_id = lut.add_unremapped_palette(unit_pal);
    let hud_pal_id = lut.add_unremapped_palette(build_hud_overlay_palette());

    let terrain_bank = load_terrain_asset_bank(atlas, vfs, th_ext);
    (
        lut,
        unit_pal_id,
        iso_pal_id,
        anim_pal_id,
        unit_unremapped_pal_id,
        hud_pal_id,
        cameo_palette,
        terrain_bank,
    )
}

fn build_hud_overlay_palette() -> PaletteData {
    let mut rgb = vec![0u8; 256 * 3];
    let colors: &[(usize, [u8; 3])] = &[
        (1, [48, 224, 96]),   // valid placement fill
        (2, [156, 255, 176]), // valid placement border
        (3, [236, 56, 56]),   // blocked placement fill
        (4, [255, 156, 156]), // blocked placement border
        (5, [255, 228, 72]),  // gold highlight
        (6, [64, 228, 255]),  // cyan repair/rally
    ];
    for &(idx, c) in colors {
        rgb[idx * 3] = c[0];
        rgb[idx * 3 + 1] = c[1];
        rgb[idx * 3 + 2] = c[2];
    }
    PaletteData::from_rgb8(&rgb).unwrap_or_else(|_| PaletteData::synthetic_ra2())
}

fn load_palette_from_vfs(vfs: &MemoryVfs, candidates: &[String]) -> Option<PaletteData> {
    for path in candidates {
        if let Some(bytes) = vfs.resolve(path) {
            if let Ok(pal) = PaletteData::from_westwood_6bit(bytes) {
                return Some(pal);
            }
        }
    }
    None
}

fn load_terrain_asset_bank(
    atlas: &mut R8AtlasPacker,
    vfs: &MemoryVfs,
    th_ext: &str,
) -> TerrainAssetBank {
    let mut bank = TerrainAssetBank::default();
    let exts: Vec<&str> = if th_ext == "tem" {
        vec!["tem", "tmp"]
    } else {
        vec![th_ext, "tem", "tmp"]
    };

    // Grass / clear terrain templates
    let mut grass_stems = vec![
        String::from("clear01"),
        String::from("clear01a"),
        String::from("clear01b"),
        String::from("clear01c"),
        String::from("clear01d"),
    ];
    for i in 1..=16u8 {
        grass_stems.push(format!("clat{i:02}"));
        grass_stems.push(format!("clat{i:02}a"));
    }
    load_tmp_category(atlas, vfs, &grass_stems, &exts, 48, &mut bank.grass);

    // Water templates
    let mut water_stems = Vec::new();
    for i in 1..=4u8 {
        water_stems.push(format!("water{i:02}"));
        water_stems.push(format!("water{i:02}a"));
    }
    load_tmp_category(atlas, vfs, &water_stems, &exts, 24, &mut bank.water);

    // Road / paved templates
    let mut road_stems = Vec::new();
    for i in 1..=8u8 {
        road_stems.push(format!("road{i:02}"));
    }
    for i in 1..=4u8 {
        road_stems.push(format!("paved{i:02}"));
        road_stems.push(format!("pave{i:02}"));
        road_stems.push(format!("asph{i:02}"));
    }
    load_tmp_category(atlas, vfs, &road_stems, &exts, 24, &mut bank.road);

    // Bridge templates
    let mut bridge_stems = Vec::new();
    for i in 1..=4u8 {
        bridge_stems.push(format!("bridge{i:02}"));
        bridge_stems.push(format!("woodb{i:02}"));
    }
    load_tmp_category(atlas, vfs, &bridge_stems, &exts, 16, &mut bank.bridge);

    // Cliff templates
    let mut cliff_stems = Vec::new();
    for i in 1..=8u8 {
        cliff_stems.push(format!("cliff{i:02}"));
    }
    for i in 1..=4u8 {
        cliff_stems.push(format!("cliff{i:02}a"));
    }
    load_tmp_category(atlas, vfs, &cliff_stems, &exts, 24, &mut bank.cliff);

    // Real Westwood Gold Ore (`tib01.tem`..`tib04.tem`) & Gems (`gem01.tem`..`gem04.tem`) SHPs
    let ore_stems = ["tib01", "tib02", "tib03", "tib04"];
    bank.ore_frames = load_ore_shp_frames(atlas, vfs, &ore_stems, &exts);
    let gem_stems = ["gem01", "gem02", "gem03", "gem04"];
    bank.gem_frames = load_ore_shp_frames(atlas, vfs, &gem_stems, &exts);

    // Real Crate & Projectile FX SHPs
    for crate_stem in ["crate", "wcrate"] {
        if let Some(bytes) = resolve_plain_shp_bytes(vfs, crate_stem) {
            if let Ok(shp) = ShpFile::parse(bytes) {
                if let Some(reg) = pack_shp_frame(atlas, &shp, 0, 0).filter(|r| !r.is_empty()) {
                    bank.crate_region = Some(reg);
                    break;
                }
            }
        }
    }
    for proj_stem in ["120mm", "piffpiff", "s_bang34", "vtmuss"] {
        if let Some(bytes) = resolve_plain_shp_bytes(vfs, proj_stem) {
            if let Ok(shp) = ShpFile::parse(bytes) {
                if let Some(reg) = pack_shp_frame(atlas, &shp, 0, 0).filter(|r| !r.is_empty()) {
                    bank.projectile_region = Some(reg);
                    break;
                }
            }
        }
    }

    bank
}

fn load_tmp_category(
    atlas: &mut R8AtlasPacker,
    vfs: &MemoryVfs,
    stems: &[String],
    exts: &[&str],
    max_tiles: usize,
    out: &mut Vec<PackedTmpTile>,
) {
    for stem in stems {
        if out.len() >= max_tiles {
            break;
        }
        let mut found_bytes: Option<&[u8]> = None;
        for &ext in exts {
            let p1 = format!("{stem}.{ext}");
            if let Some(b) = vfs.resolve(&p1) {
                found_bytes = Some(b);
                break;
            }
            let p2 = format!("tmp/{stem}.{ext}");
            if let Some(b) = vfs.resolve(&p2) {
                found_bytes = Some(b);
                break;
            }
        }
        let Some(bytes) = found_bytes else {
            continue;
        };
        let Ok(tmp) = TmpFile::parse(bytes) else {
            continue;
        };
        let tw = tmp.tile_width as usize;
        let th = tmp.tile_height as usize;
        if tw == 0 || th == 0 || tw > 512 || th > 512 {
            continue;
        }
        for tile_opt in &tmp.tiles {
            if out.len() >= max_tiles {
                break;
            }
            let Some(tile) = tile_opt else {
                continue;
            };
            if tile.diamond_pixels.len() != tw * th || !tile.diamond_pixels.iter().any(|&p| p != 0)
            {
                continue;
            }
            let Ok(diamond) = atlas.pack_raw(tw as u16, th as u16, 0, 0, &tile.diamond_pixels, 0)
            else {
                continue;
            };
            let extra = tile.extra_pixels.as_ref().and_then(|ep| {
                let ew = tile.extra_width as usize;
                let eh = tile.extra_height as usize;
                if ew == 0
                    || eh == 0
                    || ew > 512
                    || eh > 512
                    || ep.len() != ew * eh
                    || !ep.iter().any(|&p| p != 0)
                {
                    return None;
                }
                let input = R8SpriteInput {
                    canvas_width: ew as u16,
                    canvas_height: eh as u16,
                    offset_x: 0,
                    offset_y: 0,
                    width: ew as u16,
                    height: eh as u16,
                    pixels: ep,
                };
                let reg = atlas.pack_trimmed(&input, 0).ok()?;
                if reg.is_empty() {
                    return None;
                }
                let dx =
                    (tile.extra_x - tile.x).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                let dy =
                    (tile.extra_y - tile.y).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                Some((
                    reg,
                    dx.saturating_add(reg.offset_x),
                    dy.saturating_add(reg.offset_y),
                ))
            });
            out.push(PackedTmpTile {
                diamond,
                extra,
                radar_left: tile.radar_left,
                radar_right: tile.radar_right,
            });
        }
    }
}

fn load_ore_shp_frames(
    atlas: &mut R8AtlasPacker,
    vfs: &MemoryVfs,
    stems: &[&str],
    exts: &[&str],
) -> Vec<AtlasRegion> {
    for &stem in stems {
        let mut bytes_opt: Option<&[u8]> = None;
        for &ext in exts {
            if let Some(b) = vfs
                .resolve(&format!("{stem}.{ext}"))
                .or_else(|| vfs.resolve(&format!("shp/{stem}.{ext}")))
            {
                bytes_opt = Some(b);
                break;
            }
        }
        if bytes_opt.is_none() {
            bytes_opt = resolve_plain_shp_bytes(vfs, stem);
        }
        let Some(bytes) = bytes_opt else {
            continue;
        };
        let Ok(shp) = ShpFile::parse(bytes) else {
            continue;
        };
        let (body_count, _) = shp_body_and_shadow_info(&shp);
        let cap = body_count.min(12);
        let mut out = Vec::with_capacity(cap);
        for fi in 0..cap {
            if let Some(reg) = pack_shp_frame(atlas, &shp, fi, 0).filter(|r| !r.is_empty()) {
                out.push(reg);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

fn resolve_building_shp_bytes<'a>(
    vfs: &'a MemoryVfs,
    stem: &str,
    th_char: char,
    th_ext: &str,
) -> Option<&'a [u8]> {
    let s = stem.to_ascii_lowercase();
    let mut cands = Vec::with_capacity(14);
    if s.len() >= 3 && s.is_ascii() {
        let b0 = &s[..1];
        let rest = &s[2..];
        // Exact Westwood `NewTheater` priority order:
        cands.push(format!("{b0}{th_char}{rest}.{th_ext}"));
        cands.push(format!("{b0}{th_char}{rest}.shp"));
        cands.push(format!("{b0}g{rest}.shp"));
        cands.push(format!("{b0}g{rest}.{th_ext}"));
        if th_char != 't' {
            cands.push(format!("{b0}t{rest}.tem"));
            cands.push(format!("{b0}t{rest}.shp"));
        }
        cands.push(format!("{b0}a{rest}.shp"));
    }
    cands.push(format!("{s}.shp"));
    cands.push(format!("{s}.{th_ext}"));
    if th_ext != "tem" {
        cands.push(format!("{s}.tem"));
    }
    for cand in &cands {
        if let Some(b) = vfs
            .resolve(cand)
            .or_else(|| vfs.resolve(&format!("shp/{cand}")))
        {
            return Some(b);
        }
    }
    None
}

fn resolve_plain_shp_bytes<'a>(vfs: &'a MemoryVfs, stem: &str) -> Option<&'a [u8]> {
    let s = stem.to_ascii_lowercase();
    let with_ext = if s.ends_with(".shp") {
        s
    } else {
        format!("{s}.shp")
    };
    vfs.resolve(&with_ext)
        .or_else(|| vfs.resolve(&format!("shp/{with_ext}")))
}

fn resolve_vxl_bytes<'a>(vfs: &'a MemoryVfs, stem: &str) -> Option<&'a [u8]> {
    let s = stem.to_ascii_lowercase();
    let with_ext = if s.ends_with(".vxl") {
        s
    } else {
        format!("{s}.vxl")
    };
    vfs.resolve(&with_ext)
        .or_else(|| vfs.resolve(&format!("vxl/{with_ext}")))
}

fn resolve_hva_bytes<'a>(vfs: &'a MemoryVfs, stem: &str) -> Option<&'a [u8]> {
    let s = stem.to_ascii_lowercase();
    let with_ext = if s.ends_with(".hva") {
        s
    } else {
        format!("{s}.hva")
    };
    vfs.resolve(&with_ext)
        .or_else(|| vfs.resolve(&format!("vxl/{with_ext}")))
        .or_else(|| vfs.resolve(&format!("hva/{with_ext}")))
}

fn shp_body_and_shadow_info(shp: &ShpFile) -> (usize, bool) {
    let total = shp.frames.len();
    if total >= 2 && (total & 1) == 0 && shp.frames[total / 2..].iter().any(|f| f.is_shadow) {
        (total / 2, true)
    } else {
        (total, false)
    }
}

fn pack_shp_frame(
    atlas: &mut R8AtlasPacker,
    shp: &ShpFile,
    frame_idx: usize,
    frame_counter: u64,
) -> Option<AtlasRegion> {
    let f = shp.frames.get(frame_idx)?;
    if f.width == 0
        || f.height == 0
        || f.pixels.len() != usize::from(f.width) * usize::from(f.height)
    {
        return None;
    }
    let cw = if shp.canvas_width > 0 {
        shp.canvas_width
    } else {
        f.width
    };
    let ch = if shp.canvas_height > 0 {
        shp.canvas_height
    } else {
        f.height
    };
    let input = R8SpriteInput {
        canvas_width: cw,
        canvas_height: ch,
        offset_x: (f.x as i16).saturating_sub((cw as i16) / 2),
        offset_y: (f.y as i16).saturating_sub((ch as i16) / 2),
        width: f.width,
        height: f.height,
        pixels: &f.pixels,
    };
    atlas.pack_trimmed(&input, frame_counter).ok()
}

fn get_or_pack_lazy_shp(
    atlas: &mut R8AtlasPacker,
    shp: &ShpFile,
    cache: &mut BTreeMap<usize, AtlasRegion>,
    frame_idx: usize,
    frame_counter: u64,
) -> Option<AtlasRegion> {
    if let Some(&reg) = cache.get(&frame_idx) {
        if atlas.is_region_valid(reg) {
            if !reg.is_empty() {
                atlas.touch_page(reg.layer, frame_counter);
            }
            return Some(reg);
        }
    }
    let reg = pack_shp_frame(atlas, shp, frame_idx, frame_counter)?;
    cache.insert(frame_idx, reg);
    Some(reg)
}

fn bake_vxl_into_atlas(
    atlas: &mut R8AtlasPacker,
    primary_vxl: &VxlFile,
    primary_hva: Option<&HvaFile>,
    barrel_vxl: Option<&VxlFile>,
    base_offset_x: f32,
    frame_counter: u64,
) -> Option<(PackedVoxelHull32, u8)> {
    let mut volumes: Vec<(VoxelSpanVolume, HvaTransform3x4)> = Vec::new();
    let mut normal_mode = VoxelNormalMode::RedAlert2_244;
    let mut max_dim: u8 = 1;
    let mut max_sz: u8 = 1;
    let mut primary_sx: u8 = 1;
    let mut primary_sz: u8 = 1;

    let multi_limb = primary_vxl.limbs.len() > 1;
    for (li, limb) in primary_vxl.limbs.iter().enumerate() {
        if limb.voxels.is_empty() || limb.size[0] == 0 || limb.size[1] == 0 || limb.size[2] == 0 {
            continue;
        }
        let mode = match limb.normal_mode {
            NormalMode::TiberianSun => VoxelNormalMode::TiberianSun36,
            NormalMode::RedAlert2 | NormalMode::Other(_) => VoxelNormalMode::RedAlert2_244,
        };
        normal_mode = mode;
        max_dim = max_dim
            .max(limb.size[0])
            .max(limb.size[1])
            .max(limb.size[2]);
        max_sz = max_sz.max(limb.size[2]);
        primary_sx = primary_sx.max(limb.size[0]);
        primary_sz = primary_sz.max(limb.size[2]);

        let cells: Vec<VoxelCell> = limb
            .voxels
            .iter()
            .map(|v| VoxelCell {
                x: v.x,
                y: v.y,
                z: v.z,
                color: v.color,
                normal: v.normal,
            })
            .collect();
        let Ok(vol) = VoxelSpanVolume::from_voxels(limb.size, mode, &cells) else {
            continue;
        };

        let (mut tx, mut ty, mut tz) = (base_offset_x, 0.0f32, 0.0f32);
        if multi_limb {
            let cx = 0.5 * (limb.min_bounds[0] + limb.max_bounds[0]);
            let cy = 0.5 * (limb.min_bounds[1] + limb.max_bounds[1]);
            let cz = 0.5 * (limb.min_bounds[2] + limb.max_bounds[2]);
            if cx.is_finite() && cy.is_finite() && cz.is_finite() {
                tx += (cx * VOXEL_BAKE_SCALE).clamp(-48.0, 48.0);
                ty += (cy * VOXEL_BAKE_SCALE).clamp(-48.0, 48.0);
                tz += (cz * VOXEL_BAKE_SCALE).clamp(-48.0, 48.0);
            }
            if let Some(hva) = primary_hva {
                if let Some(mat) = hva.matrix(0, li) {
                    if mat[3].is_finite() && mat[7].is_finite() && mat[11].is_finite() {
                        tx += (mat[3] * VOXEL_BAKE_SCALE).clamp(-24.0, 24.0);
                        ty += (mat[7] * VOXEL_BAKE_SCALE).clamp(-24.0, 24.0);
                        tz += (mat[11] * VOXEL_BAKE_SCALE).clamp(-24.0, 24.0);
                    }
                }
            }
        }

        let xform = HvaTransform3x4 {
            matrix: [
                VOXEL_BAKE_SCALE,
                0.0,
                0.0,
                tx,
                0.0,
                VOXEL_BAKE_SCALE,
                0.0,
                ty,
                0.0,
                0.0,
                VOXEL_BAKE_SCALE,
                tz,
            ],
        };
        volumes.push((vol, xform));
    }

    // Optionally fuse barrel `.VXL` onto the turret assembly forward along `+X`.
    if let Some(barl) = barrel_vxl {
        for limb in &barl.limbs {
            if limb.voxels.is_empty() || limb.size[0] == 0 || limb.size[1] == 0 || limb.size[2] == 0
            {
                continue;
            }
            let mode = match limb.normal_mode {
                NormalMode::TiberianSun => VoxelNormalMode::TiberianSun36,
                NormalMode::RedAlert2 | NormalMode::Other(_) => VoxelNormalMode::RedAlert2_244,
            };
            max_dim = max_dim
                .max(limb.size[0].saturating_add(primary_sx / 2))
                .max(limb.size[1])
                .max(limb.size[2]);
            let cells: Vec<VoxelCell> = limb
                .voxels
                .iter()
                .map(|v| VoxelCell {
                    x: v.x,
                    y: v.y,
                    z: v.z,
                    color: v.color,
                    normal: v.normal,
                })
                .collect();
            let Ok(vol) = VoxelSpanVolume::from_voxels(limb.size, mode, &cells) else {
                continue;
            };
            let bounds_cx = 0.5 * (limb.min_bounds[0] + limb.max_bounds[0]);
            let barl_dx = if bounds_cx.is_finite() && bounds_cx > 2.0 {
                (bounds_cx * VOXEL_BAKE_SCALE).clamp(2.0, 48.0)
            } else {
                (f32::from(primary_sx) * 0.35) * VOXEL_BAKE_SCALE
            };
            let barl_dz = (f32::from(primary_sz) * 0.12) * VOXEL_BAKE_SCALE;
            let xform = HvaTransform3x4 {
                matrix: [
                    VOXEL_BAKE_SCALE,
                    0.0,
                    0.0,
                    base_offset_x + barl_dx,
                    0.0,
                    VOXEL_BAKE_SCALE,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    VOXEL_BAKE_SCALE,
                    barl_dz,
                ],
            };
            volumes.push((vol, xform));
        }
    }

    if volumes.is_empty() {
        return None;
    }

    let limb_refs: Vec<(&VoxelSpanVolume, HvaTransform3x4)> =
        volumes.iter().map(|(v, xf)| (v, *xf)).collect();
    let normals = build_westwood_normal_table(normal_mode);
    let tile_px = ((f32::from(max_dim) * 1.15).ceil() as u16).clamp(64, 160);
    let baked =
        bake_voxel_limbs_32_directions(&limb_refs, &normals, VOXEL_SUN_DIR, tile_px).ok()?;
    let packed = baked.pack_into_r8_atlas(atlas, frame_counter).ok()?;
    Some((packed, max_sz))
}

fn push_unique_lower(list: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !list.iter().any(|s| s == &lower) {
        list.push(lower);
    }
}

#[inline]
fn cell_variant_hash(cell: CellCoord) -> usize {
    let x = cell.x as u32;
    let y = cell.y as u32;
    (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(2_246_822_519)) as usize
}

#[inline]
fn pick_slice<T>(slice: &[T], hash: usize) -> Option<&T> {
    if slice.is_empty() {
        None
    } else {
        Some(&slice[hash % slice.len()])
    }
}

fn tmp_radar_rgb(tiles: &[PackedTmpTile], hash: usize) -> Option<([u8; 3], [u8; 3])> {
    let t = pick_slice(tiles, hash)?;
    let has_left = t.radar_left.iter().any(|&c| c > 0);
    let has_right = t.radar_right.iter().any(|&c| c > 0);
    if has_left || has_right {
        Some((
            if has_left {
                t.radar_left
            } else {
                t.radar_right
            },
            if has_right {
                t.radar_right
            } else {
                t.radar_left
            },
        ))
    } else {
        None
    }
}

fn pick_sprite_for_unit(
    sprites: &SpriteCatalog,
    category: TechnoCategory,
    type_name: &str,
    idx: usize,
    world: &SimWorld,
) -> (AtlasRegion, [i16; 2]) {
    let upper = type_name.to_ascii_uppercase();
    match category {
        TechnoCategory::Infantry => (sprites.infantry, [-6, -12]),
        TechnoCategory::Aircraft => (sprites.aircraft, [-12, -12]),
        TechnoCategory::Building => {
            if upper.contains("CNST") {
                (sprites.building_cy, [-22, -26])
            } else if upper.contains("POWR") {
                (sprites.building_power, [-16, -20])
            } else if upper.contains("PILL") || upper.contains("POST") {
                (sprites.building_defense, [-12, -16])
            } else {
                (sprites.building_factory, [-18, -22])
            }
        }
        TechnoCategory::Vehicle => {
            if world.units.has_flag(idx, UNIT_FLAG_HARVESTER)
                || upper.contains("MIN")
                || upper.contains("HARV")
            {
                (sprites.harvester, [-13, -14])
            } else if upper.contains("DEST") || upper.contains("SUB") {
                (sprites.ship, [-15, -12])
            } else if upper.contains("APOC")
                || upper.contains("BFRT")
                || upper.contains("FOEHN")
                || upper.contains("TITAN")
                || upper.contains("MCV")
            {
                (sprites.heavy_tank, [-14, -15])
            } else {
                (sprites.tank, [-12, -13])
            }
        }
    }
}

fn map_pixel_bounds(map_w: u16, map_h: u16) -> ([i32; 2], [i32; 2]) {
    let mw = i32::from(map_w);
    let mh = i32::from(map_h);
    if mw >= 48 && mh >= 48 {
        // Clamp camera inside Westwood's playable LocalSize interior so 960x540+ viewports
        // fill edge-to-edge with terrain with zero black void triangles.
        let min_y = 260;
        let max_y = ((mw + mh) * (ISO_TILE_HEIGHT / 2) - 260).max(540);
        let min_x = -((mh * (ISO_TILE_WIDTH / 2)) - 480).max(480);
        let max_x = ((mw * (ISO_TILE_WIDTH / 2)) - 480).max(480);
        ([min_x, min_y], [max_x, max_y])
    } else {
        let min_x = -mh * (ISO_TILE_WIDTH / 2) - 120;
        let max_x = mw * (ISO_TILE_WIDTH / 2) + 120;
        let min_y = -120;
        let max_y = (mw + mh) * (ISO_TILE_HEIGHT / 2) + 120;
        ([min_x, min_y], [max_x, max_y])
    }
}

fn build_procedural_palette(edition: EditionId) -> PaletteData {
    // Curated 256-entry palette with Westwood 16..=31 house remap ramp and cohesive terrain/metallic/FX ranges.
    let mut rgb = vec![0u8; 256 * 3];
    // 16..=31: descending house remap ramp (substituted per-house by PaletteLightingLut).
    for i in 16..=31usize {
        let v = (255usize.saturating_sub((i - 16) * 14)).max(36) as u8;
        rgb[i * 3] = v;
        rgb[i * 3 + 1] = v / 5;
        rgb[i * 3 + 2] = v / 5;
    }
    // 32..=63: terrain grass / theater tint
    let (gr, gg, gb): (i32, i32, i32) = match edition {
        EditionId::Mo => (38, 78, 72),
        EditionId::Yr => (54, 78, 52),
        EditionId::Roc => (56, 92, 46),
        EditionId::Ra2 => (48, 88, 44),
    };
    for i in 0..32usize {
        let idx = 32 + i;
        let delta = (i as i32 - 16) * 3;
        rgb[idx * 3] = (gr + delta).clamp(10, 240) as u8;
        rgb[idx * 3 + 1] = (gg + delta).clamp(10, 240) as u8;
        rgb[idx * 3 + 2] = (gb + delta).clamp(10, 240) as u8;
    }
    // 64..=79: road & concrete steel grays
    for i in 0..16usize {
        let idx = 64 + i;
        let v = (68 + i * 10).min(235) as u8;
        rgb[idx * 3] = v;
        rgb[idx * 3 + 1] = v.saturating_add(4);
        rgb[idx * 3 + 2] = v.saturating_add(10);
    }
    // 80..=95: water deep-to-foam blues
    for i in 0..16usize {
        let idx = 80 + i;
        rgb[idx * 3] = (16 + i * 5) as u8;
        rgb[idx * 3 + 1] = (54 + i * 8) as u8;
        rgb[idx * 3 + 2] = (108 + i * 9).min(250) as u8;
    }
    // 96..=111: gold ore
    for i in 0..16usize {
        let idx = 96 + i;
        rgb[idx * 3] = (168 + i * 5).min(255) as u8;
        rgb[idx * 3 + 1] = (128 + i * 6).min(235) as u8;
        rgb[idx * 3 + 2] = (24 + i * 2) as u8;
    }
    // 112..=127: violet/cyan gems
    for i in 0..16usize {
        let idx = 112 + i;
        rgb[idx * 3] = (140 + i * 7).min(255) as u8;
        rgb[idx * 3 + 1] = (68 + i * 9).min(230) as u8;
        rgb[idx * 3 + 2] = (192 + i * 4).min(255) as u8;
    }
    // 128..=143: metallic chassis & dark gunmetal
    for i in 0..16usize {
        let idx = 128 + i;
        let v = (36 + i * 13).min(244) as u8;
        rgb[idx * 3] = v;
        rgb[idx * 3 + 1] = v;
        rgb[idx * 3 + 2] = v.saturating_add(6);
    }
    // 144..=159: hot projectile / fire / energy glow
    for i in 0..16usize {
        let idx = 144 + i;
        rgb[idx * 3] = 255;
        rgb[idx * 3 + 1] = (100 + i * 10).min(255) as u8;
        rgb[idx * 3 + 2] = (24 + i * 12).min(220) as u8;
    }
    // 160..=255: general accent colors
    for i in 160..256usize {
        rgb[i * 3] = ((i * 11) & 0xFF) as u8;
        rgb[i * 3 + 1] = ((i * 7 + 40) & 0xFF) as u8;
        rgb[i * 3 + 2] = ((i * 13 + 80) & 0xFF) as u8;
    }

    PaletteData::from_rgb8(&rgb).unwrap_or_else(|_| PaletteData::synthetic_ra2())
}

fn pack_procedural_sprites(atlas: &mut R8AtlasPacker) -> SpriteCatalog {
    SpriteCatalog {
        tile_grass: pack_diamond_tile(atlas, 46, 52, 40),
        tile_road: pack_diamond_tile(atlas, 70, 75, 66),
        tile_water: pack_diamond_tile(atlas, 85, 90, 81),
        tile_ore: pack_diamond_tile(atlas, 102, 109, 46),
        tile_gem: pack_diamond_tile(atlas, 118, 125, 46),
        tile_bridge: pack_diamond_tile(atlas, 74, 78, 68),
        tile_placement_ok: pack_diamond_tile(atlas, 1, 2, 2),
        tile_placement_bad: pack_diamond_tile(atlas, 3, 4, 4),
        infantry: pack_box_sprite(atlas, 12, 16, 18, 136, 148),
        tank: pack_vehicle_sprite(atlas, 24, 20, 18, 134, 140),
        heavy_tank: pack_vehicle_sprite(atlas, 28, 24, 17, 132, 142),
        harvester: pack_vehicle_sprite(atlas, 26, 22, 19, 104, 136),
        aircraft: pack_aircraft_sprite(atlas, 24, 20),
        ship: pack_vehicle_sprite(atlas, 30, 18, 18, 86, 138),
        building_cy: pack_building_sprite(atlas, 44, 38, 17, 72, 138),
        building_power: pack_building_sprite(atlas, 32, 30, 19, 70, 148),
        building_factory: pack_building_sprite(atlas, 36, 32, 18, 68, 134),
        building_defense: pack_building_sprite(atlas, 24, 24, 20, 74, 150),
        crate_box: pack_box_sprite(atlas, 16, 14, 104, 108, 152),
        projectile: pack_box_sprite(atlas, 6, 6, 156, 152, 148),
        shadow_oval: pack_oval_sprite(atlas, 20, 10, 128),
    }
}

fn pack_diamond_tile(atlas: &mut R8AtlasPacker, fill: u8, edge: u8, accent: u8) -> AtlasRegion {
    let w = ISO_TILE_WIDTH as usize;
    let h = ISO_TILE_HEIGHT as usize;
    let mut px = vec![0u8; w * h];
    let hw = (w / 2) as i32;
    let hh = (h / 2) as i32;
    for y in 0..h {
        let dy = (y as i32 - hh).abs();
        for x in 0..w {
            let dx = (x as i32 - hw).abs();
            // 2:1 isometric diamond condition: dx/hw + dy/hh <= 1
            let d = dx * hh + dy * hw;
            let limit = hw * hh;
            if d <= limit {
                let c = if d > limit - hw - hh {
                    edge
                } else if ((x + y) & 7) == 0 {
                    accent
                } else {
                    fill
                };
                px[y * w + x] = c;
            }
        }
    }
    pack_r8(atlas, w as u16, h as u16, &px)
}

fn pack_box_sprite(
    atlas: &mut R8AtlasPacker,
    w: u16,
    h: u16,
    remap_idx: u8,
    body_idx: u8,
    hi_idx: u8,
) -> AtlasRegion {
    let wu = w as usize;
    let hu = h as usize;
    let mut px = vec![0u8; wu * hu];
    for y in 1..hu.saturating_sub(1) {
        for x in 1..wu.saturating_sub(1) {
            px[y * wu + x] = if y <= 3 {
                hi_idx
            } else if x >= wu / 3 && x < (wu * 2) / 3 && y >= hu / 3 && y < (hu * 2) / 3 {
                remap_idx
            } else {
                body_idx
            };
        }
    }
    pack_r8(atlas, w, h, &px)
}

fn pack_vehicle_sprite(
    atlas: &mut R8AtlasPacker,
    w: u16,
    h: u16,
    remap_idx: u8,
    hull_idx: u8,
    turret_idx: u8,
) -> AtlasRegion {
    let wu = w as usize;
    let hu = h as usize;
    let mut px = vec![0u8; wu * hu];
    for y in 2..hu.saturating_sub(2) {
        for x in 2..wu.saturating_sub(2) {
            let is_tread = y < 5 || y >= hu.saturating_sub(5);
            let is_turret = x >= wu / 3 && x < (wu * 2) / 3 && y >= hu / 3 && y < (hu * 2) / 3;
            let is_stripe = x >= wu / 4 && x < (wu * 3) / 4 && y == hu / 2;
            px[y * wu + x] = if is_stripe {
                remap_idx
            } else if is_turret {
                turret_idx
            } else if is_tread {
                130
            } else {
                hull_idx
            };
        }
    }
    // Barrel tip
    let mid_y = hu / 2;
    for x in (wu * 2) / 3..wu.saturating_sub(1) {
        px[mid_y * wu + x] = 142;
    }
    pack_r8(atlas, w, h, &px)
}

fn pack_aircraft_sprite(atlas: &mut R8AtlasPacker, w: u16, h: u16) -> AtlasRegion {
    let wu = w as usize;
    let hu = h as usize;
    let mut px = vec![0u8; wu * hu];
    let cx = wu / 2;
    let cy = hu / 2;
    for y in 1..hu.saturating_sub(1) {
        let span = (y + 2).min(hu - y + 2).min(cx);
        for x in cx.saturating_sub(span)..(cx + span).min(wu) {
            px[y * wu + x] = if (x as i32 - cx as i32).abs() <= 2 {
                18
            } else if y == cy {
                142
            } else {
                136
            };
        }
    }
    pack_r8(atlas, w, h, &px)
}

fn pack_building_sprite(
    atlas: &mut R8AtlasPacker,
    w: u16,
    h: u16,
    remap_idx: u8,
    wall_idx: u8,
    roof_idx: u8,
) -> AtlasRegion {
    let wu = w as usize;
    let hu = h as usize;
    let mut px = vec![0u8; wu * hu];
    let roof_h = hu / 2;
    for y in 1..hu.saturating_sub(1) {
        for x in 1..wu.saturating_sub(1) {
            let border = x == 1 || x + 2 == wu || y == 1 || y + 2 == hu;
            px[y * wu + x] = if border {
                130
            } else if y < roof_h {
                if x >= wu / 3 && x < (wu * 2) / 3 && y >= 4 && y < roof_h.saturating_sub(2) {
                    remap_idx
                } else {
                    roof_idx
                }
            } else if x < wu / 2 {
                wall_idx
            } else {
                wall_idx.saturating_sub(3)
            };
        }
    }
    pack_r8(atlas, w, h, &px)
}

fn pack_oval_sprite(atlas: &mut R8AtlasPacker, w: u16, h: u16, color: u8) -> AtlasRegion {
    let wu = w as usize;
    let hu = h as usize;
    let mut px = vec![0u8; wu * hu];
    let rx = (wu as i32) / 2;
    let ry = (hu as i32) / 2;
    for y in 0..hu {
        let dy = y as i32 - ry;
        for x in 0..wu {
            let dx = x as i32 - rx;
            if dx * dx * ry * ry + dy * dy * rx * rx <= rx * rx * ry * ry {
                px[y * wu + x] = color;
            }
        }
    }
    pack_r8(atlas, w, h, &px)
}

fn pack_r8(atlas: &mut R8AtlasPacker, w: u16, h: u16, pixels: &[u8]) -> AtlasRegion {
    let input = R8SpriteInput {
        canvas_width: w,
        canvas_height: h,
        offset_x: 0,
        offset_y: 0,
        width: w,
        height: h,
        pixels,
    };
    atlas.pack_trimmed(&input, 0).unwrap_or(AtlasRegion::EMPTY)
}

/// Converts screen pixel `(sx, sy)` inside the tactical canvas into world lepton coordinate (`z = 0`).
pub fn screen_to_world_lepton(camera: &TacticalCamera, sx: i32, sy: i32) -> CoordStruct {
    let [ox, oy] = camera.origin_px();
    ra_core::screen_px_to_world(ra_core::ScreenPx::new(ox + sx, oy + sy), 0)
}

/// Converts a radar click pixel `(rx, ry)` inside the `128×128` radar into a world cell coordinate.
pub fn radar_px_to_cell(radar_size: u16, rx: i32, ry: i32, map_w: u16, map_h: u16) -> CellCoord {
    let s = i32::from(radar_size.max(32));
    let pad = 4i32;
    let span = (s - pad * 2).max(1);
    let u_q12 = ((rx - pad).clamp(0, span) * 4096) / span;
    let v_q12 = ((ry - pad).clamp(0, span) * 4096) / span;
    let sum = i32::from(map_w) + i32::from(map_h);
    let cx = ((u_q12 + v_q12) * sum - i32::from(map_h) * 4096) >> 13;
    let cy = ((v_q12 - u_q12) * sum + i32::from(map_h) * 4096) >> 13;
    CellCoord::new(
        cx.clamp(0, i32::from(map_w.saturating_sub(1))) as i16,
        cy.clamp(0, i32::from(map_h.saturating_sub(1))) as i16,
    )
}

/// Computes canonical unit center coordinate for a cell.
#[inline]
pub const fn cell_center_leptons(x: i16, y: i16) -> CoordStruct {
    CoordStruct::new(
        (x as i32) * LEPTONS_PER_CELL + LEPTONS_PER_CELL / 2,
        (y as i32) * LEPTONS_PER_CELL + LEPTONS_PER_CELL / 2,
        0,
    )
}

fn unreachable_fallback() -> HeadlessSoftwareRenderer {
    match HeadlessSoftwareRenderer::new(16, 16) {
        Ok(r) => r,
        Err(_) => unreachable!("16x16 framebuffer is always within valid renderer bounds"),
    }
}

fn unreachable_radar_fallback() -> RadarMinimapSynthesizer {
    match RadarMinimapSynthesizer::new(RadarSize::Size128) {
        Ok(r) => r,
        Err(_) => unreachable!("128x128 radar size is always valid"),
    }
}
