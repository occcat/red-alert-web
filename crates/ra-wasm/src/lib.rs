//! Pure-Rust `wasm32-unknown-unknown` cdylib FFI boundary.
//!
//! Zero Emscripten and zero `wasm-bindgen`; exports minimal C-ABI entrypoints
//! consumed by `web/ra_loader.js` and headless Node QA shims.

#[cfg(target_arch = "wasm32")]
fn link_rng() {
    ra_wasm_rng::ensure_linked();
}

/// Returns the major*10000 + minor*100 + patch ABI version for early boot checks.
#[no_mangle]
pub extern "C" fn ra_wasm_abi_version() -> u32 {
    #[cfg(target_arch = "wasm32")]
    link_rng();
    100
}
