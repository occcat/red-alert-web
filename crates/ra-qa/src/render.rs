//! Deterministic headless software rendering golden-frame verifier (`ra-qa render-golden`)
//! exercising `HeadlessSoftwareRenderer`, `PaletteLightingLut`, Mode A `bake_voxel_32_directions`,
//! Mode B `Voxel3dVolumeAtlas` 3D DDA raymarching, lasers/selections, and `RadarMinimapSynthesizer`.

use std::time::Instant;

use ra_core::{blake3_256, to_hex_lower, CellCoord, CoordStruct, Dir256, LEPTONS_PER_CELL};
use ra_render::{
    bake_voxel_32_directions, build_westwood_normal_table, AmbientLightingTint, CameraViewport,
    FrameDrawBatch, HeadlessSoftwareRenderer, HouseColorPreset, LaserBeamCmd, PaletteData,
    PaletteLightingLut, R8AtlasPacker, R8SpriteInput, RadarBlip, RadarMinimapSynthesizer,
    RadarPing, RadarPowerState, RadarSize, RadarTerrainCell, RadarViewportBox, RadarVisibility,
    RenderPass, RenderableItem, SceneBatcher, SelectionBoxCmd, SpriteFlags, TerrainChunkGrid,
    TerrainTileSprite, Voxel3dVolumeAtlas, VoxelNormalMode, VoxelRayInstance, VoxelRayParams,
    VoxelSpanVolume,
};
use serde::{Deserialize, Serialize};

/// Configuration for `ra-qa render-golden`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderGoldenConfig {
    pub width: u32,
    pub height: u32,
}

impl Default for RenderGoldenConfig {
    fn default() -> Self {
        Self {
            width: 320,
            height: 240,
        }
    }
}

/// Deterministic headless visual verification report with `BLAKE3-256` golden frame digests.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenderGoldenReport {
    pub width: u32,
    pub height: u32,
    pub pixels_drawn_daylight: u64,
    pub pixels_drawn_night: u64,
    pub atlas_pages_used: usize,
    pub baked_voxel_directions: usize,
    pub daylight_battle_blake3: String,
    pub night_ambient_blake3: String,
    pub radar_online_blake3: String,
    pub radar_offline_static_blake3: String,
    pub combined_golden_blake3: String,
    pub repeat_bit_parity: bool,
    pub lighting_and_radar_distinct: bool,
    pub elapsed_ms: f64,
}

struct RenderedGoldenBundle {
    pixels_drawn_daylight: u64,
    pixels_drawn_night: u64,
    atlas_pages_used: usize,
    baked_voxel_directions: usize,
    daylight_battle: [u8; 32],
    night_ambient: [u8; 32],
    radar_online: [u8; 32],
    radar_offline_static: [u8; 32],
}

fn render_golden_scene_once(width: u32, height: u32) -> Result<RenderedGoldenBundle, String> {
    let mut lut = PaletteLightingLut::with_default_factions(AmbientLightingTint::DAYLIGHT);
    let pal_id = lut.add_palette(PaletteData::synthetic_ra2());

    let mut atlas =
        R8AtlasPacker::new(512, 4).map_err(|e| format!("R8AtlasPacker::new failed: {e}"))?;

    // Pack synthetic 60x30 isometric terrain diamond + trimmed infantry sprite.
    let terrain_px = vec![48u8; 60 * 30];
    let terrain_reg = atlas
        .pack_raw(60, 30, 0, 0, &terrain_px, 1)
        .map_err(|e| format!("pack terrain failed: {e}"))?;

    let mut inf_px = vec![0u8; 24 * 24];
    for y in 4..20 {
        for x in 6..18 {
            inf_px[y * 24 + x] = 16 + ((x + y) % 12) as u8;
        }
    }
    let inf_reg = atlas
        .pack_trimmed(
            &R8SpriteInput {
                canvas_width: 24,
                canvas_height: 24,
                offset_x: -12,
                offset_y: -12,
                width: 24,
                height: 24,
                pixels: &inf_px,
            },
            1,
        )
        .map_err(|e| format!("pack infantry failed: {e}"))?;

    // Mode A: bake 32-direction VXL tank hull + ground shadow into R8AtlasPacker.
    let hull = VoxelSpanVolume::synthetic_tank_hull();
    let normals = build_westwood_normal_table(VoxelNormalMode::RedAlert2_244);
    let sun_dir = [0.577, -0.577, 0.577];
    let baked_hull = bake_voxel_32_directions(&hull, &normals, sun_dir, 48)
        .map_err(|e| format!("bake_voxel_32_directions failed: {e}"))?;
    let baked_voxel_directions = baked_hull.directions.len();
    let packed_hull = baked_hull
        .pack_into_r8_atlas(&mut atlas, 1)
        .map_err(|e| format!("pack baked hull failed: {e}"))?;
    let (hull_reg, hull_shadow_reg, hull_shade) = packed_hull.for_dir256(Dir256::new(40));

    // Mode B: pack 3D rotating turret into Voxel3dVolumeAtlas for DDA raymarching.
    let turret = VoxelSpanVolume::synthetic_tank_turret();
    let mut vol_atlas = Voxel3dVolumeAtlas::new(64, 64, 32)
        .map_err(|e| format!("Voxel3dVolumeAtlas::new failed: {e}"))?;
    let turret_vol_reg = vol_atlas
        .pack_volume(&turret)
        .map_err(|e| format!("pack_volume turret failed: {e}"))?;

    // 16x16 dirty-chunk isometric terrain grid.
    let mut terrain_grid = TerrainChunkGrid::new(16, 16);
    terrain_grid.rebuild_dirty_chunks(|cell, out| {
        let (wx, wy) = TerrainChunkGrid::cell_diamond_top_left_px(cell, 0);
        out.push(TerrainTileSprite {
            world_screen_x: wx,
            world_screen_y: wy,
            region: terrain_reg,
            palette_id: pal_id,
            house_id: 0,
            shade_level: 14,
            flags: SpriteFlags::NONE,
        });
    });

    let viewport = CameraViewport::new(-160, 40, width as i32, height as i32);
    let tank_coord = CoordStruct::new(6 * LEPTONS_PER_CELL, 6 * LEPTONS_PER_CELL, 0);
    let inf_coord = CoordStruct::new(5 * LEPTONS_PER_CELL, 7 * LEPTONS_PER_CELL, 0);
    let chrono_coord = CoordStruct::new(7 * LEPTONS_PER_CELL, 5 * LEPTONS_PER_CELL, 0);
    let psi_coord = CoordStruct::new(8 * LEPTONS_PER_CELL, 6 * LEPTONS_PER_CELL, 0);

    let items = [
        RenderableItem {
            world_coord: tank_coord,
            z_layer_bias: 0,
            region: hull_shadow_reg,
            anchor_offset_px: [0, 2],
            palette_id: pal_id,
            house_id: HouseColorPreset::Red as u8,
            shade_level: 16,
            flags: SpriteFlags::SHADOW_50,
            pass: RenderPass::TranslucentAndHud,
        },
        RenderableItem {
            world_coord: tank_coord,
            z_layer_bias: 0,
            region: hull_reg,
            anchor_offset_px: [0, 0],
            palette_id: pal_id,
            house_id: HouseColorPreset::Red as u8,
            shade_level: hull_shade,
            flags: SpriteFlags::IRON_CURTAIN,
            pass: RenderPass::OpaqueEntity,
        },
        RenderableItem {
            world_coord: inf_coord,
            z_layer_bias: 0,
            region: inf_reg,
            anchor_offset_px: [0, 0],
            palette_id: pal_id,
            house_id: HouseColorPreset::FoehnTeal as u8,
            shade_level: 16,
            flags: SpriteFlags::SHIELD_RIM,
            pass: RenderPass::OpaqueEntity,
        },
        RenderableItem {
            world_coord: chrono_coord,
            z_layer_bias: 0,
            region: inf_reg,
            anchor_offset_px: [0, 0],
            palette_id: pal_id,
            house_id: HouseColorPreset::Blue as u8,
            shade_level: 16,
            flags: SpriteFlags::CHRONOSHIFT.union(SpriteFlags::FLIP_X),
            pass: RenderPass::OpaqueEntity,
        },
        RenderableItem {
            world_coord: psi_coord,
            z_layer_bias: 0,
            region: inf_reg,
            anchor_offset_px: [0, 0],
            palette_id: pal_id,
            house_id: HouseColorPreset::Purple as u8,
            shade_level: 16,
            flags: SpriteFlags::PSYCHIC_PULSE,
            pass: RenderPass::OpaqueEntity,
        },
    ];

    let mut batcher = SceneBatcher::with_capacity(16);
    let mut batch = FrameDrawBatch::default();
    batcher.build_frame(viewport, Some(&terrain_grid), &items, &mut batch);

    let turret_inst = VoxelRayInstance::pack(VoxelRayParams {
        screen_xy: [136, 114],
        screen_wh: [40, 40],
        region: turret_vol_reg,
        recoil_q4: -6,
        yaw: Dir256::new(88),
        pitch: 0,
        roll: 0,
        scale_q4: 18,
        pivot_offset: [0, 0, 2],
        palette_id: pal_id,
        house_id: HouseColorPreset::Red as u8,
        shade_level: 16,
        flags: SpriteFlags::NONE,
        depth_bias_z: 100,
    });

    let lasers = [
        LaserBeamCmd {
            start_px: [156, 132],
            end_px: [222, 94],
            inner_rgba: [255, 255, 255, 255],
            outer_rgba: [64, 180, 255, 192],
            thickness: 2,
            additive: true,
        },
        LaserBeamCmd {
            start_px: [110, 148],
            end_px: [156, 132],
            inner_rgba: [255, 232, 160, 255],
            outer_rgba: [255, 96, 48, 180],
            thickness: 1,
            additive: true,
        },
    ];
    let selections = [SelectionBoxCmd {
        x: 132,
        y: 116,
        width: 48,
        height: 36,
        hp_ratio_q8: 210,
        bracket_rgba: [255, 255, 255, 255],
        show_hp_bar: true,
        pip_count: 3,
        pips_filled: 2,
    }];

    // Synthesize 128x128 Radar (Online + OfflineStatic).
    let mut radar = RadarMinimapSynthesizer::new(RadarSize::Size128)
        .map_err(|e| format!("RadarMinimapSynthesizer::new failed: {e}"))?;
    let mut radar_cells = vec![
        RadarTerrainCell {
            left_rgb: [52, 118, 48],
            right_rgb: [44, 102, 42],
            elevation: 1,
            visibility: RadarVisibility::Visible,
        };
        16 * 16
    ];
    for y in 0..4usize {
        for x in 0..16usize {
            radar_cells[y * 16 + x].visibility = RadarVisibility::ExploredFog;
        }
    }
    let blips = [
        RadarBlip {
            cell: CellCoord::new(6, 6),
            house_id: HouseColorPreset::Red as u8,
            footprint: [2, 2],
            is_building: false,
            is_ally: true,
            under_attack: false,
        },
        RadarBlip {
            cell: CellCoord::new(11, 10),
            house_id: HouseColorPreset::Blue as u8,
            footprint: [3, 3],
            is_building: true,
            is_ally: false,
            under_attack: true,
        },
    ];
    let pings = [RadarPing {
        cell: CellCoord::new(11, 10),
        color_rgba: [255, 240, 64, 255],
        age_ticks: 3,
        max_ticks: 12,
    }];
    let cam_box = Some(RadarViewportBox::from_camera_viewport(viewport));

    radar
        .synthesize(
            16,
            16,
            &radar_cells,
            &blips,
            &pings,
            cam_box,
            RadarPowerState::Online,
            1,
        )
        .map_err(|e| format!("radar online synthesize failed: {e}"))?;
    let radar_online = radar.frame_hash_blake3();

    let mut renderer = HeadlessSoftwareRenderer::new(width, height)
        .map_err(|e| format!("HeadlessSoftwareRenderer::new failed: {e}"))?;

    // Frame 1: Daylight battle scene with composited Online Radar.
    renderer.clear([12, 16, 20, 255]);
    renderer.render_frame_batch(&batch, &atlas, &lut, 1.25);
    renderer.render_voxel_ray_instances(&[turret_inst], &vol_atlas, &lut, &normals, sun_dir, 1.25);
    renderer.render_lasers(&lasers);
    renderer.render_selections(&selections);
    renderer.blit_radar(&radar, (width as i32) - (radar.width() as i32), 0);
    let daylight_battle = renderer.frame_hash_blake3();
    let pixels_drawn_daylight = renderer.pixels_drawn();

    // Frame 2: Night/Ion-storm ambient lighting + OfflineStatic Radar interference!
    lut.set_ambient(AmbientLightingTint::ION_STORM);
    radar
        .synthesize(
            16,
            16,
            &radar_cells,
            &blips,
            &pings,
            cam_box,
            RadarPowerState::OfflineStatic { frame_seed: 9001 },
            2,
        )
        .map_err(|e| format!("radar offline static synthesize failed: {e}"))?;
    let radar_offline_static = radar.frame_hash_blake3();

    renderer.clear([6, 10, 18, 255]);
    renderer.render_frame_batch(&batch, &atlas, &lut, 2.50);
    renderer.render_voxel_ray_instances(&[turret_inst], &vol_atlas, &lut, &normals, sun_dir, 2.50);
    renderer.render_lasers(&lasers);
    renderer.render_selections(&selections);
    renderer.blit_radar(&radar, (width as i32) - (radar.width() as i32), 0);
    let night_ambient = renderer.frame_hash_blake3();
    let pixels_drawn_night = renderer.pixels_drawn();

    Ok(RenderedGoldenBundle {
        pixels_drawn_daylight,
        pixels_drawn_night,
        atlas_pages_used: atlas.page_count(),
        baked_voxel_directions,
        daylight_battle,
        night_ambient,
        radar_online,
        radar_offline_static,
    })
}

/// Runs two independent headless renders of the daylight battle, ion-storm ambient lighting,
/// and online/offline radar scenes, asserting bit-identical `BLAKE3-256` golden frame hashes.
pub fn run_render_golden(cfg: &RenderGoldenConfig) -> Result<RenderGoldenReport, String> {
    let start = Instant::now();
    let b1 = render_golden_scene_once(cfg.width, cfg.height)?;
    let b2 = render_golden_scene_once(cfg.width, cfg.height)?;

    let repeat_bit_parity = b1.daylight_battle == b2.daylight_battle
        && b1.night_ambient == b2.night_ambient
        && b1.radar_online == b2.radar_online
        && b1.radar_offline_static == b2.radar_offline_static;
    if !repeat_bit_parity {
        return Err(String::from(
            "headless software render produced non-deterministic golden frame hashes",
        ));
    }

    let lighting_and_radar_distinct =
        b1.daylight_battle != b1.night_ambient && b1.radar_online != b1.radar_offline_static;
    if !lighting_and_radar_distinct {
        return Err(String::from(
            "ambient lighting or radar power-state switch produced identical frames",
        ));
    }

    let mut combined_in = Vec::with_capacity(128);
    combined_in.extend_from_slice(&b1.daylight_battle);
    combined_in.extend_from_slice(&b1.night_ambient);
    combined_in.extend_from_slice(&b1.radar_online);
    combined_in.extend_from_slice(&b1.radar_offline_static);
    let combined = blake3_256(&combined_in);

    Ok(RenderGoldenReport {
        width: cfg.width,
        height: cfg.height,
        pixels_drawn_daylight: b1.pixels_drawn_daylight,
        pixels_drawn_night: b1.pixels_drawn_night,
        atlas_pages_used: b1.atlas_pages_used,
        baked_voxel_directions: b1.baked_voxel_directions,
        daylight_battle_blake3: to_hex_lower(&b1.daylight_battle),
        night_ambient_blake3: to_hex_lower(&b1.night_ambient),
        radar_online_blake3: to_hex_lower(&b1.radar_online),
        radar_offline_static_blake3: to_hex_lower(&b1.radar_offline_static),
        combined_golden_blake3: to_hex_lower(&combined),
        repeat_bit_parity,
        lighting_and_radar_distinct,
        elapsed_ms: start.elapsed().as_secs_f64() * 1_000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_golden_produces_bit_identical_blake3_frames_and_distinct_lighting() {
        let report = match run_render_golden(&RenderGoldenConfig::default()) {
            Ok(r) => r,
            Err(e) => panic!("run_render_golden failed: {e}"),
        };
        assert!(report.repeat_bit_parity);
        assert!(report.lighting_and_radar_distinct);
        assert_eq!(report.baked_voxel_directions, 32);
        assert!(report.pixels_drawn_daylight > 15_000);
        assert!(report.pixels_drawn_night > 15_000);
        assert_eq!(report.daylight_battle_blake3.len(), 64);
        assert_eq!(report.night_ambient_blake3.len(), 64);
        assert_eq!(report.radar_online_blake3.len(), 64);
        assert_eq!(report.radar_offline_static_blake3.len(), 64);
        assert_eq!(report.combined_golden_blake3.len(), 64);
    }
}
