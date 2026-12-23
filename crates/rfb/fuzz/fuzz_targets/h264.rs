#![no_main]
// Open H.264's rectangles: the flags, the lengths and the contexts, with a stand-in for
// the decoder (the codec itself is libavcodec's, and its own project's to fuzz).
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::h264(data));
