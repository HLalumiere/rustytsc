//! RSA-AES after the exchange of keys: the encrypted messages, the proof, the sign-in.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    rfb::replay::fuzz::rsa_aes(data);
});
