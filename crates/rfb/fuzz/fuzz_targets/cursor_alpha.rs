//! The pointer with alpha, in an encoding of its own choice.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::rectangle(rfb::encoding::CURSOR_ALPHA, data));
