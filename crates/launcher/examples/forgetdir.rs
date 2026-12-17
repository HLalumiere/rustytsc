//! Remove a throwaway connections directory made for a test, and its key in the desktop
//! keyring (as the live test runner does): `forgetdir DATA_HOME`, the `XDG_DATA_HOME`
//! the test used. Never point it at your own.

fn main() {
    let Some(home) = std::env::args().nth(1) else {
        eprintln!("usage: forgetdir XDG_DATA_HOME");
        std::process::exit(2);
    };
    let file = std::path::Path::new(&home).join("rustytsc/connections.rtd");
    if let Ok(bytes) = std::fs::read(&file) {
        if let Ok((h, _)) = directory::format::parse_header(&bytes) {
            match directory::Secrets::clear(&directory::keyring::Keyring, &h.id) {
                Ok(_) => println!("forgot the keyring entry of {}", file.display()),
                Err(e) => eprintln!("the keyring entry of {}: {e}", file.display()),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}
