# More packages: the plan

Asked for on 2026-12-27, in this order: the `.deb`s for Ubuntu 26.04 and Debian 13, the
apt and dnf repositories, the AppImage, then Arch's AUR. **Steps 1 and 2 are built, on the
branch `packages`, and not released; the others aren't begun.** What is marked *assumed* was not
tried. It takes in the AppImage's own plan of 2026-12-26 (until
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
4. **Left for the release:** the version (a new package: 1.7.0), and README's and the wiki's
   install lines, whose file names change.

**Done when** each installs in a clean container and both programs give their version there,
and one session has run from the 26.04 package on a real desktop. Both done on 2026-12-27.

## 2. The apt and dnf repositories

Beside the Flatpak repository on GitHub Pages (`gh-pages`: about 8 MB with the Flatpak
alone, about 27 MB with these). They give the `.deb` and `.rpm` updates; until now each
release is downloaded by hand.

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
6. **Left for the release:** README's and the wiki's install lines; and once it is out,
   the published repositories tried on this machine, before the release is announced.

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

### Settle first, with a test build

1. **Sessions that outlive the app.** `rustytsc-session` is a process of its own, started
   from beside the launcher (`session_binary` in `crates/launcher/src/spawn.rs`), so from
   inside the AppImage's mount. If the mount goes when the launcher ends (*assumed*, to be
   tried), an open session loses its files. Ways out: the launcher starts sessions through
   `$APPIMAGE` itself, so each has a mount of its own; or the start script stays until the
   last session ends.
2. **FFmpeg's licence.** Ubuntu's build is GPL (*assumed*; `ffmpeg -L` says), which would
   count for the whole bundle. Otherwise build a small LGPL one, with only the codecs used:
   H.264 decoding in `crates/media`, and what FreeRDP takes from it (sound, video, camera
   and scaling; list them from `crates/freerdp-sys/build.rs` and FreeRDP's sources).
   H.264's patents are a separate question, for the user.
3. **VA-API.** libva has to fit the user's driver, which is outside the bundle. Try with
   the system's libva, and with ours, on another distribution than the build's.

If 1 or 2 has no good answer, stop there and go on with Arch.

### Then

1. **`scripts/package.sh --appimage`.** The staged folder (`dist/stage`) can be moved
   already: FreeRDP is found through `$ORIGIN/../lib/rustytsc`. Add GTK 4, libadwaita,
   OpenSSL, FFmpeg and the rest of what `ldd` names, and GTK's data: GSettings schemas,
   gdk-pixbuf loaders, icons. Built on Ubuntu 24.04, for that glibc or newer.
2. **Left to the system:** glibc, the graphics drivers with EGL and Wayland's client
   libraries, NVIDIA's `libcuda.so.1`, `libpipewire-0.3.so.0`. libsecret is loaded at run
   time too, so `ldd` doesn't name it: bundle it.
3. **A start script of our own.** linuxdeploy's GTK plugin is said to force X11
   (*assumed*); rustytsc needs Wayland. No environment of the bundle may reach programs
   that rustytsc opens, such as the browser.
4. **Desktop integration.** An AppImage installs no menu entry, icon or file types, and
   GNOME asks again for every window about shortcuts when it finds no entry (see
   `scripts/install-desktop.sh`). An "Add to my desktop" choice, whose entry names the
   AppImage's own path, and a way to take it out again.
5. **CI.** A build job; then `--version` and a start under a headless compositor on clean
   Ubuntu, Fedora, Debian and Arch. Pin the AppImage tools by digest, as the actions are.
   Whether FUSE is needed to start it belongs in the install instructions.
6. **Release.** The file among the release's assets and in `SHA256SUMS`, the notices of
   what it bundles in `THIRD-PARTY-NOTICES.md`, a signature and update information, and
   README, wiki and release notes.
7. **Live:** a session each on GNOME and KDE, with NVDEC and VA-API, sound, a saved
   password, and closing the launcher while the session runs.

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
