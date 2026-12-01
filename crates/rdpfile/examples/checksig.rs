//! Check an `.rdp` file's signature and print the result (needs `--features verify` for
//! a real check): `cargo run -p rdpfile --features verify --example checksig -- FILE.rdp`.

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: checksig FILE.rdp");
        std::process::exit(2);
    };
    let file = match rdpfile::RdpFile::read(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{path}: {e}");
            std::process::exit(1);
        }
    };
    let sig = rdpfile::sign::check(&file);
    println!("{sig:?}");
    println!("{}", rdpfile::trust::assess(&file));
    std::process::exit(if matches!(sig, rdpfile::sign::Signature::Invalid(_)) { 1 } else { 0 });
}
