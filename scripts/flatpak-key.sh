#!/usr/bin/env bash
# Make the key that signs rustytsc's package repositories (Flatpak's, apt's and dnf's), once,
# and give it to CI.
# Run it yourself (Git Bash on Windows, or Linux), with gpg and a signed-in gh:
#
#   bash scripts/flatpak-key.sh
#
# It makes an ed25519 signing key without a passphrase (CI signs unattended), stores it as
# the repository secret FLATPAK_GPG_KEY, and keeps a copy in ~/rustytsc-flatpak-key.asc,
# readable only by you on Linux (Windows ignores that): put that copy in your password
# manager, then delete the file.
# Lose the key and every installed copy, of all three, has to re-add its repository to get
# updates, so keep the copy. The key itself is never printed.
set -euo pipefail
REPO=HLalumiere/rustytsc
BACKUP=$HOME/rustytsc-flatpak-key.asc
[ -e "$BACKUP" ] && { echo "$BACKUP exists already: is there a key? Remove it first to make a new one." >&2; exit 1; }
gh auth status > /dev/null 2>&1 || { echo "gh isn't signed in: run gh auth login first" >&2; exit 1; }

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill gpg-agent 2>/dev/null; rm -rf "$GNUPGHOME"' EXIT
gpg --batch --quiet --passphrase '' --quick-gen-key "rustytsc Flatpak repository <https://github.com/HLalumiere/rustytsc>" ed25519 sign never
KEY=$(gpg --batch --with-colons --list-secret-keys | awk -F: '/^fpr:/ { print $10; exit }')

umask 077
gpg --batch --armor --export-secret-keys "$KEY" > "$BACKUP"
gh secret set FLATPAK_GPG_KEY --repo "$REPO" < "$BACKUP"
echo "Made signing key $KEY."
echo "It is the secret FLATPAK_GPG_KEY of $REPO now, and its copy is in $BACKUP."
echo "Put that copy in your password manager, then delete the file."
