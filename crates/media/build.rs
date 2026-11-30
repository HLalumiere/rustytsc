//! Find libavcodec and libavutil with pkg-config and bind the few functions and types
//! the decoder uses.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=wrapper.h");
    let mut includes = Vec::new();
    for lib in ["libavcodec", "libavutil"] {
        let l = pkg_config::Config::new()
            .probe(lib)
            .unwrap_or_else(|e| panic!("{lib} not found (install libavcodec-dev): {e}"));
        includes.extend(l.include_paths);
    }
    let bindings = bindgen::Builder::default()
        .header("wrapper.h")
        .clang_args(includes.iter().map(|p| format!("-I{}", p.display())))
        .allowlist_function("avcodec_(find_decoder|alloc_context3|open2|free_context|send_packet|receive_frame|flush_buffers)")
        .allowlist_function("av_(packet_alloc|packet_free|frame_alloc|frame_free|frame_unref|strerror|buffer_ref|buffer_unref|hwdevice_ctx_create|hwframe_transfer_data|log_set_level)")
        .allowlist_type("AVFrame|AVPacket|AVCodecContext|AVCodec|AVBufferRef|AVHWDeviceType")
        .allowlist_var("AV_CODEC_FLAG_LOW_DELAY|AV_CODEC_FLAG2_FAST|AV_LOG_FATAL")
        .rustified_enum("AVCodecID|AVPixelFormat|AVHWDeviceType")
        .layout_tests(false)
        .generate()
        .expect("bindgen failed on libavcodec headers");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("bindings.rs");
    bindings.write_to_file(out).expect("write bindings");
}
