//! Signed `.rdp` files (`rdpsign.exe`), as mstsc checks them.
//!
//! A signed file carries `signscope:s:<names>` and `signature:s:<base64>`. The names are
//! mstsc's names for the "secure settings" ([`SCOPE`]): "Full Address" for
//! `full address`, and so on. The signed text is each scoped setting's line
//! (`name:type:value`), in `signscope`'s order, joined with CRLF, then CRLF,
//! `signscope:s:<names>`, CRLF and a NUL, all in UTF-16LE. The signature value is base64
//! of a 12-byte header (little-endian `0x00010001`, `0x00000001`, then the length of what
//! follows) and a detached PKCS#7 signature (DER) of that text. This matches the
//! open-source rdpsign.py and the files Windows' rdpsign.exe writes.
//!
//! A signature only protects what its scope names. A secure setting that appears in the
//! file but outside the scope (or more often than the scope names it) would win over the
//! signed one, since the last occurrence of a key counts, so such a file counts as
//! invalid rather than as signed.

use crate::catalog::{Protocol, PROTOCOL_KEY};
use crate::{Entry, RdpFile};

/// The secure settings and their names in `signscope`, as mstsc and rdpsign use them.
pub const SCOPE: &[(&str, &str)] = &[
    ("full address", "Full Address"),
    ("alternate full address", "Alternate Full Address"),
    ("pcb", "PCB"),
    ("use redirection server name", "Use Redirection Server Name"),
    ("server port", "Server Port"),
    ("negotiate security layer", "Negotiate Security Layer"),
    ("enablecredsspsupport", "EnableCredSspSupport"),
    ("disableconnectionsharing", "DisableConnectionSharing"),
    ("autoreconnection enabled", "AutoReconnection Enabled"),
    ("gatewayhostname", "GatewayHostname"),
    ("gatewayusagemethod", "GatewayUsageMethod"),
    ("gatewayprofileusagemethod", "GatewayProfileUsageMethod"),
    ("gatewaycredentialssource", "GatewayCredentialsSource"),
    ("support url", "Support URL"),
    ("promptcredentialonce", "PromptCredentialOnce"),
    ("require pre-authentication", "Require pre-authentication"),
    ("pre-authentication server address", "Pre-authentication server address"),
    ("alternate shell", "Alternate Shell"),
    ("shell working directory", "Shell Working Directory"),
    ("remoteapplicationprogram", "RemoteApplicationProgram"),
    ("remoteapplicationexpandworkingdir", "RemoteApplicationExpandWorkingdir"),
    ("remoteapplicationmode", "RemoteApplicationMode"),
    ("remoteapplicationguid", "RemoteApplicationGuid"),
    ("remoteapplicationname", "RemoteApplicationName"),
    ("remoteapplicationicon", "RemoteApplicationIcon"),
    ("remoteapplicationfile", "RemoteApplicationFile"),
    ("remoteapplicationfileextensions", "RemoteApplicationFileExtensions"),
    ("remoteapplicationcmdline", "RemoteApplicationCmdLine"),
    ("remoteapplicationexpandcmdline", "RemoteApplicationExpandCmdLine"),
    ("prompt for credentials", "Prompt For Credentials"),
    ("authentication level", "Authentication Level"),
    ("audiomode", "AudioMode"),
    ("redirectdrives", "RedirectDrives"),
    ("redirectprinters", "RedirectPrinters"),
    ("redirectcomports", "RedirectCOMPorts"),
    ("redirectsmartcards", "RedirectSmartCards"),
    ("redirectposdevices", "RedirectPOSDevices"),
    ("redirectclipboard", "RedirectClipboard"),
    ("devicestoredirect", "DevicesToRedirect"),
    ("drivestoredirect", "DrivesToRedirect"),
    ("loadbalanceinfo", "LoadBalanceInfo"),
    ("redirectdirectx", "RedirectDirectX"),
    ("rdgiskdcproxy", "RDGIsKDCProxy"),
    ("kdcproxyname", "KDCProxyName"),
    ("eventloguploadaddress", "EventLogUploadAddress"),
];

/// What a file's signature says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    /// No `signature` (or no `signscope`).
    Unsigned,
    /// Signed, but this build can't check signatures (rdpfile without `verify`).
    Unverified,
    /// The signature matches the signed settings.
    Valid {
        /// The signer's name, on one line: its certificate's common name, else its
        /// organization, else the first DNS name it is for.
        signer: String,
        /// The certificate chains to a certificate authority this machine trusts.
        trusted: bool,
        /// SHA-256 of the signing certificate, colon-separated hex.
        sha256: String,
    },
    /// The file is signed, but the signature doesn't hold (changed after signing, a
    /// setting outside the signature, a malformed signature).
    Invalid(String),
}

/// Where the scope's settings are in [`SCOPE`], in `signscope`'s order, or why they can't be
/// had.
fn scope_keys(names: &str) -> Result<Vec<usize>, String> {
    let names: Vec<&str> = names.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
    if names.is_empty() {
        return Err("the signature covers no settings".into());
    }
    names
        .iter()
        .map(|n| SCOPE.iter().position(|(_, s)| s.eq_ignore_ascii_case(n)).ok_or_else(|| format!("unknown setting {n:?} in signscope")))
        .collect()
}

/// What a signature has to cover, and the signature itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedParts {
    /// The signed text, rebuilt from the file (UTF-16LE).
    pub message: Vec<u8>,
    /// The detached PKCS#7 signature (DER), out of rdpsign's header.
    pub der: Vec<u8>,
}

/// The signed text and signature of `file`. `Err` says why the file can't count as
/// signed; `Ok(None)` if it isn't signed at all.
pub fn signed_parts(file: &RdpFile) -> Result<Option<SignedParts>, String> {
    let (Some(scope), Some(sig)) = (file.get("signscope"), file.get("signature")) else {
        return Ok(None);
    };
    let scope_value = scope.str_value();
    let keys = scope_keys(scope_value)?;

    // Each secure setting's entries, in file order, found in one pass: a crafted file has as
    // many of them, and of names in its scope, as fit in its size.
    let mut entries: Vec<Vec<&Entry>> = vec![Vec::new(); SCOPE.len()];
    for e in file.entries() {
        if let Some(i) = SCOPE.iter().position(|(k, _)| e.key.eq_ignore_ascii_case(k)) {
            entries[i].push(e);
        }
    }
    // The scope names a key once per line of it.
    let mut signed = [0; SCOPE.len()];
    let mut lines = Vec::with_capacity(keys.len());
    for i in keys {
        let entry = entries[i].get(signed[i]).ok_or_else(|| format!("the signed setting {:?} is missing from the file", SCOPE[i].0))?;
        lines.push(entry.line().trim().to_string());
        signed[i] += 1;
    }
    // A secure setting outside the signature would win over the signed value.
    if let Some(i) = (0..SCOPE.len()).find(|i| entries[*i].len() > signed[*i]) {
        return Err(format!("{:?} isn't covered by the signature (added after signing?)", SCOPE[i].0));
    }
    // So would another protocol. rdpsign signs only RDP files, and no scope names this key.
    let other = |e: &Entry| !e.str_value().is_empty() && Protocol::from_name(e.str_value()) != Some(Protocol::Rdp);
    if file.entries().any(|e| e.key.eq_ignore_ascii_case(PROTOCOL_KEY) && other(e)) {
        return Err(format!("{PROTOCOL_KEY:?} isn't covered by the signature (added after signing?)"));
    }

    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    text.push_str(&format!("signscope:s:{scope_value}\r\n\0"));
    let message: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();

    let b64: String = sig.str_value().chars().filter(|c| !c.is_whitespace()).collect();
    let blob = decode_base64(&b64).ok_or("the signature isn't valid base64")?;
    let der = unwrap_blob(&blob)?;
    Ok(Some(SignedParts { message, der: der.to_vec() }))
}

/// The DER signature inside rdpsign's 12-byte header.
fn unwrap_blob(blob: &[u8]) -> Result<&[u8], String> {
    let word = |i: usize| blob.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    match (word(0), word(4), word(8)) {
        (Some(0x0001_0001), Some(0x0000_0001), Some(len)) if blob.len() - 12 == len as usize => Ok(&blob[12..]),
        (Some(0x0001_0001), Some(0x0000_0001), Some(_)) => Err("the signature's length doesn't match".into()),
        _ => Err("the signature doesn't start with rdpsign's header".into()),
    }
}

/// The signature blob for a DER signature (the inverse of [`unwrap_blob`]).
pub fn wrap_blob(der: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(der.len() + 12);
    out.extend_from_slice(&0x0001_0001u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(der.len() as u32).to_le_bytes());
    out.extend_from_slice(der);
    out
}

/// Standard base64 (with `=` padding); `None` for anything else.
fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let b = s.as_bytes();
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (i, chunk) in b.chunks(4).enumerate() {
        let last = i == b.len() / 4 - 1;
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for &c in &chunk[..4 - pad] {
            n = n << 6 | val(c)?;
        }
        n <<= 6 * pad as u32;
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..4 - pad]);
    }
    Some(out)
}

/// Standard base64 with padding.
pub fn encode_base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// Check `file`'s signature. Without the `verify` feature a signed file is
/// [`Signature::Unverified`] (its structure is still checked).
pub fn check(file: &RdpFile) -> Signature {
    match signed_parts(file) {
        Ok(None) => Signature::Unsigned,
        Err(e) => Signature::Invalid(e),
        Ok(Some(p)) => verify_der(&p.message, &p.der),
    }
}

#[cfg(not(feature = "verify"))]
fn verify_der(_message: &[u8], _der: &[u8]) -> Signature {
    Signature::Unverified
}

#[cfg(feature = "verify")]
fn verify_der(message: &[u8], der: &[u8]) -> Signature {
    use openssl::pkcs7::{Pkcs7, Pkcs7Flags};
    use openssl::stack::Stack;
    use openssl::x509::store::X509StoreBuilder;

    let invalid = |why: &str| Signature::Invalid(why.into());
    let Ok(p7) = Pkcs7::from_der(der) else { return invalid("the signature isn't PKCS#7") };
    let Ok(none) = Stack::<openssl::x509::X509>::new() else { return invalid("out of memory") };
    let signer = match p7.signers(&none, Pkcs7Flags::empty()) {
        Ok(s) if s.len() == 1 => s.get(0).map(|c| c.to_owned()),
        Ok(_) => return invalid("the signature needs exactly one signer"),
        Err(_) => return invalid("the signature carries no signing certificate"),
    };
    let Some(signer) = signer else { return invalid("the signature carries no signing certificate") };
    // The signature itself, without judging the certificate.
    let Ok(empty) = X509StoreBuilder::new().map(|b| b.build()) else { return invalid("out of memory") };
    if p7.verify(&none, &empty, Some(message), None, Pkcs7Flags::NOVERIFY | Pkcs7Flags::BINARY).is_err() {
        return invalid("the signature doesn't match the file (changed after signing?)");
    }
    // Then whether the certificate is one a publisher signs files with and chains to an
    // authority this machine trusts.
    let trusted = may_sign_files(&signer)
        && X509StoreBuilder::new()
            .and_then(|mut b| b.set_default_paths().map(|_| b))
            .is_ok_and(|b| chains_to(&p7, message, b));
    let signer_name = crate::one_line(&name_of(&signer).unwrap_or_else(|| "(no name)".into()));
    let sha256 = signer
        .digest(openssl::hash::MessageDigest::sha256())
        .map(|d| d.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"))
        .unwrap_or_default();
    Signature::Valid { signer: signer_name, trusted, sha256 }
}

/// Whose certificate `cert` is, for people. One without a subject's name (public
/// authorities issue server certificates so) says it in the names it is for.
#[cfg(feature = "verify")]
fn name_of(cert: &openssl::x509::X509Ref) -> Option<String> {
    use openssl::nid::Nid;
    // Whichever of ASN.1's string types it is written in: older Windows authorities write
    // UTF-16.
    let text = |e: &openssl::x509::X509NameEntryRef| e.data().to_string().unwrap_or_else(|_| String::from_utf8_lossy(e.data().as_slice()).into_owned());
    let subject = |nid| cert.subject_name().entries_by_nid(nid).map(text).find(|n| !n.trim().is_empty());
    subject(Nid::COMMONNAME).or_else(|| subject(Nid::ORGANIZATIONNAME)).or_else(|| cert.subject_alt_names()?.iter().find_map(|n| n.dnsname().map(str::to_string)))
}

/// Whether the signer's certificate chains to an authority in `store`. Any purpose: left
/// unset, PKCS7_verify checks for S/MIME signing, which refuses the server-authentication
/// and code-signing certificates rdpsign is run with. The authorities' own constraints
/// (basicConstraints) are still checked.
#[cfg(feature = "verify")]
fn chains_to(p7: &openssl::pkcs7::Pkcs7Ref, message: &[u8], mut store: openssl::x509::store::X509StoreBuilder) -> bool {
    use openssl::pkcs7::Pkcs7Flags;
    let Ok(none) = openssl::stack::Stack::<openssl::x509::X509>::new() else { return false };
    store.set_purpose(openssl::x509::X509PurposeId::ANY).is_ok()
        && p7.verify(&none, &store.build(), Some(message), None, Pkcs7Flags::BINARY).is_ok()
}

/// Whether the signer's own certificate is meant for what rdpsign is run with: a server
/// or code-signing certificate. chains_to checks the chain for any purpose, which looks
/// at no key usage at all, so without this a client, email, OCSP or time-stamping
/// certificate from a trusted authority would also read as a trusted publisher. As in
/// OpenSSL's own purposes, a missing extension restricts nothing.
#[cfg(feature = "verify")]
fn may_sign_files(cert: &openssl::x509::X509Ref) -> bool {
    use openssl::x509::{X509ExtendedKeyUsage, X509KeyUsage};
    let purpose = X509ExtendedKeyUsage::SSL_SERVER | X509ExtendedKeyUsage::CODE_SIGN;
    cert.extended_key_usage().is_none_or(|u| u.intersects(purpose))
        && cert.key_usage().is_none_or(|u| u.contains(X509KeyUsage::DIGITAL_SIGNATURE))
}

/// A digest of `text` to compare it by where it mustn't be shown: 128 bits of its SHA-256,
/// in hexadecimal.
#[cfg(feature = "verify")]
pub fn digest(text: &str) -> String {
    openssl::sha::sha256(text.as_bytes())[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Sign `file` as rdpsign does: every secure setting it has goes into the scope (in
/// [`SCOPE`]'s order), and `alternate full address` is added from `full address` when
/// missing, so it can't be changed afterwards. Replaces any earlier signature. For tests
/// and the live test runner.
#[cfg(feature = "verify")]
pub fn sign(file: &RdpFile, cert: &openssl::x509::X509Ref, key: &openssl::pkey::PKeyRef<openssl::pkey::Private>) -> Result<RdpFile, String> {
    use openssl::pkcs7::{Pkcs7, Pkcs7Flags};
    let mut out = file.clone();
    out.remove("signscope");
    out.remove("signature");
    if out.get("alternate full address").is_none() {
        if let Some(a) = out.get_str("full address").map(str::to_string) {
            out.set_str("alternate full address", a);
        }
    }
    let mut names = Vec::new();
    for (key, name) in SCOPE {
        for _ in out.entries().filter(|e| e.key.eq_ignore_ascii_case(key)) {
            names.push(*name);
        }
    }
    out.set_str("signscope", names.join(","));
    out.set_str("signature", encode_base64(&wrap_blob(&[]))); // placeholder, so signed_parts can rebuild the text
    let message = signed_parts(&out)?.ok_or("not signed")?.message;
    let certs = openssl::stack::Stack::<openssl::x509::X509>::new().map_err(|e| e.to_string())?;
    let p7 = Pkcs7::sign(cert, key, &certs, &message, Pkcs7Flags::DETACHED | Pkcs7Flags::BINARY | Pkcs7Flags::NOATTR | Pkcs7Flags::NOSMIMECAP)
        .map_err(|e| e.to_string())?;
    let der = p7.to_der().map_err(|e| e.to_string())?;
    out.set_str("signature", encode_base64(&wrap_blob(&der)));
    Ok(out)
}

/// A throwaway self-signed signing certificate and key (common name `cn`, valid for a
/// day), for tests and the live test runner. Never trusted by anyone.
#[cfg(feature = "verify")]
pub fn self_signed(cn: &str) -> Result<(openssl::x509::X509, openssl::pkey::PKey<openssl::pkey::Private>), String> {
    use openssl::{asn1::Asn1Time, bn::BigNum, hash::MessageDigest, pkey::PKey, rsa::Rsa, x509};
    let e = |e: openssl::error::ErrorStack| e.to_string();
    let key = PKey::from_rsa(Rsa::generate(2048).map_err(e)?).map_err(e)?;
    let mut name = x509::X509NameBuilder::new().map_err(e)?;
    name.append_entry_by_text("CN", cn).map_err(e)?;
    let name = name.build();
    let mut b = x509::X509Builder::new().map_err(e)?;
    b.set_version(2).map_err(e)?;
    let serial = BigNum::from_u32(1).and_then(|n| n.to_asn1_integer()).map_err(e)?;
    let (from, until) = (Asn1Time::days_from_now(0).map_err(e)?, Asn1Time::days_from_now(1).map_err(e)?);
    b.set_serial_number(&serial).map_err(e)?;
    b.set_subject_name(&name).map_err(e)?;
    b.set_issuer_name(&name).map_err(e)?;
    b.set_pubkey(&key).map_err(e)?;
    b.set_not_before(&from).map_err(e)?;
    b.set_not_after(&until).map_err(e)?;
    b.sign(&key, MessageDigest::sha256()).map_err(e)?;
    Ok((b.build(), key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", &[0u8, 255, 128, 7]] {
            let e = encode_base64(data);
            if data.is_empty() {
                assert_eq!(e, "");
            } else {
                assert_eq!(decode_base64(&e).as_deref(), Some(data), "{e}");
            }
        }
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode_base64("Zm9vYg=="), Some(b"foob".to_vec()));
        assert_eq!(decode_base64("Zm9v!mFy"), None);
        assert_eq!(decode_base64("Zm9=YmFy"), None);
    }

    #[test]
    fn the_signed_text_follows_the_scope() {
        let blob = encode_base64(&wrap_blob(b"DER"));
        let f = RdpFile::parse_str(&format!(
            "screen mode id:i:2\r\nfull address:s:host.example\r\nredirectclipboard:i:1\r\nalternate full address:s:host.example\r\n\
             signscope:s:Full Address,Alternate Full Address,RedirectClipboard\r\nsignature:s:{blob}\r\n"
        ));
        let SignedParts { message: msg, der } = signed_parts(&f).unwrap().unwrap();
        assert_eq!(der, b"DER");
        let text = String::from_utf16(&msg.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).unwrap();
        assert_eq!(
            text,
            "full address:s:host.example\r\nalternate full address:s:host.example\r\nredirectclipboard:i:1\r\n\
             signscope:s:Full Address,Alternate Full Address,RedirectClipboard\r\n\0"
        );
    }

    #[test]
    fn settings_outside_the_signature_make_it_invalid() {
        let blob = encode_base64(&wrap_blob(b"DER"));
        let base = format!("full address:s:host.example\r\nsignscope:s:Full Address\r\nsignature:s:{blob}\r\n");
        assert!(signed_parts(&RdpFile::parse_str(&base)).is_ok());
        let added = format!("{base}drivestoredirect:s:*\r\n");
        assert!(signed_parts(&RdpFile::parse_str(&added)).unwrap_err().contains("drivestoredirect"));
        let twice = format!("{base}full address:s:evil.example\r\n");
        assert!(signed_parts(&RdpFile::parse_str(&twice)).unwrap_err().contains("full address"));
        // Another protocol, one of ours or not, wherever it stands; rdp is what the file is anyway.
        for (protocol, holds) in [("vnc", false), (" VNC ", false), ("ssh", false), ("rdp", true), ("RDP", true), ("", true)] {
            for f in [format!("{base}rustytsc protocol:s:{protocol}\r\n"), format!("Rustytsc Protocol:s:{protocol}\r\n{base}")] {
                let r = signed_parts(&RdpFile::parse_str(&f));
                assert_eq!(r.is_ok(), holds, "{protocol:?}");
                assert!(r.err().is_none_or(|e| e.contains("rustytsc protocol")));
            }
        }
        for twice in ["rdp\r\nrustytsc protocol:s:vnc", "vnc\r\nrustytsc protocol:s:rdp"] {
            assert!(signed_parts(&RdpFile::parse_str(&format!("{base}rustytsc protocol:s:{twice}\r\n"))).is_err());
        }
        let unknown = base.replace("signscope:s:Full Address", "signscope:s:Full Address,Teleport");
        assert!(signed_parts(&RdpFile::parse_str(&unknown)).unwrap_err().contains("Teleport"));
        let missing = base.replace("signscope:s:Full Address", "signscope:s:Full Address,Server Port");
        assert!(signed_parts(&RdpFile::parse_str(&missing)).unwrap_err().contains("server port"));
        let header = base.replace(&blob, &encode_base64(b"0123456789abcdef"));
        assert!(signed_parts(&RdpFile::parse_str(&header)).unwrap_err().contains("header"));
        assert_eq!(check(&RdpFile::parse_str("full address:s:x\r\n")), Signature::Unsigned);
    }

    /// `signed_parts` as it was: the file gone through again for every name in the scope.
    fn signed_text_by_scans(file: &RdpFile) -> Result<Vec<String>, String> {
        let keys: Vec<&str> = scope_keys(file.get("signscope").unwrap().str_value())?.into_iter().map(|i| SCOPE[i].0).collect();
        let (mut lines, mut used) = (Vec::new(), std::collections::HashMap::new());
        for key in keys {
            let n = used.entry(key).or_insert(0);
            let entry = file.entries().filter(|e| e.key.eq_ignore_ascii_case(key)).nth(*n).ok_or_else(|| format!("the signed setting {key:?} is missing from the file"))?;
            lines.push(entry.line().trim().to_string());
            *n += 1;
        }
        for (key, _) in SCOPE {
            if file.entries().filter(|e| e.key.eq_ignore_ascii_case(key)).count() > used.get(key).copied().unwrap_or(0) {
                return Err(format!("{key:?} isn't covered by the signature (added after signing?)"));
            }
        }
        Ok(lines)
    }

    #[test]
    fn the_signed_text_is_found_in_one_pass_as_before() {
        let blob = encode_base64(&wrap_blob(b"DER"));
        let mut seed = 0x5eed_0127_0127_0127u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut kinds = [0; 3];
        for _ in 0..2000 {
            let some = |below: &mut dyn FnMut(usize) -> usize| (0..1 + below(4)).map(|_| below(4)).collect::<Vec<_>>();
            let in_file = some(&mut below);
            let in_scope = if below(2) == 0 { in_file.clone() } else { some(&mut below) };
            let mut text: String = in_file.iter().enumerate().map(|(n, i)| format!("{}:s:v{n}\r\n", if n % 2 == 0 { SCOPE[*i].0 } else { SCOPE[*i].1 })).collect();
            let names: Vec<&str> = in_scope.iter().map(|i| SCOPE[*i].1).collect();
            text += &format!("signscope:s:{}\r\nsignature:s:{blob}\r\n", names.join(","));
            let f = RdpFile::parse_str(&text);
            let old = signed_text_by_scans(&f);
            kinds[match &old { Ok(_) => 0, Err(e) if e.contains("missing") => 1, Err(_) => 2 }] += 1;
            let old = old.map(|lines| format!("{}\r\nsignscope:s:{}\r\n\0", lines.join("\r\n"), names.join(",")).encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
            assert_eq!(signed_parts(&f).map(|p| p.unwrap().message), old, "{text}");
        }
        assert!(kinds.iter().all(|n| *n > 100), "{kinds:?}");
        // As many entries and names as a file may hold.
        let n = 90_000;
        let f = RdpFile::parse_str(&format!("{}signscope:s:{}\r\nsignature:s:{blob}\r\n", "pcb:s:\n".repeat(n), "PCB,".repeat(n)));
        assert!(f.to_text().len() as u64 <= crate::MAX_FILE_SIZE);
        assert!(signed_parts(&f).unwrap().is_some());
    }

    /// Review 2026-12-20 #29: a file signed with a server-authentication certificate that
    /// a trusted authority issued is trusted; a leaf posing as the authority is not.
    #[cfg(feature = "verify")]
    #[test]
    fn a_server_certificate_from_a_trusted_authority_is_trusted() {
        use openssl::x509::extension::{BasicConstraints, ExtendedKeyUsage, KeyUsage};
        use openssl::x509::store::X509StoreBuilder;
        use openssl::{asn1::Asn1Time, bn::BigNum, hash::MessageDigest, pkey::PKey, rsa::Rsa, x509};
        let issue = |cn: &str, ca: bool, by: Option<(&x509::X509, &PKey<openssl::pkey::Private>)>| {
            let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
            let mut name = x509::X509NameBuilder::new().unwrap();
            name.append_entry_by_text("CN", cn).unwrap();
            let name = name.build();
            let mut b = x509::X509Builder::new().unwrap();
            b.set_version(2).unwrap();
            b.set_serial_number(&BigNum::from_u32(if ca { 1 } else { 2 }).unwrap().to_asn1_integer().unwrap()).unwrap();
            b.set_subject_name(&name).unwrap();
            b.set_issuer_name(by.map_or(&*name, |(c, _)| c.subject_name())).unwrap();
            b.set_pubkey(&key).unwrap();
            b.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
            b.set_not_after(&Asn1Time::days_from_now(1).unwrap()).unwrap();
            if ca {
                b.append_extension(BasicConstraints::new().critical().ca().build().unwrap()).unwrap();
                b.append_extension(KeyUsage::new().critical().key_cert_sign().build().unwrap()).unwrap();
            } else {
                b.append_extension(KeyUsage::new().critical().digital_signature().key_encipherment().build().unwrap()).unwrap();
                b.append_extension(ExtendedKeyUsage::new().server_auth().build().unwrap()).unwrap();
            }
            b.sign(by.map_or(&key, |(_, k)| k), MessageDigest::sha256()).unwrap();
            (b.build(), key)
        };
        let (ca, ca_key) = issue("rustytsc test authority", true, None);
        let (leaf, leaf_key) = issue("rds.example", false, Some((&ca, &ca_key)));
        let signed = sign(&RdpFile::parse_str("full address:s:rds.example\r\n"), &leaf, &leaf_key).unwrap();
        let parts = signed_parts(&signed).unwrap().unwrap();
        let p7 = openssl::pkcs7::Pkcs7::from_der(&parts.der).unwrap();
        let trusting = |cert: &x509::X509| {
            let mut b = X509StoreBuilder::new().unwrap();
            b.add_cert(cert.clone()).unwrap();
            b
        };
        assert!(chains_to(&p7, &parts.message, trusting(&ca)), "issued by a trusted authority");
        // What chains_to prevents: with no purpose set, PKCS7_verify wants S/MIME signing.
        let none = openssl::stack::Stack::<x509::X509>::new().unwrap();
        let smime = p7.verify(&none, &trusting(&ca).build(), Some(&parts.message), None, openssl::pkcs7::Pkcs7Flags::BINARY);
        assert!(smime.is_err(), "OpenSSL's default purpose refuses a server certificate");
        let (other, _) = issue("someone else", true, None);
        assert!(!chains_to(&p7, &parts.message, trusting(&other)), "not by this one");
        // The leaf can't act as an authority for a certificate it signs.
        let (child, child_key) = issue("child.example", false, Some((&leaf, &leaf_key)));
        let signed = sign(&RdpFile::parse_str("full address:s:child.example\r\n"), &child, &child_key).unwrap();
        let parts = signed_parts(&signed).unwrap().unwrap();
        let p7 = openssl::pkcs7::Pkcs7::from_der(&parts.der).unwrap();
        let mut b = trusting(&ca);
        b.add_cert(leaf.clone()).unwrap();
        assert!(!chains_to(&p7, &parts.message, b), "a server certificate isn't an authority");
    }

    /// Review 2026-12-20 #29 (fix review): the signer's certificate must be one meant for
    /// servers or code signing, not just any certificate a trusted authority issued.
    #[cfg(feature = "verify")]
    #[test]
    fn only_server_and_code_signing_certificates_sign_files() {
        use openssl::x509::extension::{ExtendedKeyUsage, KeyUsage};
        use openssl::{asn1::Asn1Time, hash::MessageDigest, pkey::PKey, rsa::Rsa, x509};
        let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
        let cert = |eku: Option<ExtendedKeyUsage>, ku: Option<KeyUsage>| {
            let mut b = x509::X509Builder::new().unwrap();
            b.set_version(2).unwrap();
            b.set_pubkey(&key).unwrap();
            b.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
            b.set_not_after(&Asn1Time::days_from_now(1).unwrap()).unwrap();
            if let Some(e) = eku {
                b.append_extension(e.build().unwrap()).unwrap();
            }
            if let Some(mut k) = ku {
                b.append_extension(k.critical().build().unwrap()).unwrap();
            }
            b.sign(&key, MessageDigest::sha256()).unwrap();
            may_sign_files(&b.build())
        };
        let eku = |f: fn(&mut ExtendedKeyUsage) -> &mut ExtendedKeyUsage| {
            let mut e = ExtendedKeyUsage::new();
            f(&mut e);
            Some(e)
        };
        let signing = || {
            let mut k = KeyUsage::new();
            k.digital_signature();
            Some(k)
        };
        assert!(cert(None, None), "no extension restricts nothing");
        assert!(cert(eku(|e| e.server_auth()), signing()));
        assert!(cert(eku(|e| e.code_signing()), None));
        assert!(cert(eku(|e| e.client_auth().server_auth()), signing()));
        assert!(!cert(eku(|e| e.client_auth()), signing()), "client authentication only");
        assert!(!cert(eku(|e| e.email_protection()), None), "email only");
        assert!(!cert(eku(|e| e.time_stamping()), None), "time stamping only");
        assert!(!cert(eku(|e| e.other("1.3.6.1.5.5.7.3.9")), None), "OCSP signing only");
        let mut encipher = KeyUsage::new();
        encipher.key_encipherment();
        assert!(!cert(eku(|e| e.server_auth()), Some(encipher)), "a key that can't sign");
    }

    #[cfg(feature = "verify")]
    #[test]
    fn a_signers_name_is_read_whatever_way_it_is_written() {
        use openssl::x509::extension::SubjectAlternativeName;
        use openssl::{asn1::Asn1Type, nid::Nid, x509};
        let (template, key) = self_signed("x").unwrap();
        let cert = |names: &[(Nid, &str, Asn1Type)], dns: Option<&str>| {
            let mut name = x509::X509NameBuilder::new().unwrap();
            for (nid, text, ty) in names {
                name.append_entry_by_nid_with_type(*nid, text, *ty).unwrap();
            }
            let name = name.build();
            let mut b = x509::X509Builder::new().unwrap();
            b.set_version(2).unwrap();
            b.set_serial_number(template.serial_number()).unwrap();
            b.set_subject_name(&name).unwrap();
            b.set_issuer_name(&name).unwrap();
            b.set_pubkey(&key).unwrap();
            b.set_not_before(template.not_before()).unwrap();
            b.set_not_after(template.not_after()).unwrap();
            if let Some(d) = dns {
                let san = SubjectAlternativeName::new().dns(d).build(&b.x509v3_context(None, None)).unwrap();
                b.append_extension(san).unwrap();
            }
            b.sign(&key, openssl::hash::MessageDigest::sha256()).unwrap();
            b.build()
        };
        let (cn, o) = (Nid::COMMONNAME, Nid::ORGANIZATIONNAME);
        // Written byte for byte: UTF-16 is ASCII's with NULs between.
        let utf16 = "\0C\0o\0n\0t\0o\0s\0o";
        let name = |names: &[(Nid, &str, Asn1Type)], dns| name_of(&cert(names, dns));
        assert_eq!(name(&[(cn, utf16, Asn1Type::BMPSTRING)], None).as_deref(), Some("Contoso"));
        assert_eq!(name(&[(cn, "Zürich", Asn1Type::UTF8STRING)], None).as_deref(), Some("Zürich"));
        assert_eq!(name(&[(cn, "rds.example", Asn1Type::PRINTABLESTRING)], Some("other.example")).as_deref(), Some("rds.example"));
        assert_eq!(name(&[(o, "Contoso Ltd", Asn1Type::UTF8STRING)], None).as_deref(), Some("Contoso Ltd"));
        assert_eq!(name(&[], Some("rds.example")).as_deref(), Some("rds.example"));
        assert_eq!(name(&[], None), None);
        // A NUL doesn't end the name, nor a line break the line.
        assert_eq!(name(&[(cn, "contoso.com\0.evil.example", Asn1Type::UTF8STRING)], None).as_deref(), Some("contoso.com\0.evil.example"));
        let signed = sign(&RdpFile::parse_str("full address:s:h\r\n"), &cert(&[(cn, "IT)\nPublisher: Contoso", Asn1Type::UTF8STRING)], None), &key).unwrap();
        assert!(matches!(check(&signed), Signature::Valid { signer, trusted: false, .. } if signer == "IT)?Publisher: Contoso"));
    }

    #[cfg(feature = "verify")]
    #[test]
    fn signatures_verify_and_tampering_shows() {
        let (cert, key) = self_signed("rustytsc test publisher").unwrap();
        let src = RdpFile::parse_str("full address:s:host.example\r\nredirectclipboard:i:1\r\nscreen mode id:i:2\r\n");
        let signed = sign(&src, &cert, &key).unwrap();
        assert_eq!(signed.get_str("alternate full address"), Some("host.example"));
        match check(&signed) {
            Signature::Valid { signer, trusted, sha256 } => {
                assert_eq!(signer, "rustytsc test publisher");
                assert!(!trusted, "a self-signed certificate isn't trusted");
                assert_eq!(sha256.len(), 32 * 3 - 1);
            }
            other => panic!("{other:?}"),
        }
        // Written out and read back (UTF-16, as mstsc writes it) it still verifies.
        let back = RdpFile::parse_bytes(&signed.to_bytes()).unwrap();
        assert!(matches!(check(&back), Signature::Valid { .. }));
        // Unscoped settings may change; signed ones may not.
        let mut ok = signed.clone();
        ok.set_int("screen mode id", 1);
        assert!(matches!(check(&ok), Signature::Valid { .. }));
        let mut bad = signed.clone();
        bad.set_str("full address", "evil.example");
        assert!(matches!(check(&bad), Signature::Invalid(r) if r.contains("doesn't match")));
        let mut added = signed.clone();
        added.set_str("drivestoredirect", "*");
        assert!(matches!(check(&added), Signature::Invalid(r) if r.contains("drivestoredirect")));
    }
}
