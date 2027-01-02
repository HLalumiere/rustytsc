#!/usr/bin/env bash
# Test the package repositories that scripts/package-repos.sh made, served from this
# machine, with the package manager they are for. CI runs it when started by hand
# with its tests, in a clean container of each release, on repositories signed with a key made for the run.
#
#   scripts/repos-test.sh apt|dnf SITE     as root in a container only: it installs packages
#   scripts/repos-test.sh flatpak SITE     anywhere: it uses folders of its own
#
# SITE is the folder, made for the address http://localhost:8371. For apt and dnf: an older
# rustytsc is installed first, and stays while the index was changed, or was signed by
# someone else; the true one upgrades it; and a changed package is refused. For Flatpak:
# the repository is added and lists the app.
# Needs python3, and gpg, wget and (dnf) rpm-build and dnf5-plugins.
set -euo pipefail
KIND=${1:?usage: repos-test.sh apt|dnf|flatpak SITE}
SITE=${2:?usage: repos-test.sh apt|dnf|flatpak SITE}
URL=http://localhost:8371
fail() { echo "FAIL: $*"; exit 1; }
pass() { echo "PASS: $*"; }
if [ "$KIND" != flatpak ]; then
    [ "$(id -u)" = 0 ] && [ -n "${GITHUB_ACTIONS:-}${REPOS_TEST_CONTAINER:-}" ] \
        || { echo "repos-test: $KIND installs packages: only as root in a container (REPOS_TEST_CONTAINER=1)" >&2; exit 2; }
fi

W=$(mktemp -d)
SERVER=
trap 'kill $SERVER 2> /dev/null || true; GNUPGHOME=$W/gpg gpgconf --kill gpg-agent 2> /dev/null || true; rm -rf "$W"' EXIT
chmod 755 "$W"
cp -a "$SITE" "$W/site"
python3 -m http.server 8371 --bind 127.0.0.1 --directory "$W/site" > "$W/server.log" 2>&1 &
SERVER=$!
for _ in $(seq 50); do
    python3 -c 'import urllib.request as u; u.urlopen("'$URL'/index.html")' 2> /dev/null && break
    kill -0 $SERVER 2> /dev/null || { cat "$W/server.log"; fail "the server didn't start"; }
    sleep 0.2
done

# Someone else's key, of the same kind as ours.
mkdir -m 700 "$W/gpg"
stranger() { GNUPGHOME=$W/gpg gpg --batch --yes --quiet "$@"; }
# change FILE: one byte of it, in its middle; its size stays.
change() {
    python3 - "$1" <<'END'
import sys
with open(sys.argv[1], 'r+b') as f:
    data = f.read(); at = len(data) // 2
    f.seek(at); f.write(bytes([data[at] ^ 1]))
END
}

case "$KIND" in
apt)
    suite=$(. /etc/os-release && echo "$VERSION_CODENAME")
    deb=$(ls "$W/site/apt/pool/$suite"/*.deb)
    want=$(dpkg-deb -f "$deb" Version)
    has() { dpkg-query -W -f '${Version}' rustytsc 2> /dev/null; }
    update() { rm -rf /var/lib/apt/lists/localhost*; apt-get update -q -o APT::Update::Error-Mode=any > "$W/out" 2>&1; }
    offered() { local policy; policy=$(apt-cache policy rustytsc); grep -qF "$URL" <<< "$policy"; }
    signed=$W/site/apt/dists/$suite/InRelease

    mkdir -p "$W/old/DEBIAN"
    printf '%s\n' "Package: rustytsc" "Version: 0.0.1" "Architecture: amd64" "Maintainer: test" "Description: older" > "$W/old/DEBIAN/control"
    dpkg-deb --build "$W/old" "$W/old.deb" > /dev/null
    dpkg -i "$W/old.deb" > /dev/null
    wget -q -O /etc/apt/sources.list.d/rustytsc.sources "$URL/apt/$suite.sources"

    cp "$signed" "$W/true"
    sed -i 's/^Label: rustytsc$/Label: changed/' "$signed"
    ! update && ! offered || { cat "$W/out"; fail "a changed index is taken"; }
    pass "a changed index is refused: $(grep -m1 -E '^(E|W): .*localhost' "$W/out" || tail -1 "$W/out")"

    stranger --passphrase '' --quick-gen-key stranger ed25519 sign never 2> /dev/null
    sed -n '/^Origin:/,/^-----BEGIN PGP SIGNATURE/p' "$W/true" | sed '$d' > "$W/release"
    stranger --clearsign --digest-algo SHA512 --output "$signed" "$W/release"
    ! update && ! offered || { cat "$W/out"; fail "an index someone else signed is taken"; }
    pass "an index someone else signed is refused: $(grep -m1 -E '^(E|W): .*localhost' "$W/out" || tail -1 "$W/out")"

    cp "$W/true" "$signed"
    update && offered || { cat "$W/out"; fail "the true index isn't taken"; }
    ! grep -E '^W:.*localhost' "$W/out" || fail "apt warns about the repository"
    [ "$(has)" = 0.0.1 ] || fail "the older one is gone: $(has)"
    cp "$deb" "$W/true.deb"
    change "$deb"
    ! apt-get install -y -q rustytsc > "$W/out" 2>&1 && [ "$(has)" = 0.0.1 ] || { cat "$W/out"; fail "a changed package is installed"; }
    pass "a changed package is refused: $(grep -m1 -E '^E: ' "$W/out")"

    cp "$W/true.deb" "$deb"
    apt-get clean
    apt-get upgrade -y -q --with-new-pkgs > "$W/out" 2>&1 || { cat "$W/out"; fail "apt upgrade failed"; }
    [ "$(has)" = "$want" ] || { cat "$W/out"; fail "apt upgrade left $(has), not $want"; }
    pass "apt upgrade took 0.0.1 to $want"
    ;;
dnf)
    fedora=$(rpm -E %fedora)
    dir=$W/site/rpm/fedora/$fedora
    pkg=$(ls "$dir"/*.rpm)
    want=$(rpm -qp --nosignature --qf '%{VERSION}-%{RELEASE}' "$pkg")
    has() { rpm -q --qf '%{VERSION}-%{RELEASE}' rustytsc; }
    upgrade() { dnf clean all -q > /dev/null 2>&1; dnf upgrade -y rustytsc > "$W/out" 2>&1; }
    md=$dir/repodata/repomd.xml

    printf '%s\n' "Name: rustytsc" "Version: 0.0.1" "Release: 1" "Summary: older" "License: MIT" "BuildArch: noarch" "%description" "older" "%files" > "$W/old.spec"
    rpmbuild --quiet -bb --define "_topdir $W/rpm" "$W/old.spec" > /dev/null 2>&1
    rpm -i --nosignature "$W"/rpm/RPMS/noarch/*.rpm
    dnf config-manager addrepo --from-repofile="$URL/rpm/rustytsc.repo" > /dev/null 2>&1
    # refused WHAT WHY: an upgrade with the repository as it is now leaves the older one,
    # and dnf says WHY (skip_if_unavailable: it needn't fail).
    refused() {
        upgrade || true
        [ "$(has)" = 0.0.1-1 ] || { cat "$W/out"; fail "$1 is taken"; }
        why=$(grep -m1 -F "$2" "$W/out") || { cat "$W/out"; fail "$1 is refused, but not for that"; }
        pass "$1 is refused: $why"
    }

    cp "$md" "$W/true"
    cp "$md.asc" "$W/true.asc"
    echo '<!-- changed -->' >> "$md"
    refused "a changed index" "signature verification error"

    cp "$W/true" "$md"
    stranger --passphrase '' --quick-gen-key stranger ed25519 sign never 2> /dev/null
    stranger --armor --detach-sign --output "$md.asc" "$md"
    refused "an index someone else signed" "signature verification error"

    cp "$W/true.asc" "$md.asc"
    cp "$pkg" "$W/true.rpm"
    change "$pkg"
    refused "a changed package" "checksum doesn't match"

    cp "$W/true.rpm" "$pkg"
    upgrade || { cat "$W/out"; fail "dnf upgrade failed"; }
    [ "$(has)" = "$want" ] || { cat "$W/out"; fail "dnf upgrade left $(has), not $want"; }
    pass "dnf upgrade took 0.0.1 to $want"
    signed=$(rpm -K "$pkg" 2>&1 || true)
    [[ "$signed" = *"signatures OK"* ]] || fail "the package's own signature isn't taken: $signed"
    pass "the package itself is signed: ${signed##*: }"
    ;;
flatpak)
    export HOME=$W/home XDG_DATA_HOME=$W/home/data FLATPAK_USER_DIR=$W/home/flatpak
    mkdir -p "$XDG_DATA_HOME"
    flatpak --user remote-add rustytsc "$URL/rustytsc.flatpakrepo" || fail "the repository can't be added"
    list=$(flatpak --user remote-ls --columns=application rustytsc) || fail "the repository can't be read"
    grep -qx io.github.hlalumiere.rustytsc <<< "$list" || fail "the repository lists: $list"
    pass "Flatpak's repository is added, its signature checked, and it lists the app"
    exit 0
    ;;
*) echo "usage: repos-test.sh apt|dnf|flatpak SITE" >&2; exit 2 ;;
esac
rustytsc --version
rustytsc-session --version
pass "the installed programs run"
