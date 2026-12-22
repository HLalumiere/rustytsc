//! One rectangle in Hextile.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::rectangle(rfb::encoding::HEXTILE, data));
