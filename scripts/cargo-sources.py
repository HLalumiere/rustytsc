#!/usr/bin/env python3
"""The Rust crates' sources for the Flatpak build (flatpak-builder has no network while
building), from Cargo.lock alone: each crate's archive from static.crates.io with the
sha256 Cargo.lock records, unpacked under cargo/vendor, and a cargo config that builds
from there.

Usage: scripts/cargo-sources.py Cargo.lock packaging/cargo-sources.json

It does what flatpak-cargo-generator.py (flatpak-builder-tools) does for crates.io
crates, with nothing to download or install: the hashes come from the reviewed
Cargo.lock, and a crate from anywhere else (git, another registry) is refused."""

import json
import re
import sys
import tomllib

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
CRATES_URL = "https://static.crates.io/crates"
VENDOR = "cargo/vendor"
# A crate's name and version as they go into a URL and a folder name.
NAME = re.compile(r"[A-Za-z0-9_-]+")
VERSION = re.compile(r"[0-9A-Za-z.+-]+")
SHA256 = re.compile(r"[0-9a-f]{64}")


def sources(lock):
    out = []
    for p in lock.get("package", []):
        source = p.get("source")
        if source is None:
            continue  # the workspace's own crates
        name, version, checksum = p["name"], p["version"], p.get("checksum", "")
        where = f"{name} {version}"
        if source != CRATES_IO:
            sys.exit(f"cargo-sources: {where} comes from {source}, not crates.io")
        if not (NAME.fullmatch(name) and VERSION.fullmatch(version) and SHA256.fullmatch(checksum)):
            sys.exit(f"cargo-sources: {where}: an odd name, version or checksum ({checksum!r})")
        dest = f"{VENDOR}/{name}-{version}"
        out.append({
            "type": "archive",
            "archive-type": "tar-gzip",
            "url": f"{CRATES_URL}/{name}/{name}-{version}.crate",
            "sha256": checksum,
            "dest": dest,
        })
        out.append({
            "type": "inline",
            "contents": json.dumps({"package": checksum, "files": {}}),
            "dest": dest,
            "dest-filename": ".cargo-checksum.json",
        })
    out.append({
        "type": "inline",
        "contents": f'[source.vendored-sources]\ndirectory = "{VENDOR}"\n\n[source.crates-io]\nreplace-with = "vendored-sources"\n',
        "dest": "cargo",
        "dest-filename": "config.toml",
    })
    return out


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: cargo-sources.py Cargo.lock OUT.json")
    with open(sys.argv[1], "rb") as f:
        lock = tomllib.load(f)
    out = sources(lock)
    with open(sys.argv[2], "w") as f:
        json.dump(out, f, indent=4)
        f.write("\n")
    print(f"cargo-sources: {(len(out) - 1) // 2} crates")


if __name__ == "__main__":
    main()
