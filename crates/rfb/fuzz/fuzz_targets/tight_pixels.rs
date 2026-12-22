//! One rectangle in Tight or TightPNG whose pixels go through zlib: the filters and palettes.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::tight_pixels(data));
