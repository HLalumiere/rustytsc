#!/usr/bin/env bash
# Turn a Flatpak bundle into rustytsc's own Flatpak repository, signed, ready to serve as
# static files (CI publishes it on GitHub Pages at each release):
#
#   OUT/repo/                  the OSTree repository, GPG-signed, with its appstream data
#   OUT/rustytsc.flatpakref    `flatpak install URL/rustytsc.flatpakref` installs the app,
#                              adds this repository for updates, and Flathub for the runtime
#   OUT/rustytsc.flatpakrepo   `flatpak remote-add rustytsc URL/rustytsc.flatpakrepo`
#   OUT/index.html             a short page saying the above
#
# Usage: FLATPAK_GPG_KEY="$(cat private-key.asc)" scripts/flatpak-repo.sh BUNDLE OUT URL
# FLATPAK_GPG_KEY is the armored private signing key, without a passphrase (CI takes it
# from a secret; scripts/flatpak-key.sh makes one). URL is where OUT will be served,
# without a trailing slash. Each run makes a fresh repository holding only this bundle's
# build: `flatpak update` needs nothing older.
set -euo pipefail
BUNDLE=${1:?usage: flatpak-repo.sh BUNDLE OUT URL}
OUT=${2:?usage: flatpak-repo.sh BUNDLE OUT URL}
URL=${3:?usage: flatpak-repo.sh BUNDLE OUT URL}
URL=${URL%/}
: "${FLATPAK_GPG_KEY:?the armored private signing key}"
APP=io.github.hlalumiere.rustytsc

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill gpg-agent 2>/dev/null; rm -rf "$GNUPGHOME"' EXIT
printf '%s\n' "$FLATPAK_GPG_KEY" | gpg --batch --quiet --import
KEY=$(gpg --batch --with-colons --list-secret-keys | awk -F: '/^fpr:/ { print $10; exit }')
[ -n "$KEY" ] || { echo "no secret key in FLATPAK_GPG_KEY" >&2; exit 1; }
PUBLIC=$(gpg --batch --export "$KEY" | base64 -w0)

rm -rf "$OUT"
mkdir -p "$OUT"
ostree_repo=$OUT/repo
# build-import-bundle wants an existing repository. An empty one is what `ostree init
# --mode=archive-z2` makes: these folders and this config (no ostree tool needed).
mkdir -p "$ostree_repo"/{objects,refs/heads,refs/mirrors,refs/remotes,state,tmp/cache,extensions}
printf '[core]\nrepo_version=1\nmode=archive-z2\n' > "$ostree_repo/config"
flatpak build-import-bundle --gpg-sign="$KEY" --gpg-homedir="$GNUPGHOME" "$ostree_repo" "$BUNDLE"
flatpak build-update-repo --gpg-sign="$KEY" --gpg-homedir="$GNUPGHOME" \
    --title=rustytsc --generate-static-deltas --prune "$ostree_repo"
# The branch the bundle was built on (flatpak-builder's default is master).
BRANCH=$(flatpak repo --branches "$ostree_repo" | awk -v app="app/$APP/" 'index($1, app) == 1 { split($1, p, "/"); print p[4]; exit }')
[ -n "$BRANCH" ] || { echo "$APP isn't in the repository" >&2; exit 1; }

cat > "$OUT/rustytsc.flatpakref" <<EOF
[Flatpak Ref]
Title=rustytsc
Name=$APP
Branch=$BRANCH
Url=$URL/repo/
SuggestRemoteName=rustytsc
Homepage=https://github.com/HLalumiere/rustytsc
IsRuntime=false
RuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo
GPGKey=$PUBLIC
EOF

cat > "$OUT/rustytsc.flatpakrepo" <<EOF
[Flatpak Repo]
Title=rustytsc
Url=$URL/repo/
Homepage=https://github.com/HLalumiere/rustytsc
Comment=rustytsc, a Wayland-native Remote Desktop (RDP) and VNC client for Linux
GPGKey=$PUBLIC
EOF

cat > "$OUT/index.html" <<EOF
<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>rustytsc Flatpak repository</title>
<style>body { font: 16px/1.5 sans-serif; max-width: 46em; margin: 3em auto; padding: 0 1em; } code, pre { background: #eee; padding: .2em .4em; border-radius: 4px; } pre { padding: .8em; overflow-x: auto; }</style>
</head>
<body>
<h1>rustytsc Flatpak repository</h1>
<p><a href="https://github.com/HLalumiere/rustytsc">rustytsc</a> is a Wayland-native Remote Desktop (RDP) client for Linux, which connects to VNC servers too. This repository has its Flatpak, signed. To install it, and get its updates with <code>flatpak update</code>:</p>
<pre>flatpak install --user $URL/rustytsc.flatpakref</pre>
<p>The GNOME runtime it needs comes from Flathub, which this adds if you don't have it.</p>
<p>To add only the repository: <code>flatpak remote-add --user rustytsc $URL/rustytsc.flatpakrepo</code></p>
</body>
</html>
EOF
echo "$APP//$BRANCH signed with $KEY into $OUT"
