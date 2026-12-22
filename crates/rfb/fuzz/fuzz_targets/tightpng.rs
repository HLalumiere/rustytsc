//! One rectangle in TightPNG.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::rectangle(rfb::encoding::TIGHT_PNG, data));
