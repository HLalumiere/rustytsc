#!/usr/bin/env bash
# Bring the wiki's connection option pages up to date with the settings catalog: each
# page's reference table (between its "<!-- generated -->" and "<!-- /generated -->"
# lines) and the whole of Unsupported-Options.md. The rest of each page is written by
# hand. Usage: bash scripts/wiki-options.sh WIKI_DIR   (a clone of the wiki's git repo)
# With --raw instead, it writes everything the catalog says per page into WIKI_DIR, as
# material for writing a page; don't publish that.
set -euo pipefail
cd "$(dirname "$0")/.."
if [ "${1:-}" = "--raw" ]; then
    bash scripts/cargo.sh run -q -p rdpfile --example options-pages -- raw "${2:?usage: wiki-options.sh --raw OUT_DIR}"
    exit 0
fi
WIKI=${1:?usage: wiki-options.sh WIKI_DIR}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
bash scripts/cargo.sh run -q -p rdpfile --example options-pages -- tables "$tmp" > /dev/null
# Every page is checked before any is written: one opening and one closing marker, in
# that order (without the closing one, everything below the table would be dropped).
for table in "$tmp"/*.table.md; do
    page="$WIKI/$(basename "$table" .table.md).md"
    if [ ! -f "$page" ]; then
        echo "no page for $(basename "$table"): $page" >&2
        exit 1
    fi
    awk '/^<!-- generated -->$/ { o++; if (c) bad = 1 } /^<!-- \/generated -->$/ { c++; if (!o) bad = 1 }
         END { exit !(o == 1 && c == 1 && !bad) }' "$page" || {
        echo "$page needs one <!-- generated --> line and one <!-- /generated --> line after it" >&2
        exit 1
    }
done
cp "$tmp/Unsupported-Options.md" "$WIKI/"
for table in "$tmp"/*.table.md; do
    page="$WIKI/$(basename "$table" .table.md).md"
    awk -v table="$table" '
        /^<!-- generated -->$/ { print; while ((getline line < table) > 0) print line; skip = 1; next }
        /^<!-- \/generated -->$/ { skip = 0 }
        !skip { print }
    ' "$page" > "$page.new"
    mv "$page.new" "$page"
    echo "updated $page"
done
