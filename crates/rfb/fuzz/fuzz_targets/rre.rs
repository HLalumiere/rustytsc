//! One rectangle in RRE.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::rectangle(rfb::encoding::RRE, data));
