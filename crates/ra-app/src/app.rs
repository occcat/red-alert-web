//! Unified cross-platform `GameApp` runtime coordinating `ra-cas`, `ra-ini`, `ra-sim`,
//! `ra-lua`, `ra-render`, `ra-audio`, and `ra-net` across all 4 editions (`ra2|roc|yr|mo`).

use std::collections::BTreeMap;
use std::sync::Arc;

use ra_audio::{AudioMixer, EvaClipRequest, EvaPriority, SpatialListener};
use ra_cas::{
    blake3_hex, decompress_zstd_capped, verify_and_assemble_pack, verifying_key_from_hex,
    DynamicMountQueue, MountPolicy, PackManifest,
};
use ra_core::{
    blake3_256, normalize_vfs_key, to_hex_lower, world_to_screen_px, CellCoord, EditionId,
    GenerationalId, MemoryVfs, MissionOutcome, SimWorldBridge,
};
use ra_formats::{ParsedMap, PcxImage, ShpFile};
use ra_ini::{ArtRegistry, CodexCatalog, MissionIr, RulesRegistry, TechnoCategory};
use ra_lua::{
    CampaignTranspiler, HotReloadManager, HotReloadReport, LuaSandbox, PiccoloLuaPreflight,
    TriggerBucketScheduler,
};
use ra_net::{
    AdaptiveLockstepEngine, AuthoritativeTurn, ModPackHash, NetCommand, RoomManifest,
    RoomManifestGuard, SyncMode,
};
use ra_path::{BridgeKind, PassabilityGrid, TerrainKind};
use ra_render::SpriteInstance;
use ra_sim::{
    can_place_building_at, CrateEffectKind, ProductionQueueKind, SimCommand, SimEvent, SimWorld,
    UNIT_FLAG_BUILDING,
};
use serde::{Deserialize, Serialize};

use crate::editions::{
    build_builtin_campaign_ir, edition_from_u32, edition_info, load_edition_data,
    populate_audio_bank, CampaignMissionInfo, EditionInfo, SFX_CANNON_FIRE, SFX_EVA_CONSTRUCTION,
    SFX_EVA_DEFEAT, SFX_EVA_LOW_POWER, SFX_EVA_MOD_RELOAD, SFX_EVA_ONLINE, SFX_EVA_REINFORCEMENTS,
    SFX_EVA_SW_READY, SFX_EVA_UNIT_READY, SFX_EVA_VICTORY, SFX_EXPLOSION, SFX_SUPERWEAPON,
    SFX_UI_CLICK, SFX_UNIT_MOVE, SFX_UNIT_SELECT,
};
use crate::visuals::{
    building_top_cell_anchor_px, radar_px_to_cell, screen_to_world_lepton, PlacementPreview,
    TacticalVisuals,
};

const DEFAULT_MAP_W: u16 = 96;
const DEFAULT_MAP_H: u16 = 96;
const PAN_LEFT: u8 = 1 << 0;
const PAN_RIGHT: u8 = 1 << 1;
const PAN_UP: u8 = 1 << 2;
const PAN_DOWN: u8 = 1 << 3;
const BUILD_RADIUS_CELLS: u32 = 12;
const RA2PACK1_MAGIC: &[u8; 8] = b"RA2PACK1";
const RA2PACK1_MAX_ENTRIES: usize = 65_536;
const MAX_ZSTD_UNPACK_BYTES: u64 = 64 * 1024 * 1024;
const ZSTD_FRAME_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// High-level screen state reported to Web and Desktop UI shells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppScreen {
    Title,
    CampaignBriefing,
    #[default]
    Battle,
    Victory,
    Defeat,
}

/// Active match gameplay mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppMode {
    #[default]
    Skirmish,
    Campaign,
    Multiplayer,
}

/// Sidebar queue summary serialized inside [`AppStateSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebarQueueState {
    pub category: String,
    pub queue_index: usize,
    pub active_id: Option<String>,
    pub progress_pct: u8,
    pub ready: bool,
    pub on_hold: bool,
    pub count: u16,
}

/// Buildable cameo entry for one of the 6 classic Westwood sidebar categories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebarBuildItem {
    pub id: String,
    pub display_name: String,
    pub cost: i32,
    pub queue_index: usize,
    pub is_mod: bool,
}

/// Superweapon status item serialized for the right tactical sidebar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperWeaponHudState {
    pub sw_id: String,
    pub display_name: String,
    pub ready: bool,
    pub remaining_ticks: u32,
    pub recharge_ticks: u32,
    pub progress_pct: u8,
}

/// Active EVA / CSF subtitle overlay entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleBanner {
    pub key: String,
    pub text: String,
    pub remaining_ticks: u16,
}

/// Multiplayer lockstep status serialized for the Web/Desktop online drawer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlineHudStatus {
    pub active: bool,
    pub local_slot: u8,
    pub rtt_ms: u32,
    pub sync_mode: String,
    pub live_tick: u32,
    pub confirmed_tick: u32,
    pub rollbacks: u64,
}

/// Complete HUD state snapshot returned by [`GameApp::state_json`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppStateSnapshot {
    pub engine_version: String,
    pub edition: String,
    pub edition_name: String,
    pub edition_info: EditionInfo,
    pub screen: AppScreen,
    pub mode: AppMode,
    pub tick: u32,
    pub game_speed_hz: u32,
    pub paused: bool,
    pub debug_overlay: bool,
    pub instant_build: bool,
    pub shroud_revealed: bool,
    pub muted: bool,
    pub credits: i32,
    pub power_output: i32,
    pub power_drain: i32,
    pub low_power: bool,
    pub radar_online: bool,
    pub player_house: u8,
    pub player_country: String,
    pub active_faction_idx: u32,
    pub unit_count: usize,
    pub enemy_count: usize,
    pub selected_count: usize,
    pub selected_types: Vec<String>,
    pub selected_building_count: usize,
    pub can_sell_or_repair: bool,
    pub placement_active: bool,
    pub placement_queue: i32,
    pub placement_building_id: String,
    pub attack_move_armed: bool,
    pub mission_name: String,
    pub mission_subtitle: String,
    pub mission_outcome: String,
    pub active_triggers: u32,
    pub queues: Vec<SidebarQueueState>,
    pub build_items: Vec<SidebarBuildItem>,
    pub superweapons: Vec<SuperWeaponHudState>,
    pub active_subtitle: Option<SubtitleBanner>,
    pub eva_log: Vec<String>,
    pub world_hash: String,
    pub folded_hash_hex: String,
    pub rules_hash: String,
    pub map_hash: String,
    pub hot_reload_gen: u64,
    pub last_hot_reload_msg: String,
    pub mounted_packs: Vec<String>,
    pub mounted_pack_hashes: Vec<String>,
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub radar_size: u16,
    pub camera_x: i32,
    pub camera_y: i32,
    pub sprite_count: usize,
    pub online: OnlineHudStatus,
}

/// Envelope accepted by [`GameApp::mount_pack_json`] supporting either a raw `PackManifest`
/// (with blobs staged in VFS) or an inline self-contained JSON bundle with base64 blobs.
#[derive(Clone, Debug, Deserialize)]
struct InlinePackBundle {
    manifest: PackManifest,
    #[serde(default)]
    blobs_base64: BTreeMap<String, String>,
    #[serde(default)]
    public_key_hex: Option<String>,
}

/// Unified cross-platform Red Alert Web application runtime.
pub struct GameApp {
    pub edition: EditionId,
    pub screen: AppScreen,
    pub mode: AppMode,
    pub vfs: MemoryVfs,
    pub mount_queue: DynamicMountQueue,
    pub rules: RulesRegistry,
    pub art: ArtRegistry,
    pub csf_labels: BTreeMap<String, String>,
    pub world: SimWorld,
    pub sandbox: LuaSandbox,
    pub scheduler: TriggerBucketScheduler,
    pub hot_reload: HotReloadManager,
    pub visuals: TacticalVisuals,
    pub audio: AudioMixer,
    pub lockstep: Option<AdaptiveLockstepEngine<SimWorld>>,

    player_house: u8,
    enemy_house: u8,
    active_faction_idx: u32,
    active_mission: Option<CampaignMissionInfo>,
    active_map_name: Option<String>,
    player_base_center: CellCoord,
    enemy_base_center: CellCoord,
    selected_units: Vec<GenerationalId>,
    control_groups: [Vec<GenerationalId>; 10],
    pending_commands: Vec<SimCommand>,
    marquee_start: Option<[i32; 2]>,
    marquee_cur: Option<[i32; 2]>,
    hover_px: Option<[i32; 2]>,
    middle_drag_last: Option<[i32; 2]>,
    pending_placement: Option<ProductionQueueKind>,
    held_pan_mask: u8,
    panned_in_render_since_tick: bool,
    last_combat_alert_tick: u32,
    attack_move_armed: bool,

    pub paused: bool,
    pub debug_overlay: bool,
    pub instant_build: bool,
    pub shroud_revealed: bool,
    pub game_speed_hz: u32,

    active_subtitle: Option<SubtitleBanner>,
    eva_log: Vec<String>,
    last_hot_reload_msg: String,
    mounted_pack_ids: Vec<String>,
    mounted_pack_hashes: Vec<String>,
    rules_hash: [u8; 32],
    map_hash: [u8; 32],
    audio_mix_buf: Vec<f32>,
    cameo_rgba_buf: Vec<u8>,
    cameo_dims: (u32, u32),
    cached_state_json: String,
    cached_codex_json: String,
    cached_world_hash_hex: String,
    cached_build_items: Vec<SidebarBuildItem>,
    state_dirty: bool,
    codex_dirty: bool,
    hash_dirty: bool,
    build_items_dirty: bool,
}

impl GameApp {
    /// Creates a new [`GameApp`] initialized on `edition` with viewport `(width, height)`.
    pub fn new(edition: EditionId, width: u32, height: u32) -> Self {
        let mut vfs = MemoryVfs::new();
        let _ = vfs.mount_layer("user-overlay", 100, Vec::new());
        let (rules, art, csf_labels) = load_edition_data(edition, &vfs);
        let rules_hash = compute_rules_hash(edition, &rules);
        let grid = build_skirmish_terrain_grid(edition, 0);
        let map_hash = compute_map_hash(edition, 0, &grid);

        let world = SimWorld::with_grid(
            edition,
            Arc::new(rules.clone()),
            Arc::new(grid),
            0x2026_0001u32 ^ (edition as u32),
        );
        let visuals =
            TacticalVisuals::new(edition, width, height, DEFAULT_MAP_W, DEFAULT_MAP_H, &vfs);
        let mut audio = AudioMixer::new();
        populate_audio_bank(&mut audio, edition, &vfs);

        let mut app = Self {
            edition,
            screen: AppScreen::Battle,
            mode: AppMode::Skirmish,
            vfs,
            mount_queue: DynamicMountQueue::new(),
            rules,
            art,
            csf_labels,
            world,
            sandbox: LuaSandbox::default(),
            scheduler: TriggerBucketScheduler::new(),
            hot_reload: HotReloadManager::new(),
            visuals,
            audio,
            lockstep: None,
            player_house: 0,
            enemy_house: 1,
            active_faction_idx: 0,
            active_mission: None,
            active_map_name: None,
            player_base_center: CellCoord::new(22, 22),
            enemy_base_center: CellCoord::new(72, 72),
            selected_units: Vec::new(),
            control_groups: core::array::from_fn(|_| Vec::new()),
            pending_commands: Vec::new(),
            marquee_start: None,
            marquee_cur: None,
            hover_px: None,
            middle_drag_last: None,
            pending_placement: None,
            held_pan_mask: 0,
            panned_in_render_since_tick: false,
            last_combat_alert_tick: 0,
            attack_move_armed: false,
            paused: false,
            debug_overlay: false,
            instant_build: false,
            shroud_revealed: true,
            game_speed_hz: 30,
            active_subtitle: None,
            eva_log: Vec::new(),
            last_hot_reload_msg: String::from("就绪（支持帧边界 <1 ms 无缝 Lua 热重载）"),
            mounted_pack_ids: Vec::new(),
            mounted_pack_hashes: Vec::new(),
            rules_hash,
            map_hash,
            audio_mix_buf: vec![0.0; 1024],
            cameo_rgba_buf: Vec::new(),
            cameo_dims: (0, 0),
            cached_state_json: String::new(),
            cached_codex_json: String::new(),
            cached_world_hash_hex: String::new(),
            cached_build_items: Vec::new(),
            state_dirty: true,
            codex_dirty: true,
            hash_dirty: true,
            build_items_dirty: true,
        };
        app.start_skirmish(0, 0);
        app
    }

    /// Resizes the active viewport & software framebuffer (`320..=1600` × `200..=1080`,
    /// even-aligned) without resetting the live match.
    pub fn resize_viewport(&mut self, width: u32, height: u32) {
        let _ = self.visuals.resize_viewport(width, height);
        self.sync_audio_listener();
        self.state_dirty = true;
    }

    /// Hot-switches between `ra2` / `roc` / `yr` / `mo` immediately while keeping mounted VFS overlays.
    pub fn switch_edition(&mut self, edition: EditionId) -> EditionId {
        self.edition = edition;
        let (rules, art, csf_labels) = load_edition_data(edition, &self.vfs);
        self.rules = rules;
        self.art = art;
        self.csf_labels = csf_labels;
        self.sync_lua_defs_into_rules();
        self.rules_hash = compute_rules_hash(edition, &self.rules);
        self.visuals
            .apply_edition_theme(edition, DEFAULT_MAP_W, DEFAULT_MAP_H, &self.vfs);
        populate_audio_bank(&mut self.audio, edition, &self.vfs);
        self.start_skirmish(0, 0);
        self.push_eva_log(format!(
            "已热切换至 {} ({})",
            edition.display_name(),
            edition.slug()
        ));
        self.codex_dirty = true;
        self.state_dirty = true;
        self.hash_dirty = true;
        self.build_items_dirty = true;
        self.edition
    }

    /// Writes a file into the runtime user VFS overlay layer, transparently decompressing
    /// Zstd-compressed individual assets (while keeping `blobs/*` wire bytes untouched for CAS).
    pub fn vfs_write(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        let clean = normalize_vfs_key(path).map_err(|e| e.to_string())?;
        let payload =
            if !clean.starts_with("blobs/") && bytes.len() >= 4 && bytes[..4] == ZSTD_FRAME_MAGIC {
                decompress_zstd_capped(&clean, bytes, MAX_ZSTD_UNPACK_BYTES)
                    .map_err(|e| e.to_string())?
            } else {
                bytes.to_vec()
            };
        self.vfs
            .insert_file("user-overlay", &clean, payload)
            .map_err(|e| e.to_string())
    }

    /// Parses and mounts a fast `RA2PACK1` binary boot bundle atomically into the `"edition-pack"`
    /// VFS layer (priority `50`, below `"user-overlay"` priority `100`), reloading rules, art,
    /// CSF labels, multi-palette terrain/sprites, and audio.
    pub fn mount_boot_bundle(&mut self, bundle_bytes: &[u8]) -> Result<usize, String> {
        if bundle_bytes.len() < 12 {
            return Err(String::from("RA2PACK1 bundle shorter than 12-byte header"));
        }
        if &bundle_bytes[0..8] != RA2PACK1_MAGIC {
            return Err(String::from("invalid RA2PACK1 bundle magic"));
        }
        let entry_count = u32::from_le_bytes([
            bundle_bytes[8],
            bundle_bytes[9],
            bundle_bytes[10],
            bundle_bytes[11],
        ]) as usize;
        if entry_count > RA2PACK1_MAX_ENTRIES {
            return Err(format!(
                "RA2PACK1 entry_count {entry_count} exceeds cap {RA2PACK1_MAX_ENTRIES}"
            ));
        }

        let mut pos = 12usize;
        let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(entry_count.min(4096));
        for idx in 0..entry_count {
            if pos + 2 > bundle_bytes.len() {
                return Err(format!("RA2PACK1 truncated path_len at entry {idx}"));
            }
            let path_len = u16::from_le_bytes([bundle_bytes[pos], bundle_bytes[pos + 1]]) as usize;
            pos += 2;
            if pos + path_len + 5 > bundle_bytes.len() {
                return Err(format!("RA2PACK1 truncated header at entry {idx}"));
            }
            let raw_path = std::str::from_utf8(&bundle_bytes[pos..pos + path_len])
                .map_err(|e| format!("RA2PACK1 invalid UTF-8 path at entry {idx}: {e}"))?;
            let clean_path = normalize_vfs_key(raw_path)
                .map_err(|e| format!("RA2PACK1 unsafe VFS path '{raw_path}': {e}"))?;
            pos += path_len;

            let codec = bundle_bytes[pos];
            pos += 1;
            let stored_len = u32::from_le_bytes([
                bundle_bytes[pos],
                bundle_bytes[pos + 1],
                bundle_bytes[pos + 2],
                bundle_bytes[pos + 3],
            ]) as usize;
            pos += 4;
            if pos.saturating_add(stored_len) > bundle_bytes.len() {
                return Err(format!("RA2PACK1 truncated payload at entry {idx}"));
            }
            let raw_payload = &bundle_bytes[pos..pos + stored_len];
            pos += stored_len;

            let decoded = match codec {
                0 => raw_payload.to_vec(),
                1 => decompress_zstd_capped(&clean_path, raw_payload, MAX_ZSTD_UNPACK_BYTES)
                    .map_err(|e| e.to_string())?,
                other => {
                    return Err(format!(
                        "RA2PACK1 unsupported codec {other} at entry '{clean_path}'"
                    ));
                }
            };
            files.push((clean_path, decoded));
        }

        let count = files.len();
        let prev_rules_hash = self.rules_hash;
        let prev_art_empty = self.art.is_empty();

        self.vfs
            .mount_layer("edition-pack", 50, files)
            .map_err(|e| e.to_string())?;
        let _ = self.vfs_reload_assets();

        // On fresh tick-0 Skirmish boot, rebuild the base layout when real rules/art or real
        // VFS skirmish maps arrive so authentic foundations, rosters, and maps apply immediately.
        let has_map_in_bundle = self.vfs.list_paths().iter().any(|p| is_vfs_map_path(p));
        if self.world.tick == 0
            && self.mode == AppMode::Skirmish
            && (self.rules_hash != prev_rules_hash
                || (prev_art_empty && !self.art.is_empty())
                || has_map_in_bundle)
        {
            self.start_skirmish(self.active_faction_idx, 0);
        }

        self.state_dirty = true;
        self.codex_dirty = true;
        self.build_items_dirty = true;
        Ok(count)
    }

    /// Decodes a `60×48` (or native `.PCX`/`.SHP` size) Westwood sidebar cameo icon to `RGBA8`.
    pub fn cameo_rgba8(&mut self, id: &str) -> Option<(u32, u32, &[u8])> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            self.cameo_dims = (0, 0);
            self.cameo_rgba_buf.clear();
            return None;
        }

        let mut pcx_candidates: Vec<String> = Vec::new();
        let mut shp_candidates: Vec<String> = Vec::new();
        let mut image_stem = trimmed.to_owned();

        if let Some(sw) = self.rules.superweapon(trimmed) {
            if let Some(ref pcx) = sw.cameo_pcx {
                push_cameo_candidate(&mut pcx_candidates, pcx);
            }
            if let Some(ref img) = sw.sidebar_image {
                push_cameo_candidate(&mut shp_candidates, img);
                push_cameo_candidate(&mut pcx_candidates, img);
            }
        }

        let resolved_art = match self.rules.techno(trimmed) {
            Some(tr) => {
                image_stem = tr.image.clone();
                self.art.resolve_for_techno(tr)
            }
            None => self.art.resolve_by_id(trimmed),
        };
        if !resolved_art.image.is_empty() {
            image_stem = resolved_art.image.clone();
        }
        if let Some(ref pcx) = resolved_art.cameo_pcx {
            push_cameo_candidate(&mut pcx_candidates, pcx);
        }
        if let Some(ref cam) = resolved_art.cameo {
            push_cameo_candidate(&mut shp_candidates, cam);
            push_cameo_candidate(&mut pcx_candidates, cam);
        }
        if let Some(ref alt) = resolved_art.alt_cameo {
            push_cameo_candidate(&mut shp_candidates, alt);
            push_cameo_candidate(&mut pcx_candidates, alt);
        }

        // Built-in canonical Westwood cameo icon names when `art*.ini` is absent or partial.
        if let Some(builtin) = classic_westwood_cameo_stem(trimmed) {
            push_cameo_candidate(&mut shp_candidates, builtin);
            push_cameo_candidate(&mut pcx_candidates, builtin);
        }
        for stem in [&image_stem, trimmed] {
            push_cameo_candidate(&mut pcx_candidates, &format!("{stem}icon"));
            push_cameo_candidate(&mut shp_candidates, &format!("{stem}icon"));
            push_cameo_candidate(&mut shp_candidates, &format!("{stem}ico"));
            push_cameo_candidate(&mut shp_candidates, &format!("{stem}xxicon"));
        }

        // 1. Try `.PCX` cameos first (Mental Omega 3.3.6 & Ares high-color cameos).
        for cand in &pcx_candidates {
            let file_name = if cand.ends_with(".pcx") {
                cand.clone()
            } else {
                format!("{cand}.pcx")
            };
            let bytes_opt = self
                .vfs
                .resolve(&file_name)
                .or_else(|| self.vfs.resolve(&format!("cameo/{file_name}")))
                .or_else(|| self.vfs.resolve(&format!("pcx/{file_name}")));
            if let Some(bytes) = bytes_opt {
                if let Ok(img) = PcxImage::parse(bytes) {
                    if img.width > 0 && img.height > 0 && !img.rgba.is_empty() {
                        self.cameo_rgba_buf = img.rgba;
                        self.cameo_dims = (img.width, img.height);
                        return Some((self.cameo_dims.0, self.cameo_dims.1, &self.cameo_rgba_buf));
                    }
                }
            }
        }

        // 2. Try `.SHP` cameos decoded with `cameo.pal` (`60×48` RGBA8, index 0 = transparent).
        let pal = self.visuals.cameo_palette().clone();
        for cand in &shp_candidates {
            let stem = cand.strip_suffix(".shp").unwrap_or(cand);
            let file_name = format!("{stem}.shp");
            let bytes_opt = self
                .vfs
                .resolve(&file_name)
                .or_else(|| self.vfs.resolve(&format!("cameo/{file_name}")))
                .or_else(|| self.vfs.resolve(&format!("shp/{file_name}")));
            if let Some(bytes) = bytes_opt {
                if let Ok(shp) = ShpFile::parse(bytes) {
                    if let Some(frame) = shp.frames.first() {
                        let cw = if shp.canvas_width > 0 {
                            u32::from(shp.canvas_width)
                        } else {
                            u32::from(frame.width)
                        };
                        let ch = if shp.canvas_height > 0 {
                            u32::from(shp.canvas_height)
                        } else {
                            u32::from(frame.height)
                        };
                        if cw > 0 && ch > 0 && cw <= 256 && ch <= 256 && !frame.pixels.is_empty() {
                            let mut rgba = vec![0u8; (cw as usize) * (ch as usize) * 4];
                            let fw = usize::from(frame.width);
                            let fh = usize::from(frame.height);
                            let fx = usize::from(frame.x);
                            let fy = usize::from(frame.y);
                            let cw_u = cw as usize;
                            let ch_u = ch as usize;
                            for row in 0..fh {
                                let dy = fy + row;
                                if dy >= ch_u {
                                    break;
                                }
                                for col in 0..fw {
                                    let dx = fx + col;
                                    if dx >= cw_u {
                                        break;
                                    }
                                    let idx = frame.pixels[row * fw + col];
                                    if idx == 0 {
                                        continue;
                                    }
                                    let c = pal.rgba[usize::from(idx)];
                                    let off = (dy * cw_u + dx) * 4;
                                    rgba[off] = c[0];
                                    rgba[off + 1] = c[1];
                                    rgba[off + 2] = c[2];
                                    rgba[off + 3] = 255;
                                }
                            }
                            self.cameo_rgba_buf = rgba;
                            self.cameo_dims = (cw, ch);
                            return Some((cw, ch, &self.cameo_rgba_buf));
                        }
                    }
                }
            }
        }

        self.cameo_dims = (0, 0);
        self.cameo_rgba_buf.clear();
        None
    }

    /// Returns `(width, height)` of the last decoded sidebar cameo buffer (`(0, 0)` when unavailable).
    #[inline]
    pub const fn cameo_dims(&self) -> (u32, u32) {
        self.cameo_dims
    }

    /// Removes a file from the runtime user VFS overlay layer (rebuilding layer cleanly).
    pub fn vfs_unlink(&mut self, path: &str) -> bool {
        let Ok(clean) = ra_core::normalize_vfs_key(path) else {
            return false;
        };
        if !self.vfs.contains(&clean) {
            return false;
        }
        let remaining: Vec<(String, Vec<u8>)> = self
            .vfs
            .list_paths()
            .into_iter()
            .filter(|p| p != &clean)
            .filter_map(|p| self.vfs.resolve(&p).map(|b| (p, b.to_vec())))
            .collect();
        self.vfs.mount_layer("user-overlay", 100, remaining).is_ok()
    }

    /// Reloads INI rules, art, CSF stringtables, palette, and audio from mounted VFS layers.
    pub fn vfs_reload_assets(&mut self) -> u32 {
        let (rules, art, csf_labels) = load_edition_data(self.edition, &self.vfs);
        self.rules = rules;
        self.art = art;
        self.csf_labels = csf_labels;
        self.sync_lua_defs_into_rules();
        self.rules_hash = compute_rules_hash(self.edition, &self.rules);
        self.world.rules = Arc::new(self.rules.clone());
        self.visuals.apply_edition_theme(
            self.edition,
            self.world.grid.width(),
            self.world.grid.height(),
            &self.vfs,
        );
        populate_audio_bank(&mut self.audio, self.edition, &self.vfs);
        self.codex_dirty = true;
        self.state_dirty = true;
        self.build_items_dirty = true;
        self.rules.technos.len() as u32
    }

    /// Starts a playable Skirmish match (`遭遇战`) against `AiSkirmishDirector` on `edition`.
    ///
    /// Automatically loads real `.mpr`/`.mmx`/`.yrm`/multiplayer `.map` files mounted in VFS when
    /// available, falling back to a spacious `96×96` dual-bridge + resource-island tactical map.
    pub fn start_skirmish(&mut self, faction_idx: u32, map_idx: u32) {
        let info = edition_info(self.edition);
        let p_idx = (faction_idx as usize) % info.factions.len().max(1);
        let e_idx = (p_idx + 1) % info.factions.len().max(1);
        let player_fac = info.factions.get(p_idx).cloned();
        let enemy_fac = info.factions.get(e_idx).cloned();

        let req_p_country = player_fac
            .as_ref()
            .map_or("Americans", |f| f.country_id.as_str());
        let req_e_country = enemy_fac
            .as_ref()
            .map_or("Russians", |f| f.country_id.as_str());
        let p_country = resolve_country_for_rules(self.edition, &self.rules, req_p_country);
        let e_country = resolve_country_for_rules(self.edition, &self.rules, req_e_country);

        let vfs_map = self.scan_vfs_map(false, map_idx);
        let (grid, map_w, map_h, theater, map_title, ore_cells, preplaced_ir, p_spawn, e_spawn) =
            if let Some(loaded) = vfs_map {
                let gw = loaded.grid.width();
                let gh = loaded.grid.height();
                (
                    loaded.grid,
                    gw,
                    gh,
                    loaded.parsed.theater,
                    Some(loaded.parsed.name),
                    Some(loaded.ore_cells),
                    Some(loaded.ir),
                    loaded.player_spawn,
                    loaded.enemy_spawn,
                )
            } else {
                let g = build_skirmish_terrain_grid(self.edition, map_idx);
                (
                    g,
                    DEFAULT_MAP_W,
                    DEFAULT_MAP_H,
                    String::from("TEMPERATE"),
                    None,
                    None,
                    None,
                    CellCoord::new(22, 22),
                    CellCoord::new(72, 72),
                )
            };

        self.map_hash = compute_map_hash(self.edition, map_idx, &grid);
        if self.visuals.map_w != map_w
            || self.visuals.map_h != map_h
            || !self.visuals.theater.eq_ignore_ascii_case(&theater)
        {
            self.visuals
                .set_theater(&theater, self.edition, map_w, map_h, &self.vfs);
        }

        let seed = 0x5241_3200u32 ^ ((self.edition as u32) << 16) ^ (faction_idx << 8) ^ map_idx;
        let mut world = SimWorld::with_grid(
            self.edition,
            Arc::new(self.rules.clone()),
            Arc::new(grid),
            seed,
        );

        let h0 = world.add_house(&p_country, 15_000, false);
        let h1 = world.add_house(&e_country, 12_000, true);
        self.player_house = h0;
        self.enemy_house = h1;
        self.active_faction_idx = p_idx as u32;
        self.active_mission = None;
        self.active_map_name = map_title.clone();
        self.mode = AppMode::Skirmish;
        self.screen = AppScreen::Battle;
        self.paused = false;

        let p_roster =
            faction_skirmish_roster(self.edition, &p_country, &self.rules, player_fac.as_ref());
        let e_roster =
            faction_skirmish_roster(self.edition, &e_country, &self.rules, enemy_fac.as_ref());

        if let Some(ref cells) = ore_cells {
            for &(cell, amt, is_gem) in cells {
                world.ore.set_ore(cell, amt, is_gem);
            }
            if cells.is_empty() {
                seed_ore_near_spawn(&mut world, p_spawn, false);
                seed_ore_near_spawn(&mut world, e_spawn, false);
            }
            if let Some(ref ir) = preplaced_ir {
                let h_neutral = if ir.structures.is_empty() && ir.units.is_empty() {
                    None
                } else {
                    let hn = world.add_house("Neutral", 0, false);
                    world.set_allied(h0, hn, true);
                    world.set_allied(h1, hn, true);
                    Some(hn)
                };
                spawn_map_preplaced_objects(
                    &mut world,
                    ir,
                    &self.art,
                    &self.rules,
                    h0,
                    h1,
                    h_neutral,
                    &ir.basic.player_house,
                );
            }
            if world.house_unit_count(h0) == 0 {
                spawn_skirmish_base_near_waypoint(
                    &mut world,
                    &self.art,
                    &self.rules,
                    h0,
                    p_spawn,
                    &p_roster,
                    false,
                );
            }
            if world.house_unit_count(h1) == 0 {
                spawn_skirmish_base_near_waypoint(
                    &mut world,
                    &self.art,
                    &self.rules,
                    h1,
                    e_spawn,
                    &e_roster,
                    false,
                );
            }
        } else {
            seed_ore_and_gems_96(&mut world);

            // Spacious 96x96 NW player base (`(15..=30, 18..=27)`) using authentic foundations.
            let p_slots: &[(&str, CellCoord)] = &[
                (&p_roster.cy, CellCoord::new(20, 18)),
                (&p_roster.power, CellCoord::new(16, 18)),
                (&p_roster.power, CellCoord::new(16, 21)),
                (&p_roster.barracks, CellCoord::new(25, 18)),
                (&p_roster.refinery, CellCoord::new(19, 24)),
                (&p_roster.war_factory, CellCoord::new(25, 22)),
                (&p_roster.radar, CellCoord::new(15, 25)),
            ];
            for &(b_id, origin) in p_slots {
                if !b_id.is_empty() {
                    let (fw, fh) = building_foundation_for(&self.art, &self.rules, b_id);
                    let _ = world.place_building_direct(b_id, h0, origin, fw, fh);
                }
            }
            if let Some(ref yard) = p_roster.naval_yard {
                let (fw, fh) = building_foundation_for(&self.art, &self.rules, yard);
                let _ = world.place_building_direct(yard, h0, CellCoord::new(16, 38), fw, fh);
            }

            // Player vanguard on open grass south-east of War Factory (well clear of enemy range).
            for (k, u_type) in p_roster.vanguard.iter().enumerate() {
                let c = CellCoord::new(25 + (k as i16 % 3) * 2, 27 + (k as i16 / 3) * 2);
                let _ = world.spawn_unit(u_type, h0, c.to_lepton_center(0));
            }

            // Spacious 96x96 SE enemy base (`(66..=79, 65..=78)`), ~70 cells across wide river & bridges.
            let e_slots: &[(&str, CellCoord)] = &[
                (&e_roster.cy, CellCoord::new(70, 70)),
                (&e_roster.power, CellCoord::new(66, 70)),
                (&e_roster.power, CellCoord::new(66, 73)),
                (&e_roster.barracks, CellCoord::new(75, 70)),
                (&e_roster.refinery, CellCoord::new(70, 75)),
                (&e_roster.war_factory, CellCoord::new(70, 65)),
            ];
            for &(b_id, origin) in e_slots {
                if !b_id.is_empty() {
                    let (fw, fh) = building_foundation_for(&self.art, &self.rules, b_id);
                    let _ = world.place_building_direct(b_id, h1, origin, fw, fh);
                }
            }
            for (k, u_type) in e_roster.vanguard.iter().enumerate() {
                let c = CellCoord::new(62 + (k as i16 % 3) * 2, 60 + (k as i16 / 3) * 2);
                let _ = world.spawn_unit(u_type, h1, c.to_lepton_center(0));
            }

            // Contested goodie crates on the middle resource island between the highway bridges.
            let _ = world.spawn_crate(CellCoord::new(44, 46), CrateEffectKind::Money(2000));
            let _ = world.spawn_crate(CellCoord::new(51, 49), CrateEffectKind::Veteran);
        }

        // Grant edition-signature superweapons to the player house so the SW bar is live.
        grant_edition_superweapons(&mut world, h0, self.edition);

        if self.shroud_revealed {
            if let Some(house) = world.house_mut(h0) {
                house.shroud_explored.reveal_all();
                house.fog_visible.reveal_all();
            }
        }

        // Sync existing Lua Mod definitions into the fresh SimWorld.
        self.sandbox.registry().sync_defs_to_world(&mut world);

        self.player_base_center = first_house_anchor(&world, h0).unwrap_or(p_spawn);
        self.enemy_base_center = first_house_anchor(&world, h1).unwrap_or(e_spawn);

        self.world = world;
        self.scheduler = TriggerBucketScheduler::new();
        self.selected_units.clear();
        self.pending_commands.clear();
        self.pending_placement = None;
        self.attack_move_armed = false;
        self.marquee_start = None;
        self.marquee_cur = None;
        self.held_pan_mask = 0;
        self.last_combat_alert_tick = 0;
        self.lockstep = None;

        // Configure house colors & center camera on player base interior.
        let p_color = player_fac.as_ref().map_or(3, |f| f.color_slot);
        let e_color = enemy_fac.as_ref().map_or(2, |f| f.color_slot);
        self.visuals.configure_house_color(h0, p_color);
        self.visuals.configure_house_color(h1, e_color);
        self.visuals.terrain_chunks.mark_all_dirty();
        self.visuals.invalidate_radar();
        self.visuals
            .camera
            .center_on_world(self.player_base_center.to_lepton_center(0));
        self.visuals.camera.snap_to_target();
        self.sync_audio_listener();

        self.queue_eva_cue(SFX_EVA_ONLINE, EvaPriority::Normal, "EVA_ONLINE");
        let start_desc = match map_title {
            Some(ref name) => format!(
                "{} 遭遇战 [{name}] 已加载：WASD/方向键推屏，左键点选/框选，右键移动进攻。",
                self.edition.display_name()
            ),
            None => format!(
                "{} 遭遇战已就绪：WASD/方向键推屏，左键框选部队，右键移动/进攻，右侧面板建造与发射超武。",
                self.edition.display_name()
            ),
        };
        self.set_subtitle("TXT_MISSION_START", start_desc, 180);
        self.state_dirty = true;
        self.hash_dirty = true;
        self.build_items_dirty = true;
    }

    /// Starts a Campaign Mission (`闯关`) by loading a real VFS `.map` mission when mounted
    /// (falling back to the built-in 96×96 campaign `MissionIr`), transpiling its triggers into
    /// Lua 5.4 chunks, and attaching `TriggerBucketScheduler` to `SimWorld`.
    pub fn start_campaign(&mut self, mission_idx: u32) {
        if let Some(loaded) = self.scan_vfs_map(true, mission_idx) {
            let gw = loaded.grid.width();
            let gh = loaded.grid.height();
            let theater = loaded.parsed.theater.clone();
            let map_name = loaded.parsed.name.clone();
            let mission_id = format!(
                "vfs_{}_{}",
                self.edition.slug(),
                loaded
                    .vfs_path
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect::<String>()
            );

            self.visuals
                .set_theater(&theater, self.edition, gw, gh, &self.vfs);
            self.map_hash = compute_map_hash(self.edition, mission_idx + 100, &loaded.grid);

            let info = edition_info(self.edition);
            let p_country =
                resolve_country_for_rules(self.edition, &self.rules, &loaded.ir.basic.player_house);
            let e_req = find_enemy_house_in_mission(&loaded.ir, &loaded.ir.basic.player_house)
                .unwrap_or_else(|| {
                    info.factions
                        .get(1)
                        .map_or("Russians", |f| f.country_id.as_str())
                        .to_owned()
                });
            let e_country = resolve_country_for_rules(self.edition, &self.rules, &e_req);

            let seed =
                0x4341_4D50u32 ^ ((self.edition as u32) << 16) ^ mission_idx.saturating_add(1);
            let mut world = SimWorld::with_grid(
                self.edition,
                Arc::new(self.rules.clone()),
                Arc::new(loaded.grid),
                seed,
            );
            for &(cell, amt, is_gem) in &loaded.ore_cells {
                world.ore.set_ore(cell, amt, is_gem);
            }

            let h0 = world.add_house(&p_country, 12_000, false);
            let h1 = world.add_house(&e_country, 12_000, true);
            let h_neutral = world.add_house("Neutral", 0, false);
            world.set_allied(h0, h_neutral, true);
            world.set_allied(h1, h_neutral, true);

            self.player_house = h0;
            self.enemy_house = h1;
            self.active_faction_idx = 0;
            self.mode = AppMode::Campaign;
            self.screen = AppScreen::Battle;
            self.paused = false;

            spawn_map_preplaced_objects(
                &mut world,
                &loaded.ir,
                &self.art,
                &self.rules,
                h0,
                h1,
                Some(h_neutral),
                &loaded.ir.basic.player_house,
            );

            // Guarantee playable forces if the `.map` omitted preplaced player/enemy units.
            if world.house_unit_count(h0) == 0 {
                let p_roster = faction_skirmish_roster(
                    self.edition,
                    &p_country,
                    &self.rules,
                    info.factions.first(),
                );
                spawn_skirmish_base_near_waypoint(
                    &mut world,
                    &self.art,
                    &self.rules,
                    h0,
                    loaded.player_spawn,
                    &p_roster,
                    true,
                );
            }
            if world.house_unit_count(h1) == 0 {
                let e_roster = faction_skirmish_roster(
                    self.edition,
                    &e_country,
                    &self.rules,
                    info.factions.get(1),
                );
                spawn_skirmish_base_near_waypoint(
                    &mut world,
                    &self.art,
                    &self.rules,
                    h1,
                    loaded.enemy_spawn,
                    &e_roster,
                    true,
                );
            }

            grant_edition_superweapons(&mut world, h0, self.edition);
            if self.shroud_revealed {
                if let Some(house) = world.house_mut(h0) {
                    house.shroud_explored.reveal_all();
                    house.fog_visible.reveal_all();
                }
            }
            self.sandbox.registry().sync_defs_to_world(&mut world);

            let ir_arc = Arc::new(loaded.ir);
            world.mission = Some(Arc::clone(&ir_arc));

            self.player_base_center = first_house_anchor(&world, h0).unwrap_or(loaded.player_spawn);
            self.enemy_base_center = first_house_anchor(&world, h1).unwrap_or(loaded.enemy_spawn);
            self.world = world;
            self.scheduler = TriggerBucketScheduler::new();
            self.selected_units.clear();
            self.pending_commands.clear();
            self.pending_placement = None;
            self.attack_move_armed = false;
            self.marquee_start = None;
            self.marquee_cur = None;
            self.held_pan_mask = 0;
            self.last_combat_alert_tick = 0;
            self.lockstep = None;

            let transpiled = CampaignTranspiler::transpile(&mission_id, &ir_arc);
            if self
                .sandbox
                .load_mission_chunks(&mission_id, &transpiled.chunks)
                .is_ok()
            {
                let _ = self
                    .scheduler
                    .attach_mission(&self.sandbox, &mission_id, &mut self.world);
            }

            let mission_info = CampaignMissionInfo {
                index: mission_idx,
                id: mission_id,
                title: map_name.clone(),
                subtitle: format!("已加载真实地图 {} ({gw}×{gh}, {theater})", loaded.vfs_path),
                player_country: p_country,
                enemy_country: e_country,
                theater,
            };
            self.active_mission = Some(mission_info.clone());
            self.active_map_name = Some(map_name);

            let p_color = info.factions.first().map_or(3, |f| f.color_slot);
            let e_color = info.factions.get(1).map_or(2, |f| f.color_slot);
            self.visuals.configure_house_color(h0, p_color);
            self.visuals.configure_house_color(h1, e_color);
            self.visuals.configure_house_color(h_neutral, 0);
            self.visuals.terrain_chunks.mark_all_dirty();
            self.visuals.invalidate_radar();
            self.visuals
                .camera
                .center_on_world(self.player_base_center.to_lepton_center(0));
            self.visuals.camera.snap_to_target();
            self.sync_audio_listener();

            self.queue_eva_cue(SFX_EVA_ONLINE, EvaPriority::Normal, "EVA_ONLINE");
            self.push_eva_log(format!("真实战役地图启动：{}", mission_info.title));
            self.set_subtitle(&mission_info.id, mission_info.subtitle.clone(), 240);
            self.state_dirty = true;
            self.hash_dirty = true;
            self.build_items_dirty = true;
            return;
        }

        let (mission_info, ir) = build_builtin_campaign_ir(self.edition, mission_idx);
        self.visuals.set_theater(
            &mission_info.theater,
            self.edition,
            DEFAULT_MAP_W,
            DEFAULT_MAP_H,
            &self.vfs,
        );
        self.start_skirmish(0, mission_idx.saturating_add(1));

        self.mode = AppMode::Campaign;
        self.active_mission = Some(mission_info.clone());

        let ir_arc = Arc::new(ir);
        self.world.load_mission_ir(Arc::clone(&ir_arc));

        // Transpile campaign MissionIr -> chunked Lua 5.4 modules and attach 7-bucket scheduler!
        let transpiled = CampaignTranspiler::transpile(&mission_info.id, &ir_arc);
        if self
            .sandbox
            .load_mission_chunks(&mission_info.id, &transpiled.chunks)
            .is_ok()
        {
            let _ = self
                .scheduler
                .attach_mission(&self.sandbox, &mission_info.id, &mut self.world);
        }

        self.push_eva_log(format!("战役启动：{}", mission_info.title));
        self.set_subtitle(&mission_info.id, mission_info.subtitle.clone(), 240);
        self.state_dirty = true;
    }

    /// Handles pointer events (`0=Move`, `1=Down`, `2=Up`, `3=Wheel`, `4=RadarClick`).
    pub fn handle_pointer(&mut self, kind: u32, button: u32, x: i32, y: i32, mods: u32) {
        let shift = (mods & 1) != 0;
        match kind {
            // Radar minimap click -> pan camera immediately to clicked cell!
            4 => {
                let cell = radar_px_to_cell(
                    self.visuals.radar.width(),
                    x,
                    y,
                    self.world.grid.width(),
                    self.world.grid.height(),
                );
                self.visuals
                    .camera
                    .center_on_world(cell.to_lepton_center(0));
                self.visuals.camera.snap_to_target();
                self.sync_audio_listener();
                let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                self.state_dirty = true;
            }
            // Pointer Down
            1 => {
                self.hover_px = Some([x, y]);
                if button == 0 {
                    if let Some(queue) = self.pending_placement {
                        self.try_place_pending_building_at_px(queue, x, y);
                        self.state_dirty = true;
                        return;
                    }
                    if self.attack_move_armed && self.has_selected_friendly_mobile_units() {
                        let dest = screen_to_world_lepton(&self.visuals.camera, x, y);
                        let mobile = self.selected_friendly_mobile_units();
                        self.pending_commands.push(SimCommand::AttackMove {
                            units: mobile,
                            dest,
                        });
                        self.attack_move_armed = false;
                        let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_MOVE);
                    } else {
                        self.marquee_start = Some([x, y]);
                        self.marquee_cur = Some([x, y]);
                    }
                } else if button == 1 {
                    self.middle_drag_last = Some([x, y]);
                } else if button == 2 {
                    if self.pending_placement.is_some() {
                        self.pending_placement = None;
                        let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                        self.set_subtitle(
                            "TXT_PLACE_CANCEL",
                            String::from("已取消建筑选址模式。"),
                            90,
                        );
                    } else if self.attack_move_armed {
                        self.attack_move_armed = false;
                        let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    } else {
                        self.issue_right_click_order(x, y, shift);
                    }
                }
                self.state_dirty = true;
            }
            // Pointer Move (also tracks hover cursor even when `button == 0`)
            0 => {
                self.hover_px = Some([x, y]);
                if self.marquee_start.is_some() {
                    self.marquee_cur = Some([x, y]);
                    self.state_dirty = true;
                }
                if let Some(prev) = self.middle_drag_last {
                    let dx = prev[0] - x;
                    let dy = prev[1] - y;
                    self.visuals.camera.pan_delta_px(dx, dy);
                    self.visuals.camera.snap_to_target();
                    self.middle_drag_last = Some([x, y]);
                    self.sync_audio_listener();
                    self.state_dirty = true;
                }
            }
            // Pointer Up
            2 => {
                self.hover_px = Some([x, y]);
                if button == 0 {
                    if let Some(start) = self.marquee_start.take() {
                        let end = self.marquee_cur.take().unwrap_or([x, y]);
                        self.select_units_in_screen_rect(start, end, shift);
                    }
                } else if button == 1 {
                    self.middle_drag_last = None;
                }
                self.state_dirty = true;
            }
            // Wheel -> vertical camera nudge
            3 => {
                self.visuals.camera.pan_delta_px(0, y.clamp(-120, 120));
                self.visuals.camera.snap_to_target();
                self.sync_audio_listener();
                self.state_dirty = true;
            }
            _ => {}
        }
    }

    /// Handles keyboard input (`code` = ASCII/VK keycode, `pressed`, `mods`: 1=Shift, 2=Ctrl, 4=Alt).
    ///
    /// Maintains a held-key camera pan mask (`W/A/S/D` & Arrow keys) without ever hijacking
    /// `W`/`A`/`S`/`D` for unit commands unless modified (`Alt+A`), alongside dedicated
    /// non-conflicting command keys (`Q`=Attack-Move, `X`=Stop, `F`=Deploy, `Esc`=Cancel).
    pub fn handle_key(&mut self, code: u32, pressed: bool, mods: u32) {
        // Explicit blur / release-all signal (`code == 0, pressed == false`).
        if code == 0 && !pressed {
            self.held_pan_mask = 0;
            return;
        }

        // Camera pan keys (Arrows + WASD) handle BOTH `pressed == true` and `pressed == false`.
        let pan_bit = match code {
            37 => Some(PAN_LEFT),
            38 | 87 => Some(PAN_UP),
            39 | 68 => Some(PAN_RIGHT),
            40 | 83 => Some(PAN_DOWN),
            65 => {
                if (mods & 4) != 0 {
                    if pressed && self.has_selected_friendly_mobile_units() {
                        self.attack_move_armed = true;
                        self.pending_placement = None;
                        self.state_dirty = true;
                    } else if !pressed {
                        self.held_pan_mask &= !PAN_LEFT;
                    }
                    return;
                }
                Some(PAN_LEFT)
            }
            _ => None,
        };
        if let Some(bit) = pan_bit {
            if pressed {
                let was_held = (self.held_pan_mask & bit) != 0;
                self.held_pan_mask |= bit;
                if !was_held {
                    let nudge = if (mods & 1) != 0 { 40 } else { 24 };
                    let (dx, dy) = match bit {
                        PAN_LEFT => (-nudge, 0),
                        PAN_RIGHT => (nudge, 0),
                        PAN_UP => (0, -nudge),
                        PAN_DOWN => (0, nudge),
                        _ => (0, 0),
                    };
                    self.visuals.camera.pan_delta_px(dx, dy);
                    self.visuals.camera.snap_to_target();
                    self.sync_audio_listener();
                    self.state_dirty = true;
                }
            } else {
                self.held_pan_mask &= !bit;
            }
            return;
        }

        if !pressed {
            return;
        }
        let ctrl = (mods & 2) != 0;
        match code {
            // Escape (27) -> cancel placement / attack-move / marquee, or clear selection
            27 => {
                if self.pending_placement.is_some() {
                    self.pending_placement = None;
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                } else if self.attack_move_armed {
                    self.attack_move_armed = false;
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                } else if self.marquee_start.is_some() {
                    self.marquee_start = None;
                    self.marquee_cur = None;
                } else {
                    self.selected_units.clear();
                }
            }
            // 'Q' (81) -> Arm Attack-Move
            81 => {
                if self.has_selected_friendly_mobile_units() {
                    self.attack_move_armed = !self.attack_move_armed;
                    self.pending_placement = None;
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                }
            }
            // 'X' (88) -> Stop selected units
            88 => {
                self.stop_selected_units();
            }
            // 'F' (70) -> Deploy selected units
            70 => {
                self.deploy_selected_units();
            }
            // Control groups `0..9` (ASCII 48..=57)
            48..=57 => {
                let grp = (code - 48) as usize;
                if ctrl {
                    self.control_groups[grp] = self.selected_units.clone();
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                } else {
                    let alive: Vec<GenerationalId> = self.control_groups[grp]
                        .iter()
                        .copied()
                        .filter(|&id| self.world.entity_exists(id))
                        .collect();
                    self.control_groups[grp] = alive.clone();
                    if !alive.is_empty() {
                        self.selected_units = alive;
                        let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_SELECT);
                    }
                }
            }
            // 'H' -> Center camera on player base
            72 => {
                self.center_camera_on_player_base();
            }
            // F1 (112) -> Pause toggle
            112 => {
                self.paused = !self.paused;
            }
            // F2 (113) -> Single-step 1 deterministic tick
            113 => {
                self.paused = true;
                self.step_one_tick();
            }
            // F10 (121) -> Toggle hitbox / range / flow-field / trigger debug overlay
            121 => {
                self.debug_overlay = !self.debug_overlay;
            }
            _ => {}
        }
        self.state_dirty = true;
    }

    /// Executes high-level HUD / sidebar / practice / debug commands.
    ///
    /// - `cmd_kind == 0`: Train/build sidebar item (`arg0 = queue 0..5`, `arg1 = item index`)
    /// - `cmd_kind == 1`: Place ready building (`arg0 = queue 0..5`)
    /// - `cmd_kind == 2`: Hold (`arg1 == 0`) or Cancel (`arg1 == 1`) production (`arg0 = queue 0..5`)
    /// - `cmd_kind == 3`: Fire superweapon (`arg0 = sw index`, `arg1 = packed Y*1000+X or 0 for enemy base`)
    /// - `cmd_kind == 4`: Practice/Debug/Utility controls (`arg0 = sub-command`, `arg1 = param`)
    pub fn handle_ui_command(&mut self, cmd_kind: u32, arg0: u32, arg1: u32) -> u32 {
        match cmd_kind {
            // 0: Train / build by queue & item index
            0 => {
                let items = self.buildable_items_for_player();
                let queue_items: Vec<&SidebarBuildItem> = items
                    .iter()
                    .filter(|it| it.queue_index == (arg0 as usize))
                    .collect();
                if let Some(item) = queue_items.get(arg1 as usize) {
                    self.pending_commands.push(SimCommand::Train {
                        house_id: self.player_house,
                        techno_id: item.id.clone(),
                    });
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    self.state_dirty = true;
                    return 1;
                }
                0
            }
            // 1: Place ready building (`arg1 == 0`: interactive placement cursor, `arg1 == 1`: legacy auto-place)
            1 => {
                let q = queue_kind_from_u32(arg0);
                let Some(ready_id) = self.ready_building_id(q) else {
                    self.pending_placement = None;
                    self.state_dirty = true;
                    return 0;
                };
                if arg1 == 1 {
                    self.pending_placement = None;
                    let (fw, fh) = building_foundation_for(&self.art, &self.rules, &ready_id);
                    let origin = self.find_build_spot_near_base(fw, fh);
                    self.pending_commands.push(SimCommand::PlaceBuilding {
                        house_id: self.player_house,
                        queue: q,
                        origin,
                    });
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    self.state_dirty = true;
                    return 1;
                }
                if self.pending_placement == Some(q) {
                    self.pending_placement = None;
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    self.state_dirty = true;
                    return 0;
                }
                self.pending_placement = Some(q);
                self.attack_move_armed = false;
                self.marquee_start = None;
                self.marquee_cur = None;
                let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                self.set_subtitle(
                    "TXT_PLACE_BUILDING",
                    format!(
                        "选址放置 {}：移动鼠标在绿格处左键落子，右键或 Esc 取消。",
                        self.resolve_display_name(&ready_id)
                    ),
                    180,
                );
                self.state_dirty = true;
                1
            }
            // 2: Hold / Cancel production
            2 => {
                let q = queue_kind_from_u32(arg0);
                let cmd = if arg1 == 0 {
                    SimCommand::HoldProduction {
                        house_id: self.player_house,
                        queue: q,
                    }
                } else {
                    SimCommand::CancelProduction {
                        house_id: self.player_house,
                        queue: q,
                    }
                };
                self.pending_commands.push(cmd);
                let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                self.state_dirty = true;
                1
            }
            // 3: Fire SuperWeapon
            3 => {
                let sw_list: Vec<String> = self
                    .world
                    .extensions
                    .superweapons
                    .get(&self.player_house)
                    .map(|m| m.values().map(|s| s.sw_id.clone()).collect())
                    .unwrap_or_default();
                let Some(sw_id) = sw_list.get(arg0 as usize).cloned() else {
                    return 0;
                };
                let target = if arg1 > 0 {
                    let x = (arg1 % 1000) as i16;
                    let y = (arg1 / 1000) as i16;
                    CellCoord::new(x, y).to_lepton_center(0)
                } else {
                    self.enemy_base_center.to_lepton_center(0)
                };
                // Allow instant demonstration if ready or instant_build practice toggle is active.
                if self.instant_build {
                    let _ = self.world.fire_superweapon_internal(
                        self.player_house,
                        &sw_id,
                        target,
                        true,
                    );
                } else {
                    self.pending_commands.push(SimCommand::FireSuperWeapon {
                        house_id: self.player_house,
                        sw_id: sw_id.clone(),
                        target,
                    });
                }
                self.visuals
                    .push_radar_ping(target.to_cell(), [255, 80, 220, 255], 60);
                let _ = self.audio.play_ui(self.world.tick, SFX_SUPERWEAPON);
                self.push_eva_log(format!(
                    "发射超级武器：{}",
                    self.resolve_display_name(&sw_id)
                ));
                self.state_dirty = true;
                1
            }
            // 4: Practice / Debug / Camera / Audio utilities
            4 => match arg0 {
                // 0: Reveal all shroud
                0 => {
                    self.shroud_revealed = !self.shroud_revealed;
                    if self.shroud_revealed {
                        if let Some(h) = self.world.house_mut(self.player_house) {
                            h.shroud_explored.reveal_all();
                            h.fog_visible.reveal_all();
                        }
                    }
                    self.state_dirty = true;
                    u32::from(self.shroud_revealed)
                }
                // 1: +10,000 Credits
                1 => {
                    if let Some(h) = self.world.house_mut(self.player_house) {
                        h.credits = h.credits.saturating_add(10_000);
                        h.total_earned = h.total_earned.saturating_add(10_000);
                    }
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    self.push_eva_log(String::from("演习指令：已注入 $10,000 军费"));
                    self.state_dirty = true;
                    1
                }
                // 2: Toggle instant build & instant SW charge
                2 => {
                    self.instant_build = !self.instant_build;
                    if self.instant_build {
                        self.boost_player_queues_and_sws();
                    }
                    self.state_dirty = true;
                    u32::from(self.instant_build)
                }
                // 3: Toggle F10 debug overlay
                3 => {
                    self.debug_overlay = !self.debug_overlay;
                    self.state_dirty = true;
                    u32::from(self.debug_overlay)
                }
                // 4: Toggle pause (F1)
                4 => {
                    self.paused = !self.paused;
                    self.state_dirty = true;
                    u32::from(self.paused)
                }
                // 5: Single-step tick (F2)
                5 => {
                    self.paused = true;
                    self.step_one_tick();
                    self.state_dirty = true;
                    self.world.tick
                }
                // 6: Spawn first available Lua Mod unit near player base
                6 => {
                    let mod_unit = self.sandbox.registry().units.keys().next().cloned();
                    if let Some(uid) = mod_unit {
                        let pos = CellCoord::new(
                            self.player_base_center.x.saturating_add(2),
                            self.player_base_center.y.saturating_add(2),
                        )
                        .to_lepton_center(0);
                        let id = self.world.spawn_unit(&uid, self.player_house, pos);
                        if id.is_valid() {
                            self.selected_units = vec![id];
                            let _ = self.audio.play_ui(self.world.tick, SFX_EVA_UNIT_READY);
                            self.push_eva_log(format!("已召唤 Lua 自定义单位：{uid}"));
                            self.state_dirty = true;
                            return 1;
                        }
                    }
                    0
                }
                // 7: Toggle audio mute
                7 => {
                    let next = !self.audio.is_muted();
                    self.audio.set_muted(next);
                    self.state_dirty = true;
                    u32::from(next)
                }
                // 8: Set master volume (`arg1 = 0..=100`)
                8 => {
                    let vol = (arg1.min(100) as f32) / 100.0;
                    self.audio.set_master_volume(vol);
                    1
                }
                // 9: Set game tick rate (`15|20|30|60`)
                9 => {
                    self.game_speed_hz = arg1.clamp(10, 60);
                    self.state_dirty = true;
                    self.game_speed_hz
                }
                // 10: Deploy selected units
                10 => {
                    self.deploy_selected_units();
                    1
                }
                // 11: Stop selected units
                11 => {
                    self.stop_selected_units();
                    1
                }
                // 12: Select all friendly mobile combat units
                12 => {
                    self.select_all_friendly_units();
                    self.selected_units.len() as u32
                }
                // 13: Attack-Move all selected (or all friendly) units toward enemy base
                13 => {
                    if self.selected_units.is_empty() {
                        self.select_all_friendly_units();
                    }
                    if !self.selected_units.is_empty() {
                        self.pending_commands.push(SimCommand::AttackMove {
                            units: self.selected_units.clone(),
                            dest: self.enemy_base_center.to_lepton_center(0),
                        });
                        let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_MOVE);
                        self.push_eva_log(String::from("战术命令：全军向敌方主基地发起攻击移动！"));
                        self.state_dirty = true;
                        return 1;
                    }
                    0
                }
                // 14: Center camera on player base
                14 => {
                    self.center_camera_on_player_base();
                    1
                }
                // 15: ToggleRepair on selected friendly building(s)
                15 => {
                    let buildings = self.selected_friendly_buildings();
                    if buildings.is_empty() {
                        return 0;
                    }
                    let count = buildings.len() as u32;
                    for building in buildings {
                        self.pending_commands.push(SimCommand::ToggleRepair {
                            house_id: self.player_house,
                            building,
                        });
                    }
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    self.push_eva_log(String::from("建筑指令：切换选中建筑维修状态"));
                    self.state_dirty = true;
                    count
                }
                // 16: Sell selected friendly building(s)
                16 => {
                    let buildings = self.selected_friendly_buildings();
                    if buildings.is_empty() {
                        return 0;
                    }
                    let count = buildings.len() as u32;
                    for building in buildings {
                        self.pending_commands.push(SimCommand::SellBuilding {
                            house_id: self.player_house,
                            building,
                        });
                    }
                    let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
                    self.push_eva_log(String::from("建筑指令：正在变卖选中建筑"));
                    self.state_dirty = true;
                    count
                }
                // 17: Test EVA audio cue
                17 => {
                    self.queue_eva_cue(SFX_EVA_ONLINE, EvaPriority::High, "EVA_ONLINE");
                    1
                }
                // 18: Pan camera by signed 16-bit packed `(dx, dy)` in `arg1`
                18 => {
                    let dx = (arg1 & 0xFFFF) as i16 as i32;
                    let dy = ((arg1 >> 16) & 0xFFFF) as i16 as i32;
                    self.visuals.camera.pan_delta_px(dx, dy);
                    self.visuals.camera.snap_to_target();
                    self.sync_audio_listener();
                    self.state_dirty = true;
                    1
                }
                _ => 0,
            },
            _ => 0,
        }
    }

    /// Advances simulation by `steps` deterministic ticks (no-op if paused).
    pub fn tick(&mut self, steps: u32) -> u32 {
        if self.paused || steps == 0 {
            return self.world.tick;
        }
        let capped = steps.min(64);
        for _ in 0..capped {
            self.step_one_tick();
        }
        self.world.tick
    }

    /// Executes exactly one deterministic simulation tick (used by normal loop & F2 single-step).
    pub fn step_one_tick(&mut self) {
        // 1. Atomic tick-boundary CAS pack mount.
        if self.mount_queue.pending_count() > 0 {
            let _ = self.mount_queue.mount_at_tick_boundary();
        }

        // 2. Atomic tick-boundary Lua 5.4 hot-reload.
        if self.hot_reload.pending_count() > 0 {
            let report = self.hot_reload.apply_at_tick_boundary(
                &mut self.sandbox,
                &mut self.world,
                Some(&mut self.scheduler),
            );
            self.record_hot_reload_report(&report);
        }

        // 3. Step campaign 7-bucket trigger scheduler when in Campaign mode.
        if self.mode == AppMode::Campaign && !self.scheduler.mission_id().is_empty() {
            let _ = self.scheduler.step_tick(&mut self.sandbox, &mut self.world);
            self.world.flush_actions();
        }

        // 4. Instant-build practice boost if toggled on.
        if self.instant_build {
            self.boost_player_queues_and_sws();
        }

        // 5. Step deterministic SimWorld with pending player commands.
        let cmds = core::mem::take(&mut self.pending_commands);
        self.world.step_tick(&cmds);

        // Keep full map visible when practice reveal toggle is active.
        if self.shroud_revealed {
            if let Some(h) = self.world.house_mut(self.player_house) {
                h.shroud_explored.reveal_all();
                h.fog_visible.reveal_all();
            }
        }

        // Prune dead units from selection & clear stale placement cursor if queue is no longer ready.
        self.selected_units
            .retain(|&id| self.world.entity_exists(id));
        if let Some(q) = self.pending_placement {
            if self.ready_building_id(q).is_none() {
                self.pending_placement = None;
            }
        }
        if !self.has_selected_friendly_mobile_units() {
            self.attack_move_armed = false;
        }
        if self.held_pan_mask != 0 && !self.panned_in_render_since_tick {
            self.advance_held_camera_pan(16);
        }
        self.panned_in_render_since_tick = false;

        // 6. Drain SimEvents into AudioMixer, Radar pings, and HUD subtitle ticker.
        let events = self.world.events.drain();
        self.process_sim_events(&events);
        self.audio.flush_tick(self.world.tick);
        self.visuals.step_visual_pings();

        if let Some(ref mut sub) = self.active_subtitle {
            if sub.remaining_ticks > 0 {
                sub.remaining_ticks -= 1;
            }
            if sub.remaining_ticks == 0 {
                self.active_subtitle = None;
            }
        }

        self.state_dirty = true;
        self.hash_dirty = true;
    }

    /// Evaluates and transactionally hot-reloads a Lua 5.4 script at the tick boundary.
    pub fn eval_lua_mod(&mut self, name: &str, code: &str) -> Result<HotReloadReport, String> {
        self.hot_reload.queue_reload(name, code);
        let report = self.hot_reload.apply_at_tick_boundary(
            &mut self.sandbox,
            &mut self.world,
            Some(&mut self.scheduler),
        );
        self.record_hot_reload_report(&report);
        if !report.failed.is_empty() {
            let msg = report
                .failed
                .iter()
                .map(|(m, e)| format!("{m}: {e}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(msg);
        }
        let _ = self.audio.play_ui(self.world.tick, SFX_EVA_MOD_RELOAD);
        Ok(report)
    }

    /// Validates and mounts a remote/local CAS `pack.json` bundle through all 4 security layers
    /// (`ra-cas` + `PiccoloLuaPreflight`), atomically swapping VFS & auto-loading Lua scripts.
    pub fn mount_pack_json(&mut self, json_bytes: &[u8]) -> Result<usize, String> {
        let (manifest, inline_blobs, pub_key_hex) = if let Ok(bundle) =
            serde_json::from_slice::<InlinePackBundle>(json_bytes)
        {
            (bundle.manifest, bundle.blobs_base64, bundle.public_key_hex)
        } else {
            let manifest = PackManifest::from_json_slice(json_bytes).map_err(|e| e.to_string())?;
            (manifest, BTreeMap::new(), None)
        };

        let verifying_key = match pub_key_hex.as_deref() {
            Some(hex_str) if !hex_str.is_empty() => {
                Some(verifying_key_from_hex(hex_str).map_err(|e| e.to_string())?)
            }
            _ => None,
        };
        let policy = MountPolicy {
            require_signature: verifying_key.is_some() || manifest.ed25519_sig.is_some(),
            ..MountPolicy::default()
        };

        let preflight = PiccoloLuaPreflight::default();
        let vfs_ref = &self.vfs;
        let verified = verify_and_assemble_pack(
            &manifest,
            verifying_key.as_ref(),
            policy,
            &preflight,
            |sha_hex| {
                if let Some(b64) = inline_blobs.get(sha_hex) {
                    if let Ok(decoded) = decode_base64_str(b64) {
                        return Some(decoded);
                    }
                }
                let blob_path = format!("blobs/{sha_hex}");
                vfs_ref.resolve(&blob_path).map(|b| b.to_vec())
            },
        )
        .map_err(|e| e.to_string())?;

        let pack_id = verified.pack_id.clone();
        let root_hash = verified.root_sha256.clone();
        let asset_count = verified.assets.len();

        // Copy decoded assets into user VFS & collect any `.lua` mod scripts for live eval.
        let mut lua_scripts = Vec::new();
        for asset in &verified.assets {
            let _ = self.vfs_write(&asset.logical_path, &asset.bytes);
            if asset.logical_path.ends_with(".lua") {
                if let Ok(src) = std::str::from_utf8(&asset.bytes) {
                    lua_scripts.push((asset.logical_path.clone(), src.to_owned()));
                }
            }
        }

        self.mount_queue.enqueue_pack(verified);
        let _ = self
            .mount_queue
            .mount_at_tick_boundary()
            .map_err(|e| e.to_string())?;

        if !self.mounted_pack_ids.contains(&pack_id) {
            self.mounted_pack_ids.push(pack_id.clone());
        }
        if !self.mounted_pack_hashes.contains(&root_hash) {
            self.mounted_pack_hashes.push(root_hash);
            self.mounted_pack_hashes.sort();
        }

        for (path, src) in lua_scripts {
            self.eval_lua_mod(&path, &src)?;
        }

        let _ = self.vfs_reload_assets();
        self.push_eva_log(format!(
            "已安全挂载 Mod 包：{pack_id}（{asset_count} 项资产）"
        ));
        self.codex_dirty = true;
        self.state_dirty = true;
        Ok(asset_count)
    }

    /// Renders the current frame into the internal `RGBA8` framebuffer + GPU `SpriteInstance` list
    /// + `128×128` radar minimap, returning the `RGBA8` slice.
    pub fn render_frame_rgba8(&mut self, alpha_q16: u16) -> &[u8] {
        if self.held_pan_mask != 0 {
            self.advance_held_camera_pan(12);
            self.panned_in_render_since_tick = true;
        }
        let marquee = self.marquee_start.zip(self.marquee_cur);
        let placement = self.active_placement_preview();
        self.visuals.render_world(
            &self.world,
            self.player_house,
            &self.selected_units,
            marquee,
            placement,
            alpha_q16,
            self.shroud_revealed,
            self.debug_overlay,
            &self.vfs,
            &self.art,
        );
        self.visuals.software.rgba8()
    }

    /// Returns the flat contiguous slice of 16-byte `SpriteInstance` records built for the latest frame.
    #[inline]
    pub fn sprite_instances(&self) -> &[SpriteInstance] {
        &self.visuals.flat_instances
    }

    /// Returns the latest `128×128` `RGBA8` isometric diamond radar minimap bytes.
    #[inline]
    pub fn radar_rgba8(&self) -> &[u8] {
        self.visuals.radar.rgba8()
    }

    /// Mixes `stereo_frames` of `44_100 Hz` interleaved stereo `f32` PCM samples from `AudioMixer`.
    pub fn mix_audio_f32(&mut self, stereo_frames: usize) -> &[f32] {
        let frames = stereo_frames.clamp(1, 4096);
        let needed = frames * 2;
        if self.audio_mix_buf.len() != needed {
            self.audio_mix_buf.resize(needed, 0.0);
        }
        self.audio.mix_stereo_f32(&mut self.audio_mix_buf);
        &self.audio_mix_buf
    }

    /// Builds a live searchable [`CodexCatalog`] combining active edition rules, art, CSF names
    /// (with bilingual Chinese + English overlay for built-in entries), and hot-reloaded Lua Mods.
    pub fn build_codex(&self) -> CodexCatalog {
        let mut catalog = self
            .rules
            .build_codex_with_csf_map(Some(&self.art), &self.csf_labels);

        for entry in &mut catalog.entries {
            let lower_id = entry.id.to_ascii_lowercase();
            let name_key = format!("name:{lower_id}");
            let csf_hit = self
                .csf_labels
                .get(&name_key)
                .or_else(|| self.csf_labels.get(&lower_id))
                .map(String::as_str);
            if let Some(localized) = csf_hit.filter(|s| !s.is_empty()) {
                let raw_en = self
                    .rules
                    .techno(&entry.id)
                    .map(|t| t.name.as_str())
                    .or_else(|| self.rules.superweapon(&entry.id).map(|sw| sw.name.as_str()))
                    .unwrap_or(entry.display_name.as_str());
                if !raw_en.is_empty() && !localized.contains(raw_en) && raw_en != localized {
                    entry.display_name = format!("{localized} ({raw_en})");
                } else if !entry.display_name.contains(localized) {
                    entry.display_name = localized.to_owned();
                }
            }
        }
        catalog
    }

    /// Returns the cached JSON serialization of [`CodexCatalog`].
    pub fn codex_json(&mut self) -> &str {
        if self.codex_dirty || self.cached_codex_json.is_empty() {
            let catalog = self.build_codex();
            self.cached_codex_json = serde_json::to_string(&catalog)
                .unwrap_or_else(|_| String::from("{\"entries\":[]}"));
            self.codex_dirty = false;
        }
        &self.cached_codex_json
    }

    /// Returns the 64-character lowercase BLAKE3 hex digest of the current deterministic `SimWorld`.
    pub fn world_hash_hex(&mut self) -> &str {
        if self.hash_dirty || self.cached_world_hash_hex.is_empty() {
            let digest = self.world.world_blake3();
            self.cached_world_hash_hex = to_hex_lower(&digest);
            self.hash_dirty = false;
        }
        &self.cached_world_hash_hex
    }

    /// Returns the compact HUD/engine telemetry JSON snapshot.
    pub fn state_json(&mut self) -> &str {
        if !self.state_dirty && !self.cached_state_json.is_empty() {
            return &self.cached_state_json;
        }
        let digest = self.world.world_blake3();
        let world_hash = to_hex_lower(&digest);
        self.cached_world_hash_hex = world_hash.clone();
        self.hash_dirty = false;
        let folded_hash_hex = format!("{:016x}", self.world.folded_blake3_64());

        let house = self.world.house(self.player_house);
        let (credits, power_output, power_drain, low_power, radar_online, player_country) =
            match house {
                Some(h) => (
                    h.credits,
                    h.power_output,
                    h.power_drain,
                    h.low_power,
                    h.radar_online,
                    h.country_id.clone(),
                ),
                None => (0, 0, 0, false, false, String::from("Americans")),
            };

        let mut queues = Vec::with_capacity(ProductionQueueKind::COUNT);
        let queue_labels = ["主建筑", "防御", "步兵", "战车", "空军", "海军"];
        for (q_idx, qk) in ProductionQueueKind::ALL.iter().enumerate() {
            let front = house.and_then(|h| h.queues[qk.index()].orders.first());
            let (active_id, progress_pct, ready, on_hold, count) = match front {
                Some(o) => {
                    let pct = if o.ready {
                        100
                    } else {
                        ((u64::from(o.progress_ticks) * 100) / u64::from(o.total_ticks.max(1)))
                            .min(100) as u8
                    };
                    (Some(o.techno_id.clone()), pct, o.ready, o.on_hold, o.count)
                }
                None => (None, 0, false, false, 0),
            };
            queues.push(SidebarQueueState {
                category: queue_labels[q_idx].to_owned(),
                queue_index: q_idx,
                active_id,
                progress_pct,
                ready,
                on_hold,
                count,
            });
        }

        let superweapons: Vec<SuperWeaponHudState> = self
            .world
            .extensions
            .superweapons
            .get(&self.player_house)
            .map(|slots| {
                slots
                    .values()
                    .map(|s| {
                        let elapsed = s.recharge_ticks.saturating_sub(s.remaining_ticks);
                        let pct = if s.ready {
                            100
                        } else {
                            ((u64::from(elapsed) * 100) / u64::from(s.recharge_ticks.max(1)))
                                .min(100) as u8
                        };
                        SuperWeaponHudState {
                            sw_id: s.sw_id.clone(),
                            display_name: self.resolve_display_name(&s.sw_id),
                            ready: s.ready,
                            remaining_ticks: s.remaining_ticks,
                            recharge_ticks: s.recharge_ticks,
                            progress_pct: pct,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let selected_types: Vec<String> = self
            .selected_units
            .iter()
            .filter_map(|&id| self.world.entity_type_name(id).map(str::to_owned))
            .take(8)
            .collect();

        let (mission_name, mission_subtitle) = match &self.active_mission {
            Some(m) => (m.title.clone(), m.subtitle.clone()),
            None => match &self.active_map_name {
                Some(name) => (
                    format!("{} · {name}", self.edition.display_name()),
                    String::from("已加载 VFS 真实遭遇战地图，建立矿区经济与装甲集群摧毁敌方基地。"),
                ),
                None => (
                    format!("{} · 遭遇战", self.edition.display_name()),
                    String::from("建立矿区经济与装甲集群，摧毁敌方基地。"),
                ),
            },
        };

        let outcome_str = match self.world.mission_blackboard.outcome() {
            MissionOutcome::InProgress => "in_progress",
            MissionOutcome::Victory => "victory",
            MissionOutcome::Defeat => "defeat",
        };

        let [cam_x, cam_y] = self.visuals.camera.origin_px();
        let online = match &self.lockstep {
            Some(ls) => OnlineHudStatus {
                active: true,
                local_slot: ls.local_slot(),
                rtt_ms: ls.rtt_ms(),
                sync_mode: match ls.mode() {
                    SyncMode::CrispLockstep { .. } => String::from("crisp_lockstep"),
                    SyncMode::PredictiveRollback { .. } => String::from("predictive_rollback_8t"),
                },
                live_tick: ls.live_tick(),
                confirmed_tick: ls.confirmed_tick(),
                rollbacks: ls.total_rollbacks,
            },
            None => OnlineHudStatus::default(),
        };

        if self.build_items_dirty {
            self.cached_build_items = self.buildable_items_for_player();
            self.build_items_dirty = false;
        }

        let selected_building_count = self.selected_building_count();
        let can_sell_or_repair = !self.selected_friendly_buildings().is_empty();
        let (placement_active, placement_queue, placement_building_id) =
            match self.pending_placement {
                Some(q) => match self.ready_building_id(q) {
                    Some(id) => (true, q.index() as i32, id),
                    None => (false, -1, String::new()),
                },
                None => (false, -1, String::new()),
            };

        let snap = AppStateSnapshot {
            engine_version: ra_core::ENGINE_VERSION.to_owned(),
            edition: self.edition.slug().to_owned(),
            edition_name: self.edition.display_name().to_owned(),
            edition_info: edition_info(self.edition),
            screen: self.screen,
            mode: self.mode,
            tick: self.world.tick,
            game_speed_hz: self.game_speed_hz,
            paused: self.paused,
            debug_overlay: self.debug_overlay,
            instant_build: self.instant_build,
            shroud_revealed: self.shroud_revealed,
            muted: self.audio.is_muted(),
            credits,
            power_output,
            power_drain,
            low_power,
            radar_online,
            player_house: self.player_house,
            player_country,
            active_faction_idx: self.active_faction_idx,
            unit_count: self.world.house_unit_count(self.player_house),
            enemy_count: self.world.house_unit_count(self.enemy_house),
            selected_count: self.selected_units.len(),
            selected_types,
            selected_building_count,
            can_sell_or_repair,
            placement_active,
            placement_queue,
            placement_building_id,
            attack_move_armed: self.attack_move_armed,
            mission_name,
            mission_subtitle,
            mission_outcome: outcome_str.to_owned(),
            active_triggers: self.world.mission_blackboard.active_triggers,
            queues,
            build_items: self.cached_build_items.clone(),
            superweapons,
            active_subtitle: self.active_subtitle.clone(),
            eva_log: self.eva_log.clone(),
            world_hash,
            folded_hash_hex,
            rules_hash: to_hex_lower(&self.rules_hash),
            map_hash: to_hex_lower(&self.map_hash),
            hot_reload_gen: self.hot_reload.generation(),
            last_hot_reload_msg: self.last_hot_reload_msg.clone(),
            mounted_packs: self.mounted_pack_ids.clone(),
            mounted_pack_hashes: self.mounted_pack_hashes.clone(),
            canvas_w: self.visuals.width,
            canvas_h: self.visuals.height,
            radar_size: self.visuals.radar.width(),
            camera_x: cam_x,
            camera_y: cam_y,
            sprite_count: self.visuals.flat_instances.len(),
            online,
        };

        self.cached_state_json =
            serde_json::to_string(&snap).unwrap_or_else(|_| String::from("{}"));
        self.state_dirty = false;
        &self.cached_state_json
    }

    /// Initializes the adaptive multiplayer lockstep engine for a verified room match.
    pub fn online_begin(&mut self, local_slot: u8, player_count: u8, rtt_ms: u32) {
        let mod_packs: Vec<ModPackHash> = self
            .mounted_pack_ids
            .iter()
            .zip(self.mounted_pack_hashes.iter())
            .map(|(name, hash_hex)| ModPackHash::new(name.clone(), blake3_256(hash_hex.as_bytes())))
            .collect();
        let manifest = RoomManifest::new(self.edition, self.rules_hash, self.map_hash, mod_packs);
        let mut guard = RoomManifestGuard::new(manifest.clone(), player_count);
        for slot in 0..player_count.min(8) {
            let _ = guard.verify_peer(slot, &manifest);
        }
        let folded = self.world.folded_blake3_64();
        let mut engine = AdaptiveLockstepEngine::new(local_slot, self.world.clone(), folded, guard);
        engine.update_rtt_ms(rtt_ms);
        self.lockstep = Some(engine);
        self.mode = AppMode::Multiplayer;
        self.state_dirty = true;
    }

    /// Pumps one authoritative lockstep turn through `AdaptiveLockstepEngine`.
    pub fn online_pump_turn(&mut self, turn: &AuthoritativeTurn) -> Result<u64, String> {
        let Some(ref mut engine) = self.lockstep else {
            return Err(String::from("multiplayer session not active"));
        };
        let report = engine
            .receive_authoritative_turn(
                &mut self.world,
                turn.clone(),
                |sim, _tick, slot_cmds| {
                    let mut cmds = Vec::new();
                    for (slot, net_cmds) in slot_cmds {
                        for nc in net_cmds {
                            if let Some(sc) = net_command_to_sim_command(*slot, nc) {
                                cmds.push(sc);
                            }
                        }
                    }
                    sim.step_tick(&cmds);
                },
                |sim| sim.folded_blake3_64(),
            )
            .map_err(|e| format!("{e:?}"))?;
        self.state_dirty = true;
        Ok(report.local_folded_hash)
    }

    /// Updates multiplayer RTT telemetry, auto-switching between 1-2t lockstep and 8t rollback.
    pub fn online_update_rtt(&mut self, rtt_ms: u32) {
        if let Some(ref mut engine) = self.lockstep {
            engine.update_rtt_ms(rtt_ms);
            self.state_dirty = true;
        }
    }

    fn buildable_items_for_player(&self) -> Vec<SidebarBuildItem> {
        let house_opt = self.world.house(self.player_house);
        let player_family =
            house_opt.map(|h| faction_family_for_house(self.edition, &h.country_id, &h.side_id));
        let mut owned_items = Vec::new();
        let mut owned_queues = [false; ProductionQueueKind::COUNT];
        let mut all_items = Vec::new();

        for (ids, _) in [
            (&self.rules.building_ids, TechnoCategory::Building),
            (&self.rules.infantry_ids, TechnoCategory::Infantry),
            (&self.rules.vehicle_ids, TechnoCategory::Vehicle),
            (&self.rules.aircraft_ids, TechnoCategory::Aircraft),
        ] {
            for id in ids {
                let Some(t) = self.rules.techno(id) else {
                    continue;
                };
                if !t.is_mod_injected && (t.cost <= 0 || t.tech_level <= 0 || t.tech_level > 10) {
                    continue;
                }
                let q = ProductionQueueKind::classify(t).index();
                let item = SidebarBuildItem {
                    id: t.id.clone(),
                    display_name: self.resolve_display_name(&t.id),
                    cost: t.cost,
                    queue_index: q,
                    is_mod: t.is_mod_injected,
                };
                let matches_house = t.is_mod_injected
                    || house_opt.is_some_and(|h| {
                        let owner_ok = !t.owners.is_empty()
                            && t.owners.iter().any(|o| {
                                o.eq_ignore_ascii_case(&h.country_id)
                                    || o.eq_ignore_ascii_case(&h.side_id)
                            });
                        if !owner_ok {
                            return false;
                        }
                        if t.forbidden_houses
                            .iter()
                            .any(|f| f.eq_ignore_ascii_case(&h.country_id))
                        {
                            return false;
                        }
                        if !t.required_houses.is_empty()
                            && !t.required_houses.iter().any(|r| {
                                r.eq_ignore_ascii_case(&h.country_id)
                                    || r.eq_ignore_ascii_case(&h.side_id)
                            })
                        {
                            return false;
                        }
                        if let Some(p_fam) = player_family {
                            // Westwood `rules.ini` lists all countries on enemy buildings for
                            // Engineer capture, separating factions via `Prerequisite=` (e.g.
                            // `GACNST`/`NACNST`/`YACNST`/`FACNST`). Reject foreign tech trees
                            // unless the player's house actually owns that captured prerequisite!
                            for req in &t.prerequisites {
                                let req_owned = h
                                    .owned_counts
                                    .get(&req.to_ascii_lowercase())
                                    .copied()
                                    .unwrap_or(0)
                                    > 0;
                                if req_owned {
                                    continue;
                                }
                                if let Some(req_fam) = building_id_faction_family(req) {
                                    if !faction_family_allows(p_fam, req_fam) {
                                        return false;
                                    }
                                }
                            }
                            if t.category == TechnoCategory::Building {
                                let self_owned = h
                                    .owned_counts
                                    .get(&t.id.to_ascii_lowercase())
                                    .copied()
                                    .unwrap_or(0)
                                    > 0;
                                if !self_owned {
                                    if let Some(b_fam) = building_id_faction_family(&t.id) {
                                        if !faction_family_allows(p_fam, b_fam) {
                                            return false;
                                        }
                                    }
                                }
                            }
                        }
                        true
                    });
                if matches_house {
                    owned_queues[q] = true;
                    owned_items.push(item.clone());
                }
                all_items.push(item);
            }
        }

        let populated_queues = owned_queues.iter().filter(|&&v| v).count();
        if populated_queues >= 3 {
            owned_items
        } else {
            all_items
        }
    }

    fn resolve_display_name(&self, id: &str) -> String {
        if let Some(t) = self.rules.techno(id) {
            if let Some(ref ui) = t.ui_name {
                if let Some(found) = self.csf_labels.get(&ui.to_ascii_lowercase()) {
                    return found.clone();
                }
            }
            let key = format!("name:{}", id.to_ascii_lowercase());
            if let Some(found) = self.csf_labels.get(&key) {
                return found.clone();
            }
            return t.name.clone();
        }
        if let Some(sw) = self.rules.superweapon(id) {
            if let Some(ref ui) = sw.ui_name {
                if let Some(found) = self.csf_labels.get(&ui.to_ascii_lowercase()) {
                    return found.clone();
                }
            }
            let key = format!("name:{}", id.to_ascii_lowercase());
            if let Some(found) = self.csf_labels.get(&key) {
                return found.clone();
            }
            return sw.name.clone();
        }
        let key = format!("name:{}", id.to_ascii_lowercase());
        if let Some(found) = self.csf_labels.get(&key) {
            return found.clone();
        }
        id.to_owned()
    }

    fn sync_lua_defs_into_rules(&mut self) {
        let reg = self.sandbox.registry();
        for def in reg.warheads.values() {
            self.rules.inject_mod_warhead(def);
        }
        for def in reg.weapons.values() {
            self.rules.inject_mod_weapon(def);
        }
        for def in reg.units.values() {
            self.rules.inject_mod_unit(def);
        }
        for def in reg.crates.values() {
            self.rules.inject_mod_crate(def);
        }
        for def in reg.superweapons.values() {
            self.rules.inject_mod_superweapon(def);
            self.world.grant_superweapon(self.player_house, &def.id);
        }
        self.world.rules = Arc::new(self.rules.clone());
        self.rules_hash = compute_rules_hash(self.edition, &self.rules);
        self.codex_dirty = true;
        self.build_items_dirty = true;
    }

    fn record_hot_reload_report(&mut self, report: &HotReloadReport) {
        if !report.failed.is_empty() {
            self.last_hot_reload_msg = format!(
                "热重载已回滚（{} 处错误）：{}",
                report.failed.len(),
                report
                    .failed
                    .iter()
                    .map(|(m, e)| format!("{m}: {e}"))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        } else if report.any_applied() {
            self.sync_lua_defs_into_rules();
            self.last_hot_reload_msg = format!(
                "第 {} 代热重载生效（{} 项定义已同步至活体战场与图鉴）",
                report.generation,
                report.applied_ids.len()
            );
            self.push_eva_log(self.last_hot_reload_msg.clone());
        }
        self.state_dirty = true;
        self.codex_dirty = true;
    }

    fn process_sim_events(&mut self, events: &[SimEvent]) {
        for ev in events {
            match ev {
                SimEvent::ProjectileImpact {
                    coord, owner_house, ..
                } => {
                    self.audio
                        .queue_spatial(self.world.tick, 0, SFX_CANNON_FIRE, *coord);
                    self.visuals.push_impact_fx(*coord, *owner_house, false);
                    if *owner_house != self.player_house && self.player_asset_near(*coord, 3 * 256)
                    {
                        self.trigger_under_attack_alert(*coord);
                    }
                }
                SimEvent::UnitDamaged {
                    house,
                    coord,
                    damage,
                    ..
                } => {
                    if *house == self.player_house && *damage > 0 {
                        self.trigger_under_attack_alert(*coord);
                    }
                }
                SimEvent::UnitDestroyed {
                    coord,
                    house,
                    type_id,
                    ..
                } => {
                    self.audio
                        .queue_spatial(self.world.tick, 1, SFX_EXPLOSION, *coord);
                    self.visuals.push_impact_fx(*coord, *house, true);
                    if *house == self.player_house {
                        self.build_items_dirty = true;
                        self.visuals
                            .push_radar_ping(coord.to_cell(), [255, 64, 64, 255], 60);
                        let msg = format!("我方单位阵亡：{}", self.resolve_display_name(type_id));
                        self.push_eva_log(msg.clone());
                        if !self.is_world_coord_on_screen(*coord) {
                            self.set_subtitle("EVA_UNIT_LOST", msg, 120);
                        }
                    }
                }
                SimEvent::UnitSpawned { house, type_id, .. } => {
                    if *house == self.player_house && self.world.tick > 2 {
                        self.queue_eva_cue(SFX_EVA_UNIT_READY, EvaPriority::Low, "EVA_UNIT_READY");
                        self.push_eva_log(format!(
                            "单位就绪：{}",
                            self.resolve_display_name(type_id)
                        ));
                    }
                }
                SimEvent::BuildingPlaced { house, type_id, .. } => {
                    if *house == self.player_house {
                        self.build_items_dirty = true;
                    }
                    if *house == self.player_house && self.world.tick > 2 {
                        self.queue_eva_cue(
                            SFX_EVA_CONSTRUCTION,
                            EvaPriority::Normal,
                            "EVA_CONSTRUCTION",
                        );
                        self.push_eva_log(format!(
                            "建筑部署完成：{}",
                            self.resolve_display_name(type_id)
                        ));
                    }
                }
                SimEvent::BuildingSold { house, .. } => {
                    if *house == self.player_house {
                        self.build_items_dirty = true;
                    }
                }
                SimEvent::MindControlCaptured { .. } => {
                    self.build_items_dirty = true;
                }
                SimEvent::SuperWeaponReady { house, sw_id } => {
                    if *house == self.player_house {
                        self.queue_eva_cue(SFX_EVA_SW_READY, EvaPriority::High, "EVA_SW_READY");
                        self.push_eva_log(format!(
                            "超级武器就绪：{}",
                            self.resolve_display_name(sw_id)
                        ));
                    }
                }
                SimEvent::SuperWeaponFired { target, sw_id, .. } => {
                    self.visuals
                        .push_radar_ping(target.to_cell(), [255, 96, 255, 255], 75);
                    self.audio
                        .queue_spatial(self.world.tick, 2, SFX_SUPERWEAPON, *target);
                    self.push_eva_log(format!(
                        "警报：{} 已启动！",
                        self.resolve_display_name(sw_id)
                    ));
                }
                SimEvent::EvaCue { speech_id } => {
                    let clip = if speech_id.to_ascii_lowercase().contains("reinf") {
                        SFX_EVA_REINFORCEMENTS
                    } else if speech_id.to_ascii_lowercase().contains("power") {
                        SFX_EVA_LOW_POWER
                    } else {
                        SFX_EVA_ONLINE
                    };
                    self.queue_eva_cue(clip, EvaPriority::Normal, speech_id);
                }
                SimEvent::Subtitle {
                    csf_key,
                    duration_ticks,
                } => {
                    let text = self
                        .csf_labels
                        .get(&csf_key.to_ascii_lowercase())
                        .cloned()
                        .unwrap_or_else(|| csf_key.clone());
                    self.set_subtitle(csf_key, text, (*duration_ticks).max(90));
                }
                SimEvent::CameraPan { coord } => {
                    self.visuals.camera.center_on_world(*coord);
                    self.visuals.camera.snap_to_target();
                    self.sync_audio_listener();
                }
                SimEvent::MissionOutcomeChanged { outcome } => match outcome {
                    MissionOutcome::Victory => {
                        self.screen = AppScreen::Victory;
                        self.queue_eva_cue(SFX_EVA_VICTORY, EvaPriority::Critical, "EVA_VICTORY");
                        self.push_eva_log(String::from("战役胜利！全部作战目标已达成。"));
                    }
                    MissionOutcome::Defeat => {
                        self.screen = AppScreen::Defeat;
                        self.queue_eva_cue(SFX_EVA_DEFEAT, EvaPriority::Critical, "EVA_DEFEAT");
                        self.push_eva_log(String::from("作战失利！基地指挥链中断。"));
                    }
                    MissionOutcome::InProgress => {}
                },
                _ => {}
            }
        }
    }

    fn select_units_in_screen_rect(&mut self, a: [i32; 2], b: [i32; 2], additive: bool) {
        let is_click = (a[0] - b[0]).abs() < 6 && (a[1] - b[1]).abs() < 6;
        let [ox, oy] = self.visuals.camera.origin_px();

        if is_click {
            let cx = b[0];
            let cy = b[1];

            // 1. Single-click prioritizes friendly mobile unit directly under cursor.
            let mut best_mobile: Option<(i32, GenerationalId)> = None;
            for idx in 0..self.world.units.len() {
                if !self.world.units.is_alive(idx)
                    || self.world.units.house_id[idx] != self.player_house
                    || self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
                {
                    continue;
                }
                let sp = world_to_screen_px(self.world.units.coord_at(idx));
                let dx = sp.x - ox - cx;
                let dy = sp.y - oy - cy;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq <= 18 * 18 && best_mobile.is_none_or(|(bd, _)| dist_sq < bd) {
                    best_mobile = Some((dist_sq, self.world.units.id_at(idx)));
                }
            }
            if let Some((_, id)) = best_mobile {
                if !additive {
                    self.selected_units.clear();
                }
                if !self.selected_units.contains(&id) {
                    self.selected_units.push(id);
                }
                let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_SELECT);
                return;
            }

            // 2. Otherwise allow left-clicking any visible building (friendly or enemy).
            let mut best_building: Option<(bool, i32, GenerationalId)> = None;
            let house_vis = self.world.house(self.player_house);
            for idx in 0..self.world.units.len() {
                if !self.world.units.is_alive(idx)
                    || !self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
                {
                    continue;
                }
                let house = self.world.units.house_id[idx];
                let coord = self.world.units.coord_at(idx);
                if house != self.player_house
                    && !self.shroud_revealed
                    && !house_vis.is_some_and(|h| h.fog_visible.is_set(coord.to_cell()))
                {
                    continue;
                }
                let fw = self
                    .world
                    .cold
                    .foundation_w
                    .get(idx)
                    .copied()
                    .unwrap_or(2)
                    .max(1);
                let fh = self
                    .world
                    .cold
                    .foundation_h
                    .get(idx)
                    .copied()
                    .unwrap_or(2)
                    .max(1);
                let sp = world_to_screen_px(coord);
                let anchor = building_top_cell_anchor_px(fw, fh);
                let bx = sp.x - ox + i32::from(anchor[0]) / 2;
                let by = sp.y - oy + i32::from(anchor[1]) / 3;
                let half_w = (i32::from(fw) + i32::from(fh)) * 12 + 12;
                let half_h = (i32::from(fw) + i32::from(fh)) * 9 + 14;
                let dx = (bx - cx).abs();
                let dy = (by - cy).abs();
                if dx <= half_w && dy <= half_h {
                    let is_friendly = house == self.player_house;
                    let dist_sq = dx * dx + dy * dy;
                    let better = match best_building {
                        None => true,
                        Some((bf, bd, _)) => {
                            (is_friendly && !bf) || (is_friendly == bf && dist_sq < bd)
                        }
                    };
                    if better {
                        best_building = Some((is_friendly, dist_sq, self.world.units.id_at(idx)));
                    }
                }
            }
            if !additive {
                self.selected_units.clear();
            }
            if let Some((_, _, id)) = best_building {
                if !self.selected_units.contains(&id) {
                    self.selected_units.push(id);
                }
                let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_SELECT);
            }
            return;
        }

        // Drag-marquee (>= 6px): prioritize friendly mobile combat units; select friendly
        // buildings only if no friendly mobile units are inside the box.
        let min_x = a[0].min(b[0]) - 14;
        let max_x = a[0].max(b[0]) + 14;
        let min_y = a[1].min(b[1]) - 14;
        let max_y = a[1].max(b[1]) + 14;

        let mut mobile_hits = Vec::new();
        let mut building_hits = Vec::new();
        for idx in 0..self.world.units.len() {
            if !self.world.units.is_alive(idx)
                || self.world.units.house_id[idx] != self.player_house
            {
                continue;
            }
            let sp = world_to_screen_px(self.world.units.coord_at(idx));
            let sx = sp.x - ox;
            let sy = sp.y - oy;
            if sx >= min_x && sx <= max_x && sy >= min_y && sy <= max_y {
                let id = self.world.units.id_at(idx);
                if self.world.units.has_flag(idx, UNIT_FLAG_BUILDING) {
                    building_hits.push(id);
                } else {
                    mobile_hits.push(id);
                }
            }
        }

        if !additive {
            self.selected_units.clear();
        }
        let chosen = if !mobile_hits.is_empty() {
            mobile_hits
        } else {
            building_hits
        };
        for id in chosen {
            if !self.selected_units.contains(&id) {
                self.selected_units.push(id);
            }
        }
        if !self.selected_units.is_empty() {
            let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_SELECT);
        }
    }

    fn issue_right_click_order(&mut self, x: i32, y: i32, attack_move: bool) {
        if self.selected_units.is_empty() {
            return;
        }
        let mobile_units = self.selected_friendly_mobile_units();
        let friendly_buildings = self.selected_friendly_buildings();
        if mobile_units.is_empty() && friendly_buildings.is_empty() {
            return;
        }

        let [ox, oy] = self.visuals.camera.origin_px();
        // Check if player right-clicked directly on an enemy unit or building.
        let mut clicked_enemy: Option<GenerationalId> = None;
        for idx in 0..self.world.units.len() {
            if !self.world.units.is_alive(idx)
                || self.world.units.house_id[idx] == self.player_house
            {
                continue;
            }
            let sp = world_to_screen_px(self.world.units.coord_at(idx));
            let dx = (sp.x - ox - x).abs();
            let dy = (sp.y - oy - y).abs();
            let radius = if self.world.units.has_flag(idx, UNIT_FLAG_BUILDING) {
                34
            } else {
                22
            };
            if dx <= radius && dy <= radius {
                clicked_enemy = Some(self.world.units.id_at(idx));
                break;
            }
        }

        if mobile_units.is_empty() {
            // Only friendly buildings are selected.
            if let Some(target) = clicked_enemy {
                let armed_defenses: Vec<GenerationalId> = friendly_buildings
                    .into_iter()
                    .filter(|&id| {
                        self.world
                            .units
                            .resolve_index(id)
                            .is_some_and(|i| self.world.units.range_leptons[i] > 0)
                    })
                    .collect();
                if !armed_defenses.is_empty() {
                    self.pending_commands.push(SimCommand::AttackTarget {
                        units: armed_defenses,
                        target,
                    });
                    let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_MOVE);
                }
                return;
            }
            let has_factory = friendly_buildings.iter().any(|&id| {
                self.world
                    .entity_type_name(id)
                    .and_then(|name| self.rules.techno(name))
                    .is_some_and(|t| t.factory.is_some())
            });
            if has_factory {
                let raw_cell = screen_to_world_lepton(&self.visuals.camera, x, y).to_cell();
                let cell = CellCoord::new(
                    raw_cell
                        .x
                        .clamp(0, (self.world.grid.width().saturating_sub(1)) as i16),
                    raw_cell
                        .y
                        .clamp(0, (self.world.grid.height().saturating_sub(1)) as i16),
                );
                self.pending_commands.push(SimCommand::SetRallyPoint {
                    house_id: self.player_house,
                    cell,
                });
                self.visuals.push_radar_ping(cell, [96, 240, 140, 255], 30);
                let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_MOVE);
                self.push_eva_log(format!("集结点已设至 ({}, {})", cell.x, cell.y));
            }
            return;
        }

        if let Some(target) = clicked_enemy {
            self.pending_commands.push(SimCommand::AttackTarget {
                units: mobile_units,
                target,
            });
        } else {
            let dest = screen_to_world_lepton(&self.visuals.camera, x, y);
            if attack_move {
                self.pending_commands.push(SimCommand::AttackMove {
                    units: mobile_units,
                    dest,
                });
            } else {
                self.pending_commands.push(SimCommand::Move {
                    units: mobile_units,
                    dest,
                    on_bridge: false,
                    group_id: 1,
                });
            }
        }
        let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_MOVE);
    }

    fn deploy_selected_units(&mut self) {
        let mobile = self.selected_friendly_mobile_units();
        for id in &mobile {
            self.pending_commands.push(SimCommand::Deploy { unit: *id });
        }
        if !mobile.is_empty() {
            let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
        }
    }

    fn stop_selected_units(&mut self) {
        for id in self.selected_friendly_mobile_units() {
            if let Some(pos) = self.world.entity_position(id) {
                self.pending_commands.push(SimCommand::Move {
                    units: vec![id],
                    dest: pos,
                    on_bridge: false,
                    group_id: 0,
                });
            }
        }
    }

    fn select_all_friendly_units(&mut self) {
        self.selected_units.clear();
        for idx in 0..self.world.units.len() {
            if self.world.units.is_alive(idx)
                && self.world.units.house_id[idx] == self.player_house
                && !self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
            {
                self.selected_units.push(self.world.units.id_at(idx));
            }
        }
        if !self.selected_units.is_empty() {
            let _ = self.audio.play_ui(self.world.tick, SFX_UNIT_SELECT);
        }
    }

    fn selected_friendly_mobile_units(&self) -> Vec<GenerationalId> {
        self.selected_units
            .iter()
            .copied()
            .filter(|&id| {
                self.world.units.resolve_index(id).is_some_and(|idx| {
                    self.world.units.house_id[idx] == self.player_house
                        && !self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
                })
            })
            .collect()
    }

    fn has_selected_friendly_mobile_units(&self) -> bool {
        self.selected_units.iter().any(|&id| {
            self.world.units.resolve_index(id).is_some_and(|idx| {
                self.world.units.house_id[idx] == self.player_house
                    && !self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
            })
        })
    }

    fn selected_friendly_buildings(&self) -> Vec<GenerationalId> {
        self.selected_units
            .iter()
            .copied()
            .filter(|&id| {
                self.world.units.resolve_index(id).is_some_and(|idx| {
                    self.world.units.house_id[idx] == self.player_house
                        && self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
                })
            })
            .collect()
    }

    fn selected_building_count(&self) -> usize {
        self.selected_units
            .iter()
            .filter(|&&id| {
                self.world
                    .units
                    .resolve_index(id)
                    .is_some_and(|idx| self.world.units.has_flag(idx, UNIT_FLAG_BUILDING))
            })
            .count()
    }

    fn ready_building_id(&self, queue: ProductionQueueKind) -> Option<String> {
        self.world
            .house(self.player_house)
            .and_then(|h| h.queues[queue.index()].ready_building().map(str::to_owned))
    }

    fn friendly_building_centers(&self) -> Vec<CellCoord> {
        let mut out = Vec::new();
        for idx in 0..self.world.units.len() {
            if self.world.units.is_alive(idx)
                && self.world.units.house_id[idx] == self.player_house
                && self.world.units.has_flag(idx, UNIT_FLAG_BUILDING)
            {
                out.push(self.world.units.coord_at(idx).to_cell());
            }
        }
        out
    }

    fn can_place_footprint_at(&self, origin: CellCoord, fw: u8, fh: u8) -> (bool, bool) {
        let centers = self.friendly_building_centers();
        let center_f = CellCoord::new(origin.x + i16::from(fw / 2), origin.y + i16::from(fh / 2));
        let center_2 = CellCoord::new(origin.x + 1, origin.y + 1);
        let in_build_radius = centers.is_empty()
            || (centers
                .iter()
                .any(|&b| b.manhattan_distance(center_f) <= BUILD_RADIUS_CELLS)
                && centers
                    .iter()
                    .any(|&b| b.manhattan_distance(center_2) <= BUILD_RADIUS_CELLS));
        let valid = can_place_building_at(
            &self.world.grid,
            origin,
            fw,
            fh,
            &centers,
            BUILD_RADIUS_CELLS,
        ) && can_place_building_at(
            &self.world.grid,
            origin,
            2,
            2,
            &centers,
            BUILD_RADIUS_CELLS,
        );
        (valid, in_build_radius)
    }

    fn active_placement_preview(&self) -> Option<PlacementPreview> {
        let queue = self.pending_placement?;
        let ready_id = self.ready_building_id(queue)?;
        let (fw, fh) = building_foundation_for(&self.art, &self.rules, &ready_id);
        let [hx, hy] = self.hover_px.unwrap_or([
            (self.visuals.width / 2) as i32,
            (self.visuals.height / 2) as i32,
        ]);
        let origin = screen_to_world_lepton(&self.visuals.camera, hx, hy).to_cell();
        let (valid, in_build_radius) = self.can_place_footprint_at(origin, fw, fh);
        Some(PlacementPreview {
            origin,
            width: fw,
            height: fh,
            valid,
            in_build_radius,
        })
    }

    fn try_place_pending_building_at_px(&mut self, queue: ProductionQueueKind, x: i32, y: i32) {
        let Some(ready_id) = self.ready_building_id(queue) else {
            self.pending_placement = None;
            return;
        };
        let (fw, fh) = building_foundation_for(&self.art, &self.rules, &ready_id);
        let origin = screen_to_world_lepton(&self.visuals.camera, x, y).to_cell();
        let (valid, _) = self.can_place_footprint_at(origin, fw, fh);
        if valid {
            self.pending_commands.push(SimCommand::PlaceBuilding {
                house_id: self.player_house,
                queue,
                origin,
            });
            self.pending_placement = None;
            let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
        } else {
            let _ = self.audio.play_ui(self.world.tick, SFX_UI_CLICK);
            self.set_subtitle(
                "TXT_PLACE_INVALID",
                String::from("无法在此处部署：地形受阻或超出建造半径，请移至绿格处左键放置。"),
                120,
            );
        }
    }

    fn advance_held_camera_pan(&mut self, step_px: i32) {
        let mut dx = 0i32;
        let mut dy = 0i32;
        if (self.held_pan_mask & PAN_LEFT) != 0 {
            dx -= step_px;
        }
        if (self.held_pan_mask & PAN_RIGHT) != 0 {
            dx += step_px;
        }
        if (self.held_pan_mask & PAN_UP) != 0 {
            dy -= step_px;
        }
        if (self.held_pan_mask & PAN_DOWN) != 0 {
            dy += step_px;
        }
        if dx != 0 || dy != 0 {
            self.visuals.camera.pan_delta_px(dx, dy);
            self.visuals.camera.snap_to_target();
            self.sync_audio_listener();
            self.state_dirty = true;
        }
    }

    fn trigger_under_attack_alert(&mut self, coord: ra_core::CoordStruct) {
        self.visuals
            .push_radar_ping(coord.to_cell(), [255, 110, 48, 255], 45);
        let off_screen = !self.is_world_coord_on_screen(coord);
        let elapsed = self.world.tick.saturating_sub(self.last_combat_alert_tick);
        let cooldown = if off_screen { 45 } else { 90 };
        if self.last_combat_alert_tick == 0 || elapsed >= cooldown {
            self.last_combat_alert_tick = self.world.tick.max(1);
            let msg = if off_screen {
                String::from("警告：我方部队正在交火！（屏幕外遇袭，点击雷达定位）")
            } else {
                String::from("警告：我方部队正在交火！")
            };
            self.push_eva_log(msg.clone());
            self.set_subtitle("EVA_UNDER_ATTACK", msg, 120);
        }
    }

    fn is_world_coord_on_screen(&self, coord: ra_core::CoordStruct) -> bool {
        let sp = world_to_screen_px(coord);
        let [ox, oy] = self.visuals.camera.origin_px();
        let sx = sp.x - ox;
        let sy = sp.y - oy;
        sx >= 0 && sy >= 0 && sx < self.visuals.width as i32 && sy < self.visuals.height as i32
    }

    fn player_asset_near(&self, coord: ra_core::CoordStruct, radius_leptons: u32) -> bool {
        for idx in 0..self.world.units.len() {
            if self.world.units.is_alive(idx)
                && self.world.units.house_id[idx] == self.player_house
                && self.world.units.coord_at(idx).distance_2d(coord) <= radius_leptons
            {
                return true;
            }
        }
        false
    }

    fn center_camera_on_player_base(&mut self) {
        self.visuals
            .camera
            .center_on_world(self.player_base_center.to_lepton_center(0));
        self.visuals.camera.snap_to_target();
        self.sync_audio_listener();
        self.state_dirty = true;
    }

    fn scan_vfs_map(&self, is_campaign: bool, map_idx: u32) -> Option<LoadedVfsMap> {
        let mut paths: Vec<String> = self
            .vfs
            .list_paths()
            .into_iter()
            .filter(|p| is_vfs_map_path(p))
            .collect();
        if paths.is_empty() {
            return None;
        }
        let ed = self.edition;
        paths.sort_by(|a, b| {
            let pa = map_candidate_priority(a, ed, is_campaign);
            let pb = map_candidate_priority(b, ed, is_campaign);
            pa.cmp(&pb).then_with(|| a.cmp(b))
        });

        let mut matching = Vec::new();
        for path in paths {
            let Some(bytes) = self.vfs.resolve(&path) else {
                continue;
            };
            let Ok(parsed) = ParsedMap::parse(bytes) else {
                continue;
            };
            let ir = MissionIr::parse_bytes(bytes);
            let has_geometry = parsed.iso_cells.len() >= 16
                || parsed.size[2] >= 16
                || ir.map.size.width >= 16
                || !ir.structures.is_empty()
                || !ir.waypoints.is_empty();
            if !has_geometry {
                continue;
            }
            let skirmish_path = is_skirmish_map_path(&path);
            let is_multiplayer = skirmish_path
                || ir.basic.multiplayer_only
                || ir.header.number_starting_points >= 2
                || (ir.waypoints.contains_key(&0)
                    && ir.waypoints.contains_key(&1)
                    && ir.triggers.is_empty()
                    && ir.structures.is_empty());

            let matches_mode = if is_campaign {
                !ir.basic.multiplayer_only
                    && (!skirmish_path || !ir.triggers.is_empty())
                    && (!ir.triggers.is_empty()
                        || !ir.structures.is_empty()
                        || !ir.units.is_empty()
                        || !is_multiplayer)
            } else {
                is_multiplayer
            };
            if !matches_mode {
                continue;
            }
            let (grid, ore_cells, player_spawn, enemy_spawn) =
                build_grid_and_ore_from_map(&parsed, &ir);
            matching.push(LoadedVfsMap {
                vfs_path: path,
                parsed,
                ir,
                grid,
                ore_cells,
                player_spawn,
                enemy_spawn,
            });
        }

        if matching.is_empty() {
            return None;
        }
        let pick = (map_idx as usize) % matching.len();
        Some(matching.swap_remove(pick))
    }

    fn sync_audio_listener(&mut self) {
        let center = screen_to_world_lepton(
            &self.visuals.camera,
            (self.visuals.width / 2) as i32,
            (self.visuals.height / 2) as i32,
        );
        self.audio.set_listener(SpatialListener {
            camera_center: center,
            ..SpatialListener::default()
        });
    }

    fn find_build_spot_near_base(&self, fw: u8, fh: u8) -> CellCoord {
        let centers = self.friendly_building_centers();
        let anchor = centers.first().copied().unwrap_or(self.player_base_center);
        for radius in 2i16..=11i16 {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs() != radius && dy.abs() != radius {
                        continue;
                    }
                    let c = CellCoord::new(anchor.x + dx, anchor.y + dy);
                    let (valid, _) = self.can_place_footprint_at(c, fw, fh);
                    if valid {
                        return c;
                    }
                }
            }
        }
        CellCoord::new(anchor.x + 4, anchor.y + 4)
    }

    fn boost_player_queues_and_sws(&mut self) {
        if let Some(h) = self.world.house_mut(self.player_house) {
            for q in &mut h.queues {
                if let Some(front) = q.orders.first_mut() {
                    front.progress_ticks = front.total_ticks.saturating_sub(1);
                }
            }
        }
        if let Some(sws) = self
            .world
            .extensions
            .superweapons
            .get_mut(&self.player_house)
        {
            for slot in sws.values_mut() {
                slot.remaining_ticks = 0;
                slot.ready = true;
            }
        }
    }

    fn queue_eva_cue(&mut self, sound_id: u16, priority: EvaPriority, key: &str) {
        let _ = self.audio.enqueue_eva(
            self.world.tick,
            EvaClipRequest {
                sound_id,
                priority,
                subtitle_key: key.to_owned(),
                cooldown_ticks: 15,
            },
        );
        if let Some(label) = self.csf_labels.get(&key.to_ascii_lowercase()).cloned() {
            self.push_eva_log(label);
        }
    }

    fn set_subtitle(&mut self, key: &str, text: String, ticks: u16) {
        self.active_subtitle = Some(SubtitleBanner {
            key: key.to_owned(),
            text,
            remaining_ticks: ticks,
        });
    }

    fn push_eva_log(&mut self, msg: String) {
        if self.eva_log.len() >= 12 {
            self.eva_log.remove(0);
        }
        self.eva_log.push(msg);
    }
}

fn queue_kind_from_u32(idx: u32) -> ProductionQueueKind {
    match idx {
        0 => ProductionQueueKind::Building,
        1 => ProductionQueueKind::Defense,
        2 => ProductionQueueKind::Infantry,
        3 => ProductionQueueKind::Vehicle,
        4 => ProductionQueueKind::Aircraft,
        _ => ProductionQueueKind::Naval,
    }
}

fn grant_edition_superweapons(world: &mut SimWorld, house_id: u8, edition: EditionId) {
    let sws: &[&str] = match edition {
        EditionId::Ra2 => &["ChronoSphereSpecial", "LightningStormSpecial"],
        EditionId::Roc => &["NukeSpecial", "IronCurtainSpecial"],
        EditionId::Yr => &[
            "PsychicDominatorSpecial",
            "ForceShieldSpecial",
            "SpyPlaneSpecial",
        ],
        EditionId::Mo => &["EMPulseSpecial", "UnitDeliverySpecial", "DropPodSpecial"],
    };
    for sw in sws {
        world.grant_superweapon(house_id, sw);
    }
}

struct SkirmishRoster {
    cy: String,
    power: String,
    refinery: String,
    barracks: String,
    war_factory: String,
    radar: String,
    naval_yard: Option<String>,
    vanguard: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FactionFamily {
    Allied,
    Soviet,
    China,
    Yuri,
    Foehn,
}

fn faction_family_for_house(edition: EditionId, country_id: &str, side_id: &str) -> FactionFamily {
    let c = country_id.to_ascii_lowercase();
    let s = side_id.to_ascii_lowercase();
    if c.contains("foehn") || c.starts_with("guild") || s.contains("foehn") || s == "fourthside" {
        FactionFamily::Foehn
    } else if c.contains("yuri")
        || c == "psicorps"
        || c == "scorpioncell"
        || c.starts_with("headquat")
        || s.contains("yuri")
        || s.contains("epsilon")
        || s == "thirdside"
    {
        FactionFamily::Yuri
    } else if edition == EditionId::Roc && c == "confederation" {
        FactionFamily::China
    } else if c.contains("russ")
        || c == "ussr"
        || c == "latin"
        || c == "chinese"
        || c == "confederation"
        || c == "iraq"
        || c == "libya"
        || c == "cuba"
        || c == "africans"
        || c == "arabs"
        || s == "nod"
        || s.contains("soviet")
    {
        FactionFamily::Soviet
    } else {
        FactionFamily::Allied
    }
}

fn building_id_faction_family(id: &str) -> Option<FactionFamily> {
    let up = id.trim().to_ascii_uppercase();
    if up.len() < 4 {
        return None;
    }
    if up.starts_with("GA") {
        Some(FactionFamily::Allied)
    } else if up.starts_with("NA") {
        Some(FactionFamily::Soviet)
    } else if up.starts_with("YA") || up.starts_with("EA") {
        Some(FactionFamily::Yuri)
    } else if up.starts_with("FA") {
        Some(FactionFamily::Foehn)
    } else if matches!(
        up.as_str(),
        "CACNST" | "CAPOWR" | "CAREFN" | "CAHAND" | "CAWEAP" | "CARADR" | "CATECH" | "CAYARD"
    ) {
        Some(FactionFamily::China)
    } else {
        None
    }
}

fn faction_family_allows(player: FactionFamily, required: FactionFamily) -> bool {
    player == required || (player == FactionFamily::China && required == FactionFamily::Soviet)
}

fn resolve_country_for_rules(edition: EditionId, rules: &RulesRegistry, requested: &str) -> String {
    if edition == EditionId::Mo {
        let mo_pref: &[&str] = match requested.to_ascii_lowercase().as_str() {
            "foehn" => &["Guild1", "Guild2", "Guild3", "Foehn"],
            "americans" => &["UnitedStates", "Europeans", "Pacific", "Americans"],
            "russians" => &["USSR", "Latin", "Chinese", "Russians"],
            "yuricountry" => &[
                "PsiCorps",
                "ScorpionCell",
                "Headquarters",
                "Headquaters",
                "YuriCountry",
            ],
            _ => &[],
        };
        for &cand in mo_pref {
            if let Some(c) = rules.country(cand) {
                return c.id.clone();
            }
        }
    }
    if rules.country(requested).is_some() {
        return requested.to_owned();
    }
    let aliases: &[&str] = match requested.to_ascii_lowercase().as_str() {
        "foehn" => &["Guild1", "Guild2", "Guild3", "Foehn"],
        "americans" => &["Americans", "UnitedStates", "Europeans", "Pacific"],
        "russians" => &["Russians", "USSR", "Latin", "Chinese"],
        "yuricountry" => &[
            "YuriCountry",
            "PsiCorps",
            "ScorpionCell",
            "Headquarters",
            "Headquaters",
        ],
        "confederation" => &["Confederation", "Chinese", "Russians"],
        _ => &[],
    };
    for &cand in aliases {
        if let Some(c) = rules.country(cand) {
            return c.id.clone();
        }
    }
    rules
        .country_order
        .first()
        .cloned()
        .unwrap_or_else(|| requested.to_owned())
}

fn pick_existing_techno(rules: &RulesRegistry, candidates: &[&str]) -> String {
    for &cand in candidates {
        if let Some(t) = rules.techno(cand) {
            return t.id.clone();
        }
    }
    candidates.first().copied().unwrap_or_default().to_owned()
}

fn building_foundation_for(art: &ArtRegistry, rules: &RulesRegistry, type_id: &str) -> (u8, u8) {
    let resolved = match rules.techno(type_id) {
        Some(t) => art.resolve_for_techno(t),
        None => art.resolve_by_id(type_id),
    };
    if resolved.foundation != (1, 1) {
        return (
            resolved.foundation.0.clamp(1, 6),
            resolved.foundation.1.clamp(1, 6),
        );
    }
    let upper = type_id.to_ascii_uppercase();
    if upper.contains("CNST") || upper.contains("YARD") {
        (4, 4)
    } else if upper.contains("WEAP") {
        (5, 3)
    } else if upper.contains("REFN") || upper.contains("PROC") {
        (4, 3)
    } else if upper.contains("PILE")
        || upper.contains("AIRC")
        || upper.contains("RADR")
        || upper.contains("RADA")
        || upper.contains("BARR")
        || upper.contains("BRCK")
        || upper.contains("STRT")
        || upper.contains("PSIS")
    {
        (3, 2)
    } else {
        (2, 2)
    }
}

fn faction_skirmish_roster(
    edition: EditionId,
    country_id: &str,
    rules: &RulesRegistry,
    fallback_fac: Option<&crate::editions::FactionOption>,
) -> SkirmishRoster {
    let c_low = country_id.to_ascii_lowercase();
    let is_foehn = c_low.contains("foehn") || c_low.starts_with("guild");
    let is_yuri = c_low.contains("yuri")
        || c_low.contains("psi")
        || c_low.contains("scorpion")
        || c_low.contains("headquarters");
    let is_china = edition == EditionId::Roc && c_low == "confederation";
    let is_soviet =
        c_low.contains("russ") || c_low == "ussr" || c_low == "latin" || c_low == "chinese";

    struct FactionRosterCandidates<'a> {
        cy: &'a [&'a str],
        power: &'a [&'a str],
        refinery: &'a [&'a str],
        barracks: &'a [&'a str],
        war_factory: &'a [&'a str],
        radar: &'a [&'a str],
        yard: &'a [&'a str],
        vanguard: &'a [&'a str],
    }

    let cands = if is_foehn {
        FactionRosterCandidates {
            cy: &["FACNST", "GACNST"],
            power: &["FAPOWR", "GAPOWR"],
            refinery: &["FAREFN", "GAREFN"],
            barracks: &["FABARR", "GAPILE"],
            war_factory: &["FAWEAP", "GAWEAP"],
            radar: &["FASTRT", "FACLDG", "GAAIRC", "GARADA"],
            yard: &["FAYARD", "GAYARD"],
            vanguard: &[
                "JACKAL", "MSAW", "TARCHIA", "KNIGHT", "COVE", "FMIN", "FOEHNTNK", "MTNK", "E1",
            ],
        }
    } else if is_yuri {
        FactionRosterCandidates {
            cy: &["YACNST", "EACNST", "NACNST"],
            power: &["YAPOWR", "EAPOWR", "NAPOWR"],
            refinery: &["YAREFN", "EAREFN", "NAREFN"],
            barracks: &["YABRCK", "EABARR", "NAHAND"],
            war_factory: &["YAWEAP", "EAWEAP", "NAWEAP"],
            radar: &["YAPSIS", "EAPSIS", "NARADR", "GAAIRC", "GARADA"],
            yard: &["YAYARD", "GAYARD"],
            vanguard: &["MIND", "SMIN", "YTNK", "LTNK", "YURI", "BRUTE", "BRUTE"],
        }
    } else if is_china {
        FactionRosterCandidates {
            cy: &["CACNST", "NACNST"],
            power: &["NAPOWR", "CAPOWR", "GAPOWR"],
            refinery: &["NAREFN", "CAREFN", "GAREFN"],
            barracks: &["NAHAND", "CAHAND", "GAPILE"],
            war_factory: &["NAWEAP", "CAWEAP", "GAWEAP"],
            radar: &["NARADR", "CARADR", "GAAIRC", "GARADA"],
            yard: &["NAYARD", "GAYARD"],
            vanguard: &["APOC", "LTNK", "HTNK", "CHAR", "HARV", "PLA", "PLA", "CMCV"],
        }
    } else if is_soviet {
        FactionRosterCandidates {
            cy: &["NACNST"],
            power: &["NAPOWR", "GAPOWR"],
            refinery: &["NAREFN", "GAREFN"],
            barracks: &["NAHAND", "GAPILE"],
            war_factory: &["NAWEAP", "GAWEAP"],
            radar: &["NARADR", "GAAIRC", "GARADA"],
            yard: &["NAYARD", "GAYARD"],
            vanguard: &["HTNK", "HTNK", "APOC", "HARV", "E2", "E2", "ZEP"],
        }
    } else {
        FactionRosterCandidates {
            cy: &["GACNST"],
            power: &["GAPOWR"],
            refinery: &["GAREFN"],
            barracks: &["GAPILE"],
            war_factory: &["GAWEAP"],
            radar: &["GAAIRC", "GARADA"],
            yard: &["GAYARD"],
            vanguard: &["MTNK", "MTNK", "SREF", "CMIN", "E1", "E1", "AMCV"],
        }
    };

    let mut vanguard = Vec::new();
    for &u in cands.vanguard {
        if let Some(t) = rules.techno(u) {
            vanguard.push(t.id.clone());
            if vanguard.len() >= 6 {
                break;
            }
        }
    }
    if vanguard.is_empty() {
        if let Some(fac) = fallback_fac {
            vanguard = fac.vanguard_types.clone();
        }
    }

    let naval_yard = cands
        .yard
        .iter()
        .find_map(|&c| rules.techno(c).map(|t| t.id.clone()));

    SkirmishRoster {
        cy: pick_existing_techno(rules, cands.cy),
        power: pick_existing_techno(rules, cands.power),
        refinery: pick_existing_techno(rules, cands.refinery),
        barracks: pick_existing_techno(rules, cands.barracks),
        war_factory: pick_existing_techno(rules, cands.war_factory),
        radar: pick_existing_techno(rules, cands.radar),
        naval_yard,
        vanguard,
    }
}

fn push_cameo_candidate(list: &mut Vec<String>, raw: &str) {
    let lower = raw.trim().to_ascii_lowercase();
    if !lower.is_empty() && !list.iter().any(|s| s == &lower) {
        list.push(lower);
    }
}

fn classic_westwood_cameo_stem(id: &str) -> Option<&'static str> {
    match id.to_ascii_uppercase().as_str() {
        "MTNK" => Some("gtnkicon"),
        "APOC" => Some("mtnkicon"),
        "HTNK" => Some("htnkicon"),
        "SREF" => Some("sreficon"),
        "ZEP" => Some("zepicon"),
        "E1" => Some("giicon"),
        "E2" => Some("e2icon"),
        "PLA" => Some("plaicon"),
        "YURI" => Some("yuriicon"),
        "BRUTE" => Some("bruticon"),
        "SLAV" => Some("slavicon"),
        "AMCV" => Some("mcvicon"),
        "SMCV" | "CMCV" => Some("smcvicon"),
        "CMIN" => Some("cminicon"),
        "HARV" | "CHAR" => Some("harvicon"),
        "SMIN" => Some("sminicon"),
        "MIND" => Some("mindicon"),
        "BFRT" => Some("bfrticon"),
        "GACNST" | "NACNST" | "CACNST" => Some("cnsticon"),
        "YACNST" => Some("ycnsticon"),
        "GAPOWR" => Some("powricon"),
        "NAPOWR" => Some("npwricon"),
        "GAREFN" => Some("reficon"),
        "NAREFN" => Some("nreficon"),
        "GAPILE" => Some("brrkicon"),
        "NAHAND" => Some("handicon"),
        "GAWEAP" => Some("gwepicon"),
        "NAWEAP" => Some("nwepicon"),
        "GAAIRC" | "GARADA" => Some("aircicon"),
        "NARADR" => Some("radricon"),
        "GAYARD" => Some("yardicon"),
        "GAPILL" => Some("pillicon"),
        "NUKESPECIAL" => Some("nukeicon"),
        "IRONCURTAINSPECIAL" => Some("ironicon"),
        "CHRONOSPHERESPECIAL" => Some("chrdicon"),
        "LIGHTNINGSTORMSPECIAL" => Some("bolticon"),
        "FORCESHIELDSPECIAL" => Some("fshdicon"),
        "PSYCHICDOMINATORSPECIAL" => Some("psydicon"),
        "GENETICMUTATORSPECIAL" => Some("genmicon"),
        "SPYPLANESPECIAL" => Some("spypicon"),
        "PARADROPSPECIAL" | "AMERPARADROPSPECIAL" => Some("paraicon"),
        _ => None,
    }
}

struct LoadedVfsMap {
    vfs_path: String,
    parsed: ParsedMap,
    ir: MissionIr,
    grid: PassabilityGrid,
    ore_cells: Vec<(CellCoord, u8, bool)>,
    player_spawn: CellCoord,
    enemy_spawn: CellCoord,
}

fn is_vfs_map_path(path: &str) -> bool {
    path.ends_with(".map")
        || path.ends_with(".mpr")
        || path.ends_with(".mmx")
        || path.ends_with(".yrm")
        || path.ends_with(".yro")
}

fn is_skirmish_map_path(path: &str) -> bool {
    path.ends_with(".mpr")
        || path.ends_with(".mmx")
        || path.ends_with(".yrm")
        || path.ends_with(".yro")
        || path.contains("mapsmo/standard/")
        || path.contains("multi/")
        || path.contains("skirmish/")
}

fn map_candidate_priority(path: &str, edition: EditionId, is_campaign: bool) -> u8 {
    let base = path.rsplit('/').next().unwrap_or(path);
    if is_campaign {
        match edition {
            EditionId::Yr => match base {
                "all01umd.map" => 0,
                "sov01umd.map" => 1,
                "all01t.map" => 2,
                "sov01t.map" => 3,
                _ => 10,
            },
            EditionId::Ra2 | EditionId::Roc => match base {
                "all01t.map" => 0,
                "sov01t.map" => 1,
                _ => 10,
            },
            EditionId::Mo => {
                if base.starts_with("mo") || base.contains("foehn") || base.contains("eps") {
                    0
                } else {
                    5
                }
            }
        }
    } else if path.contains("mapsmo/standard/") && edition == EditionId::Mo {
        0
    } else if path.ends_with(".yrm") || path.ends_with(".mpr") || path.ends_with(".mmx") {
        1
    } else {
        5
    }
}

fn build_grid_and_ore_from_map(
    parsed: &ParsedMap,
    ir: &MissionIr,
) -> (
    PassabilityGrid,
    Vec<(CellCoord, u8, bool)>,
    CellCoord,
    CellCoord,
) {
    let mut max_x = parsed.size[2].max(ir.map.size.width.max(0) as u32);
    let mut max_y = parsed.size[3].max(ir.map.size.height.max(0) as u32);
    for c in &parsed.iso_cells {
        max_x = max_x.max(u32::from(c.rx).saturating_add(1));
        max_y = max_y.max(u32::from(c.ry).saturating_add(1));
    }
    for c in ir
        .waypoints
        .values()
        .chain(ir.header.starting_waypoints.values())
        .chain(ir.structures.iter().map(|s| &s.cell))
        .chain(ir.units.iter().map(|u| &u.cell))
        .chain(ir.infantry.iter().map(|i| &i.cell))
    {
        if c.x >= 0 && c.y >= 0 {
            max_x = max_x.max((c.x as u32).saturating_add(4));
            max_y = max_y.max((c.y as u32).saturating_add(4));
        }
    }
    let map_w = max_x.clamp(32, 255) as u16;
    let map_h = max_y.clamp(32, 255) as u16;

    let mut grid = PassabilityGrid::new(map_w, map_h);
    for c in &parsed.iso_cells {
        if c.rx >= map_w || c.ry >= map_h {
            continue;
        }
        let kind = match c.tile_num {
            1..=4 => TerrainKind::Water,
            17..=42 => TerrainKind::Road,
            _ => TerrainKind::Clear,
        };
        grid.set_terrain(
            CellCoord::new(c.rx as i16, c.ry as i16),
            kind,
            c.level.min(16),
        );
    }

    // Mark steep vertical cliff walls (elevation jump >= 3 between adjacent land cells).
    let mut cliffs = Vec::new();
    for y in 0..map_h as i16 {
        for x in 0..map_w as i16 {
            let cell = CellCoord::new(x, y);
            if grid.terrain_at(cell) == TerrainKind::Water {
                continue;
            }
            let elev = grid.elevation_at(cell);
            let steep = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dy)| {
                let nb = CellCoord::new(x + dx, y + dy);
                grid.in_bounds(nb)
                    && grid.terrain_at(nb) != TerrainKind::Water
                    && elev.abs_diff(grid.elevation_at(nb)) >= 3
            });
            if steep {
                cliffs.push((cell, elev));
            }
        }
    }
    for (cell, elev) in cliffs {
        grid.set_terrain(cell, TerrainKind::Cliff, elev);
    }

    // Decode `[OverlayPack]` + `[OverlayDataPack]` into bridges, walls, gold ore, and gems.
    let mut ore_cells = Vec::new();
    let mut bridge_cells = Vec::new();
    let ovl_len = parsed.overlay_pack.len();
    let stride = if ovl_len >= 262_144 {
        512usize
    } else if ovl_len >= usize::from(map_w) * usize::from(map_h) {
        usize::from(map_w)
    } else {
        0usize
    };
    if stride > 0 {
        for y in 0..map_h as usize {
            for x in 0..map_w as usize {
                let idx = y * stride + x;
                let Some(&ovl) = parsed.overlay_pack.get(idx) else {
                    continue;
                };
                if ovl == 0xFF {
                    continue;
                }
                let cell = CellCoord::new(x as i16, y as i16);
                let data = parsed.overlay_data_pack.get(idx).copied().unwrap_or(6);
                match ovl {
                    0x18 | 0x19 | 0xEB..=0xEE => {
                        grid.set_bridge(cell, BridgeKind::Deck);
                        bridge_cells.push(cell);
                    }
                    0x00 | 0x02 | 0x1A => {
                        let elev = grid.elevation_at(cell);
                        grid.set_terrain(cell, TerrainKind::Wall, elev);
                    }
                    0x1B..=0x3A | 0x66..=0x7E => {
                        ore_cells.push((cell, (data.min(11)).saturating_add(1), false));
                    }
                    0x7F..=0x92 => {
                        ore_cells.push((cell, (data.min(11)).saturating_add(1), true));
                    }
                    _ => {}
                }
            }
        }
    }
    for bc in &bridge_cells {
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let nb = CellCoord::new(bc.x + dx, bc.y + dy);
            if grid.in_bounds(nb)
                && grid.bridge_kind_at(nb) == BridgeKind::None
                && grid.terrain_at(nb) != TerrainKind::Water
            {
                grid.set_bridge(nb, BridgeKind::Ramp);
            }
        }
    }

    let clamp_spawn = |c: CellCoord| {
        CellCoord::new(
            c.x.clamp(4, (map_w.saturating_sub(5)) as i16),
            c.y.clamp(4, (map_h.saturating_sub(5)) as i16),
        )
    };
    let player_obj_cell = ir
        .structures
        .iter()
        .find(|s| s.house.eq_ignore_ascii_case(&ir.basic.player_house))
        .map(|s| s.cell)
        .or_else(|| {
            ir.units
                .iter()
                .find(|u| u.house.eq_ignore_ascii_case(&ir.basic.player_house))
                .map(|u| u.cell)
        })
        .or_else(|| {
            ir.infantry
                .iter()
                .find(|i| i.house.eq_ignore_ascii_case(&ir.basic.player_house))
                .map(|i| i.cell)
        });
    let enemy_obj_cell = ir
        .structures
        .iter()
        .find(|s| {
            !s.house.eq_ignore_ascii_case(&ir.basic.player_house)
                && !is_neutral_house_name(&s.house)
        })
        .map(|s| s.cell)
        .or_else(|| {
            ir.units
                .iter()
                .find(|u| {
                    !u.house.eq_ignore_ascii_case(&ir.basic.player_house)
                        && !is_neutral_house_name(&u.house)
                })
                .map(|u| u.cell)
        });

    let player_spawn = clamp_spawn(
        player_obj_cell
            .or_else(|| ir.waypoints.get(&0).copied())
            .or_else(|| ir.header.starting_waypoints.get(&1).copied())
            .or_else(|| ir.waypoints.get(&98).copied())
            .unwrap_or_else(|| CellCoord::new((map_w / 4) as i16, (map_h / 4) as i16)),
    );
    let enemy_spawn = clamp_spawn(
        enemy_obj_cell
            .or_else(|| ir.waypoints.get(&1).copied())
            .or_else(|| ir.header.starting_waypoints.get(&2).copied())
            .unwrap_or_else(|| CellCoord::new(((map_w * 3) / 4) as i16, ((map_h * 3) / 4) as i16)),
    );

    (grid, ore_cells, player_spawn, enemy_spawn)
}

fn is_neutral_house_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    low.is_empty() || low == "neutral" || low == "special" || low == "civilian"
}

fn find_enemy_house_in_mission(ir: &MissionIr, player_house: &str) -> Option<String> {
    ir.structures
        .iter()
        .map(|s| s.house.as_str())
        .chain(ir.units.iter().map(|u| u.house.as_str()))
        .chain(ir.infantry.iter().map(|i| i.house.as_str()))
        .find(|h| !h.eq_ignore_ascii_case(player_house) && !is_neutral_house_name(h))
        .map(str::to_owned)
}

#[allow(clippy::too_many_arguments)]
fn spawn_map_preplaced_objects(
    world: &mut SimWorld,
    ir: &MissionIr,
    art: &ArtRegistry,
    rules: &RulesRegistry,
    player_house: u8,
    enemy_house: u8,
    neutral_house: Option<u8>,
    player_house_name: &str,
) {
    let map_house = |raw: &str| -> u8 {
        if raw.eq_ignore_ascii_case(player_house_name) {
            player_house
        } else if is_neutral_house_name(raw) {
            neutral_house.unwrap_or(enemy_house)
        } else {
            enemy_house
        }
    };
    let mw = world.grid.width() as i16;
    let mh = world.grid.height() as i16;

    for s in &ir.structures {
        if s.cell.x < 0 || s.cell.y < 0 || s.cell.x >= mw || s.cell.y >= mh {
            continue;
        }
        let h = map_house(&s.house);
        let (fw, fh) = building_foundation_for(art, rules, &s.techno_id);
        let placed = world.place_building_direct(&s.techno_id, h, s.cell, fw, fh);
        if placed.is_none() {
            let _ = world.place_building_direct(&s.techno_id, h, s.cell, 1, 1);
        }
    }
    for u in &ir.units {
        if u.cell.x < 0 || u.cell.y < 0 || u.cell.x >= mw || u.cell.y >= mh {
            continue;
        }
        let h = map_house(&u.house);
        let _ = world.spawn_unit(&u.techno_id, h, u.cell.to_lepton_center(0));
    }
    for inf in &ir.infantry {
        if inf.cell.x < 0 || inf.cell.y < 0 || inf.cell.x >= mw || inf.cell.y >= mh {
            continue;
        }
        let h = map_house(&inf.house);
        let _ = world.spawn_unit(&inf.techno_id, h, inf.cell.to_lepton_center(0));
    }
    for air in &ir.aircraft {
        if air.cell.x < 0 || air.cell.y < 0 || air.cell.x >= mw || air.cell.y >= mh {
            continue;
        }
        let h = map_house(&air.house);
        let _ = world.spawn_unit(
            &air.techno_id,
            h,
            air.cell.to_lepton_center(3 * ra_core::LEVEL_HEIGHT),
        );
    }
}

fn spawn_skirmish_base_near_waypoint(
    world: &mut SimWorld,
    art: &ArtRegistry,
    rules: &RulesRegistry,
    house_id: u8,
    center: CellCoord,
    roster: &SkirmishRoster,
    compact: bool,
) {
    let offsets: &[(&str, (i16, i16))] = if compact {
        &[
            (&roster.cy, (0, 0)),
            (&roster.power, (-4, 0)),
            (&roster.barracks, (5, 0)),
            (&roster.war_factory, (0, 5)),
        ]
    } else {
        &[
            (&roster.cy, (0, 0)),
            (&roster.power, (-4, 0)),
            (&roster.power, (-4, 3)),
            (&roster.barracks, (5, 0)),
            (&roster.refinery, (-1, 5)),
            (&roster.war_factory, (4, 4)),
            (&roster.radar, (-5, 6)),
        ]
    };
    for &(b_id, (ox, oy)) in offsets {
        if b_id.is_empty() {
            continue;
        }
        let (fw, fh) = building_foundation_for(art, rules, b_id);
        let target = CellCoord::new(center.x + ox, center.y + oy);
        let placed = find_passable_footprint_near(&world.grid, target, fw, fh, 6)
            .and_then(|c| world.place_building_direct(b_id, house_id, c, fw, fh));
        if placed.is_none() {
            if let Some(c) = find_passable_footprint_near(&world.grid, target, 2, 2, 8) {
                let _ = world.place_building_direct(b_id, house_id, c, 2, 2);
            }
        }
    }
    for (k, u_type) in roster.vanguard.iter().enumerate() {
        let want = CellCoord::new(
            center.x + 2 + (k as i16 % 3) * 2,
            center.y + 8 + (k as i16 / 3) * 2,
        );
        let cell = find_passable_footprint_near(&world.grid, want, 1, 1, 6).unwrap_or(center);
        let _ = world.spawn_unit(u_type, house_id, cell.to_lepton_center(0));
    }
}

fn find_passable_footprint_near(
    grid: &PassabilityGrid,
    center: CellCoord,
    fw: u8,
    fh: u8,
    max_r: i16,
) -> Option<CellCoord> {
    for r in 0..=max_r {
        for dy in -r..=r {
            for dx in -r..=r {
                if r > 0 && dx.abs() != r && dy.abs() != r {
                    continue;
                }
                let c = CellCoord::new(center.x + dx, center.y + dy);
                if can_place_building_at(grid, c, fw, fh, &[], 0) {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn first_house_anchor(world: &SimWorld, house_id: u8) -> Option<CellCoord> {
    let mut fallback = None;
    for i in 0..world.units.len() {
        if !world.units.is_alive(i) || world.units.house_id[i] != house_id {
            continue;
        }
        let cell = world.units.coord_at(i).to_cell();
        if world.units.has_flag(i, UNIT_FLAG_BUILDING) {
            return Some(cell);
        }
        if fallback.is_none() {
            fallback = Some(cell);
        }
    }
    fallback
}

fn seed_ore_near_spawn(world: &mut SimWorld, spawn: CellCoord, is_gem: bool) {
    for dy in 5..=8i16 {
        for dx in -5..=-2i16 {
            let c = CellCoord::new(spawn.x + dx, spawn.y + dy);
            if world.grid.in_bounds(c)
                && world
                    .grid
                    .is_passable(c, ra_path::MovementZone::Ground, false)
            {
                world.ore.set_ore(c, 10, is_gem);
            }
        }
    }
}

fn build_skirmish_terrain_grid(edition: EditionId, map_idx: u32) -> PassabilityGrid {
    let mut grid = PassabilityGrid::new(DEFAULT_MAP_W, DEFAULT_MAP_H);
    // Wide 8-cell central river (`y = 44..=51`) providing generous ~45+ cell tactical standoff
    // between NW and SE bases so friendly base maneuvers never stray into off-screen enemy fire.
    let river_y = 44i16 + (map_idx % 2) as i16;
    let river_end = river_y + 7;
    for y in river_y..=river_end {
        for x in 0..DEFAULT_MAP_W as i16 {
            grid.set_terrain(CellCoord::new(x, y), TerrainKind::Water, 0);
        }
    }

    // Middle resource island (`x = 42..=53, y = river_y+2..=river_y+5`) surrounded by 2-cell channels.
    for y in (river_y + 2)..=(river_y + 5) {
        for x in 42..=53i16 {
            grid.set_terrain(CellCoord::new(x, y), TerrainKind::Clear, 0);
        }
    }

    // Two broad 4-cell highway bridges (`x = 28..=31` West, `x = 64..=67` East) crossing the full river.
    for bx in (28..=31i16).chain(64..=67i16) {
        grid.set_terrain(CellCoord::new(bx, river_y - 1), TerrainKind::Road, 0);
        grid.set_terrain(CellCoord::new(bx, river_end + 1), TerrainKind::Road, 0);
        grid.set_bridge(CellCoord::new(bx, river_y - 1), BridgeKind::Ramp);
        grid.set_bridge(CellCoord::new(bx, river_end + 1), BridgeKind::Ramp);
        for y in river_y..=river_end {
            grid.set_bridge(CellCoord::new(bx, y), BridgeKind::Deck);
        }
    }

    // Central island access bridges (`x = 46..=49`) linking both banks to the gem island.
    for bx in 46..=49i16 {
        // North channel (`river_y..=river_y+1`)
        grid.set_terrain(CellCoord::new(bx, river_y - 1), TerrainKind::Road, 0);
        grid.set_terrain(CellCoord::new(bx, river_y + 2), TerrainKind::Road, 0);
        grid.set_bridge(CellCoord::new(bx, river_y - 1), BridgeKind::Ramp);
        grid.set_bridge(CellCoord::new(bx, river_y + 2), BridgeKind::Ramp);
        for y in river_y..=(river_y + 1) {
            grid.set_bridge(CellCoord::new(bx, y), BridgeKind::Deck);
        }
        // South channel (`river_y+6..=river_end`)
        grid.set_terrain(CellCoord::new(bx, river_y + 5), TerrainKind::Road, 0);
        grid.set_terrain(CellCoord::new(bx, river_end + 1), TerrainKind::Road, 0);
        grid.set_bridge(CellCoord::new(bx, river_y + 5), BridgeKind::Ramp);
        grid.set_bridge(CellCoord::new(bx, river_end + 1), BridgeKind::Ramp);
        for y in (river_y + 6)..=river_end {
            grid.set_bridge(CellCoord::new(bx, y), BridgeKind::Deck);
        }
    }

    // Highway road spines connecting bases to both broad bridges.
    for y in 20..76i16 {
        if y < river_y - 1 || y > river_end + 1 {
            grid.set_terrain(CellCoord::new(29, y), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(30, y), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(65, y), TerrainKind::Road, 0);
            grid.set_terrain(CellCoord::new(66, y), TerrainKind::Road, 0);
        }
    }
    for x in 29..=66i16 {
        grid.set_terrain(CellCoord::new(x, 34), TerrainKind::Road, 0);
        grid.set_terrain(CellCoord::new(x, 62), TerrainKind::Road, 0);
    }

    // Edition-specific landmark cliff ridge well clear of bases and bridge corridors.
    if matches!(edition, EditionId::Mo | EditionId::Yr) {
        for x in 52..=57i16 {
            grid.set_terrain(CellCoord::new(x, 28), TerrainKind::Cliff, 2);
        }
    }
    grid
}

fn seed_ore_and_gems_96(world: &mut SimWorld) {
    // Player gold ore patch beside NW Refinery at `(19, 24)` — immediately visible on screen.
    for y in 28..=31i16 {
        for x in 14..=17i16 {
            world.ore.set_ore(CellCoord::new(x, y), 10, false);
        }
    }
    // High-value Gems on the contested middle resource island (`x = 43..=45, 50..=52`).
    for y in 47..=48i16 {
        for x in (43..=45i16).chain(50..=52i16) {
            world.ore.set_ore(CellCoord::new(x, y), 10, true);
        }
    }
    // Enemy gold ore patch beside SE Refinery at `(70, 75)`.
    for y in 75..=78i16 {
        for x in 76..=79i16 {
            world.ore.set_ore(CellCoord::new(x, y), 10, false);
        }
    }
}

fn compute_rules_hash(edition: EditionId, rules: &RulesRegistry) -> [u8; 32] {
    let mut buf = Vec::with_capacity(512);
    buf.push(edition as u8);
    for id in rules.technos.keys() {
        buf.extend_from_slice(id.as_bytes());
        buf.push(b'|');
    }
    for id in rules.superweapons.keys() {
        buf.extend_from_slice(id.as_bytes());
        buf.push(b'#');
    }
    blake3_256(&buf)
}

fn compute_map_hash(edition: EditionId, map_idx: u32, grid: &PassabilityGrid) -> [u8; 32] {
    let mut buf = Vec::with_capacity(64);
    buf.push(edition as u8);
    buf.extend_from_slice(&map_idx.to_le_bytes());
    buf.extend_from_slice(&grid.width().to_le_bytes());
    buf.extend_from_slice(&grid.height().to_le_bytes());
    blake3_256(&buf)
}

fn net_command_to_sim_command(slot: u8, cmd: &NetCommand) -> Option<SimCommand> {
    match cmd {
        NetCommand::MegaMission {
            units,
            dest,
            target,
            ..
        } => {
            if let Some(t) = target {
                Some(SimCommand::AttackTarget {
                    units: units.clone(),
                    target: *t,
                })
            } else {
                Some(SimCommand::Move {
                    units: units.clone(),
                    dest: *dest,
                    on_bridge: false,
                    group_id: slot.saturating_add(1),
                })
            }
        }
        NetCommand::FireSuperWeapon {
            sw_index,
            target_cell,
            ..
        } => Some(SimCommand::FireSuperWeapon {
            house_id: slot,
            sw_id: format!("SW_{sw_index}"),
            target: target_cell.to_lepton_center(0),
        }),
        _ => None,
    }
}

/// Minimal dependency-free RFC 4648 base64 decoder (zero external crate requirement).
fn decode_base64_str(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err(String::from("invalid base64 length"));
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pad += 1;
                vals[i] = 0;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err(format!("invalid base64 byte: {b}")),
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad < 1 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

/// Helper converting raw `edition_id` (`0..=3`) into [`EditionId`].
#[inline]
pub const fn parse_edition_u32(raw: u32) -> EditionId {
    edition_from_u32(raw)
}

/// Convenience helper computing hex BLAKE3 digest for manifest tooling.
#[inline]
pub fn digest_hex(bytes: &[u8]) -> String {
    blake3_hex(bytes)
}
