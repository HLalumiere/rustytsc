// Embed the vendored FreeRDP library directory as an rpath, so this crate's tests and
// examples run without LD_LIBRARY_PATH. freerdp-sys exports it as DEP_FREERDP3_LIBDIR.
// (A dependency's own `rustc-link-arg` doesn't reach dependents.) Binaries in the
// workspace do the same in their own build.rs.
//
// Also sets `freerdp_client_hooks` on FreeRDP 3.33 and later, where the client layer
// keeps the client's connect callbacks in rdpClientContext (see `install_callbacks`).
fn main() {
    println!("cargo::rustc-check-cfg=cfg(freerdp_client_hooks)");
    if let Ok(dir) = std::env::var("DEP_FREERDP3_LIBDIR") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    }
    let minor: u32 = std::env::var("DEP_FREERDP3_VERSION_MINOR").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    if minor >= 33 {
        println!("cargo:rustc-cfg=freerdp_client_hooks");
    }
}
