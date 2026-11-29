// Embed the vendored FreeRDP library directory as an rpath, so this crate's tests and
// examples run without LD_LIBRARY_PATH. freerdp-sys exports it as DEP_FREERDP3_LIBDIR.
// (A dependency's own `rustc-link-arg` doesn't reach dependents.) Binaries in the
// workspace do the same in their own build.rs.
fn main() {
    if let Ok(dir) = std::env::var("DEP_FREERDP3_LIBDIR") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    }
}
