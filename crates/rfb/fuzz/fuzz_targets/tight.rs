//! One rectangle in Tight, JPEG included.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::rectangle(rfb::encoding::TIGHT, data));
