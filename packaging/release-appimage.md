## The AppImage: what it needs

- **An x86-64 system with glibc 2.39 or newer:** Ubuntu 24.04, Debian 13, Fedora 40, openSUSE Tumbleweed or Arch, and anything newer or built on them.
- **FUSE 3 to start:** the package `fuse3`, which most desktops have. Without it, unpack the file once with `--appimage-extract` and start `squashfs-root/AppRun`.
- **Your distribution's FFmpeg for H.264 video** (FFmpeg 6 to 9). The AppImage has no H.264 of its own. Everything else works without it, but remote computers then send their picture in other ways, which can take more bandwidth, and the graphics card doesn't decode video. Install it before or after; the next connection uses it.

- **Your distribution's SPICE library**, for SPICE connections only: `libspice-client-glib-2.0-8` on Ubuntu and Debian, `spice-glib` on Fedora, `libspice-client-glib-2_0-8` on openSUSE, `spice-gtk` on Arch. Without it, a SPICE connection says what to install.

| System | To install FFmpeg |
|---|---|
| Ubuntu, Debian | `sudo apt install ffmpeg` |
| Fedora | `ffmpeg-libs` from [RPM Fusion](https://rpmfusion.org/Configuration) |
| openSUSE | `ffmpeg` from [Packman](https://en.opensuse.org/Additional_package_repositories#Packman) |
| Arch | `sudo pacman -S ffmpeg` |

Fedora's and openSUSE's own FFmpeg decode H.264 without the graphics card; the ones above decode it there too.

The other packages need nothing more: they bring in what they use.
