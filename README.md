# mstsc-linux

A Wayland-native Remote Desktop (RDP) client for Linux that aims for feature parity with Windows `mstsc.exe`:

- multi-monitor fullscreen (`/multimon`, `/span`, `selectedmonitors`), with one fullscreen surface per output
- GPU-accelerated rendering (RDPGFX, H.264 AVC420/AVC444 through VA-API zero-copy)
- full support for standard `.rdp` files and an mstsc-compatible command line
- every redirection and auth feature that can work on Linux (gateway, NLA/Kerberos, smartcard, audio, clipboard, drives, printers, USB, cameras, RemoteApp)

Built in Rust on top of [FreeRDP 3](https://github.com/FreeRDP/FreeRDP).

**Status:** early development (milestone M0). See [docs/PLAN.md](docs/PLAN.md) and [docs/STATUS.md](docs/STATUS.md).

## Development

Ubuntu 24.04 (WSL2 or bare metal):

```sh
bash scripts/setup-wsl.sh
cargo test --workspace
```
