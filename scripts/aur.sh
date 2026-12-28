#!/usr/bin/env bash
# Writes Arch's recipe for a release, ready for the AUR (packaging/aur is what it is made
# from): the version, FreeRDP's commit in it and the sources' checksums filled in, and
# .SRCINFO, which the AUR reads instead of running the recipe. Publishes nothing.
#
#   scripts/aur.sh [VERSION] [--rel=N]   # dist/aur, for a published release (the newest)
#   scripts/aur.sh --here                # dist/aur, for the commit checked out, its sources
#                                        # beside it: makepkg builds it before a release
#
# --archive packs it as well, as dist/rustytsc-VERSION-arch-recipe.tar.gz: each release has
# it attached (CI's release job), for as long as the AUR takes no new accounts. That job
# runs before there is a release to download THIRD-PARTY-NOTICES.md from: --notices=FILE is
# the one it will have.
#
# --rel is the recipe's own number: 2 and on for a new one of the same version (after Arch
# moved to a library that asks for a new build, say).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
url=https://github.com/HLalumiere/rustytsc
version= here=0 rel=1 archive=0 notices=
for arg in "$@"; do
    case "$arg" in
        --here) here=1 ;;
        --rel=*) rel="${arg#--rel=}" ;;
        --archive) archive=1 ;;
        --notices=*) notices="${arg#--notices=}" ;;
        -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
        [0-9]*|v[0-9]*) version="${arg#v}" ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done
[[ "$rel" =~ ^[1-9][0-9]*$ ]] || { echo "not a recipe's number: $rel" >&2; exit 2; }
out="$PWD/dist/aur"
rm -rf "$out"
mkdir -p "$out"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ "$here" = 1 ]; then
    version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
    commit=HEAD
    sources="$out"
else
    if [ -z "$version" ]; then
        latest="$(curl -fsSLo /dev/null -w '%{url_effective}' "$url/releases/latest")"
        version="${latest##*/v}"
    fi
    commit="v$version"
    sources="$work"
    git rev-parse -q --verify "$commit^{commit}" >/dev/null || git fetch -q --depth=1 origin "refs/tags/$commit:refs/tags/$commit"
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a version: $version" >&2; exit 2; }
freerdp="$(git rev-parse "$commit:vendor/FreeRDP")"
names=("rustytsc-$version.tar.gz" "FreeRDP-$freerdp.tar.gz" "rustytsc-$version-THIRD-PARTY-NOTICES.md")

if [ "$here" = 1 ]; then
    [ -f dist/THIRD-PARTY-NOTICES.md ] || { echo "no dist/THIRD-PARTY-NOTICES.md: run scripts/notices.sh first" >&2; exit 1; }
    git archive --format=tar.gz --prefix="rustytsc-$version/" -o "$out/${names[0]}" HEAD
    git -C vendor/FreeRDP archive --format=tar.gz --prefix="FreeRDP-$freerdp/" -o "$out/${names[1]}" "$freerdp"
    cp dist/THIRD-PARTY-NOTICES.md "$out/${names[2]}"
else
    curl -fsSL --retry 5 -o "$work/${names[0]}" "$url/archive/refs/tags/v$version.tar.gz"
    curl -fsSL --retry 5 -o "$work/${names[1]}" "https://github.com/FreeRDP/FreeRDP/archive/$freerdp.tar.gz"
    if [ -n "$notices" ]; then
        cp "$notices" "$work/${names[2]}"
    else
        curl -fsSL --retry 5 -o "$work/${names[2]}" "$url/releases/download/v$version/THIRD-PARTY-NOTICES.md"
    fi
    # What was downloaded is what the tag has: the checksums are of that, not of whatever came.
    same() { diff -r --no-dereference "$1" "$2" >/dev/null || { echo "$3's archive isn't what $commit has" >&2; exit 1; }; }
    mkdir "$work/tag"
    git archive "$commit" | tar -x -C "$work/tag"
    tar -xzf "$work/${names[0]}" -C "$work"
    same "$work/tag" "$work/rustytsc-$version" rustytsc
    if git -C vendor/FreeRDP cat-file -e "$freerdp^{commit}" 2>/dev/null; then
        mkdir "$work/freerdp"
        git -C vendor/FreeRDP archive "$freerdp" | tar -x -C "$work/freerdp"
        tar -xzf "$work/${names[1]}" -C "$work"
        same "$work/freerdp" "$work/FreeRDP-$freerdp" FreeRDP
    else
        echo "    (vendor/FreeRDP isn't checked out: its archive isn't compared)"
    fi
fi

fill=(-e "s/@VERSION@/$version/" -e "s/@RELEASE@/$rel/" -e "s/@FREERDP@/$freerdp/")
for i in 0 1 2; do
    fill+=(-e "s/@SUM$i@/$(sha256sum "$sources/${names[i]}" | cut -d' ' -f1)/")
done
sed "${fill[@]}" packaging/aur/PKGBUILD >"$out/PKGBUILD"
if grep -n '@[A-Z0-9]*@' "$out/PKGBUILD"; then echo "not all of the recipe is filled in" >&2; exit 1; fi
cp packaging/aur/{LICENSE,REUSE.toml} "$out/"

# As `makepkg --printsrcinfo` writes it (CI compares them), which is Arch's alone.
(
    source "$out/PKGBUILD"
    one() { printf '\t%s = %s\n' "$1" "$2"; }
    echo "pkgbase = $pkgname"
    one pkgdesc "$pkgdesc"
    one pkgver "$pkgver"
    one pkgrel "$pkgrel"
    one url "$url"
    for field in arch license makedepends depends optdepends options source sha256sums; do
        declare -n values="$field"
        for value in "${values[@]}"; do one "$field" "$value"; done
    done
    printf '\npkgname = %s\n' "$pkgname"
) >"$out/.SRCINFO"
echo "    $out: rustytsc $version-$rel, FreeRDP ${freerdp:0:10}"

if [ "$archive" = 1 ]; then
    name="rustytsc-$version-arch-recipe"
    # The same bytes each time: the commit's date, and nobody's name.
    tar -C "$out" --sort=name --owner=0 --group=0 --numeric-owner --mode=u=rw,go=r \
        --mtime="@$(git log -1 --format=%ct "$commit")" --transform="s|^|$name/|" \
        -cf - .SRCINFO LICENSE PKGBUILD REUSE.toml | gzip -9n >"dist/$name.tar.gz"
    echo "    dist/$name.tar.gz"
fi
