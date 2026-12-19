//! Embed the FreeRDP library directory (freerdp-sys exports it as DEP_FREERDP3_LIBDIR)
//! as the binary's rpath. Without it the binary only finds the vendored FreeRDP under
//! `cargo run` (which sets the library path); run directly, it would load whatever
//! FreeRDP the system has. That one may be an older 3.x whose client layer ignores the
//! connect callbacks we install for 3.33, so the whole pre-connect setup would silently
//! not run. A dependency's `rustc-link-arg` doesn't reach dependents, hence this file.
//!
//! Packages ship the vendored libraries next to the binary instead
//! (`scripts/package.sh`): `RUSTYTSC_FREERDP_RPATH` (such as
//! `$ORIGIN/../lib/rustytsc`) replaces the build folder in the rpath.

fn main() {
    println!("cargo:rerun-if-env-changed=RUSTYTSC_FREERDP_RPATH");
    let dir = std::env::var("RUSTYTSC_FREERDP_RPATH").ok().filter(|d| !d.is_empty()).or_else(|| std::env::var("DEP_FREERDP3_LIBDIR").ok());
    if let Some(dir) = dir {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{dir}");
    }
}
