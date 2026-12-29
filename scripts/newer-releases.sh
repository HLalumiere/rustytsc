#!/usr/bin/env bash
# Whether what the packages bundle has a newer release than the one we build: FreeRDP
# (vendor/FreeRDP), the Flatpak's libraries (packaging/*.yml) and the AppImage's FFmpeg
# (scripts/appimage.sh). Reads the tags of their repositories; changes nothing.
#
#   scripts/newer-releases.sh       exits 1 if FreeRDP has one, 2 if a repository can't be read
#
# GitHub runs it once a day (.github/workflows/newer-releases.yml). A newer library is only a warning.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
say() { if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::$1::$2"; else echo "$1: $2"; fi; }

# newest URL PREFIX: the highest PREFIX1.2.3 tag (no release candidates), and its commit.
newest() {
    local tags tag
    tags="$(git ls-remote --tags "$1")" || { say error "can't read $1's tags" >&2; exit 2; }
    tag="$(sed -nE "s|.*refs/tags/($2[0-9]+(\.[0-9]+)+)$|\1|p" <<<"$tags" | sort -V | tail -1)"
    [ -n "$tag" ] || { say error "$1 has no release tag like ${2}1.2.3" >&2; exit 2; }
    # An annotated tag's commit is on its ^{} line, after the tag's own.
    echo "$tag $(awk -v t="refs/tags/$tag" '$2 == t || $2 == t "^{}" { c = $1 } END { print c }' <<<"$tags")"
}

old=0
url="$(git config -f .gitmodules submodule.vendor/FreeRDP.url)"
ours="$(git rev-parse HEAD:vendor/FreeRDP)"
found="$(newest "$url" "")"
read -r tag commit <<<"$found"
if [ "$commit" = "$ours" ]; then
    echo "FreeRDP: $tag, the newest"
else
    say error "FreeRDP $tag is out; vendor/FreeRDP is at ${ours:0:10}. What it fixes: https://github.com/FreeRDP/FreeRDP/releases"
    old=1
fi

pins="$(awk '$1 == "url:" { url = $2 } $1 == "tag:" { print url, $2 }' packaging/*.yml)"
[ -n "$pins" ] || { say error "no pinned tag in packaging/*.yml" >&2; exit 2; }
while read -r url ours; do
    found="$(newest "$url" "${ours%%[0-9]*}")"
    read -r tag _ <<<"$found"
    if [ "$tag" = "$ours" ]; then echo "$url: $ours, the newest"; else say warning "$url: $tag is out; the Flatpak has $ours"; fi
done <<<"$pins"

# The AppImage's FFmpeg, among the releases with its first number (another is another
# library, to be moved to by hand). The other packages have their distribution's.
ours="$(sed -n 's/^FFMPEG=//p' scripts/appimage.sh)"
[ -n "$ours" ] || { say error "no FFmpeg version in scripts/appimage.sh" >&2; exit 2; }
found="$(newest https://git.ffmpeg.org/ffmpeg.git "n${ours%%.*}.")"
read -r tag _ <<<"$found"
if [ "$tag" = "n$ours" ]; then echo "FFmpeg (AppImage): $ours, the newest of its series"; else say warning "FFmpeg ${tag#n} is out; the AppImage has $ours"; fi

# And the FFmpeg versions the AppImage can use of a system's (scripts/ffmpeg-layouts.sh).
known="$(sed -n 's/^VERSIONS=.* \([0-9]*\)\.[0-9.]*")$/\1/p' scripts/ffmpeg-layouts.sh)"
[ -n "$known" ] || { say error "no FFmpeg versions in scripts/ffmpeg-layouts.sh" >&2; exit 2; }
found="$(newest https://git.ffmpeg.org/ffmpeg.git n)"
read -r tag _ <<<"$found"
tag="${tag#n}"
if [ "${tag%%.*}" = "$known" ]; then echo "FFmpeg (the system's, for the AppImage): $tag, known"; else say warning "FFmpeg $tag is out; the AppImage knows a system's up to $known: add it to scripts/ffmpeg-layouts.sh, or it has no H.264 there"; fi
exit "$old"
