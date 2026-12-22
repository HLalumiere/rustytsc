//! A whole session, from the server's first byte: the handshake, the sign-in, the messages.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::session(data));
