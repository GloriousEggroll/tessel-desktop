// libcups 2.4 (cups-libs/cups-devel ship cups.pc with plain `-lcups`). The FFI in
// src/ffi.rs is written by hand, so only the link line is needed here.
fn main() {
    println!("cargo:rustc-link-lib=cups");
    println!("cargo:rerun-if-changed=build.rs");
}
