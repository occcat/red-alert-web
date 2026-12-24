//! Deterministic zero-import `getrandom` shim for `wasm32-unknown-unknown`.
//!
//! Isolates the single required `extern "Rust"` custom-backend symbol so all
//! engine library crates enforce `#![forbid(unsafe_code)]` while compiling to
//! `wasm32-unknown-unknown` with zero `__wbindgen_*` imports and deterministic
//! hash/PRNG seeds.

#![no_std]

#[cfg(target_arch = "wasm32")]
mod shim {
    use core::sync::atomic::{AtomicU32, Ordering};

    static STATE: AtomicU32 = AtomicU32::new(0xA252_1999);

    fn fill_bytes(dest: &mut [u8]) {
        let mut s = STATE.load(Ordering::Relaxed);
        for b in dest.iter_mut() {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            *b = (s & 0xFF) as u8;
        }
        STATE.store(s, Ordering::Relaxed);
    }

    fn deterministic_fill_v02(dest: &mut [u8]) -> Result<(), getrandom::Error> {
        fill_bytes(dest);
        Ok(())
    }

    getrandom::register_custom_getrandom!(deterministic_fill_v02);

    #[no_mangle]
    pub unsafe extern "Rust" fn __getrandom_v03_custom(
        dest: *mut u8,
        len: usize,
    ) -> Result<(), getrandom_04::Error> {
        // SAFETY: `getrandom` 0.4 passes a valid exclusive writable buffer of `len` bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(dest, len) };
        fill_bytes(buf);
        Ok(())
    }
}

/// Marker function called by dependents so the linker retains `wasm32` custom
/// `getrandom` symbols.
#[inline(always)]
pub fn ensure_linked() {}
