#!/usr/bin/env bash
# Builds rustytsc's AppImage: one file with both programs and the libraries they need, for
# distributions the .deb and the .rpm aren't for.
#
#   scripts/appimage.sh [--out=DIR]     # dist/rustytsc-VERSION-x86_64.AppImage (and .zsync)
#
# Build it on the oldest Ubuntu LTS we package for (24.04): it runs on that glibc or a newer
# one. Needs what the .deb's build does (scripts/setup-wsl.sh), and what CI adds for this
# (APPIMAGE_PACKAGES in .github/workflows/ci.yml).
#
# In it: usr as scripts/package.sh stages it, with every library in usr/lib/rustytsc beside
# FreeRDP's, each finding the others there through its RUNPATH ($ORIGIN). No environment
# variable is needed for that, so none reaches the programs rustytsc opens. The files GTK and
# OpenSSL look for by path are named to them by crates/bundle, inside our own processes.
# FFmpeg is our own small build under the LGPL: a distribution's is under the GPL, with some
# 90 more libraries. The libraries in HOST below stay the system's.
set -euo pipefail

NAME=io.github.hlalumiere.rustytsc
# https://ffmpeg.org/releases/, signed by its release key (FCF986EA15E6E293A5644F10B4322F04D67658D8)
FFMPEG=8.1.4
FFMPEG_SHA256=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
# https://github.com/AppImage/type2-runtime/releases: what mounts the file and starts AppRun
RUNTIME=20251108
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

# The system's: glibc and the compiler's libraries; what its graphics drivers load into our
# process too (they are built for the system's own, newer ones), GLib with it; and what reads
# its fonts and their settings, written for its own too. Every desktop has them, and none with
# that glibc has a GLib older than Ubuntu 24.04's.
HOST='^(ld-linux.*|lib(c|m|dl|rt|pthread|resolv|util|anl|mvec|nsl|stdc\+\+|gcc_s)|lib(GL|EGL|GLX|GLESv2|GLdispatch|OpenGL|gbm|drm|wayland-client|wayland-server|X11|X11-xcb|xcb|expat|z|udev|g(lib|object|io|module|thread)-2\.0|fontconfig|freetype|harfbuzz)|libdrm_.*)\.so\.[0-9]+$'
# The system's where it has them, as its video driver is made for them; ours if not.
FALLBACK='^libva(-drm)?\.so\.2$'

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="$here/dist"
for arg in "$@"; do
    case "$arg" in
        --out=*) out="${arg#--out=}" ;;
        -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done
mkdir -p "$out"
out="$(cd "$out" && pwd)"
cd "$here"
[ "$(uname -m)" = x86_64 ] || { echo "only x86_64 so far: the runtime above is x86_64's" >&2; exit 1; }
for tool in patchelf mksquashfs zsyncmake nasm glib-compile-schemas; do
    command -v "$tool" >/dev/null || { echo "needs $tool" >&2; exit 1; }
done
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
work="$out/appimage"
mkdir -p "$work"

# fetch URL SHA256 FILE
fetch() {
    echo "$2  $3" | sha256sum -c --status 2>/dev/null && return
    curl -fsSL --retry 3 -o "$3" "$1"
    echo "$2  $3" | sha256sum -c --quiet || { echo "$1 isn't the file it was" >&2; exit 1; }
}

fetch "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME/runtime-x86_64" "$RUNTIME_SHA256" "$work/runtime"
fetch "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz" "$FFMPEG_SHA256" "$work/ffmpeg-$FFMPEG.tar.xz"

# What crates/media and FreeRDP ask of it: H.264 decoded in software, by VA-API and by NVDEC;
# sound's formats both ways; a camera's MJPEG in, and H.264 out by OpenH264 (x264 is GPL).
# libavformat reads no file format: FreeRDP links it for a camera played from a file, which
# rustytsc doesn't offer, and would take the system's instead.
configure=(
    --disable-everything --disable-autodetect --disable-programs --disable-doc --disable-network
    --disable-avdevice --disable-avfilter --disable-static --enable-shared
    --enable-vaapi --enable-libdrm --enable-ffnvcodec --enable-nvdec --enable-libopenh264
    --enable-hwaccel=h264_vaapi,h264_nvdec
    --enable-decoder=h264,mjpeg,aac,aac_latm,opus,mp3,adpcm_ms,adpcm_ima_oki,g723_1,gsm_ms,pcm_alaw,pcm_mulaw,pcm_s16le,pcm_u8
    --enable-encoder=libopenh264,aac,opus,adpcm_ms,g723_1,pcm_alaw,pcm_mulaw,pcm_s16le,pcm_u8
    --enable-parser=h264
)
ffmpeg="$work/ffmpeg"
made="$FFMPEG ${configure[*]}"
if [ "$(cat "$ffmpeg/made" 2>/dev/null)" != "$made" ]; then
    echo "==> Building FFmpeg $FFMPEG"
    build="$(mktemp -d)"
    tar -xf "$work/ffmpeg-$FFMPEG.tar.xz" -C "$build"
    (
        cd "$build/ffmpeg-$FFMPEG"
        # It reads what a server sends: the protections FreeRDP's build has too.
        ./configure --prefix="$ffmpeg" "${configure[@]}" \
            --extra-cflags="-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3 -fstack-protector-strong -fstack-clash-protection -fcf-protection" \
            --extra-ldflags="-Wl,-z,relro,-z,now" >configure.log || { tail -20 configure.log ffbuild/config.log >&2; exit 1; }
        grep -q '^License: LGPL version 2.1 or later' configure.log || { grep License configure.log >&2; echo "FFmpeg wouldn't be under the LGPL 2.1" >&2; exit 1; }
        make -j"$(nproc)" >make.log 2>&1 || { tail -40 make.log >&2; exit 1; }
        make install >/dev/null
        install -Dm644 COPYING.LGPLv2.1 "$ffmpeg/COPYING.LGPLv2.1"
    )
    rm -rf "${build:?}"
    echo "$made" >"$ffmpeg/made"
fi

# FreeRDP and crates/media find it through pkg-config and CMake. A target folder for this
# FFmpeg alone: nothing tells cargo that it is another one than last time, or the system's.
export PKG_CONFIG_PATH="$ffmpeg/lib/pkgconfig" CMAKE_PREFIX_PATH="$ffmpeg" LD_LIBRARY_PATH="$ffmpeg/lib"
target="${CARGO_TARGET_DIR:-$here/target}/appimage-$(sha256sum <<<"$made" | cut -c1-8)"
CARGO_TARGET_DIR="$target" scripts/package.sh --out="$work"

echo "==> Gathering the libraries"
app="$work/AppDir"
rm -rf "${work:?}/AppDir"
mkdir "$app"
mv "$work/stage/usr" "$app/usr"
rmdir "$work/stage"
lib="$app/usr/lib/rustytsc"
fallback="$lib/fallback"
share="$app/usr/share/rustytsc"
mkdir -p "$fallback" "$share"
multiarch=/usr/lib/x86_64-linux-gnu
sources="$(mktemp)"

# add FILE: its libraries, theirs, and so on. The paths are ldd's, which reads what the
# loader would; only what our own files need is followed, not what the system's do.
add() {
    local need path dest
    local -A at=()
    while read -r need _ path _; do at[$need]="$path"; done < <(ldd "$1" | grep '=>')
    while read -r need; do
        if [[ "$need" =~ $HOST ]] || [ -e "$lib/$need" ] || [ -e "$fallback/$need" ]; then continue; fi
        path="${at[$need]:-}"
        [ -f "$path" ] || { echo "$1 needs $need, which isn't installed" >&2; exit 1; }
        dest="$lib"
        if [[ "$need" =~ $FALLBACK ]]; then dest="$fallback"; fi
        install -m644 "$(readlink -f "$path")" "$dest/$need"
        readlink -f "$path" >>"$sources"
        add "$path"
    done < <(readelf -dW "$1" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
}
# also FILE DEST: a library loaded by name at run time, which no program names.
also() {
    install -Dm644 "$(readlink -f "$1")" "$lib/$2"
    readlink -f "$1" >>"$sources"
    add "$1"
}
LD_LIBRARY_PATH="$LD_LIBRARY_PATH:$lib"
for f in "$app"/usr/bin/* "$lib"/lib{freerdp,winpr}*.so.3; do add "$f"; done
also "$multiarch/libsecret-1.so.0" libsecret-1.so.0
also "$multiarch/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-svg.so" libpixbufloader-svg.so
# NTLM's MD4 and RC4 are in it.
also "$multiarch/ossl-modules/legacy.so" ossl-modules/legacy.so
# (Before the tools below, which would load what they change.)
unset LD_LIBRARY_PATH

for f in "$lib"/*.so* "$fallback"/*.so* "$lib"/ossl-modules/*.so; do
    strip --strip-unneeded "$f"
    case "$f" in "$lib"/ossl-modules/*) path='$ORIGIN/..' ;; *) path='$ORIGIN' ;; esac
    patchelf --set-rpath "$path" "$f"
done
patchelf --set-soname libpixbufloader-svg.so "$lib/libpixbufloader-svg.so"
for f in "$app"/usr/bin/*; do patchelf --set-rpath '$ORIGIN/../lib/rustytsc' "$f"; done

# GTK's data. Its settings' schemas (it aborts without them); the loader for its SVG icons,
# named without a folder: the mount has another each time, and crates/bundle, which knows
# these paths, has it loaded by then; and its icons, for a system that has none.
mkdir "$share/schemas"
cp /usr/share/glib-2.0/schemas/org.gtk.gtk4.*.xml "$share/schemas/"
glib-compile-schemas --strict "$share/schemas"
awk 'BEGIN { RS = ""; ORS = "\n\n" } /libpixbufloader-svg\.so/' "$multiarch/gdk-pixbuf-2.0/2.10.0/loaders.cache" \
    | sed 's|^"/.*/libpixbufloader-svg\.so"|"libpixbufloader-svg.so"|' >"$share/loaders.cache"
grep -q '^"libpixbufloader-svg.so"' "$share/loaders.cache" || { echo "no SVG loader in gdk-pixbuf's list" >&2; exit 1; }
mkdir -p "$share/icons/Adwaita"
cp -a /usr/share/icons/Adwaita/{index.theme,symbolic} "$share/icons/Adwaita/"
echo "$version" >"$share/bundle"

if grep -E '/lib(av|sw|postproc)[a-z]*\.so' "$sources" | grep -v "^$ffmpeg/"; then
    echo "the system's FFmpeg would be in it beside ours" >&2
    exit 1
fi

echo "==> Licences"
doc="$app/usr/share/doc/rustytsc"
mkdir "$doc/libraries"
{
    echo "The AppImage's own libraries, and where their sources are."
    echo
    echo "ffmpeg $FFMPEG, unmodified, under the LGPL 2.1 or later (libraries/ffmpeg):"
    echo "    https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz"
    echo "    ./configure ${configure[*]}"
    echo
    echo "The others are $(. /etc/os-release && echo "$PRETTY_NAME")'s packages, unmodified but for the path they look for each"
    echo "other in. Each one's licence is in the libraries folder; its source:"
} >"$doc/LIBRARIES.txt"
install -m644 "$ffmpeg/COPYING.LGPLv2.1" "$doc/libraries/ffmpeg"
echo /usr/share/icons/Adwaita/index.theme >>"$sources"
sort -u "$sources" | grep -v "^$ffmpeg/" | while read -r path; do
    # (A package may name its files by the path from before /usr was merged.)
    dpkg -S "$path" 2>/dev/null || dpkg -S "${path#/usr}"
done | sed 's/: .*//' | sort -u | while read -r package; do
    install -m644 "/usr/share/doc/${package%%:*}/copyright" "$doc/libraries/${package%%:*}"
    dpkg-query -W -f '    https://launchpad.net/ubuntu/+source/${source:Package}/${source:Version}\n' "$package"
done | sort -u >>"$doc/LIBRARIES.txt"

# What the AppImage format asks for at the top. AppRun is the program itself: no script.
ln -s usr/bin/rustytsc "$app/AppRun"
ln -s "usr/share/applications/$NAME.desktop" "$app/$NAME.desktop"
ln -s "usr/share/icons/hicolor/scalable/apps/$NAME.svg" "$app/$NAME.svg"
ln -s "usr/share/icons/hicolor/256x256/apps/$NAME.png" "$app/.DirIcon"

echo "==> Checking"
# Every library is ours or one of the system's: nothing forgotten.
bad=0
while read -r f; do
    while read -r need; do
        if [[ "$need" =~ $HOST ]] || [ -e "$lib/$need" ] || [ -e "$fallback/$need" ]; then continue; fi
        echo "${f#"$app"/} needs $need, which isn't in it" >&2
        bad=1
    done < <(readelf -dW "$f" 2>/dev/null | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
done < <(find "$app/usr/bin" "$app/usr/lib" -type f)
[ "$bad" = 0 ]
"$app/usr/bin/rustytsc-session" --version
"$app/AppRun" --version
glibc="$(find "$app/usr/bin" "$app/usr/lib" -type f -exec readelf -VW {} + 2>/dev/null | grep -oE 'GLIBC_2\.[0-9]+' | sort -Vu | tail -1)"
echo "    needs ${glibc/_/ } or newer"

echo "==> Packing"
name="rustytsc-$version-x86_64.AppImage"
mksquashfs "$app" "$work/squashfs" -root-owned -noappend -no-xattrs -comp zstd -Xcompression-level 22 -b 256K -quiet -no-progress
install -m755 "$work/runtime" "$out/$name"
# Where updaters (AppImageUpdate) look for the next version: a section the runtime keeps free.
read -r offset size < <(readelf -SW "$out/$name" | sed -n 's/.* \.upd_info  *PROGBITS  *[0-9a-f]*  *\([0-9a-f]*\)  *\([0-9a-f]*\) .*/\1 \2/p')
info="gh-releases-zsync|HLalumiere|rustytsc|latest|rustytsc-*-x86_64.AppImage.zsync"
[ -n "$size" ] && [ "${#info}" -lt "$((16#$size))" ] || { echo "no room for the update information in the runtime" >&2; exit 1; }
printf '%s' "$info" | dd of="$out/$name" bs=1 seek="$((16#$offset))" conv=notrunc status=none
cat "$work/squashfs" >>"$out/$name"
(cd "$out" && zsyncmake -u "$name" -o "$name.zsync" "$name")
ls -l "$out/$name" "$out/$name.zsync" | sed 's/^/    /'
