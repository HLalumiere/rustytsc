# More packages: the plan

Asked for on 2026-12-27, in this order: the `.deb`s for Ubuntu 26.04 and Debian 13, the
apt and dnf repositories, the AppImage, then Arch's AUR. **Steps 1 and 2 are done, in
1.7.0; step 3 is built and not released; step 4 isn't begun.** What is marked *assumed* was
not tried. It takes in the AppImage's own plan of 2026-12-26 (until
then `docs/APPIMAGE-PLAN.md` on the branch `appimage`).

Each step stands on its own and can be released without the next. A new package raises the
minor version (docs/PLAN.md, "Versions"). Merging, tagging and releasing wait for the user's
word. README, the wiki's Installing page and docs/STATUS.md follow with each release.

## 1. The .deb for Ubuntu 26.04 and Debian 13

One `.deb` can't serve them all: `scripts/package.sh` reads the dependencies from the
libraries it linked, and FFmpeg's differ (the distributions' package lists, 2026-12-27):

| | FFmpeg | GTK | libadwaita | Rust |
|---|---|---|---|---|
| Ubuntu 24.04 (today's) | libavcodec60 | 4.14 | 1.5 | 1.75 |
| Debian 13 | libavcodec61 | 4.18 | 1.7 | 1.85 |
| Ubuntu 26.04 | libavcodec62 | 4.22 | 1.9 | 1.93 |

All have the GTK 4.14 and libadwaita 1.5 the launcher asks for. Rust comes from CI's
pinned toolchain, not from the distribution.

1. **CI.** The `deb` and `deb-install` jobs run once per distribution, each in a container
   pinned by digest (one list for both jobs), each with an artifact of its own
   (`deb-ubuntu24.04`, `deb-ubuntu26.04`, `deb-debian13`). The notices have a job of their
   own, `notices`, which every package takes them from.
2. **Versions.** The package's version names the release it is for, from `/etc/os-release`:
   `1.7.0+ubuntu24.04`, `1.7.0+ubuntu26.04`, `1.7.0+debian13`. By `dpkg --compare-versions`
   each is newer than 1.6.4 and than the same version without a suffix, 26.04's is newer
   than 24.04's, and 1.7.1's for 24.04 is newer than 1.7.0's for 26.04. GitHub keeps a `+`
   in an asset's name (other projects' releases have it).
3. **Release.** `scripts/release-run.sh` and the release job both ask for all three, so that
   none can be left out. A release from before this has the old artifacts: to publish one
   again, start the run on its own tag.
**Done when** each installs in a clean container and both programs give their version there,
and one session has run from the 26.04 package on a real desktop. Both done on 2026-12-27.

## 2. The apt and dnf repositories

Beside the Flatpak repository on GitHub Pages (`gh-pages`: about 8 MB with the Flatpak
alone, about 27 MB with these). They give the `.deb` and `.rpm` updates; before 1.7.0 each
release was downloaded by hand.

1. **Publishing.** `scripts/package-repos.sh` makes all three from one run's packages, with
   Ubuntu 26.04's tools, and a page that says how to use them; the `publish-repos` job (it
   was `flatpak-repo`) puts them in place of the whole `gh-pages` branch. Only the newest
   release is published, and only its build is in them.
2. **apt.** A suite each for `noble`, `resolute` and `trixie`, with `InRelease` signed, and
   a `SUITE.sources` file that holds our key in its `Signed-By`: one file to fetch, and the
   key counts for no other repository. The `.deb`s are the release's own; their names in
   the repository leave out the `+` part, which not every server reads alike in a URL.
3. **dnf.** A folder per Fedora release (45 is the only one built), the package and
   `repomd.xml` signed, and `rustytsc.repo` with both checks on. The `.rpm` there differs
   from the release's by its signature. On a Fedora release we have no folder for, dnf goes
   on without us.
4. **The key** is the Flatpak's (`FLATPAK_GPG_KEY`, ed25519): apt on all three and Fedora's
   rpm take its type. So one secret to guard, and losing it would touch all three.
5. **Tests, on every run of CI,** with a key made for the run and the repositories served
   locally (`scripts/repos-test.sh`), in a clean container of each release: a changed index,
   one signed by someone else and a changed package are refused, and `apt upgrade` or `dnf
   upgrade` takes an older version to this one.
6. **Tried, published** (2026-12-27): this machine runs 1.7.0 from the apt repository; dnf
   and Flatpak took it in clean containers. **Left:** an update from one published release to
   the next, once there is a second.

After an upgrade of the distribution, Ubuntu's upgrader turns other people's repositories
off, and each release has a suite of its own: the `.sources` file is fetched again (the page
says so).

**Done when** `apt upgrade` and `dnf upgrade` take an installed release to the next one.

## 3. The AppImage

### What it is for

People who don't want Flatpak, or want USB devices and drives without its sandbox, on a
distribution the .deb and the .rpm aren't for. Against it: a much bigger download (a guess:
60 to 100 MB, against 5 MB), and the libraries inside get security fixes only when we
release.

### Settled with a test build (2026-12-27)

1. **Sessions outlive the app** as they are. The AppImage stays mounted while any program
   holds the pipe its runtime gave it, and a session inherits it: with the app gone the
   session keeps its files, and the mount goes with the last session.
2. **FFmpeg.** Ubuntu's is GPL and brings about 97 libraries, so `scripts/appimage.sh`
   builds FFmpeg 8.1.4 as LGPL 2.1, with only the codecs used. Cameras are encoded with
   OpenH264 (BSD, Ubuntu's build).
3. **VA-API** works with the system's libva, tried with NVIDIA's driver for it (not on AMD
   or Intel). Ours is only for a system that has none: a driver asks for a libva as new as
   the one it was built with, and Ubuntu 24.04's is older than many.

### What it is

`scripts/appimage.sh` makes one file of about 41 MB, for glibc 2.39 or newer.

- **Bundled:** GTK 4, libadwaita, OpenSSL, FFmpeg, libsecret and the rest, with GTK's
  settings, icons and picture loaders. Each library finds the others beside itself
  (`$ORIGIN`), so there is no `LD_LIBRARY_PATH`.
- **Left to the system:** glibc, the C++ runtime, the graphics drivers with EGL and GBM,
  Wayland's and X11's libraries, NVIDIA's, PipeWire, and also GLib, fontconfig, FreeType and
  HarfBuzz: with ours, a system's video driver didn't load, and newer font settings gave
  warnings.
- **No start script:** `AppRun` is the program. `crates/bundle` sets what GTK and OpenSSL
  need and gives programs rustytsc opens (the browser) their environment back.
- **The menu entry:** "Add to the Applications Menu" and "Remove from the Applications Menu"
  in the menus of the dialog and the manager, and `--add-to-menu` and `--remove-from-menu`
  (`crates/launcher/src/appimage.rs`). An entry whose file is gone is put right by the next
  start.
- **CI:** the `appimage` job builds it; `appimage-run` starts it in clean containers of
  Ubuntu 24.04, Debian 13, Fedora 45 and Arch (`scripts/appimage-test.sh`), Arch without
  holding up a merge. FFmpeg and the AppImage runtime are pinned by checksum, and
  `scripts/newer-releases.sh` says when FFmpeg has a newer one.
- **Release:** the file and its `.zsync` (for update tools) are among the assets, the file in
  `SHA256SUMS`, and the bundled libraries, their licences and sources are listed inside, in
  `usr/share/doc/rustytsc`.

- **Without FUSE:** `--appimage-extract` once, then `squashfs-root/AppRun`. Not
  `--appimage-extract-and-run`: all its starts share one folder in `/tmp`, whose name
  anybody can work out, and the end of any of them deletes it, under a running session too.

### Left

1. **For the user, before a release:** H.264's patents. The AppImage would be the first
   package of ours to carry an H.264 decoder and encoder; the others use the
   distribution's.
2. **Live:** a session each on GNOME and KDE, with NVDEC and VA-API, sound, a saved
   password, and closing the app while the session runs.
3. **A signature** in the file. Nothing checks one when it starts; `SHA256SUMS` is there.
4. The wiki's Installing page, with the release.

## 4. Arch (AUR)

1. **A trial build in an Arch container.** Arch has FFmpeg 9.1 (2026-12-27), newer than any
   in the table above: our FreeRDP and `crates/media` may need changes for it (*assumed*).
2. **The recipe.** `rustytsc`, built from source (the name was free on 2026-12-27). Not a
   `-bin`: it would break each time Arch moves FFmpeg to a new library version. With our own
   FreeRDP in `/usr/lib/rustytsc`, as the other packages: it is a git submodule, which
   GitHub's source archives leave out, so the recipe names it as a second source, at its
   exact commit.
3. **CI.** Built and installed in an Arch container once a week and by hand before a
   release. Arch changes all the time, so its failure doesn't hold up a merge.
4. **Updating.** A script writes the version, the checksums and `.SRCINFO`; the user pushes
   them to the AUR. By CI later, if wanted, with a key of its own.

**From the user:** an AUR account with an SSH key, and first a look at the AUR's rules of the
day on AI-written recipes (Flathub's ruled it out: docs/STATUS.md, "Packages").

**Done when** it builds in a clean Arch container, and the smoke tests that can run there pass.
