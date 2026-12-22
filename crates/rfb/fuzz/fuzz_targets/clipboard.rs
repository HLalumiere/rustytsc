//! One message of the Extended Clipboard: its flags, and what follows them.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::clipboard(data));
