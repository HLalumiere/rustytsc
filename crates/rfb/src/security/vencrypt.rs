//! VeNCrypt (security type 19; the community specification, "VeNCrypt"): a second list
//! of types, of which the X509 and the TLS ones run the rest of the session inside TLS:
//! with the server's certificate, or with none (an anonymous key exchange, which keeps
//! the session from those who only listen, and says nothing of who the server is).
use super::{vnc, Ask, VENCRYPT, VNC_AUTHENTICATION};
use crate::error::{protocol, Error, Result};
use crate::handshake::{Options, Require};
use crate::stream::Stream;
use crate::wire::Wire;
use std::io::{Read, Write};

/// A name and a password, sent as they are.
pub const PLAIN: u32 = 256;
/// TLS without a certificate, then None, VNC authentication or Plain.
pub const TLS_NONE: u32 = 257;
pub const TLS_VNC: u32 = 258;
pub const TLS_PLAIN: u32 = 259;
/// TLS with the server's certificate, then None, VNC authentication or Plain.
pub const X509_NONE: u32 = 260;
pub const X509_VNC: u32 = 261;
pub const X509_PLAIN: u32 = 262;
pub const TLS_SASL: u32 = 263;
pub const X509_SASL: u32 = 264;

/// A type's name, for messages.
pub fn name(t: u32) -> String {
    let known = match t {
        1 => "None",
        2 => "VNC authentication",
        PLAIN => "Plain",
        TLS_NONE => "TLSNone",
        TLS_VNC => "TLSVnc",
        TLS_PLAIN => "TLSPlain",
        X509_NONE => "X509None",
        X509_VNC => "X509Vnc",
        X509_PLAIN => "X509Plain",
        TLS_SASL => "TLSSASL",
        X509_SASL => "X509SASL",
        _ => return format!("type {t}"),
    };
    format!("{known} ({t})")
}

/// The strongest of `offered` that we do and may use: TLS with a certificate first (a
/// name and a password, then a password, then nothing: inside TLS, a server that asks
/// for nothing is its own affair). Then TLS without one: a password proved rather than
/// sent (whoever stands in for the server gets no password from TLSVnc, and gets it
/// whole from TLSPlain), and no sign-in at all only where the settings allow one, since
/// nobody is checked on either side. Then what the plain types give.
fn choose(offered: &[u32], allow_none: bool, require: Require) -> Option<u32> {
    [X509_PLAIN, X509_VNC, X509_NONE, TLS_VNC, TLS_PLAIN, TLS_NONE, u32::from(VNC_AUTHENTICATION), u32::from(super::NONE)]
        .into_iter()
        .find(|t| offered.contains(t) && (!matches!(*t, 1 | TLS_NONE) || allow_none) && meets(*t, require))
}

/// Whether a type within gives what the settings ask for: TLS for an encrypted session,
/// and a certificate with it for a server that shows who it is.
fn meets(t: u32, require: Require) -> bool {
    match require {
        Require::Any => true,
        Require::Encrypted => matches!(t, X509_NONE | X509_VNC | X509_PLAIN | TLS_NONE | TLS_VNC | TLS_PLAIN),
        Require::Checked => matches!(t, X509_NONE | X509_VNC | X509_PLAIN),
    }
}

/// Why none of `offered` can be used.
fn none_usable<T>(offered: &[u32], allow_none: bool, require: Require) -> Result<T> {
    let why = offered
        .iter()
        .map(|&t| match t {
            1 | TLS_NONE if !allow_none => format!("{}, which this connection's settings don't allow", name(t)),
            1 | 2 if !meets(t, require) => format!("{}, {}", name(t), super::NOT_ENCRYPTED),
            TLS_NONE | TLS_VNC | TLS_PLAIN if !meets(t, require) => format!("{}, which doesn't show who the server is, as this connection's settings ask", name(t)),
            PLAIN => format!("{}, which would send the password as it is", name(t)),
            _ => format!("{}, which rustytsc doesn't do", name(t)),
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(Error::NoSecurity { offered: offered.to_vec(), why: format!("the server offers, in VeNCrypt, {why}") })
}

/// The exchange; returns the type within that was used. Its SecurityResult follows, on
/// the stream as this leaves it.
pub(crate) fn run<S: Read + Write>(wire: &mut Wire<Stream<S>>, opts: &Options, ask: &mut dyn Ask) -> Result<u32> {
    // The server's version, ours back (0.2: types of four bytes), and its word on it.
    let (major, minor) = (wire.u8("its VeNCrypt version")?, wire.u8("its VeNCrypt version")?);
    if (major, minor) < (0, 2) {
        return protocol(format!("VeNCrypt {major}.{minor}, older than the 0.2 we do"));
    }
    wire.send(&[0, 2])?;
    if wire.u8("its word on VeNCrypt 0.2")? != 0 {
        return protocol("it offered VeNCrypt 0.2 or later and then refused 0.2");
    }
    let count = wire.u8("its VeNCrypt types")?;
    if count == 0 {
        return protocol("a VeNCrypt list with no types in it");
    }
    let offered = (0..count).map(|_| wire.u32("its VeNCrypt types")).collect::<Result<Vec<_>>>()?;
    let Some(chosen) = choose(&offered, opts.allow_none, opts.require) else {
        return none_usable(&offered, opts.allow_none, opts.require);
    };
    let certificate = matches!(chosen, X509_NONE | X509_VNC | X509_PLAIN);
    let tls = certificate || matches!(chosen, TLS_NONE | TLS_VNC | TLS_PLAIN);
    // Before the type is taken: nothing of ours follows a "no".
    if !tls && !ask.unencrypted(VENCRYPT) || tls && !certificate && !ask.unchecked(VENCRYPT) {
        return Err(Error::Cancelled);
    }
    wire.send(&chosen.to_be_bytes())?;

    if tls {
        // One byte says the server is ready for TLS; then TLS, and all else inside it.
        match wire.u8("its word on starting TLS")? {
            1 => {}
            0 => return Err(Error::Tls("the server couldn't start it".into())),
            n => return protocol(format!("{n} where 1 starts TLS")),
        }
        if !certificate {
            wire.stream_mut().start_tls_unchecked()?;
        } else if let Some(certificate) = wire.stream_mut().start_tls(&opts.host, &opts.roots)? {
            if !ask.certificate(&certificate) {
                return Err(Error::Untrusted);
            }
        }
    }
    match chosen {
        X509_VNC | TLS_VNC | 2 => vnc::authenticate(wire, VENCRYPT, ask)?,
        // Plain: the two lengths, the name, the password.
        X509_PLAIN | TLS_PLAIN => {
            let credentials = ask.credentials(VENCRYPT, true).ok_or(Error::Cancelled)?;
            let name = credentials.username.as_deref().unwrap_or_default().as_bytes();
            let password = credentials.password.as_deref().unwrap_or_default().as_bytes();
            let mut m = zeroize::Zeroizing::new(Vec::with_capacity(8 + name.len() + password.len()));
            m.extend_from_slice(&(name.len() as u32).to_be_bytes());
            m.extend_from_slice(&(password.len() as u32).to_be_bytes());
            m.extend_from_slice(name);
            m.extend_from_slice(password);
            wire.send(&m)?;
        }
        _ => {}
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_with_a_certificate_comes_first() {
        assert_eq!(choose(&[2, 258, 261, 262, 260], false, Require::Any), Some(X509_PLAIN));
        assert_eq!(choose(&[2, 258, 261, 260], false, Require::Any), Some(X509_VNC));
        assert_eq!(choose(&[1, 2, 260], true, Require::Any), Some(X509_NONE));
        assert_eq!(choose(&[256, 263, 264], true, Require::Any), None);
    }

    #[test]
    fn tls_without_a_certificate_comes_before_no_tls() {
        // As TigerVNC offers it by itself: TLSVnc, and VNC authentication as it is.
        assert_eq!(choose(&[258, 2, 1], true, Require::Any), Some(TLS_VNC));
        // A password proved before one sent; a certificate before either.
        assert_eq!(choose(&[2, 259, 258, 257], true, Require::Any), Some(TLS_VNC));
        assert_eq!(choose(&[2, 259, 257], false, Require::Any), Some(TLS_PLAIN));
        assert_eq!(choose(&[259, 258, 260], false, Require::Any), Some(X509_NONE));
        // No sign-in at all, in TLS or not, is for the settings to allow.
        assert_eq!(choose(&[257, 2, 1], true, Require::Any), Some(TLS_NONE));
        assert_eq!(choose(&[257, 2, 1], false, Require::Any), Some(2));
        assert_eq!(choose(&[257, 1], false, Require::Any), None);
    }

    #[test]
    fn settings_that_ask_for_encryption_or_a_server_that_shows_who_it_is_narrow_the_choice() {
        // Encrypted: TLS, with a certificate or without; never the types without TLS.
        assert_eq!(choose(&[2, 1, 258], true, Require::Encrypted), Some(TLS_VNC));
        assert_eq!(choose(&[2, 1, 257], true, Require::Encrypted), Some(TLS_NONE));
        assert_eq!(choose(&[2, 1, 257], false, Require::Encrypted), None);
        assert_eq!(choose(&[2, 1], true, Require::Encrypted), None);
        // Checked: a certificate.
        assert_eq!(choose(&[2, 258, 259, 261], true, Require::Checked), Some(X509_VNC));
        assert_eq!(choose(&[2, 258, 259, 257], true, Require::Checked), None);
        match none_usable::<()>(&[2, 258, 256], true, Require::Checked) {
            Err(Error::NoSecurity { why, .. }) => assert_eq!(
                why,
                "the server offers, in VeNCrypt, VNC authentication (2), which doesn't encrypt the session, as this connection's settings ask; \
                 TLSVnc (258), which doesn't show who the server is, as this connection's settings ask; Plain (256), which would send the \
                 password as it is"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_stands_in_the_way_of_each_type_is_said() {
        match none_usable::<()>(&[1, 256, 257, 264, 999], false, Require::Any) {
            Err(Error::NoSecurity { offered, why }) => {
                assert_eq!(offered, [1, 256, 257, 264, 999]);
                assert_eq!(
                    why,
                    "the server offers, in VeNCrypt, None (1), which this connection's settings don't allow; Plain (256), \
                     which would send the password as it is; TLSNone (257), which this connection's settings don't allow; \
                     X509SASL (264), which rustytsc doesn't do; type 999, which rustytsc doesn't do"
                );
            }
            other => panic!("{other:?}"),
        }
    }
}
