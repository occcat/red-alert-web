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
    westwood_dir8_from_dir256, PlacementPreview, TacticalVisuals,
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

    #[test]
    fn edge_to_edge_framing_faction_sidebar_filter_and_fast_csf() {
        // 1. Edge-to-edge 960x540 framing: zero background void `[10, 14, 20, 255]` in any corner!
        let mut app = GameApp::new(EditionId::Ra2, 960, 540);
        let frame = app.render_frame_rgba8(65_535);
        assert_eq!(frame.len(), 960 * 540 * 4);
        let bg = [10u8, 14, 20, 255];
        let mut void_pixels = 0usize;
        for px in frame.chunks_exact(4) {
            if px == bg {
                void_pixels += 1;
            }
        }
        assert_eq!(
            void_pixels, 0,
            "expected 100% edge-to-edge terrain fill at 960x540, found {void_pixels} void pixels"
        );

        // Verify all `csf_labels` keys are normalized lowercase for O(log N) lookups.
        assert!(app
            .csf_labels
            .keys()
            .all(|k| !k.bytes().any(|b| b.is_ascii_uppercase())));

        // Verify radar throttling preserves valid 128x128 minimap across sub-tick renders.
        let radar_a = app.radar_rgba8().to_vec();
        assert_eq!(radar_a.len(), 128 * 128 * 4);
        assert!(radar_a.iter().any(|&b| b > 20));
        let _ = app.render_frame_rgba8(32_768);
        assert_eq!(app.radar_rgba8(), radar_a.as_slice());

        // 2. Westwood `Owner=` vs `Prerequisite=` faction filtering + `TechLevel=1..=10` guard.
        let ra2_rules_ini = b"\
            [Sides]\nGDI=Americans\nNod=Russians\n\
            [Countries]\n0=Americans\n1=Russians\n\
            [Americans]\nSide=GDI\nMultiplay=yes\n\
            [Russians]\nSide=Nod\nMultiplay=yes\n\
            [BuildingTypes]\n0=GACNST\n1=GAPOWR\n2=GAPILE\n3=GAWEAP\n4=GAPILL\n5=NACNST\n6=NAPOWR\n7=NATECH\n8=CIVDUMMY\n\
            [InfantryTypes]\n0=E1\n1=E2\n\
            [VehicleTypes]\n0=MTNK\n1=HTNK\n\
            [GACNST]\nName=Allied CY\nOwner=Americans,Russians\nCost=2500\nStrength=1500\nTechLevel=-1\nConstructionYard=yes\n\
            [GAPOWR]\nName=Power Plant\nUIName=Name:GAPOWR\nOwner=Americans,Russians\nCost=800\nStrength=750\nTechLevel=1\nPower=200\nPrerequisite=GACNST\n\
            [GAPILE]\nName=Barracks\nOwner=Americans,Russians\nCost=500\nStrength=600\nTechLevel=1\nFactory=InfantryType\nPrerequisite=GAPOWR\n\
            [GAWEAP]\nName=War Factory\nOwner=Americans,Russians\nCost=2000\nStrength=1000\nTechLevel=1\nFactory=UnitType\nPrerequisite=GAPOWR\n\
            [GAPILL]\nName=Pillbox\nOwner=Americans,Russians\nCost=500\nStrength=400\nTechLevel=2\nPrimary=M60\nPrerequisite=GAPILE\n\
            [NACNST]\nName=Soviet CY\nOwner=Americans,Russians\nCost=2500\nStrength=1500\nTechLevel=-1\nConstructionYard=yes\n\
            [NAPOWR]\nName=Tesla Reactor\nOwner=Americans,Russians\nCost=600\nStrength=750\nTechLevel=1\nPower=150\nPrerequisite=NACNST\n\
            [NATECH]\nName=Soviet Battle Lab\nOwner=Americans,Russians\nCost=2000\nStrength=600\nTechLevel=7\nPrerequisite=NAWEAP,NARADR\n\
            [CIVDUMMY]\nName=Unbuildable Tech11\nOwner=Americans\nCost=1000\nStrength=500\nTechLevel=11\nPrerequisite=GACNST\n\
            [E1]\nName=GI\nOwner=Americans\nCost=200\nStrength=125\nSpeed=5\nTechLevel=1\nPrerequisite=GAPILE\n\
            [E2]\nName=Conscript\nOwner=Russians\nCost=100\nStrength=125\nSpeed=5\nTechLevel=1\nPrerequisite=NAHAND\n\
            [MTNK]\nName=Grizzly\nOwner=Americans\nCost=700\nStrength=300\nSpeed=7\nTechLevel=1\nPrerequisite=GAWEAP\n\
            [HTNK]\nName=Rhino\nOwner=Russians\nCost=900\nStrength=400\nSpeed=6\nTechLevel=1\nPrerequisite=NAWEAP\n";
        let bundle = build_ra2pack1(&[("rules.ini", 0, ra2_rules_ini)]);
        assert_eq!(app.mount_boot_bundle(&bundle), Ok(1));

        let snap: AppStateSnapshot = match serde_json::from_str(app.state_json()) {
            Ok(s) => s,
            Err(e) => panic!("state_json parse failed: {e}"),
        };
        let ids: Vec<&str> = snap.build_items.iter().map(|i| i.id.as_str()).collect();
        assert!(ids.contains(&"GAPOWR"));
        assert!(ids.contains(&"GAPILE"));
        assert!(ids.contains(&"GAWEAP"));
        assert!(ids.contains(&"GAPILL"));
        assert!(ids.contains(&"E1"));
        assert!(ids.contains(&"MTNK"));
        assert!(
            !ids.contains(&"NAPOWR"),
            "Allied sidebar must exclude Soviet NAPOWR: {ids:?}"
        );
        assert!(
            !ids.contains(&"NATECH"),
            "Allied sidebar must exclude Soviet NATECH: {ids:?}"
        );
        assert!(
            !ids.contains(&"CIVDUMMY"),
            "Sidebar must exclude TechLevel=11 structures: {ids:?}"
        );
        assert!(
            !ids.contains(&"GACNST"),
            "Sidebar must exclude TechLevel=-1 Construction Yard: {ids:?}"
        );

        // 3. Mental Omega Foehn country resolution (`Foehn` -> `Guild1`) & pure Foehn build list.
        let mo_rules_ini = b"\
            [Sides]\nAllied=UnitedStates\nSoviet=USSR\nEpsilon=PsiCorps\nFoehn=Guild1\n\
            [Countries]\n0=Americans\n1=UnitedStates\n2=USSR\n3=PsiCorps\n4=Guild1\n\
            [Americans]\nSide=Allied\nMultiplay=no\n\
            [UnitedStates]\nSide=Allied\nMultiplay=yes\n\
            [USSR]\nSide=Soviet\nMultiplay=yes\n\
            [PsiCorps]\nSide=Epsilon\nMultiplay=yes\n\
            [Guild1]\nSide=Foehn\nMultiplay=yes\n\
            [BuildingTypes]\n0=FACNST\n1=FAPOWR\n2=FABARR\n3=FAWEAP\n4=FAGUN\n5=GACNST\n6=GAPOWR\n\
            [InfantryTypes]\n0=KNIGHT\n\
            [VehicleTypes]\n0=JACKAL\n\
            [FACNST]\nName=Foehn CY\nOwner=Guild1\nCost=2500\nStrength=1500\nTechLevel=-1\nConstructionYard=yes\n\
            [FAPOWR]\nName=Windtrap\nOwner=Guild1,UnitedStates\nCost=600\nStrength=750\nTechLevel=1\nPower=200\nPrerequisite=FACNST\n\
            [FABARR]\nName=Foehn Barracks\nOwner=Guild1\nCost=500\nStrength=600\nTechLevel=1\nFactory=InfantryType\nPrerequisite=FAPOWR\n\
            [FAWEAP]\nName=Foehn War Factory\nOwner=Guild1\nCost=2000\nStrength=1000\nTechLevel=1\nFactory=UnitType\nPrerequisite=FAPOWR\n\
            [FAGUN]\nName=Railgun Tower\nOwner=Guild1\nCost=800\nStrength=500\nTechLevel=3\nPrimary=M60\nPrerequisite=FABARR\n\
            [GACNST]\nName=Allied CY\nOwner=UnitedStates,Guild1\nCost=2500\nStrength=1500\nTechLevel=-1\nConstructionYard=yes\n\
            [GAPOWR]\nName=Allied Power\nOwner=UnitedStates,Guild1\nCost=800\nStrength=750\nTechLevel=1\nPrerequisite=GACNST\n\
            [KNIGHT]\nName=Knightframe\nOwner=Guild1\nCost=300\nStrength=180\nSpeed=5\nTechLevel=1\nPrerequisite=FABARR\n\
            [JACKAL]\nName=Jackal Racer\nOwner=Guild1\nCost=750\nStrength=350\nSpeed=8\nTechLevel=1\nPrerequisite=FAWEAP\n";
        app.switch_edition(EditionId::Mo);
        let mo_bundle = build_ra2pack1(&[("rulesmo.ini", 0, mo_rules_ini)]);
        assert_eq!(app.mount_boot_bundle(&mo_bundle), Ok(1));

        let mo_snap: AppStateSnapshot = match serde_json::from_str(app.state_json()) {
            Ok(s) => s,
            Err(e) => panic!("mo state_json parse failed: {e}"),
        };
        assert_eq!(mo_snap.player_country, "Guild1");
        let mo_ids: Vec<&str> = mo_snap.build_items.iter().map(|i| i.id.as_str()).collect();
        assert!(mo_ids.contains(&"FAPOWR"));
        assert!(mo_ids.contains(&"FABARR"));
        assert!(mo_ids.contains(&"FAWEAP"));
        assert!(mo_ids.contains(&"KNIGHT"));
        assert!(mo_ids.contains(&"JACKAL"));
        assert!(
            !mo_ids.contains(&"GAPOWR"),
            "Foehn Guild1 sidebar must exclude Allied GAPOWR: {mo_ids:?}"
        );
    }

    fn parse_snapshot(app: &mut GameApp) -> AppStateSnapshot {
        match serde_json::from_str(app.state_json()) {
            Ok(s) => s,
            Err(e) => panic!("state_json parse failed: {e}"),
        }
    }

    #[test]
    fn interactive_building_placement_building_selection_and_conflict_free_camera() {
        use ra_core::{blake3_256, world_to_screen_px, CellCoord, SimWorldBridge};
        use ra_sim::{UNIT_FLAG_BUILDING, UNIT_FLAG_REPAIRING};

        let mut app = GameApp::new(EditionId::Ra2, 960, 540);
        app.tick(5);

        // 1. Dynamic viewport resize updates dimensions & framebuffer without resetting live tick.
        let tick_before = app.world.tick;
        app.resize_viewport(1281, 721);
        assert_eq!((app.visuals.width, app.visuals.height), (1280, 720));
        assert_eq!(app.render_frame_rgba8(0).len(), 1280 * 720 * 4);
        assert_eq!(app.world.tick, tick_before);

        // 2. Conflict-free WASD camera pan even with friendly mobile units selected!
        let selected_n = app.handle_ui_command(4, 12, 0);
        assert!(selected_n > 0);
        let cam_before = app.visuals.camera.origin_px();
        // Hold 'D' (68) & 'S' (83) — must pan camera, NOT deploy/stop units!
        app.handle_key(68, true, 0);
        app.handle_key(83, true, 0);
        let _ = app.render_frame_rgba8(0);
        let _ = app.render_frame_rgba8(0);
        let cam_after = app.visuals.camera.origin_px();
        assert!(
            cam_after[0] > cam_before[0] && cam_after[1] > cam_before[1],
            "holding D+S with units selected must pan camera SE: {cam_before:?} -> {cam_after:?}"
        );
        app.handle_key(68, false, 0);
        app.handle_key(83, false, 0);
        let cam_stopped = app.visuals.camera.origin_px();
        let _ = app.render_frame_rgba8(0);
        assert_eq!(app.visuals.camera.origin_px(), cam_stopped);

        // 'Q' arms attack-move, 'Esc' cancels it.
        app.handle_key(81, true, 0);
        let snap_q = parse_snapshot(&mut app);
        assert!(snap_q.attack_move_armed);
        app.handle_key(27, true, 0);
        let snap_esc = parse_snapshot(&mut app);
        assert!(!snap_esc.attack_move_armed);

        // Re-center on player base.
        app.handle_key(72, true, 0);

        // 3. Interactive building placement cursor preview + valid click placement + cancel.
        let _ = app.handle_ui_command(4, 2, 0); // toggle instant build on
        assert_eq!(app.handle_ui_command(0, 0, 0), 1); // queue first building (GAPOWR)
        app.tick(3);
        let snap_ready = parse_snapshot(&mut app);
        assert!(
            snap_ready.queues[0].ready,
            "expected building queue 0 ready"
        );

        let baseline_hash = blake3_256(app.render_frame_rgba8(0));
        assert_eq!(app.handle_ui_command(1, 0, 0), 1); // arm interactive placement mode
        let snap_armed = parse_snapshot(&mut app);
        assert!(snap_armed.placement_active);
        assert_eq!(snap_armed.placement_queue, 0);
        assert!(!snap_armed.placement_building_id.is_empty());

        // Hover over a valid cell near base and confirm footprint preview changes rendered frame!
        let valid_cell = CellCoord::new(17, 14);
        let sp = world_to_screen_px(valid_cell.to_lepton_center(0));
        let [ox, oy] = app.visuals.camera.origin_px();
        let hover_x = sp.x - ox;
        let hover_y = sp.y - oy;
        app.handle_pointer(0, 0, hover_x, hover_y, 0);
        let preview_hash = blake3_256(app.render_frame_rgba8(0));
        assert_ne!(
            preview_hash, baseline_hash,
            "placement footprint preview must render visibly on battlefield"
        );

        // Right-click cancels placement mode cleanly.
        app.handle_pointer(1, 2, hover_x, hover_y, 0);
        let snap_cancel = parse_snapshot(&mut app);
        assert!(!snap_cancel.placement_active);
        assert_eq!(snap_cancel.placement_queue, -1);

        // Re-arm and left-click on a valid open cell near base -> places building!
        let buildings_before = (0..app.world.units.len())
            .filter(|&i| {
                app.world.units.is_alive(i)
                    && app.world.units.house_id[i] == 0
                    && app.world.units.has_flag(i, UNIT_FLAG_BUILDING)
            })
            .count();
        assert_eq!(app.handle_ui_command(1, 0, 0), 1);
        app.handle_pointer(0, 0, hover_x, hover_y, 0);
        app.handle_pointer(1, 0, hover_x, hover_y, 0);
        app.tick(2);
        let buildings_after = (0..app.world.units.len())
            .filter(|&i| {
                app.world.units.is_alive(i)
                    && app.world.units.house_id[i] == 0
                    && app.world.units.has_flag(i, UNIT_FLAG_BUILDING)
            })
            .count();
        assert_eq!(buildings_after, buildings_before + 1);
        let snap_placed = parse_snapshot(&mut app);
        assert!(!snap_placed.placement_active);

        // 4. Left-click building selection -> SetRallyPoint, ToggleRepair (4,15), Sell (4,16).
        let Some(wf_idx) = (0..app.world.units.len()).find(|&i| {
            app.world.units.is_alive(i)
                && app.world.units.house_id[i] == 0
                && app.world.units.has_flag(i, UNIT_FLAG_BUILDING)
                && app
                    .world
                    .entity_type_name(app.world.units.id_at(i))
                    .is_some_and(|n| n.eq_ignore_ascii_case("GAWEAP"))
        }) else {
            panic!("expected friendly War Factory");
        };
        let wf_id = app.world.units.id_at(wf_idx);
        let wf_sp = world_to_screen_px(app.world.units.coord_at(wf_idx));
        let [ox2, oy2] = app.visuals.camera.origin_px();
        let wf_sx = wf_sp.x - ox2;
        let wf_sy = wf_sp.y - oy2;
        app.handle_pointer(1, 0, wf_sx, wf_sy, 0);
        app.handle_pointer(2, 0, wf_sx, wf_sy, 0);
        let snap_bldg = parse_snapshot(&mut app);
        assert_eq!(snap_bldg.selected_building_count, 1);
        assert!(snap_bldg.can_sell_or_repair);

        // Right-clicking open ground while factory selected sets house rally point!
        let rally_sp = world_to_screen_px(CellCoord::new(28, 28).to_lepton_center(0));
        app.handle_pointer(1, 2, rally_sp.x - ox2, rally_sp.y - oy2, 0);
        app.tick(1);
        assert!(app.world.house(0).and_then(|h| h.rally_point).is_some());

        // ToggleRepair (4, 15, 0) enables UNIT_FLAG_REPAIRING on a damaged selected building.
        app.world.units.hp[wf_idx] = (app.world.units.hp[wf_idx] - 200).max(10);
        let hp_before_repair = app.world.units.hp[wf_idx];
        assert_eq!(app.handle_ui_command(4, 15, 0), 1);
        app.tick(1);
        assert!(app.world.units.has_flag(wf_idx, UNIT_FLAG_REPAIRING));
        app.tick(10);
        assert!(app.world.units.hp[wf_idx] >= hp_before_repair);

        // Sell (4, 16, 0) sells the selected building and refunds credits.
        let creds_pre_sell = app.world.house(0).map_or(0, |h| h.credits);
        assert_eq!(app.handle_ui_command(4, 16, 0), 1);
        app.tick(1);
        assert!(!app.world.entity_exists(wf_id));
        assert!(app.world.house(0).map_or(0, |h| h.credits) > creds_pre_sell);
    }

    #[test]
    fn vfs_real_map_loading_and_spacious_96x96_synthetic_fallback() {
        use ra_core::CellCoord;
        use ra_formats::ParsedMap;
        use ra_path::{BridgeKind, TerrainKind};

        // 1. Zero-asset synthetic fallback must be 96x96 with >=35 cell base standoff,
        //    dual broad highway bridges, middle gem island, and safe north-side maneuvers!
        let mut fallback = GameApp::new(EditionId::Ra2, 320, 200);
        assert_eq!(fallback.world.grid.width(), 96);
        assert_eq!(fallback.world.grid.height(), 96);
        assert_eq!(
            fallback.world.grid.terrain_at(CellCoord::new(10, 46)),
            TerrainKind::Water
        );
        assert_eq!(
            fallback.world.grid.bridge_kind_at(CellCoord::new(29, 46)),
            BridgeKind::Deck
        );
        assert_eq!(
            fallback.world.grid.bridge_kind_at(CellCoord::new(65, 46)),
            BridgeKind::Deck
        );
        assert!(
            fallback.world.ore.get(CellCoord::new(44, 47)).is_gem,
            "expected middle resource island gem field"
        );

        let p0_units_before = fallback.world.house_unit_count(0);
        // Verify NW & SE bases are separated by >= 35 cells.
        let Some(p_bldg) = (0..fallback.world.units.len())
            .find(|&i| fallback.world.units.is_alive(i) && fallback.world.units.house_id[i] == 0)
        else {
            panic!("expected player asset");
        };
        let Some(e_bldg) = (0..fallback.world.units.len())
            .find(|&i| fallback.world.units.is_alive(i) && fallback.world.units.house_id[i] == 1)
        else {
            panic!("expected enemy asset");
        };
        let standoff = fallback
            .world
            .units
            .coord_at(p_bldg)
            .to_cell()
            .manhattan_distance(fallback.world.units.coord_at(e_bldg).to_cell());
        assert!(
            standoff >= 35,
            "expected >= 35 cell base standoff on 96x96 map, got {standoff}"
        );
        // Tick 45 frames without moving across the river: zero friendly losses!
        fallback.tick(45);
        assert_eq!(fallback.world.house_unit_count(0), p0_units_before);

        // 2. Real VFS `.mpr` skirmish map loading (ParsedMap + MissionIr + OreGrid + Waypoints).
        let mut skirmish_app = GameApp::new(EditionId::Ra2, 320, 200);
        let Ok(mut mpr_map) = String::from_utf8(ParsedMap::build_synthetic(52, 52)) else {
            panic!("synthetic map must be UTF-8");
        };
        mpr_map = mpr_map.replace(
            "Name=Synthetic Campaign Mission 01",
            "Name=VFS Twin Rivers Skirmish\nMultiplayerOnly=yes",
        );
        mpr_map.push_str("\n[Waypoints]\n0=12012\n1=38038\n");
        assert!(skirmish_app
            .vfs_write("multi/twin_rivers.mpr", mpr_map.as_bytes())
            .is_ok());
        skirmish_app.start_skirmish(0, 0);
        assert_eq!(skirmish_app.world.grid.width(), 52);
        assert_eq!(skirmish_app.world.grid.height(), 52);
        let snap_sk = parse_snapshot(&mut skirmish_app);
        assert!(snap_sk.mission_name.contains("VFS Twin Rivers Skirmish"));
        assert!(skirmish_app.world.house_unit_count(0) > 0);
        assert!(skirmish_app.world.house_unit_count(1) > 0);

        // 3. Real VFS `.map` campaign loading with preplaced units/structures & MissionIr triggers!
        let mut camp_app = GameApp::new(EditionId::Ra2, 320, 200);
        let Ok(mut camp_map) = String::from_utf8(ParsedMap::build_synthetic(60, 60)) else {
            panic!("synthetic map must be UTF-8");
        };
        camp_map.push_str(
            "\n[Waypoints]\n0=14014\n1=44044\n\
             [Tags]\nTAG01=0,Intro Tag,01000001\n\
             [Structures]\n0=Americans,GACNST,256,14,14,0,None,0,0,0,0,0,None,None,None,0,0\n\
             1=Russians,NACNST,256,44,44,0,None,0,0,0,0,0,None,None,None,0,0\n\
             [Units]\n0=Americans,MTNK,256,18,18,0,Guard,None,0,-1,0,-1,0,1\n",
        );
        assert!(camp_app
            .vfs_write("all01t.map", camp_map.as_bytes())
            .is_ok());
        camp_app.start_campaign(0);
        assert_eq!(camp_app.world.grid.width(), 60);
        assert_eq!(camp_app.world.grid.height(), 60);
        let snap_camp = parse_snapshot(&mut camp_app);
        assert_eq!(snap_camp.mode, AppMode::Campaign);
        assert!(snap_camp
            .mission_name
            .contains("Synthetic Campaign Mission 01"));
        assert!(snap_camp.active_triggers >= 1);
        assert!(camp_app.world.house_unit_count(0) >= 2);
    }

    #[test]
    fn steady_state_sprite_cache_hits_with_zero_misses_across_frames() {
        let mut app = GameApp::new(EditionId::Ra2, 640, 400);
        let _ = app.render_frame_rgba8(0);
        let misses_after_warmup = app.visuals.techno_cache_misses();
        assert!(misses_after_warmup > 0, "expected initial warmup misses");

        for _ in 0..10 {
            let _ = app.render_frame_rgba8(32_768);
        }
        assert_eq!(
            app.visuals.techno_cache_misses(),
            misses_after_warmup,
            "steady-state frames must incur zero sprite cache misses"
        );
    }

    #[test]
    fn offscreen_unit_damaged_triggers_radar_ping_and_throttled_eva_alert() {
        use ra_core::{CellCoord, GenerationalId};

        let mut app = GameApp::new(EditionId::Ra2, 640, 400);
        // Spawn a friendly scout far off-screen (SE corner) and apply direct hitscan damage.
        let far_coord = CellCoord::new(82, 82).to_lepton_center(0);
        let scout = app.world.spawn_unit("MTNK", 0, far_coord);
        let attacker = app
            .world
            .spawn_unit("HTNK", 1, CellCoord::new(83, 82).to_lepton_center(0));
        app.world.apply_direct_damage(scout, 40, None, attacker);
        assert!(scout != GenerationalId::INVALID);

        app.tick(1);
        assert!(
            !app.visuals.radar_pings.is_empty(),
            "expected radar ping when off-screen player unit takes UnitDamaged"
        );
        let snap = parse_snapshot(&mut app);
        assert!(
            snap.eva_log
                .iter()
                .any(|line| line.contains("警告：我方部队正在交火！")),
            "expected EVA alert in eva_log, got {:?}",
            snap.eva_log
        );
    }
}
