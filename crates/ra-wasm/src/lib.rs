//! Pure-Rust `wasm32-unknown-unknown` cdylib C-ABI boundary.
//!
//! Zero Emscripten, zero `wasm-bindgen`, and zero external JS Wasm imports
//! (`WebAssembly.Module.imports(m).length === 0`) so both `ra_web.wasm` and
//! `ra_qa.wasm` instantiate cleanly with `{}` or `qa.cjs`'s `importObject`.

use std::alloc::{alloc, dealloc, Layout};
use std::cell::RefCell;
use std::slice;

use ra_app::{parse_edition_u32, GameApp};
use ra_core::EditionId;

const DEFAULT_WIDTH: u32 = 960;
const DEFAULT_HEIGHT: u32 = 540;
const ABI_VERSION: u32 = 100;

struct WasmRuntime {
    app: Option<GameApp>,
    last_error: String,
}

impl WasmRuntime {
    const fn new() -> Self {
        Self {
            app: None,
            last_error: String::new(),
        }
    }

    fn ensure_app(&mut self) -> &mut GameApp {
        self.app
            .get_or_insert_with(|| GameApp::new(EditionId::Ra2, DEFAULT_WIDTH, DEFAULT_HEIGHT))
    }
}

thread_local! {
    static RUNTIME: RefCell<WasmRuntime> = const { RefCell::new(WasmRuntime::new()) };
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn link_rng() {
    ra_wasm_rng::ensure_linked();
}

#[inline]
fn with_runtime<R>(f: impl FnOnce(&mut WasmRuntime) -> R, fallback: R) -> R {
    RUNTIME.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => f(&mut guard),
        Err(_) => fallback,
    })
}

/// Reads an immutable UTF-8 string passed from host linear memory.
fn read_host_str(ptr: *const u8, len: usize) -> Option<String> {
    if len == 0 {
        return Some(String::new());
    }
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller (JS/Wasm host) allocated and populated `[ptr, ptr + len)` in linear memory.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// Reads raw immutable bytes passed from host linear memory.
fn read_host_bytes(ptr: *const u8, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller (JS/Wasm host) allocated and populated `[ptr, ptr + len)` in linear memory.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    Some(bytes.to_vec())
}

/// Returns the major*10000 + minor*100 + patch ABI version (`100`) for early boot checks.
#[no_mangle]
pub extern "C" fn ra_wasm_abi_version() -> u32 {
    #[cfg(target_arch = "wasm32")]
    link_rng();
    ABI_VERSION
}

/// Allocates `len` 8-byte aligned bytes inside Wasm linear memory for host string/blob transfer.
#[no_mangle]
pub extern "C" fn ra_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return core::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len, 8) else {
        return core::ptr::null_mut();
    };
    // SAFETY: `layout` has non-zero size and power-of-two alignment.
    unsafe { alloc(layout) }
}

/// Frees a buffer previously allocated by [`ra_alloc`].
///
/// # Safety
/// `ptr` must be null or previously returned by [`ra_alloc`] with the exact same `len`.
#[no_mangle]
pub unsafe extern "C" fn ra_dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 8) {
        // SAFETY: `ptr` was allocated with `ra_alloc(len)` using the exact same layout.
        unsafe { dealloc(ptr, layout) };
    }
}

/// Initializes (or re-initializes) the active [`GameApp`] for `edition_id` (`0=ra2,1=roc,2=yr,3=mo`).
#[no_mangle]
pub extern "C" fn ra_init(edition_id: u32, width: u32, height: u32) {
    #[cfg(target_arch = "wasm32")]
    link_rng();
    let edition = parse_edition_u32(edition_id);
    let w = if width == 0 { DEFAULT_WIDTH } else { width };
    let h = if height == 0 { DEFAULT_HEIGHT } else { height };
    with_runtime(
        |rt| {
            rt.last_error.clear();
            rt.app = Some(GameApp::new(edition, w, h));
        },
        (),
    );
}

/// Dynamically resizes the active viewport & software framebuffer (`320..=1600` × `200..=1080`,
/// even-aligned) without resetting the live match.
#[no_mangle]
pub extern "C" fn ra_resize_viewport(width: u32, height: u32) {
    with_runtime(
        |rt| {
            rt.ensure_app().resize_viewport(width, height);
        },
        (),
    );
}

/// Hot-switches between the 4 editions (`0=ra2, 1=roc, 2=yr, 3=mo`), returning the active edition ID.
#[no_mangle]
pub extern "C" fn ra_switch_edition(edition_id: u32) -> u32 {
    let target = parse_edition_u32(edition_id);
    with_runtime(
        |rt| {
            rt.last_error.clear();
            let app = rt.ensure_app();
            app.switch_edition(target) as u32
        },
        0,
    )
}

/// Writes a file into the runtime user VFS overlay layer (`1 = ok`, `0 = error`).
#[no_mangle]
pub extern "C" fn ra_vfs_write(
    path_ptr: *const u8,
    path_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) -> u32 {
    let Some(path) = read_host_str(path_ptr, path_len) else {
        with_runtime(
            |rt| rt.last_error = String::from("invalid UTF-8 VFS path"),
            (),
        );
        return 0;
    };
    let Some(data) = read_host_bytes(data_ptr, data_len) else {
        with_runtime(
            |rt| rt.last_error = String::from("null VFS payload pointer"),
            (),
        );
        return 0;
    };
    with_runtime(
        |rt| {
            let res = rt.ensure_app().vfs_write(&path, &data);
            match res {
                Ok(()) => {
                    rt.last_error.clear();
                    1
                }
                Err(err) => {
                    rt.last_error = err;
                    0
                }
            }
        },
        0,
    )
}

/// Removes a file from the runtime user VFS overlay layer (`1 = removed`, `0 = absent`).
#[no_mangle]
pub extern "C" fn ra_vfs_unlink(path_ptr: *const u8, path_len: usize) -> u32 {
    let Some(path) = read_host_str(path_ptr, path_len) else {
        return 0;
    };
    with_runtime(|rt| u32::from(rt.ensure_app().vfs_unlink(&path)), 0)
}

/// Reloads INI rules, art, CSF labels, palette, and audio from mounted VFS layers.
/// Returns the active compiled techno count.
#[no_mangle]
pub extern "C" fn ra_vfs_reload_assets() -> u32 {
    with_runtime(|rt| rt.ensure_app().vfs_reload_assets(), 0)
}

/// Parses and mounts a fast `RA2PACK1` binary boot bundle into the `"edition-pack"` VFS layer.
/// Returns mounted file count (`0` on error, detail available in [`ra_last_error_ptr`]).
#[no_mangle]
pub extern "C" fn ra_vfs_mount_bundle(data_ptr: *const u8, data_len: usize) -> u32 {
    let Some(bytes) = read_host_bytes(data_ptr, data_len) else {
        with_runtime(
            |rt| rt.last_error = String::from("null RA2PACK1 bundle pointer"),
            (),
        );
        return 0;
    };
    with_runtime(
        |rt| match rt.ensure_app().mount_boot_bundle(&bytes) {
            Ok(count) => {
                rt.last_error.clear();
                count as u32
            }
            Err(err) => {
                rt.last_error = err;
                0
            }
        },
        0,
    )
}

/// Decodes a `60×48` (or native `.PCX`/`.SHP`) sidebar cameo icon for `id` into `RGBA8` bytes
/// and returns its pointer (or null when unavailable). Query [`ra_cameo_width`] & [`ra_cameo_height`].
#[no_mangle]
pub extern "C" fn ra_cameo_rgba_ptr(id_ptr: *const u8, id_len: usize) -> *const u8 {
    let Some(id) = read_host_str(id_ptr, id_len) else {
        return core::ptr::null();
    };
    with_runtime(
        |rt| match rt.ensure_app().cameo_rgba8(&id) {
            Some((_, _, rgba)) => rgba.as_ptr(),
            None => core::ptr::null(),
        },
        core::ptr::null(),
    )
}

/// Returns the width in pixels of the last decoded sidebar cameo buffer (`0` if unavailable).
#[no_mangle]
pub extern "C" fn ra_cameo_width() -> u32 {
    with_runtime(|rt| rt.ensure_app().cameo_dims().0, 0)
}

/// Returns the height in pixels of the last decoded sidebar cameo buffer (`0` if unavailable).
#[no_mangle]
pub extern "C" fn ra_cameo_height() -> u32 {
    with_runtime(|rt| rt.ensure_app().cameo_dims().1, 0)
}

/// Starts a playable Skirmish match (`遭遇战`) with the selected faction & map index.
#[no_mangle]
pub extern "C" fn ra_start_skirmish(faction_idx: u32, map_idx: u32) {
    with_runtime(
        |rt| {
            rt.last_error.clear();
            rt.ensure_app().start_skirmish(faction_idx, map_idx);
        },
        (),
    );
}

/// Starts a playable Campaign Mission (`闯关战役`) transpiled into Lua 5.4 triggers.
#[no_mangle]
pub extern "C" fn ra_start_campaign(mission_idx: u32) {
    with_runtime(
        |rt| {
            rt.last_error.clear();
            rt.ensure_app().start_campaign(mission_idx);
        },
        (),
    );
}

/// Handles pointer events (`kind: 0=Move,1=Down,2=Up,3=Wheel,4=RadarClick`).
#[no_mangle]
pub extern "C" fn ra_input_pointer(kind: u32, button: u32, x: i32, y: i32, mods: u32) {
    with_runtime(
        |rt| {
            rt.ensure_app().handle_pointer(kind, button, x, y, mods);
        },
        (),
    );
}

/// Handles keyboard events (`code`: VK/ASCII, `pressed`: 0/1, `mods`: 1=Shift,2=Ctrl,4=Alt).
#[no_mangle]
pub extern "C" fn ra_input_key(code: u32, pressed: u32, mods: u32) {
    with_runtime(
        |rt| {
            rt.ensure_app().handle_key(code, pressed != 0, mods);
        },
        (),
    );
}

/// Executes sidebar build, superweapon fire, and practice/debug utility commands.
#[no_mangle]
pub extern "C" fn ra_ui_command(cmd_kind: u32, arg0: u32, arg1: u32) -> u32 {
    with_runtime(
        |rt| rt.ensure_app().handle_ui_command(cmd_kind, arg0, arg1),
        0,
    )
}

/// Advances simulation by `steps` deterministic ticks and returns the new tick counter.
#[no_mangle]
pub extern "C" fn ra_tick(steps: u32) -> u32 {
    with_runtime(|rt| rt.ensure_app().tick(steps), 0)
}

/// Renders the current tactical battlefield + radar minimap + GPU sprite batch and returns
/// a pointer to the contiguous `width * height * 4` `RGBA8` framebuffer.
#[no_mangle]
pub extern "C" fn ra_render_rgba(alpha_q16: u32) -> *const u8 {
    with_runtime(
        |rt| {
            let alpha = (alpha_q16 & 0xFFFF) as u16;
            rt.ensure_app().render_frame_rgba8(alpha).as_ptr()
        },
        core::ptr::null(),
    )
}

/// Returns the byte length (`width * height * 4`) of the `RGBA8` framebuffer.
#[no_mangle]
pub extern "C" fn ra_framebuffer_len() -> u32 {
    with_runtime(
        |rt| rt.ensure_app().visuals.software.rgba8().len() as u32,
        0,
    )
}

/// Returns the active viewport width in pixels.
#[no_mangle]
pub extern "C" fn ra_canvas_width() -> u32 {
    with_runtime(|rt| rt.ensure_app().visuals.width, DEFAULT_WIDTH)
}

/// Returns the active viewport height in pixels.
#[no_mangle]
pub extern "C" fn ra_canvas_height() -> u32 {
    with_runtime(|rt| rt.ensure_app().visuals.height, DEFAULT_HEIGHT)
}

/// Returns a pointer to the contiguous 16-byte `SpriteInstance` array generated on the last frame.
#[no_mangle]
pub extern "C" fn ra_sprite_instances_ptr() -> *const u8 {
    with_runtime(
        |rt| rt.ensure_app().sprite_instances().as_ptr().cast::<u8>(),
        core::ptr::null(),
    )
}

/// Returns the number of `SpriteInstance` records in the latest rendered frame.
#[no_mangle]
pub extern "C" fn ra_sprite_instances_count() -> u32 {
    with_runtime(|rt| rt.ensure_app().sprite_instances().len() as u32, 0)
}

/// Returns a pointer to the latest `128×128×4` `RGBA8` isometric diamond radar minimap.
#[no_mangle]
pub extern "C" fn ra_radar_rgba_ptr() -> *const u8 {
    with_runtime(
        |rt| rt.ensure_app().radar_rgba8().as_ptr(),
        core::ptr::null(),
    )
}

/// Returns the radar minimap edge dimension in pixels (`128`).
#[no_mangle]
pub extern "C" fn ra_radar_size() -> u32 {
    with_runtime(|rt| u32::from(rt.ensure_app().visuals.radar.width()), 128)
}

/// Mixes `stereo_frames` of interleaved stereo `f32` PCM (`44_100 Hz`) and returns its pointer.
#[no_mangle]
pub extern "C" fn ra_audio_mix_f32(stereo_frames: u32) -> *const f32 {
    with_runtime(
        |rt| {
            rt.ensure_app()
                .mix_audio_f32(stereo_frames as usize)
                .as_ptr()
        },
        core::ptr::null(),
    )
}

/// Transactionally evaluates & hot-reloads a Lua 5.4 script at the tick boundary.
/// Returns `1` on success, `0` on syntax/runtime rollback (detail in [`ra_last_error_ptr`]).
#[no_mangle]
pub extern "C" fn ra_eval_lua_mod(
    name_ptr: *const u8,
    name_len: usize,
    code_ptr: *const u8,
    code_len: usize,
) -> u32 {
    let Some(name) = read_host_str(name_ptr, name_len) else {
        with_runtime(
            |rt| rt.last_error = String::from("invalid UTF-8 Lua module name"),
            (),
        );
        return 0;
    };
    let Some(code) = read_host_str(code_ptr, code_len) else {
        with_runtime(
            |rt| rt.last_error = String::from("invalid UTF-8 Lua source"),
            (),
        );
        return 0;
    };
    with_runtime(
        |rt| match rt.ensure_app().eval_lua_mod(&name, &code) {
            Ok(_) => {
                rt.last_error.clear();
                1
            }
            Err(err) => {
                rt.last_error = err;
                0
            }
        },
        0,
    )
}

/// Verifies and mounts a CAS `pack.json` (or inline base64 pack bundle) through all 4 security
/// layers (`ra-cas` + `PiccoloLuaPreflight`). Returns mounted asset count (`0` on rejection).
#[no_mangle]
pub extern "C" fn ra_mount_pack_json(json_ptr: *const u8, json_len: usize) -> u32 {
    let Some(bytes) = read_host_bytes(json_ptr, json_len) else {
        with_runtime(
            |rt| rt.last_error = String::from("null pack JSON pointer"),
            (),
        );
        return 0;
    };
    with_runtime(
        |rt| match rt.ensure_app().mount_pack_json(&bytes) {
            Ok(count) => {
                rt.last_error.clear();
                count as u32
            }
            Err(err) => {
                rt.last_error = err;
                0
            }
        },
        0,
    )
}

/// Returns a pointer to the cached UTF-8 HUD/engine state JSON snapshot.
#[no_mangle]
pub extern "C" fn ra_state_json_ptr() -> *const u8 {
    with_runtime(
        |rt| rt.ensure_app().state_json().as_ptr(),
        core::ptr::null(),
    )
}

/// Returns the byte length of the cached UTF-8 HUD/engine state JSON snapshot.
#[no_mangle]
pub extern "C" fn ra_state_json_len() -> u32 {
    with_runtime(|rt| rt.ensure_app().state_json().len() as u32, 0)
}

/// Returns a pointer to the cached UTF-8 searchable Tech-Tree Codex JSON.
#[no_mangle]
pub extern "C" fn ra_codex_json_ptr() -> *const u8 {
    with_runtime(
        |rt| rt.ensure_app().codex_json().as_ptr(),
        core::ptr::null(),
    )
}

/// Returns the byte length of the cached UTF-8 searchable Tech-Tree Codex JSON.
#[no_mangle]
pub extern "C" fn ra_codex_json_len() -> u32 {
    with_runtime(|rt| rt.ensure_app().codex_json().len() as u32, 0)
}

/// Returns a pointer to the 64-byte lowercase BLAKE3 hex digest of the active deterministic world.
#[no_mangle]
pub extern "C" fn ra_world_hash_hex_ptr() -> *const u8 {
    with_runtime(
        |rt| rt.ensure_app().world_hash_hex().as_ptr(),
        core::ptr::null(),
    )
}

/// Returns the byte length (`64`) of the world BLAKE3 hex digest.
#[no_mangle]
pub extern "C" fn ra_world_hash_hex_len() -> u32 {
    with_runtime(|rt| rt.ensure_app().world_hash_hex().len() as u32, 0)
}

/// Returns a pointer to the latest UTF-8 error message (empty when last call succeeded).
#[no_mangle]
pub extern "C" fn ra_last_error_ptr() -> *const u8 {
    with_runtime(|rt| rt.last_error.as_ptr(), core::ptr::null())
}

/// Returns the byte length of the latest UTF-8 error message.
#[no_mangle]
pub extern "C" fn ra_last_error_len() -> u32 {
    with_runtime(|rt| rt.last_error.len() as u32, 0)
}

/// Initializes multiplayer lockstep telemetry inside `GameApp` when entering a Relay room.
#[no_mangle]
pub extern "C" fn ra_online_begin(local_slot: u32, player_count: u32, rtt_ms: u32) -> u32 {
    with_runtime(
        |rt| {
            rt.ensure_app()
                .online_begin(local_slot as u8, player_count.clamp(1, 8) as u8, rtt_ms);
            1
        },
        0,
    )
}

/// Updates live RTT telemetry in `AdaptiveLockstepEngine` (switching `<=60ms` lockstep / `>60ms` 8t rollback).
#[no_mangle]
pub extern "C" fn ra_online_update_rtt(rtt_ms: u32) -> u32 {
    with_runtime(
        |rt| {
            rt.ensure_app().online_update_rtt(rtt_ms);
            1
        },
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_c_abi_lifecycle_and_zero_panic_smoke() {
        assert_eq!(ra_wasm_abi_version(), 100);
        ra_init(1, 320, 200);
        assert_eq!(ra_canvas_width(), 320);
        assert_eq!(ra_canvas_height(), 200);
        assert_eq!(ra_switch_edition(3), 3);

        ra_start_campaign(0);
        let tick = ra_tick(15);
        assert!(tick >= 15);

        let fb_ptr = ra_render_rgba(32_768);
        assert!(!fb_ptr.is_null());
        assert_eq!(ra_framebuffer_len(), 320 * 200 * 4);
        assert!(ra_sprite_instances_count() > 0);
        assert!(!ra_radar_rgba_ptr().is_null());
        assert_eq!(ra_radar_size(), 128);
        assert!(!ra_audio_mix_f32(128).is_null());

        assert!(ra_state_json_len() > 64);
        assert!(ra_codex_json_len() > 64);
        assert_eq!(ra_world_hash_hex_len(), 64);

        let alloc_ptr = ra_alloc(128);
        assert!(!alloc_ptr.is_null());
        // SAFETY: `alloc_ptr` was returned by `ra_alloc(128)` immediately above.
        unsafe { ra_dealloc(alloc_ptr, 128) };

        // Dynamic viewport resize must update dimensions & framebuffer without resetting tick!
        let tick_before_resize = ra_tick(0);
        ra_resize_viewport(1281, 721);
        assert_eq!(ra_canvas_width(), 1280);
        assert_eq!(ra_canvas_height(), 720);
        assert!(!ra_render_rgba(0).is_null());
        assert_eq!(ra_framebuffer_len(), 1280 * 720 * 4);
        assert_eq!(ra_tick(0), tick_before_resize);
    }

    #[test]
    fn wasm_c_abi_mounts_ra2pack1_bundle_and_decodes_cameo_rgba() {
        ra_init(0, 320, 200);
        // Build minimal RA2PACK1 bundle with Zstd-compressed 60x48 cameo SHP + cameo.pal.
        let mut pal = vec![0u8; 768];
        for i in 1..256usize {
            pal[i * 3] = 50;
            pal[i * 3 + 1] = 35;
            pal[i * 3 + 2] = 15;
        }
        let cameo_shp = ra_formats::ShpFile::build_synthetic(60, 48, 1);
        let cameo_zstd = ra_cas::compress_zstd_pure(&cameo_shp);

        let mut bundle = Vec::new();
        bundle.extend_from_slice(b"RA2PACK1");
        bundle.extend_from_slice(&2u32.to_le_bytes());
        for (name, codec, data) in [
            ("cameo.pal", 0u8, pal.as_slice()),
            ("gtnkicon.shp", 1u8, cameo_zstd.as_slice()),
        ] {
            bundle.extend_from_slice(&(name.len() as u16).to_le_bytes());
            bundle.extend_from_slice(name.as_bytes());
            bundle.push(codec);
            bundle.extend_from_slice(&(data.len() as u32).to_le_bytes());
            bundle.extend_from_slice(data);
        }

        let mounted = ra_vfs_mount_bundle(bundle.as_ptr(), bundle.len());
        assert_eq!(mounted, 2);

        let id = b"MTNK";
        let ptr = ra_cameo_rgba_ptr(id.as_ptr(), id.len());
        assert!(!ptr.is_null());
        assert_eq!(ra_cameo_width(), 60);
        assert_eq!(ra_cameo_height(), 48);

        let missing = b"NONEXISTENT_UNIT_999";
        assert!(ra_cameo_rgba_ptr(missing.as_ptr(), missing.len()).is_null());
        assert_eq!(ra_cameo_width(), 0);
        assert_eq!(ra_cameo_height(), 0);
    }
}
