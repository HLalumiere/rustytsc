# Status (2026-11-29)

## Done
- Plan approved and saved: [PLAN.md](PLAN.md).
- Repo root moved: `.git` (remote `https://github.com/HLalumiere/mstsc-linux.git`, branch `main`) now lives at `D:\Code\mstsc-linux`. Nothing is committed yet.

## Blockers found
- No Rust toolchain on the Windows host (`cargo`/`rustc` not found).
- WSL2 failed to start (`HCS_E_SERVICE_NOT_AVAILABLE`, "a required feature is not installed"). Turn on the Windows features *Virtual Machine Platform* and *Windows Subsystem for Linux*, then reboot and run `wsl -d Ubuntu-24.04`.

## Next steps
1. After the reboot, confirm WSL starts. Inside Ubuntu 24.04, install rustup and the FreeRDP build deps (cmake, ninja, libssl-dev, libwayland-dev, libxkbcommon-dev, libva-dev, libpipewire-0.3-dev, libgtk-4-dev, libadwaita-1-dev, libkrb5-dev, libpcsclite-dev, libusb-1.0-0-dev, libcups2-dev, libfuse3-dev, ffmpeg dev libs).
2. Add README.md, .gitignore and LICENSE (license not chosen yet).
3. M0: Cargo workspace scaffold, then the `rdpfile` and `layout` crates with unit tests. Both are pure Rust and can also build on Windows if rustup is installed there.
4. M0: vendor FreeRDP 3.x as a submodule and write `freerdp-sys` bindgen.
