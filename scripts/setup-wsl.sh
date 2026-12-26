#!/usr/bin/env bash
# One-time dev environment setup for Ubuntu 24.04 or 26.04 (WSL2 or bare metal).
set -euo pipefail

echo "==> Installing build dependencies (sudo)"
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential pkg-config cmake ninja-build git curl ca-certificates clang libclang-dev \
  libssl-dev libkrb5-dev libpcsclite-dev libusb-1.0-0-dev libcups2-dev libfuse3-dev \
  libwayland-dev wayland-protocols libxkbcommon-dev libegl-dev libgles-dev libdrm-dev \
  libva-dev libavcodec-dev libavformat-dev libavutil-dev libswscale-dev libswresample-dev \
  libv4l-dev libfido2-dev libcbor-dev liburiparser-dev libopus-dev \
  libpipewire-0.3-dev libpulse-dev libasound2-dev \
  libcairo2-dev libpango1.0-dev libgtk-4-dev libadwaita-1-dev libsecret-1-dev libcjson-dev libjson-c-dev zlib1g-dev \
  sway grim

if ! command -v cargo >/dev/null 2>&1 && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
  echo "==> Installing Rust via rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile default
fi
# A distro cargo has neither the env file nor rustup (as in scripts/cargo.sh).
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && source "$HOME/.cargo/env"
if command -v rustup >/dev/null 2>&1; then
  rustup component add clippy rustfmt
else
  echo "==> cargo here isn't rustup's: clippy and rustfmt come from where it came from, and it must be Rust $(sed -n 's/^rust-version = "\(.*\)"/\1/p' "$(dirname "$0")/../Cargo.toml") or later"
fi

echo "==> Toolchain"
cargo --version
rustc --version
cmake --version | head -1
echo "==> Done"
