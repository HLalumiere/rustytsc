# RAVU

The enlarge filter "RAVU (experimental)": ravu-zoom-ar-r3-rgb by Bin Jin, from
https://github.com/bjin/mpv-prescalers (commit b3f0a59d68f33b7162051ea5970a5169558f0ea2),
under the GNU Lesser General Public License, version 3 or later:
[COPYING.LESSER](COPYING.LESSER), which adds to the GNU General Public License,
[COPYING](COPYING). This folder is under that licence, not under rustytsc's own.

The session has these files built in. To use a changed RAVU, change them and build rustytsc
again. Its notice and both licences are in the packages' `THIRD-PARTY-NOTICES.md`
(`scripts/notices.sh`).

- `ravu-zoom-ar-r3-rgb.glsl`: the shader of `ravu-zoom-ar-r3-rgb.hook`, unchanged, without
  mpv's `//!` lines and without its tables. `../ravu.rs` gives it the names mpv would.
- `ravu_zoom_lut3.bin` (45 x 2592) and `ravu_zoom_lut3_ar.bin` (18 x 2592): its tables, of four
  numbers a place, as 16-bit floats, little end first (the file has them as 32-bit ones in
  hexadecimal, for a texture of 16-bit ones).
