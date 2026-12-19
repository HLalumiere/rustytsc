#!/usr/bin/env bash
# Writes dist/THIRD-PARTY-NOTICES.md: the license of every Rust crate built in (through
# cargo-about, packaging/about.toml) and FreeRDP's, which the packages bundle.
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
freerdp="$(git -C vendor/FreeRDP describe --tags 2>/dev/null || echo unknown)"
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
} >>"$out"
echo "$out"
