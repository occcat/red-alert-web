//! Shared application runtime, 4-edition hot switcher (`ra2|roc|yr|mo`), tactical visuals,
//! classic Westwood sidebar/radar HUD, live Lua hot-reload, and searchable tech-tree codex.

#![forbid(unsafe_code)]

pub mod app;
pub mod editions;
pub mod visuals;

pub use app::{
    digest_hex, parse_edition_u32, AppMode, AppScreen, AppStateSnapshot, GameApp, OnlineHudStatus,
    SidebarBuildItem, SidebarQueueState, SubtitleBanner, SuperWeaponHudState,
};
pub use editions::{
    build_builtin_campaign_ir, default_csf_labels, edition_ambient_tint, edition_from_u32,
    edition_info, load_edition_data, populate_audio_bank, CampaignMissionInfo, EditionInfo,
    FactionOption,
};
pub use ra_core::ENGINE_VERSION;
pub use visuals::{
    building_top_cell_anchor_px, cell_center_leptons, radar_px_to_cell, screen_to_world_lepton,
    westwood_dir8_from_dir256, TacticalVisuals,
};

#[cfg(test)]
mod tests {
    use ra_cas::{sha256_hex, AssetCodec, PackAssetEntry, PackManifest, PACK_MANIFEST_SCHEMA};
    use ra_core::EditionId;

    use super::*;

    const ROC_LUA: &str = include_str!("../../../mods/roc_china_showcase/china_units.lua");
    const FOEHN_LUA: &str = include_str!("../../../mods/foehn_vanguard_showcase/prism_titan.lua");

    #[test]
    fn four_edition_hot_switcher_updates_rules_codex_and_visuals() {
        let mut app = GameApp::new(EditionId::Ra2, 320, 200);
        for (ed, expected_unit) in [
            (EditionId::Ra2, "MTNK"),
            (EditionId::Roc, "PLA"),
            (EditionId::Yr, "MIND"),
            (EditionId::Mo, "FOEHNTNK"),
        ] {
            app.switch_edition(ed);
            assert_eq!(app.edition, ed);
            let codex = app.codex_json().to_owned();
            assert!(
                codex.contains(expected_unit),
                "edition {:?} codex missing {expected_unit}",
                ed
            );
            app.tick(15);
            let rgba = app.render_frame_rgba8(32_768);
            assert_eq!(rgba.len(), 320 * 200 * 4);
            assert!(rgba.iter().any(|&b| b > 20));
            assert!(!app.sprite_instances().is_empty());
            assert_eq!(app.radar_rgba8().len(), 128 * 128 * 4);
            let pcm = app.mix_audio_f32(128);
            assert_eq!(pcm.len(), 256);
        }
    }

    #[test]
    fn campaign_triggers_lua_hot_reload_and_cas_pack_mounting() {
        let mut app = GameApp::new(EditionId::Mo, 320, 200);
        app.start_campaign(0);
        app.tick(30);
        let st = app.state_json().to_owned();
        assert!(st.contains("\"mode\":\"campaign\""));
        assert!(app.world.mission_blackboard.active_triggers >= 3);

        // Live tick-boundary Lua hot-reload for both showcase mods.
        assert!(app.eval_lua_mod("china_units.lua", ROC_LUA).is_ok());
        assert!(app.eval_lua_mod("prism_titan.lua", FOEHN_LUA).is_ok());
        let codex = app.codex_json().to_owned();
        assert!(codex.contains("ROC_PLA_GUARD"));
        assert!(codex.contains("FOEHN_PRISM_TITAN"));
        assert!(codex.contains("FOEHN_TEMPEST_SURGE"));

        // Malformed script must roll back cleanly without mutating generation.
        let gen_before = app.hot_reload.generation();
        assert!(app.eval_lua_mod("bad.lua", "function broken(").is_err());
        assert_eq!(app.hot_reload.generation(), gen_before);

        // 4-layer CAS pack mount with staged VFS blob (and path-traversal rejection).
        let lua_bytes = b"ra.define_crate({ id = \"CAS_TEST_CRATE\", display_name = \"CAS Crate\", weight = 5 })";
        let sha = sha256_hex(lua_bytes);
        assert!(app.vfs_write(&format!("blobs/{sha}"), lua_bytes).is_ok());

        let mut manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: String::from("test-cas-pack"),
            version: String::from("1.0.0"),
            priority: 20,
            assets: vec![PackAssetEntry {
                logical_path: String::from("scripts/cas_crate.lua"),
                codec: AssetCodec::Lua,
                sha256: sha,
                blake3: None,
                raw_sha256: None,
                compressed_bytes: lua_bytes.len() as u64,
                raw_bytes: lua_bytes.len() as u64,
            }],
            root_sha256: String::new(),
            ed25519_sig: None,
        };
        if let Ok(root) = manifest.compute_root_sha256() {
            manifest.root_sha256 = root;
        }
        let Ok(json) = manifest.to_json_pretty() else {
            panic!("failed to serialize pack manifest");
        };
        assert_eq!(app.mount_pack_json(json.as_bytes()), Ok(1));
        assert!(app.rules.crate_def("CAS_TEST_CRATE").is_some());

        // Path traversal rejected by Layer 1.
        let evil_json = json.replace("scripts/cas_crate.lua", "../escape.lua");
        assert!(app.mount_pack_json(evil_json.as_bytes()).is_err());
    }

    #[test]
    fn bilingual_chinese_and_english_codex_search_across_all_four_editions() {
        let mut app = GameApp::new(EditionId::Ra2, 320, 200);
        let bilingual_pairs: &[(EditionId, &[(&str, &str)])] = &[
            (
                EditionId::Ra2,
                &[
                    ("美国大兵", "GI"),
                    ("光棱坦克", "Prism"),
                    ("基洛夫空艇", "Kirov"),
                    ("发电厂", "Power"),
                ],
            ),
            (
                EditionId::Roc,
                &[("中国解放军", "PLA"), ("天启坦克", "APOC")],
            ),
            (
                EditionId::Yr,
                &[("尤里复制人", "Yuri"), ("心灵控制车", "Mastermind")],
            ),
            (
                EditionId::Mo,
                &[("焚风护盾重坦", "Foehn"), ("基洛夫空艇", "Kirov")],
            ),
        ];

        for &(ed, pairs) in bilingual_pairs {
            app.switch_edition(ed);
            let catalog = app.build_codex();
            for &(zh, en) in pairs {
                let zh_lower = zh.to_lowercase();
                let en_lower = en.to_lowercase();
                let found_zh = catalog
                    .entries
                    .iter()
                    .any(|e| e.display_name.to_lowercase().contains(&zh_lower));
                let found_en = catalog.entries.iter().any(|e| {
                    e.id.to_lowercase().contains(&en_lower)
                        || e.display_name.to_lowercase().contains(&en_lower)
                });
                assert!(
                    found_zh,
                    "edition {:?} codex missing Chinese label {zh}",
                    ed
                );
                assert!(found_en, "edition {:?} codex missing English term {en}", ed);
            }
        }
    }

    #[test]
    fn deterministic_world_hash_parity_across_independent_apps() {
        let mut a = GameApp::new(EditionId::Roc, 320, 200);
        let mut b = GameApp::new(EditionId::Roc, 320, 200);
        a.start_skirmish(0, 0);
        b.start_skirmish(0, 0);

        let _ = a.handle_ui_command(0, 2, 0);
        let _ = b.handle_ui_command(0, 2, 0);
        let _ = a.handle_ui_command(4, 13, 0);
        let _ = b.handle_ui_command(4, 13, 0);

        a.tick(60);
        b.tick(60);
        assert_eq!(a.world_hash_hex().to_owned(), b.world_hash_hex().to_owned());
    }

    fn build_ra2pack1(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RA2PACK1");
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(path, codec, payload) in entries {
            out.extend_from_slice(&(path.len() as u16).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.push(codec);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(payload);
        }
        out
    }

    fn build_distinct_6bit_pal(r6_16: u8, g6_16: u8, b6_16: u8) -> Vec<u8> {
        let mut raw = vec![0u8; 768];
        for i in 1..256usize {
            if (16..=31).contains(&i) {
                raw[i * 3] = r6_16;
                raw[i * 3 + 1] = g6_16;
                raw[i * 3 + 2] = b6_16;
            } else {
                raw[i * 3] = ((i * 5 + 17) & 0x3F) as u8;
                raw[i * 3 + 1] = ((i * 9 + 11) & 0x3F) as u8;
                raw[i * 3 + 2] = ((i * 3 + 29) & 0x3F) as u8;
            }
        }
        raw
    }

    #[test]
    fn authentic_westwood_multi_palette_tmp_shp_vxl_cameo_audio_and_ra2pack1() {
        use ra_cas::compress_zstd_pure;
        use ra_core::{blake3_256, Dir256};
        use ra_formats::audio::{build_synthetic_aud, build_synthetic_wav};
        use ra_formats::{AudioIdx, HvaFile, PcxImage, ShpFile, TmpFile, VxlFile};
        use ra_render::{HouseColorPreset, NEUTRAL_SHADE_LEVEL};

        // 1. Capture procedural baseline frame hash before any authentic assets are mounted.
        let mut baseline = GameApp::new(EditionId::Ra2, 640, 400);
        let baseline_hash = blake3_256(baseline.render_frame_rgba8(65_535));
        assert!(!baseline.visuals.has_authentic_terrain());
        assert_eq!(baseline.visuals.authentic_techno_cache_count(), 0);
        assert!(baseline.cameo_rgba8("MTNK").is_none());

        // 2. Assemble synthetic authentic Westwood assets (multi-palette, TMP, SHP, VXL+HVA, PCX, Audio).
        let iso_pal = build_distinct_6bit_pal(10, 52, 8); // lush green at 16..=31 (must NOT be remapped!)
        let unit_pal = build_distinct_6bit_pal(60, 8, 8); // descending red ramp at 16..=31 (remapped per house!)
        let anim_pal = build_distinct_6bit_pal(63, 44, 6); // bright orange at 16..=31 (unremapped!)
        let cameo_pal = build_distinct_6bit_pal(48, 40, 20);

        let clear_tmp = TmpFile::build_synthetic(2, 2);
        let water_tmp = TmpFile::build_synthetic(1, 1);
        let ore_shp = ShpFile::build_synthetic(60, 60, 12);
        let bldg_shp = ShpFile::build_synthetic(120, 100, 2);
        let anim_shp = ShpFile::build_synthetic(120, 100, 4);
        let inf_shp = ShpFile::build_synthetic(48, 48, 120);
        let tank_vxl = VxlFile::build_synthetic_tank();
        let tank_hva = HvaFile::build_synthetic(&["HULL", "TURRET"], 2);
        let cameo_shp = ShpFile::build_synthetic(60, 48, 1);
        let cameo_pcx = PcxImage::build_synthetic_8bit(60, 48);
        let click_aud = build_synthetic_aud(22_050, 2, 128);
        let eva_wav = build_synthetic_wav(22_050, &[0, 1200, -1200, 2400, -2400, 800, -800, 0]);
        let (audio_idx, audio_bag) = AudioIdx::build_synthetic_pair(2);

        let art_ini = b"\
            [GTNK]\nVoxel=yes\nCameo=GTNKICON\n\
            [MTNK]\nVoxel=yes\nCameo=MTNKICON\n\
            [GI]\nSequence=GSequence\nCameo=GIICON\n\
            [GSequence]\nReady=0,1,1\nGuard=0,1,1\nWalk=8,6,6\nFireUp=64,4,4\nProne=64,1,4\nDeployed=100,1,0\nDeployedFire=101,2,2\n\
            [GACNST]\nFoundation=4x4\nNewTheater=yes\nActiveAnim=GACNST_A\nCameo=CNSTICON\n\
            [GAPOWR]\nFoundation=2x2\nNewTheater=yes\nCameoPCX=powr_mo.pcx\n";

        let tank_vxl_zstd = compress_zstd_pure(&tank_vxl);
        let clear_tmp_zstd = compress_zstd_pure(&clear_tmp);

        let bundle = build_ra2pack1(&[
            ("isotem.pal", 0, &iso_pal),
            ("unittem.pal", 0, &unit_pal),
            ("anim.pal", 0, &anim_pal),
            ("cameo.pal", 0, &cameo_pal),
            ("art.ini", 0, art_ini),
            ("clear01.tem", 1, &clear_tmp_zstd),
            ("water01.tem", 0, &water_tmp),
            ("tib01.tem", 0, &ore_shp),
            ("ggcnst.shp", 0, &bldg_shp),
            ("ggcnst_a.shp", 0, &anim_shp),
            ("gi.shp", 0, &inf_shp),
            ("gtnk.vxl", 1, &tank_vxl_zstd),
            ("gtnk.hva", 0, &tank_hva),
            ("gtnktur.vxl", 0, &tank_vxl),
            ("gtnkbarl.vxl", 0, &tank_vxl),
            ("gtnkicon.shp", 0, &cameo_shp),
            ("powr_mo.pcx", 0, &cameo_pcx),
            ("audio/click.aud", 0, &click_aud),
            ("audio/eva_online.wav", 0, &eva_wav),
            ("audio.idx", 0, &audio_idx),
            ("audio.bag", 0, &audio_bag),
        ]);

        // 3. Mount RA2PACK1 bundle with mixed raw + Zstd entries.
        let mut app = GameApp::new(EditionId::Ra2, 640, 400);
        let mounted = app.mount_boot_bundle(&bundle);
        assert_eq!(mounted, Ok(21));
        assert!(app.visuals.has_authentic_terrain());

        // Verify multi-palette LUT: `iso_palette_id` preserves green at index 16 while `palette_id` remaps it per house!
        let iso_c_blue = app.visuals.lut.sample(
            app.visuals.iso_palette_id,
            HouseColorPreset::Blue as u8,
            NEUTRAL_SHADE_LEVEL,
            16,
        );
        let iso_c_red = app.visuals.lut.sample(
            app.visuals.iso_palette_id,
            HouseColorPreset::Red as u8,
            NEUTRAL_SHADE_LEVEL,
            16,
        );
        assert_eq!(iso_c_blue, iso_c_red);
        assert!(
            iso_c_blue[1] > 180 && iso_c_blue[0] < 80,
            "isotem.pal index 16 must remain unremapped terrain green, got {iso_c_blue:?}"
        );

        let unit_c_blue = app.visuals.lut.sample(
            app.visuals.palette_id,
            HouseColorPreset::Blue as u8,
            NEUTRAL_SHADE_LEVEL,
            16,
        );
        let unit_c_red = app.visuals.lut.sample(
            app.visuals.palette_id,
            HouseColorPreset::Red as u8,
            NEUTRAL_SHADE_LEVEL,
            16,
        );
        assert_ne!(unit_c_blue, unit_c_red);

        // Render frame and verify authentic TMP/SHP/VXL cache populated & frame differs from procedural fallback.
        let authentic_hash = blake3_256(app.render_frame_rgba8(65_535));
        assert_ne!(authentic_hash, baseline_hash);
        assert!(
            app.visuals.authentic_techno_cache_count() >= 3,
            "expected GACNST (.shp+anim), MTNK (.vxl+tur+barl), E1 (.shp+seq) cached"
        );

        // Verify independently rotating turret facing changes rendered output.
        let mut first_mtnk_coord = None;
        for idx in 0..app.world.units.len() {
            if app.world.units.is_alive(idx) {
                let id = app.world.units.id_at(idx);
                if app.world.entity_type_name(id) == Some("MTNK") && first_mtnk_coord.is_none() {
                    first_mtnk_coord = Some(app.world.units.coord_at(idx));
                }
            }
        }
        let Some(mtnk_coord) = first_mtnk_coord else {
            panic!("expected at least one MTNK spawned in RA2 skirmish");
        };
        app.visuals.camera.center_on_world(mtnk_coord);
        app.visuals.camera.snap_to_target();
        let before_turret_hash = blake3_256(app.render_frame_rgba8(65_535));

        for idx in 0..app.world.units.len() {
            if app.world.units.is_alive(idx) {
                let id = app.world.units.id_at(idx);
                if app.world.entity_type_name(id) == Some("MTNK") {
                    app.world.units.turret_facing[idx] = Dir256::new(96).raw();
                    app.world.interp.prev_turret_facing[idx] = Dir256::new(96).raw();
                }
            }
        }
        let rotated_turret_hash = blake3_256(app.render_frame_rgba8(65_535));
        assert_ne!(rotated_turret_hash, before_turret_hash);

        // Verify 60x48 `.SHP` cameo AND `.PCX` cameo decoding.
        let Some((cw, ch, shp_rgba)) = app.cameo_rgba8("MTNK") else {
            panic!("expected 60x48 SHP cameo for MTNK");
        };
        assert_eq!((cw, ch), (60, 48));
        assert_eq!(shp_rgba.len(), 60 * 48 * 4);
        assert!(shp_rgba.chunks_exact(4).any(|px| px[3] == 255));

        let Some((pw, ph, pcx_rgba)) = app.cameo_rgba8("GAPOWR") else {
            panic!("expected 60x48 PCX cameo for GAPOWR");
        };
        assert_eq!((pw, ph), (60, 48));
        assert_eq!(pcx_rgba.len(), 60 * 48 * 4);

        // Verify transparent Zstd decompression in `vfs_write` for individual non-blob assets.
        let custom_pal_zstd = compress_zstd_pure(&unit_pal);
        assert!(app.vfs_write("custom_test.pal", &custom_pal_zstd).is_ok());
        assert_eq!(
            app.vfs.resolve("custom_test.pal"),
            Some(unit_pal.as_slice())
        );

        // Verify exact Westwood building anchor math & 8-direction infantry mapping helpers.
        assert_eq!(building_top_cell_anchor_px(1, 1), [0, 0]);
        assert_eq!(building_top_cell_anchor_px(4, 4), [0, -45]);
        assert_eq!(building_top_cell_anchor_px(5, 3), [-30, -45]);
        assert_eq!(westwood_dir8_from_dir256(Dir256::new(160)), 0); // N
        assert_eq!(westwood_dir8_from_dir256(Dir256::new(32)), 4); // S
        assert_eq!(westwood_dir8_from_dir256(Dir256::new(0)), 5); // SE
    }
}
