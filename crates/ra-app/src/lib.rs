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
pub use visuals::{cell_center_leptons, radar_px_to_cell, screen_to_world_lepton, TacticalVisuals};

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
}
