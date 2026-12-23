#![no_main]
// QEMU's audio: the server's messages once it has said it has sound, and the lengths of
// their samples.
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::audio(data));
