## Arch Linux: build it with the recipe

**Why it is here and not in the AUR:** the AUR is where Arch users would look for rustytsc, but it takes no new accounts at the moment, after [a wave of malicious packages](https://archlinux.org/news/active-aur-malicious-packages-incident/), so rustytsc can't be published there yet. Until it can, the same recipe is attached to each release.

Download `rustytsc-VERSION-arch-recipe.tar.gz` below, then:

```sh
sudo pacman -Syu --needed base-devel
tar -xzf rustytsc-VERSION-arch-recipe.tar.gz
cd rustytsc-VERSION-arch-recipe
less PKGBUILD    # what it does: worth reading before you build any recipe
makepkg -si
```

`makepkg` downloads this release's source, builds it, runs its tests and installs it with pacman. That takes a few minutes. `sudo pacman -R rustytsc` removes it.

- **It doesn't update itself.** For a new version, download the new release's recipe.
- **If rustytsc stops starting after a system update,** Arch has moved to a newer FFmpeg or OpenSSL, say: build it again in the same folder, with `makepkg -sif`.
