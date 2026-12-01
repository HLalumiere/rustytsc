//! A file signed by Windows' own rdpsign.exe (2026-12-01, with a throwaway self-signed
//! certificate whose private key was deleted right after): its CR CR LF line endings,
//! its spaced base64 and its own scope order must all be read as mstsc reads them.

use rdpfile::sign::{check, Signature};
use rdpfile::RdpFile;

fn fixture() -> RdpFile {
    RdpFile::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rdpsign-exe.rdp")).expect("fixture")
}

#[test]
fn rdpsign_exe_output_parses() {
    let f = fixture();
    assert_eq!(f.get_str("full address"), Some("test-host.example"));
    assert_eq!(f.get_str("alternate full address"), Some("test-host.example"));
    assert_eq!(f.get_str("signscope"), Some("Full Address,Alternate Full Address,RedirectPrinters,RedirectClipboard,DrivesToRedirect"));
    assert!(rdpfile::sign::signed_parts(&f).expect("well-formed").is_some());
    // Written back unchanged, byte for byte.
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rdpsign-exe.rdp")).unwrap();
    assert_eq!(f.to_bytes(), bytes);
}

#[cfg(feature = "verify")]
#[test]
fn rdpsign_exe_signature_verifies_and_tampering_shows() {
    let f = fixture();
    match check(&f) {
        Signature::Valid { signer, trusted, .. } => {
            assert_eq!(signer, "rustytsc rdpsign test");
            assert!(!trusted);
        }
        other => panic!("{other:?}"),
    }
    let mut changed = f.clone();
    changed.set_int("redirectprinters", 1);
    assert!(matches!(check(&changed), Signature::Invalid(_)));
    let mut unscoped = f.clone();
    unscoped.set_int("screen mode id", 1);
    assert!(matches!(check(&unscoped), Signature::Valid { .. }));
}
