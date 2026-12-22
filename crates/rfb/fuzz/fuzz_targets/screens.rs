//! The desktop's size and screens (ExtendedDesktopSize).
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::rectangle(rfb::encoding::EXTENDED_DESKTOP_SIZE, data));
