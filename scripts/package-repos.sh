#!/usr/bin/env bash
# rustytsc's own package repositories, signed, ready to serve as static files (CI publishes
# them on GitHub Pages at each release), made from the packages of one CI run:
#
#   OUT/repo/, OUT/rustytsc.flatpakref, .flatpakrepo    Flatpak's (scripts/flatpak-repo.sh)
#   OUT/apt/                 apt's: a suite for each Debian and Ubuntu release, its InRelease
#                            signed
#   OUT/apt/SUITE.sources    what apt needs to know of it, with the key: that key alone is
#                            taken for this repository, and it for no other
#   OUT/rpm/fedora/N/        dnf's, for Fedora N: the package and repomd.xml signed
#   OUT/rpm/rustytsc.repo    what dnf needs to know of it, with both checks on
#   OUT/rpm/key.asc          the key's public half, which that names
#   OUT/index.html           a page that says how to use them
#
# Usage: FLATPAK_GPG_KEY="$(cat private-key.asc)" scripts/package-repos.sh DIST OUT URL
# DIST holds the packages: a .deb for each release below, the .rpm and rustytsc.flatpak.
# FLATPAK_GPG_KEY is the armored private signing key, without a passphrase, for all three
# (CI takes it from a secret; scripts/flatpak-key.sh makes one). URL is where OUT will be
# served. Each run makes them new, with only these packages in them.
#
# Needs flatpak, dpkg-dev, createrepo-c, rpm and gpg (Ubuntu 26.04's, in CI).
set -euo pipefail
usage="usage: package-repos.sh DIST OUT URL"
DIST=${1:?$usage}
OUT=${2:?$usage}
URL=${3:?$usage}
URL=${URL%/}
: "${FLATPAK_GPG_KEY:?the armored private signing key}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fail() { echo "package-repos: $*" >&2; exit 1; }
for tool in gpg flatpak dpkg-scanpackages dpkg-deb createrepo_c rpm rpmsign; do
    command -v "$tool" > /dev/null || fail "$tool is missing"
done

# The releases that have a .deb: their name in the package's version (scripts/package.sh),
# and their codename, which is the suite's.
SUITES="ubuntu24.04:noble ubuntu26.04:resolute debian13:trixie"

# All of them there, once each, before anything is made.
one() { [ $# = 1 ] && [ -f "$1" ] || fail "not one package but: $*"; echo "$1"; }
for s in $SUITES; do
    deb="$(one "$DIST"/rustytsc_*+"${s%:*}"_amd64.deb)"
    [[ "$(dpkg-deb -f "$deb" Version)" = *"+${s%:*}" ]] || fail "$deb isn't for ${s%:*}"
done
rpm="$(one "$DIST"/rustytsc-*.fc*.x86_64.rpm)"
fedora="$(sed -nE 's/.*\.fc([0-9]+)\.x86_64\.rpm$/\1/p' <<< "$rpm")"
[ -n "$fedora" ] || fail "no Fedora release in $rpm"

bash "$here/flatpak-repo.sh" "$DIST/rustytsc.flatpak" "$OUT" "$URL"

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill gpg-agent 2>/dev/null; rm -rf "$GNUPGHOME"' EXIT
printf '%s\n' "$FLATPAK_GPG_KEY" | gpg --batch --quiet --import
unset FLATPAK_GPG_KEY
KEY=$(gpg --batch --with-colons --list-secret-keys | awk -F: '/^fpr:/ { print $10; exit }')
[ -n "$KEY" ] || fail "no secret key in FLATPAK_GPG_KEY"
sign() { gpg --batch --yes --quiet --local-user "$KEY" --digest-algo SHA512 "$@"; }

apt=$OUT/apt
for s in $SUITES; do
    suite=${s#*:}
    deb="$(one "$DIST"/rustytsc_*+"${s%:*}"_amd64.deb)"
    version="$(dpkg-deb -f "$deb" Version)"
    # Without the version's "+", which not every server and proxy reads alike in a URL.
    pool=pool/$suite/rustytsc_${version%%+*}_amd64.deb
    install -Dm644 "$deb" "$apt/$pool"
    index=main/binary-amd64
    dists=$apt/dists/$suite
    mkdir -p "$dists/$index/by-hash/SHA256"
    (cd "$apt" && dpkg-scanpackages --multiversion "pool/$suite" 2> /dev/null) > "$dists/$index/Packages"
    grep -qx "Version: $version" "$dists/$index/Packages" || fail "$suite's index doesn't have $version"
    gzip -9nk "$dists/$index/Packages"
    {
        printf '%s\n' "Origin: rustytsc" "Label: rustytsc" "Suite: $suite" "Codename: $suite" \
            "Date: $(LC_ALL=C date -Ru)" "Architectures: amd64" "Components: main" \
            "Description: rustytsc, a Remote Desktop (RDP) and VNC client for Wayland" \
            "Acquire-By-Hash: yes" "SHA256:"
        for f in Packages Packages.gz; do
            hash="$(sha256sum < "$dists/$index/$f" | cut -d' ' -f1)"
            printf ' %s %s %s\n' "$hash" "$(stat -c %s "$dists/$index/$f")" "$index/$f"
            # By its hash too: an index kept by a cache is never taken for the new one.
            cp "$dists/$index/$f" "$dists/$index/by-hash/SHA256/$hash"
        done
    } > "$dists/Release"
    sign --clearsign --output "$dists/InRelease" "$dists/Release"
    rm "$dists/Release"
    {
        printf '%s\n' "Types: deb" "URIs: $URL/apt" "Suites: $suite" "Components: main" "Architectures: amd64" "Signed-By:"
        # In a field of several lines, each starts with a space, and an empty one is a dot.
        gpg --batch --armor --export "$KEY" | sed -e 's/^$/./' -e 's/^/ /'
    } > "$apt/$suite.sources"
done

dir=$OUT/rpm/fedora/$fedora
mkdir -p "$dir"
cp "$rpm" "$dir/"
rpmsign --define "_openpgp_sign gpg" --define "_openpgp_sign_id $KEY" --define "_gpg_name $KEY" --define "_gpg_path $GNUPGHOME" \
    --addsign "$dir"/*.rpm > /dev/null
rpm -qp --nosignature --qf '%{OPENPGP:pgpsig}%{RSAHEADER:pgpsig}%{DSAHEADER:pgpsig}\n' "$dir"/*.rpm | grep -qi "${KEY: -16}" || fail "the .rpm isn't signed"
createrepo_c --quiet "$dir"
sign --armor --detach-sign --output "$dir/repodata/repomd.xml.asc" "$dir/repodata/repomd.xml"
gpg --batch --armor --export "$KEY" > "$OUT/rpm/key.asc"
# A Fedora release without packages of ours yet doesn't stop the system's own updates.
cat > "$OUT/rpm/rustytsc.repo" <<END
[rustytsc]
name=rustytsc
baseurl=$URL/rpm/fedora/\$releasever/
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$URL/rpm/key.asc
skip_if_unavailable=1
END

cat > "$OUT/index.html" <<END
<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>rustytsc package repositories</title>
<style>body { font: 16px/1.5 sans-serif; max-width: 52em; margin: 3em auto; padding: 0 1em; } code, pre { background: #eee; padding: .2em .4em; border-radius: 4px; } pre { padding: .8em; overflow-x: auto; }</style>
</head>
<body>
<h1>rustytsc package repositories</h1>
<p><a href="https://github.com/HLalumiere/rustytsc">rustytsc</a> is a Wayland-native Remote Desktop (RDP) client for Linux, which connects to VNC servers too. Installed from here, it is updated with the rest of your system. Everything is signed with the key <code>$KEY</code>.</p>
<h2>Ubuntu 24.04 and 26.04, Debian 13</h2>
<pre>sudo wget -O /etc/apt/sources.list.d/rustytsc.sources "$URL/apt/\$(. /etc/os-release; echo \$VERSION_CODENAME).sources"
sudo apt update
sudo apt install rustytsc</pre>
<p>After an upgrade to another release of Ubuntu or Debian, run them again: each release has packages of its own.</p>
<h2>Fedora $fedora</h2>
<pre>sudo dnf config-manager addrepo --from-repofile=$URL/rpm/rustytsc.repo
sudo dnf install rustytsc</pre>
<h2>Any other, with Flatpak</h2>
<pre>flatpak install --user $URL/rustytsc.flatpakref</pre>
<p>The GNOME runtime it needs comes from Flathub, which this adds if you don't have it. To add only the repository: <code>flatpak remote-add --user rustytsc $URL/rustytsc.flatpakrepo</code></p>
</body>
</html>
END
echo "apt ($(for s in $SUITES; do printf '%s ' "${s#*:}"; done | sed 's/ $//')) and Fedora $fedora signed with $KEY into $OUT"
