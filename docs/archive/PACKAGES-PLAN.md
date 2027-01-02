# More packages: the plan

(Archived 2027-01-02: all is done but the AUR, which takes no new accounts. Since that day CI
only builds the packages by itself; it installs and tries them when started by hand with its
tests.)

Asked for on 2026-12-27, in this order: the `.deb`s for Ubuntu 26.04 and Debian 13, the
apt and dnf repositories, the AppImage, then Arch's AUR. **Steps 1 and 2 are done, in
1.7.0, and step 3 in 1.8.0; step 4 is ready in 1.8.1, and not in the AUR yet.** What is marked *assumed* was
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
6. **Tried, published** (2026-12-27): 1.7.0 and 1.8.0 from the apt repository on this
   machine; dnf and Flatpak took 1.7.0 in clean containers. The update from 1.7.0 to 1.8.0
   came through on Ubuntu 26.04 (this machine), 24.04, Debian 13 and Fedora 45 (sandboxes).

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
2. **FFmpeg, ours, is for sound alone.** Ubuntu's is GPL and brings about 97 libraries, so
   `scripts/appimage.sh` builds FFmpeg 8.1.4 as LGPL 2.1, with only the codecs used.
3. **H.264 is the system's** (the user's decision, 2026-12-27): its patents are licensed by
   the copy, so there is no decoder or encoder in the file. The session loads the system's
   libavcodec when it runs, 60 to 63 (FFmpeg 6 to 9), with NVDEC and VA-API as that has them
   (`crates/media/src/system.rs`). FFmpeg moves its fields between versions: where they are
   is in `layouts.rs`, which `scripts/ffmpeg-layouts.sh` writes from FFmpeg's own headers.
   Without one, H.264 isn't offered to the server, the rest works, and rustytsc says once
   what to install. A camera's pictures go as it gives them (MJPEG or raw), never made
   into H.264: not tried with a camera. All behind the feature `system-ffmpeg`, which only `scripts/appimage.sh` turns on: the .deb, the .rpm and the
   Flatpak link the distribution's or the runtime's, as before.
4. **Two FFmpegs in one process.** The system's brings cairo, pango, OpenSSL and more, of
   which ours may be older with the same names; on openSUSE the loader took our libavcodec
   for its own. So the session's libraries have names of their own (`rustytsc-…`), in a
   folder of their own, and the system's FFmpeg is loaded to look in itself first
   (`RTLD_DEEPBIND`). The app's keep the usual names, as system modules loaded into it share
   them. ICU's data, 30 MB, is there once for both.
5. **Fedora's and openSUSE's own FFmpeg** decode H.264 by OpenH264: in software only, and
   VNC's H.264 without the stream's own word on its colours. Three of crates/media's tests
   fail with it, on what is the usual decoder's alone (its padding, and a replay after a
   GPU's failure, which can't happen there). RPM Fusion's passes them all.

### What it is

`scripts/appimage.sh` makes one file of about 49 MB, for glibc 2.39 or newer.

- **Bundled:** GTK 4, libadwaita, OpenSSL, FFmpeg for sound, libsecret and the rest, with GTK's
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
  Ubuntu 24.04, Debian 13, Fedora 45 and Arch (`scripts/appimage-test.sh`), first without
  FFmpeg, then decoding a picture with theirs; Arch's holds up no merge. FFmpeg and the AppImage runtime are pinned by checksum, and
  `scripts/newer-releases.sh` says when FFmpeg has a newer one.
- **What it needs** is said in every release's notes, from
  `packaging/release-appimage.md` (the release job adds it to the tag's text).
- **Release:** the file and its `.zsync` (for update tools) are among the assets, the file in
  `SHA256SUMS`, and the bundled libraries, their licences and sources are listed inside, in
  `usr/share/doc/rustytsc`.

- **Without FUSE:** `--appimage-extract` once, then `squashfs-root/AppRun`. Not
  `--appimage-extract-and-run`: all its starts share one folder in `/tmp`, whose name
  anybody can work out, and the end of any of them deletes it, under a running session too.

### Left

1. **Live:** a session each on GNOME and KDE, with NVDEC and VA-API, sound, a saved
   password, and closing the app while the session runs. A camera.
2. **A signature** in the file. Nothing checks one when it starts; `SHA256SUMS` is there.
3. The wiki's Installing page, with the release.

## 4. Arch (AUR)

`rustytsc`, built from source on each user's computer (the name was free on 2026-12-27).
Not a `-bin`: it would break each time Arch moves FFmpeg to a new library version.

### What it is (2026-12-27)

- **The recipe** is made from `packaging/aur` by `scripts/aur.sh`: it fills in the version,
  the sources' checksums and FreeRDP's commit, and writes `.SRCINFO`. FreeRDP is a submodule,
  which GitHub's archives leave out, so it is a second source. The script compares both
  archives with the tag before it takes their checksums. The package is laid out as the
  others (`scripts/package.sh`), our FreeRDP in `/usr/lib/rustytsc`.
- **Arch's versions** (FFmpeg 9.1, OpenSSL 4.1, Rust 1.101) needed no change in rustytsc.
  Three things came out of it, all in **1.8.1**, so the AUR starts there:
  - FreeRDP turned sndio, GStreamer and systemd's journal on where they are installed, so
    the package would have needed whatever the computer that built it had. Off now, as they
    were in every other package.
  - FreeRDP looked for add-ins to load and for settings under the folder it was built in.
    Where that was in `/tmp`, as many build AUR packages, another user of the computer could
    make the folder again and put a library there. The paths are fixed ones now, only root's
    (`crates/freerdp-sys/build.rs`), and `scripts/package.sh` refuses a build that names its
    folder. (In the packages released so far the folder is `/__w/…`, CI's, which only root
    can make.)
  - A test of VNC's TLS failed: OpenSSL 4's server won't send the weak key the test server
    is to be refused for. rustytsc's own check was right; the test knows OpenSSL 4 now.
- **CI:** the `aur` job builds, installs and runs it in an Arch container
  (`scripts/aur-test.sh`). It holds up no merge. Once a week it builds the newest release's
  recipe instead, with that day's Arch: that failing says the recipe in the AUR is broken.

### Until it can be published

The AUR takes no new accounts (seen 2026-12-28), since the malicious packages of June 2026.
In August its maintainers said that they approve nobody by hand, and no date is known
([forum](https://bbs.archlinux.org/viewtopic.php?id=314858)). So each release has the recipe
attached, as `rustytsc-VERSION-arch-recipe.tar.gz` (`scripts/aur.sh --archive`, by the release
job), and its notes say why and how: `packaging/release-arch.md`, which the job adds as it
does the AppImage's. 1.8.1 was out already, and a published release takes no more files (they
are immutable): its notes have the recipe written from its source instead.

Once it is in the AUR, change `packaging/release-arch.md`, the README and the wiki's Installing.

### Publishing it

1. **From the user:** an AUR account with an SSH key made for it, and the name and address
   to put on the `Maintainer` line and the commits, which are public for good.
2. After a release: `scripts/aur.sh`, then `dist/aur`'s files are committed to
   `ssh://aur@aur.archlinux.org/rustytsc.git` and pushed, by the user.
3. When Arch moves FFmpeg, OpenSSL or ICU to a new library version, the package has to be
   built again: `scripts/aur.sh --rel=2`, and so on, tells its users.

**AI-written recipes:** the AUR's submission rules and Arch's package guidelines don't
mention them (read 2026-12-27). A forum administrator wrote in June 2026 that there is no
policy for the whole project, and that some work on one.
