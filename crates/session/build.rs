//! Embed the FreeRDP library directory (freerdp-sys exports it as DEP_FREERDP3_LIBDIR)
//! as the binary's rpath. Without it the binary only finds the vendored FreeRDP under
//! `cargo run` (which sets the library path); run directly, it would load whatever
//! FreeRDP the system has. That one may be an older 3.x whose client layer ignores the
//! connect callbacks we install for 3.33, so the whole pre-connect setup would silently
//! not run. A dependency's `rustc-link-arg` doesn't reach dependents, hence this file.

fn main() {
    if let Ok(dir) = std::env::var("DEP_FREERDP3_LIBDIR") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{dir}");
    }
}
