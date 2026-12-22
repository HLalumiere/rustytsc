//! The server's messages, after a handshake that is given.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::messages(data));
