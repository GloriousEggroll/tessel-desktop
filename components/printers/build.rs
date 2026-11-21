// libcups 2.4 (cups-libs/cups-devel ship cups.pc with plain `-lcups`). The FFI in
// src/ffi.rs is written by hand, so only the link line is needed here. The
// status stream compiles the backend modules itself (it does not link the
// library, which holds the GTK UI), so it gets its own link line.
fn main() {
    println!("cargo:rustc-link-lib=cups");
    println!("cargo:rustc-link-arg-bin=tessel-printers-status=-lcups");
    println!("cargo:rerun-if-changed=build.rs");
}
