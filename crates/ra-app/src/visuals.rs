//! Unified tactical visual renderer driving `R8AtlasPacker`, `PaletteLightingLut`,
//! `TerrainChunkGrid`, `SceneBatcher`, `HeadlessSoftwareRenderer`, `RadarMinimapSynthesizer`,
//! and `TacticalCamera` across all 4 editions (with real VFS `.pal`/`.shp` overlay support
//! and crisp procedural fallback sprites).

use ra_core::{
    world_to_screen_px, CellCoord, CoordStruct, EditionId, GenerationalId, MemoryVfs,
    ISO_TILE_HEIGHT, ISO_TILE_WIDTH, LEPTONS_PER_CELL,
};
use ra_ini::TechnoCategory;
use ra_path::{BridgeKind, TerrainKind};
use ra_render::{
    AtlasRegion, CameraViewport, FrameDrawBatch, HeadlessSoftwareRenderer, HouseColorPreset,
    LaserBeamCmd, PaletteData, PaletteLightingLut, R8AtlasPacker, R8SpriteInput, RadarBlip,
    RadarMinimapSynthesizer, RadarPing, RadarPowerState, RadarSize, RadarTerrainCell,
    RadarViewportBox, RadarVisibility, RenderPass, RenderableItem, SceneBatcher, SelectionBoxCmd,
    SpriteFlags, SpriteInstance, TacticalCamera, TerrainChunkGrid, TerrainTileSprite,
    NEUTRAL_SHADE_LEVEL,
};
use ra_sim::{
    SimWorld, UNIT_FLAG_AIRBORNE, UNIT_FLAG_BUILDING, UNIT_FLAG_CHRONO_FROZEN, UNIT_FLAG_CLOAKED,
    UNIT_FLAG_FORCE_SHIELD, UNIT_FLAG_HARVESTER, UNIT_FLAG_IRON_CURTAIN, UNIT_FLAG_MIND_CONTROLLED,
};

use crate::editions::edition_ambient_tint;

/// Active procedural/VFS sprite handles packed into `R8AtlasPacker`.
#[derive(Clone, Copy, Debug, Default)]
struct SpriteCatalog {
    tile_grass: AtlasRegion,
    tile_road: AtlasRegion,
    tile_water: AtlasRegion,
    tile_ore: AtlasRegion,
    tile_gem: AtlasRegion,
    tile_bridge: AtlasRegion,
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

/// Complete per-app rendering state producing GPU `SpriteInstance` batches, `RGBA8` framebuffers,
/// and `128×128` isometric diamond radar minimaps.
#[derive(Clone, Debug)]
pub struct TacticalVisuals {
    pub width: u32,
    pub height: u32,
    pub atlas: R8AtlasPacker,
    pub lut: PaletteLightingLut,
    pub palette_id: u8,
    pub terrain_chunks: TerrainChunkGrid,
    pub batcher: SceneBatcher,
    pub batch: FrameDrawBatch,
    pub flat_instances: Vec<SpriteInstance>,
    pub software: HeadlessSoftwareRenderer,
    pub radar: RadarMinimapSynthesizer,
    pub camera: TacticalCamera,
    pub radar_pings: Vec<RadarPing>,
    sprites: SpriteCatalog,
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
        let mut atlas = R8AtlasPacker::new(512, 4).unwrap_or_default();
        let mut lut = PaletteLightingLut::with_default_factions(edition_ambient_tint(edition));
        let palette = load_or_build_palette(edition, vfs);
        let palette_id = lut.add_palette(palette);
        let sprites = pack_procedural_sprites(&mut atlas);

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
            atlas,
            lut,
            palette_id,
            terrain_chunks: TerrainChunkGrid::new(map_w, map_h),
            batcher: SceneBatcher::with_capacity(512),
            batch: FrameDrawBatch::with_capacity(2048, 512, 512),
            flat_instances: Vec::with_capacity(3072),
            software,
            radar,
            camera,
            radar_pings: Vec::new(),
            sprites,
            radar_terrain_scratch: Vec::with_capacity(usize::from(map_w) * usize::from(map_h)),
            radar_blips_scratch: Vec::with_capacity(256),
            items_scratch: Vec::with_capacity(512),
            lasers_scratch: Vec::with_capacity(64),
            selections_scratch: Vec::with_capacity(128),
        }
    }

    /// Refreshes palette ambient tint & VFS overrides when switching edition or reloading assets.
    pub fn apply_edition_theme(
        &mut self,
        edition: EditionId,
        map_w: u16,
        map_h: u16,
        vfs: &MemoryVfs,
    ) {
        self.lut = PaletteLightingLut::with_default_factions(edition_ambient_tint(edition));
        let pal = load_or_build_palette(edition, vfs);
        self.palette_id = self.lut.add_palette(pal);
        self.terrain_chunks = TerrainChunkGrid::new(map_w, map_h);
        self.terrain_chunks.mark_all_dirty();
        let (min_px, max_px) = map_pixel_bounds(map_w, map_h);
        self.camera = TacticalCamera::new(self.width as i32, self.height as i32, min_px, max_px);
        self.radar_pings.clear();
    }

    /// Updates house faction colors on both the palette LUT and radar minimap synthesizer.
    pub fn configure_house_color(&mut self, house_id: u8, color_slot: u8) {
        let preset = HouseColorPreset::ALL[usize::from(color_slot) % HouseColorPreset::ALL.len()];
        let rgb = preset.rgb();
        self.lut.set_house_color(house_id, rgb);
        self.radar.set_house_color(house_id, rgb);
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

    /// Advances ping animations by one simulation tick.
    pub fn step_visual_pings(&mut self) {
        for p in &mut self.radar_pings {
            p.age_ticks = p.age_ticks.saturating_add(1);
        }
        self.radar_pings.retain(|p| p.age_ticks < p.max_ticks);
    }

    /// Builds the 3-pass `SpriteInstance` batch, rasterizes the RGBA8 battlefield framebuffer
    /// (including lasers, selections, drag marquee, and optional F10 debug overlays), and updates
    /// the `128×128` isometric diamond radar minimap.
    #[allow(clippy::too_many_arguments)]
    pub fn render_world(
        &mut self,
        world: &SimWorld,
        player_house: u8,
        selected_units: &[GenerationalId],
        marquee: Option<([i32; 2], [i32; 2])>,
        alpha_q16: u16,
        shroud_revealed: bool,
        debug_overlay: bool,
    ) {
        // 1. Rebuild any dirty 16x16 isometric terrain chunks.
        let sprites = self.sprites;
        let pal_id = self.palette_id;
        self.terrain_chunks.rebuild_dirty_chunks(|cell, out_tiles| {
            let terrain = world.grid.terrain_at(cell);
            let bridge = world.grid.bridge_kind_at(cell);
            let ore = world.ore.get(cell);
            let region = if bridge != BridgeKind::None {
                sprites.tile_bridge
            } else if ore.amount > 0 {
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
            let elev_lvl = i32::from(world.grid.elevation_at(cell));
            let (wx, wy) = TerrainChunkGrid::cell_diamond_top_left_px(cell, elev_lvl * 104);
            let shade = (NEUTRAL_SHADE_LEVEL as i32 + ((cell.x + cell.y) & 1) as i32 - 1)
                .clamp(8, 24) as u8;
            out_tiles.push(TerrainTileSprite {
                world_screen_x: wx,
                world_screen_y: wy,
                region,
                palette_id: pal_id,
                house_id: 0,
                shade_level: shade,
                flags: SpriteFlags::NONE,
            });
        });

        // 2. Collect dynamic units, buildings, crates, projectiles, lasers, and selection brackets.
        let viewport = self.camera.to_viewport(96);
        self.items_scratch.clear();
        self.lasers_scratch.clear();
        self.selections_scratch.clear();
        self.radar_blips_scratch.clear();

        let house_vis = world.house(player_house);

        // Crates
        for cr in &world.crates {
            let coord = cr.cell.to_lepton_center(0);
            self.items_scratch.push(RenderableItem {
                world_coord: coord,
                z_layer_bias: 32,
                region: sprites.crate_box,
                anchor_offset_px: [-8, -10],
                palette_id: pal_id,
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
            if visible {
                self.radar_blips_scratch.push(RadarBlip {
                    cell,
                    house_id: house,
                    footprint: [
                        world
                            .cold
                            .foundation_w
                            .get(idx)
                            .copied()
                            .unwrap_or(1)
                            .max(1),
                        world
                            .cold
                            .foundation_h
                            .get(idx)
                            .copied()
                            .unwrap_or(1)
                            .max(1),
                    ],
                    is_building,
                    is_ally: !is_enemy,
                    under_attack: false,
                });
            }
            if !visible {
                continue;
            }

            let category = world.units.category_at(idx);
            let type_name = world.entity_type_name(id).unwrap_or("");
            let (region, anchor) = pick_sprite_for_unit(&sprites, category, type_name, idx, world);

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

            // Ground shadow silhouette in Pass 3.
            let ground_coord = CoordStruct::new(interp_coord.x, interp_coord.y, 0);
            self.items_scratch.push(RenderableItem {
                world_coord: ground_coord,
                z_layer_bias: -16,
                region: sprites.shadow_oval,
                anchor_offset_px: [-10, -4],
                palette_id: pal_id,
                house_id: house,
                shade_level: NEUTRAL_SHADE_LEVEL,
                flags: SpriteFlags::SHADOW_50,
                pass: RenderPass::TranslucentAndHud,
            });

            let z_bias = if world.units.has_flag(idx, UNIT_FLAG_AIRBORNE) {
                1024
            } else if is_building {
                64
            } else {
                128
            };
            self.items_scratch.push(RenderableItem {
                world_coord: interp_coord,
                z_layer_bias: z_bias,
                region,
                anchor_offset_px: anchor,
                palette_id: pal_id,
                house_id: house,
                shade_level: NEUTRAL_SHADE_LEVEL,
                flags,
                pass: RenderPass::OpaqueEntity,
            });

            // Selection box & HP bar for selected or damaged units.
            let is_selected = selected_units.contains(&id);
            let hp = world.units.hp[idx].max(0);
            let max_hp = world.cold.max_hp.get(idx).copied().unwrap_or(100).max(1);
            let hp_q8 = ((i64::from(hp) * 255) / i64::from(max_hp)).clamp(0, 255) as u8;
            let sp = world_to_screen_px(interp_coord);
            let sx = sp.x - viewport.origin_x + i32::from(anchor[0]);
            let sy = sp.y - viewport.origin_y + i32::from(anchor[1]);
            let box_w = region.width.max(14);
            let box_h = region.height.max(12);

            if is_selected || hp < max_hp || debug_overlay {
                let bracket_rgba = if is_selected {
                    [255, 240, 80, 255]
                } else if is_enemy {
                    [240, 80, 80, 190]
                } else {
                    [90, 220, 160, 180]
                };
                self.selections_scratch.push(SelectionBoxCmd {
                    x: sx - 2,
                    y: sy - 2,
                    width: box_w.saturating_add(4),
                    height: box_h.saturating_add(4),
                    hp_ratio_q8: hp_q8,
                    bracket_rgba,
                    show_hp_bar: is_selected || hp < max_hp,
                    pip_count: if is_selected { 3 } else { 0 },
                    pips_filled: world.cold.veterancy.get(idx).copied().unwrap_or(0),
                });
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
                        ([220, 255, 255, 240], [48, 196, 255, 160])
                    } else {
                        ([255, 220, 200, 240], [255, 64, 64, 160])
                    };
                    if world.units.cooldown[idx].is_multiple_of(4) {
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

            // F10 Debug Overlay: draw movement vectors & weapon range ticks!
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

        // In-flight projectiles
        for p_idx in 0..world.projectiles.alive.len() {
            if world.projectiles.alive[p_idx] == 0 {
                continue;
            }
            let pcoord = CoordStruct::new(
                world.projectiles.pos_x[p_idx],
                world.projectiles.pos_y[p_idx],
                world.projectiles.pos_z[p_idx],
            );
            self.items_scratch.push(RenderableItem {
                world_coord: pcoord,
                z_layer_bias: 2048,
                region: sprites.projectile,
                anchor_offset_px: [-3, -3],
                palette_id: pal_id,
                house_id: world.projectiles.owner_house[p_idx],
                shade_level: 28,
                flags: SpriteFlags::ADDITIVE_FX,
                pass: RenderPass::TranslucentAndHud,
            });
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

        // 5. Synthesize 128x128 isometric diamond radar minimap.
        self.synthesize_radar(world, player_house, viewport, shroud_revealed);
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
                let (left_rgb, right_rgb) = if world.grid.bridge_kind_at(cell) != BridgeKind::None {
                    ([148, 138, 122], [134, 124, 108])
                } else if ore.amount > 0 {
                    if ore.is_gem {
                        ([215, 110, 240], [180, 90, 220])
                    } else {
                        ([224, 184, 52], [198, 158, 40])
                    }
                } else {
                    match world.grid.terrain_at(cell) {
                        TerrainKind::Water => ([22, 68, 124], [18, 56, 108]),
                        TerrainKind::Road => ([94, 98, 106], [82, 86, 94]),
                        TerrainKind::Cliff => ([76, 68, 58], [62, 54, 46]),
                        _ => ([46, 86, 48], [38, 76, 42]),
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
    let min_x = -mh * (ISO_TILE_WIDTH / 2) - 120;
    let max_x = mw * (ISO_TILE_WIDTH / 2) + 120;
    let min_y = -120;
    let max_y = (mw + mh) * (ISO_TILE_HEIGHT / 2) + 120;
    ([min_x, min_y], [max_x, max_y])
}

fn load_or_build_palette(edition: EditionId, vfs: &MemoryVfs) -> PaletteData {
    let candidates = [
        "unittem.pal",
        "pal/unittem.pal",
        "isotem.pal",
        "pal/isotem.pal",
    ];
    for path in candidates {
        if let Some(bytes) = vfs.resolve(path) {
            if let Ok(pal) = PaletteData::from_westwood_6bit(bytes) {
                return pal;
            }
        }
    }

    // Build a clean curated 256-entry palette with Westwood 16..=31 house remap ramp
    // and cohesive terrain/metallic/FX ranges.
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
