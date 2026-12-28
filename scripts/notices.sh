#!/usr/bin/env bash
# Writes dist/THIRD-PARTY-NOTICES.md: the license of every Rust crate built in (through
# cargo-about, packaging/about.toml), FreeRDP's, which the packages bundle, and RAVU's,
# which the session has built in.
# scripts/package.sh puts it in the packages' documentation.
#
#   scripts/notices.sh [--out=FILE]
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="$here/dist/THIRD-PARTY-NOTICES.md"
for arg in "$@"; do
    case "$arg" in
        --out=*) out="${arg#--out=}" ;;
        -h|--help) sed -n '2,6p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done
cd "$here"
[ -f "$HOME/.cargo/env" ] && source "$HOME/.cargo/env"
command -v cargo-about >/dev/null || { echo "needs cargo-about: cargo install --locked cargo-about" >&2; exit 1; }
mkdir -p "$(dirname "$out")"
cargo about generate --locked --workspace -c packaging/about.toml packaging/about.hbs -o "$out"
# FreeRDP's version from its sources: CI's checkout of it has no tags to describe it by.
freerdp="$(sed -n 's/.*set(RAW_VERSION_STRING "\([0-9][^"]*\)").*/\1/p' vendor/FreeRDP/cmake/GetProjectVersion.cmake | head -1)"
[ -n "$freerdp" ] || { echo "no version in vendor/FreeRDP/cmake/GetProjectVersion.cmake" >&2; exit 1; }
# Its commit too, where git can read the checkout (WSL's can't read a Windows worktree).
if commit="$(git -C vendor/FreeRDP rev-parse HEAD 2>/dev/null)"; then
    freerdp+=" (commit $commit)"
elif [ -n "${GITHUB_ACTIONS:-}" ]; then
    echo "can't tell vendor/FreeRDP's commit" >&2
    exit 1
fi
{
    echo
    echo "## FreeRDP $freerdp"
    echo
    echo "Bundled as libfreerdp3, libfreerdp-client3 and libwinpr3, built from"
    echo "https://github.com/FreeRDP/FreeRDP at that version, unmodified."
    echo
    echo '```text'
    cat vendor/FreeRDP/LICENSE
    echo '```'
    ravu=crates/session/src/render/ravu
    echo
    echo "## RAVU (ravu-zoom-ar-r3-rgb)"
    echo
    echo "rustytsc-session uses RAVU, by Bin Jin, for its enlarge filter of that name. RAVU and"
    echo "its use are covered by the GNU Lesser General Public License, version 3 or later, below"
    echo "with the GNU General Public License it adds to. It comes from"
    echo "https://github.com/bjin/mpv-prescalers (commit $(sed -n 's/.*(commit \([0-9a-f]\{40\}\)).*/\1/p' "$ravu/README.md")),"
    echo "its shader unchanged and its tables as 16-bit numbers. Its files are in rustytsc's"
    echo "sources, $ravu, at https://github.com/HLalumiere/rustytsc:"
    echo "with them changed, rustytsc can be built again."
    for text in COPYING.LESSER COPYING; do
        echo
        echo '```text'
        cat "$ravu/$text"
        echo '```'
    done
} >>"$out"
echo "$out"
