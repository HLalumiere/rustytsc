//! The Extended Clipboard's data, the bytes given being what its zlib stream holds.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::clipboard_data(data));
