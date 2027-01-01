#!/usr/bin/env bash
# Writes crates/media/src/layouts.rs: where each version of FFmpeg keeps the few fields
# crates/media reads and writes, for the AppImage, which uses the system's FFmpeg whichever
# of them it is (crates/media/src/system.rs).
#
#   scripts/ffmpeg-layouts.sh           # writes it
#   scripts/ffmpeg-layouts.sh --check   # exits 1 if it isn't what is there
#
# The numbers come from the compiler, given the headers of FFmpeg's first and last release
# of each version: within one, fields are only added after the others, and both must agree.
# A new version (scripts/newer-releases.sh tells of one) is a line in VERSIONS. Each .deb's
# build checks its own distribution's headers against the table too (a test of crates/media).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# libavcodec's version, and FFmpeg's releases with it: the first and the last
VERSIONS=("60 6.0 6.1.7" "61 7.0 7.1.6" "62 8.0 8.1.4" "63 9.0 9.1")
out=crates/media/src/layouts.rs
NEWEST="${VERSIONS[-1]##* }"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cat >"$work/layout.c" <<'C'
#include <stddef.h>
#include <stdio.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#define AT(name, type, field) printf("        " name ": %zu,\n", offsetof(type, field))
#define IS(name, value) printf("        " name ": %d,\n", (int)(value))
/* The same in every version: crates/media/src/system.rs counts on it. */
_Static_assert(offsetof(AVFrame, data) == 0 && offsetof(AVFrame, linesize) == 64, "AVFrame's planes");
_Static_assert(offsetof(AVFrame, width) == 104 && offsetof(AVFrame, height) == 108 && offsetof(AVFrame, format) == 116, "AVFrame's size");
_Static_assert(offsetof(AVPacket, data) == 24 && offsetof(AVPacket, size) == 32, "AVPacket");
_Static_assert(offsetof(AVBufferRef, data) == 8, "AVBufferRef");
_Static_assert(sizeof(AVDRMFrameDescriptor) == 528 && offsetof(AVDRMFrameDescriptor, nb_layers) == 104 && offsetof(AVDRMFrameDescriptor, layers) == 112, "AVDRMFrameDescriptor");
_Static_assert(sizeof(AVDRMLayerDescriptor) == 104 && sizeof(AVDRMObjectDescriptor) == 24 && sizeof(AVDRMPlaneDescriptor) == 24, "AVDRMFrameDescriptor's parts");
_Static_assert(AV_CODEC_ID_H264 == 27 && AV_CODEC_ID_HEVC == 173 && AV_CODEC_FLAG_LOW_DELAY == 1 << 19 && AV_LOG_FATAL == 8 && AV_HWFRAME_MAP_READ == 1, "constants");
_Static_assert(AV_HWDEVICE_TYPE_CUDA == 2 && AV_HWDEVICE_TYPE_VAAPI == 3, "devices");
_Static_assert(AVCOL_SPC_BT709 == 1 && AVCOL_SPC_BT470BG == 5 && AVCOL_SPC_SMPTE170M == 6 && AVCOL_RANGE_JPEG == 2, "colours");
_Static_assert(AV_PIX_FMT_NONE == -1 && AV_PIX_FMT_YUV420P == 0 && AV_PIX_FMT_YUV444P == 5 && AV_PIX_FMT_YUVJ420P == 12 && AV_PIX_FMT_YUVJ444P == 14 && AV_PIX_FMT_NV12 == 23 && AV_PIX_FMT_VAAPI == 44 && AV_PIX_FMT_CUDA == 117, "pixels");
int main(void) {
    AT("ctx_opaque", AVCodecContext, opaque);
    AT("ctx_flags", AVCodecContext, flags);
    AT("ctx_width", AVCodecContext, width);
    AT("ctx_height", AVCodecContext, height);
    AT("ctx_coded_width", AVCodecContext, coded_width);
    AT("ctx_coded_height", AVCodecContext, coded_height);
    AT("ctx_get_format", AVCodecContext, get_format);
    AT("ctx_thread_count", AVCodecContext, thread_count);
    AT("ctx_hw_device_ctx", AVCodecContext, hw_device_ctx);
    AT("ctx_extra_hw_frames", AVCodecContext, extra_hw_frames);
    AT("ctx_max_pixels", AVCodecContext, max_pixels);
    AT("frame_color_range", AVFrame, color_range);
    AT("frame_colorspace", AVFrame, colorspace);
    AT("frame_hw_frames_ctx", AVFrame, hw_frames_ctx);
    AT("frames_device_ctx", AVHWFramesContext, device_ctx);
    AT("frames_sw_format", AVHWFramesContext, sw_format);
    AT("frames_width", AVHWFramesContext, width);
    AT("frames_height", AVHWFramesContext, height);
    AT("device_hwctx", AVHWDeviceContext, hwctx);
    IS("pix_drm_prime", AV_PIX_FMT_DRM_PRIME);
    return 0;
}
C

# layout RELEASE AVCODEC: its table's lines, in $work/RELEASE.rs
layout() {
    local src="$work/ffmpeg-$1"
    curl -fsSL --retry 3 "https://ffmpeg.org/releases/ffmpeg-$1.tar.xz" | tar -xJ -C "$work" "ffmpeg-$1/libavcodec" "ffmpeg-$1/libavutil"
    grep -hqE "define LIBAVCODEC_VERSION_MAJOR +$2\$" "$src"/libavcodec/version{,_major}.h || { echo "FFmpeg $1 isn't libavcodec $2" >&2; return 1; }
    # (configure would write it.)
    printf '#define AV_HAVE_BIGENDIAN 0\n#define AV_HAVE_FAST_UNALIGNED 1\n' >"$src/libavutil/avconfig.h"
    cc -w -I"$src" -o "$work/$1" "$work/layout.c"
    "$work/$1" >"$work/$1.rs"
    sed -nE 's/^#define LIBAVUTIL_VERSION_MAJOR +([0-9]+)$/\1/p' "$src/libavutil/version.h" >"$work/$1.util"
}
jobs=()
for v in "${VERSIONS[@]}"; do
    read -r avcodec first last <<<"$v"
    layout "$first" "$avcodec" & jobs+=($!)
    layout "$last" "$avcodec" & jobs+=($!)
done
failed=0
for j in "${jobs[@]}"; do wait "$j" || failed=1; done
[ "$failed" = 0 ]

{
    echo "// Written by scripts/ffmpeg-layouts.sh from FFmpeg's own headers: don't edit."
    echo
    echo "/// One version of the libraries: where the fields are, in bytes from the start of their"
    echo "/// structure (\`ctx\` AVCodecContext, \`frame\` AVFrame, \`frames\` AVHWFramesContext, \`device\`"
    echo "/// AVHWDeviceContext), and a constant."
    echo "#[derive(Debug, PartialEq, Eq)]"
    echo "pub(super) struct Layout {"
    echo "    pub avcodec: u32,"
    echo "    pub avutil: u32,"
    sed -E 's/^ +(\w+): .*/    pub \1: usize,/; s/(pix_\w+): usize/\1: i32/' "$work/$NEWEST.rs"
    echo "}"
    echo
    echo "/// Newest first."
    echo "pub(super) const LAYOUTS: [Layout; ${#VERSIONS[@]}] = ["
    for ((i = ${#VERSIONS[@]} - 1; i >= 0; i--)); do
        read -r avcodec first last <<<"${VERSIONS[i]}"
        cmp "$work/$first.rs" "$work/$last.rs" >&2 || { echo "FFmpeg $first and $last differ" >&2; exit 1; }
        echo "    // FFmpeg $first to $last"
        echo "    Layout {"
        echo "        avcodec: $avcodec,"
        echo "        avutil: $(cat "$work/$last.util"),"
        cat "$work/$last.rs"
        echo "    },"
    done
    echo "];"
} >"$work/layouts.rs"
if [ "${1:-}" = --check ]; then
    diff "$out" "$work/layouts.rs" && echo "$out is what FFmpeg's headers say"
else
    cp "$work/layouts.rs" "$out"
    echo "wrote $out"
fi
