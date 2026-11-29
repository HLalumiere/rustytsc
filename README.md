# mstsc-linux

A Wayland-native Remote Desktop (RDP) client for Linux that aims for feature parity with Windows `mstsc.exe`:

- multi-monitor fullscreen (`/multimon`, `/span`, `selectedmonitors`), with one fullscreen surface per output
- GPU-accelerated rendering (RDPGFX, H.264 AVC420/AVC444 through VA-API zero-copy)
- full support for standard `.rdp` files and an mstsc-compatible command line
- every redirection and auth feature that can work on Linux (gateway, NLA/Kerberos, smartcard, audio, clipboard, drives, printers, USB, cameras, RemoteApp)

Built in Rust on top of [FreeRDP 3](https://github.com/FreeRDP/FreeRDP).

**Status:** early development (milestone M0). See [docs/PLAN.md](docs/PLAN.md) and [docs/STATUS.md](docs/STATUS.md).

<https://claude.ai/artifact/JcJ2NCDY4DX95hNCzr5acA>

## Development

Ubuntu 24.04 (WSL2 or bare metal):

```sh
git submodule update --init --depth 1   # vendor/FreeRDP, pinned to 3.33.1
bash scripts/setup-wsl.sh               # build deps + Rust
bash scripts/cargo.sh test --workspace  # cargo with the target dir on the Linux filesystem
bash scripts/freerdp-features.sh        # show which FreeRDP features/channels were built
```

The first build compiles FreeRDP from `vendor/FreeRDP`, which takes several minutes. Use
`cargo build -p freerdp-sys --no-default-features --features system` to link against a
system FreeRDP 3 instead.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

FreeRDP (`vendor/FreeRDP`) is a separate project under the Apache License 2.0.
