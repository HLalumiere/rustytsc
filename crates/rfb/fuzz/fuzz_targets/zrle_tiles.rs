//! One rectangle in ZRLE, the bytes given being what its zlib stream holds: the tiles.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rfb::replay::fuzz::zrle_tiles(data));
