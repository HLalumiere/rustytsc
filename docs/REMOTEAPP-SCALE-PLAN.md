# RemoteApp windows at each screen's own scale: the plan

Asked for on 2026-12-28. **Nothing here is built** but the probe of step 1 (branch
`remoteapp-own-scale`). What is marked *assumed* was not tried.

Windows is told one scale for all monitors, the largest monitor's (`Layout::at_one_scale`), and
draws every window at it. On a screen with a larger scale, windows are enlarged here. The goal:
Windows draws each window at the scale of the screen it is on, and its text is as sharp there
as a local program's.

## What is there already
- **A window changes monitor in Windows once for a move, not on the way.** While it is dragged
  the desktop moves our window and Windows' stays where it was (`Rail::held`). Dropped, and on
  another screen alone (`on_screens`), it is sent to that screen's monitor (`rail_place`), or
  restored, moved and maximized again (`rail_move_over`). In the logs of 2026-12-28 Windows
  answered such a move in 16 to 31 ms.
- **The size on the screen stays the same.** A window of 1000x700 at 100 % is 1250x875 at 125 %:
  1000x700 logical pixels in both. Only the picture gets finer.
- **There is a picture for the time between.** The enlarge filters draw a window at one scale
  sharp enough on a screen of another, as they do now for good.

So what looked like the hard part, a window drawn anew while it is being dragged, doesn't come
up: it is enlarged until dropped, then drawn anew once.

## What isn't known
No log shows it: until 1.8.5 Windows was told of each scale, but no window was put on a monitor
of another scale than the largest one's then (`rail_monitor` said there was no room).
1. Does Windows size the window anew when a move of ours puts it on a monitor at another scale?
   *Assumed:* yes, for programs that follow each monitor's scale (Office, Notepad), by the ratio
   of the two scales, rounded its own way.
2. In what order, and how fast: the place, the size, the surface at the new size, its first
   whole picture.
3. What comes for a program that doesn't follow: the same size, a larger one stretched by
   Windows, or a small surface to be stretched here
   (`RDPGFX_MAP_SURFACE_TO_SCALED_WINDOW_PDU`)? Its target size is read
   (`GfxOp::MapWindow`), but nothing uses it for windows.
4. Menus, dialogs and the cursor: which scale each is drawn at, just after such a move above all.

## The design
**A scale for each window**, in place of `Rail::scale()`: how many remote pixels its *picture*
has to a logical one. A toplevel's is that of the monitor it is on in Windows; a menu's is its
window's. 13 places read `Rail::scale()` today, and the cursor (`rail_scale` in `app.rs`), which
takes that of the window under the pointer.

**It changes together with the size and the picture.** Windows' word that the window is on the
new monitor comes with the old size. Taken at once, 1000 pixels at 125 % would show the window
800 wide for a moment, then 1000 again. So after a move to a monitor of another scale:

| Until | Shown |
|---|---|
| the new size is told | the last picture, enlarged (or made smaller), at the size it had |
| a picture at that size is there | the same |
| both are | the new picture, size and scale in one commit |
| neither came in time (1 s, as `AWAIT_SIZE_MAX`) | the program doesn't follow: its picture keeps its scale, enlarged as now |

The logical size may be off by a pixel from rounding. It must not go back to Windows as a size
of the desktop's own (`desktop_sized`), or the window would creep with each move.

**A new window** opens on the monitor Windows picks, and on the screen the desktop picks. Where
those differ in scale it would be drawn twice, visibly. To look at once the rest works: holding
its first picture back a moment, as menus do.

**What stays:** the enlarge filters, for the time between and for programs that don't follow;
one scale for all where the screens can't be told apart (WSLg passes whole scales only).

## Steps
1. **The probe** (needs Windows, about five minutes): a build that tells Windows each monitor's
   scale (`RUSTYTSC_OWN_SCALES=1`) and logs what comes back. On the larger scale its windows show
   too large, by that scale: expected, as nothing here follows yet. It answers 1 to 4 above.
2. **The test server learns it:** `rt-rail.c` sizes a window anew on a monitor of another scale,
   in the order and time seen in step 1, and has a window that doesn't follow.
3. **A scale for each window,** with one scale still told: no change to be seen, and the smoke
   tests as they are.
4. **Each monitor's own scale told,** with the table above. `rail-smoke.sh`'s case `scale`: a
   window sent over and back keeps its logical size and is drawn 1:1 on each screen; no frame
   between shows another size; one that doesn't follow is enlarged.
5. **Live with Word:** drag over and back, menus and Font on each screen, maximize on each,
   resize there.

If the probe says that Windows doesn't size windows anew after our move, the design falls, and
the filters stay the answer.
