//! Find libavcodec and libavutil with pkg-config and bind the few functions and types
//! the decoder uses.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=wrapper.h");
    // (src/system.rs has its own.)
    if std::env::var_os("CARGO_FEATURE_SYSTEM_FFMPEG").is_some() {
        return;
    }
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
        .allowlist_function("av_(packet_alloc|packet_free|frame_alloc|frame_clone|frame_free|frame_unref|frame_get_plane_buffer|strerror|buffer_ref|buffer_unref|hwdevice_ctx_create|hwframe_transfer_data|hwframe_map|log_set_level)")
        .allowlist_type("AVFrame|AVPacket|AVCodecContext|AVCodec|AVBufferRef|AVHWDeviceType|AVHWDeviceContext|AVHWFramesContext|AVDRMFrameDescriptor")
        .allowlist_var("AV_CODEC_FLAG_LOW_DELAY|AV_CODEC_FLAG2_FAST|AV_LOG_FATAL|LIBAV(CODEC|UTIL)_VERSION_MAJOR")
        // Not Rust enums: a newer library of the same soname may hand over a value these
        // headers don't have.
        .newtype_enum("AVCodecID|AVPixelFormat|AVHWDeviceType")
        // The bindings are made again when the libraries' headers change.
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .layout_tests(false)
        .generate()
        .expect("bindgen failed on libavcodec headers");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("bindings.rs");
    bindings.write_to_file(out).expect("write bindings");
}
