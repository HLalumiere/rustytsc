//! Certificates and servers for the tests of what uses this crate.

/// A TLS server's certificate and key, made for the test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The certificate, DER.
    pub certificate: Vec<u8>,
    /// Its key, DER (PKCS #8).
    pub key: Vec<u8>,
}

impl Identity {
    /// A certificate for `name` (as subject and as DNS name), signed by `issuer`, or by
    /// itself. `authority`: it may sign others.
    pub fn make(name: &str, issuer: Option<&Identity>, authority: bool) -> Self {
        use openssl::x509::extension::{BasicConstraints, SubjectAlternativeName};
        let group = openssl::ec::EcGroup::from_curve_name(openssl::nid::Nid::X9_62_PRIME256V1).expect("P-256");
        let key = openssl::pkey::PKey::from_ec_key(openssl::ec::EcKey::generate(&group).expect("a key")).expect("a key");
        let mut subject = openssl::x509::X509NameBuilder::new().expect("a name");
        subject.append_entry_by_text("CN", name).expect("a name");
        let subject = subject.build();
        let signer = issuer.map(|i| {
            let certificate = openssl::x509::X509::from_der(&i.certificate).expect("the issuer's certificate");
            (certificate, openssl::pkey::PKey::private_key_from_der(&i.key).expect("the issuer's key"))
        });
        let mut b = openssl::x509::X509::builder().expect("a certificate");
        b.set_version(2).expect("version 3");
        let mut serial = openssl::bn::BigNum::new().expect("a serial number");
        serial.rand(64, openssl::bn::MsbOption::MAYBE_ZERO, false).expect("a serial number");
        b.set_serial_number(&serial.to_asn1_integer().expect("a serial number")).expect("a serial number");
        b.set_subject_name(&subject).expect("the subject");
        b.set_issuer_name(signer.as_ref().map_or(&subject, |s| s.0.subject_name())).expect("the issuer");
        b.set_not_before(&openssl::asn1::Asn1Time::days_from_now(0).expect("today")).expect("today");
        b.set_not_after(&openssl::asn1::Asn1Time::days_from_now(2).expect("in two days")).expect("in two days");
        b.set_pubkey(&key).expect("the key");
        if authority {
            b.append_extension(BasicConstraints::new().critical().ca().build().expect("an authority")).expect("an authority");
        } else {
            let names = SubjectAlternativeName::new().dns(name).build(&b.x509v3_context(None, None)).expect("the DNS name");
            b.append_extension(names).expect("the DNS name");
        }
        b.sign(signer.as_ref().map_or(&key, |s| &s.1), openssl::hash::MessageDigest::sha256()).expect("the signature");
        Self { certificate: b.build().to_der().expect("DER"), key: key.private_key_to_pkcs8().expect("DER") }
    }

    /// The certificate, PEM.
    pub fn pem(&self) -> Vec<u8> {
        openssl::x509::X509::from_der(&self.certificate).and_then(|c| c.to_pem()).expect("PEM")
    }

    /// A certificate for `name` that only its own key vouches for.
    pub fn self_signed(name: &str) -> Self {
        Self::make(name, None, false)
    }

    /// A certificate for `name`, and the authority that signed it (whose certificate a
    /// client lists among its roots to trust the first).
    pub fn with_authority(name: &str) -> (Self, Self) {
        let authority = Self::make("the test's certificate authority", None, true);
        (Self::make(name, Some(&authority), false), authority)
    }

    /// A server that shows this certificate.
    pub fn acceptor(&self) -> openssl::ssl::SslAcceptor {
        self.acceptor_with(&[])
    }

    /// The same, sending the certificates of `chain` with its own.
    pub fn acceptor_with(&self, chain: &[&Identity]) -> openssl::ssl::SslAcceptor {
        use openssl::ssl::{SslAcceptor, SslMethod};
        let mut b = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).expect("a TLS server");
        b.set_private_key(&openssl::pkey::PKey::private_key_from_der(&self.key).expect("the key")).expect("the key");
        b.set_certificate(&openssl::x509::X509::from_der(&self.certificate).expect("the certificate")).expect("the certificate");
        for more in chain {
            b.add_extra_chain_cert(openssl::x509::X509::from_der(&more.certificate).expect("the certificate")).expect("the certificate");
        }
        b.build()
    }
}
