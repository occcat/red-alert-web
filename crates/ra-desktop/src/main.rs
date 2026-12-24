//! 64-bit native desktop entrypoint for Red Alert Web.

#![forbid(unsafe_code)]

fn main() {
    println!(
        "Red Alert Web desktop shell v{}",
        ra_desktop::ENGINE_VERSION
    );
}
