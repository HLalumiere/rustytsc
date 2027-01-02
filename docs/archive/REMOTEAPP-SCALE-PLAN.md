# RemoteApp windows at each screen's own scale: the plan

Asked for on 2026-12-28 and built that day (branch `remoteapp-own-scale`, released as 1.9.0), after a probe with
Word. **All steps are done**, the last, with Word on Windows, in four tries that day. What is marked
*assumed* was not tried. The next two parts tell how it was before.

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
up: it is enlarged until dropped, or wholly on that screen (since 2026-12-28), then drawn anew once.

## What wasn't known before the probe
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

## What the probe showed
Word, on screens at 100 % and one of 1920x1080 at 125 %, 2026-12-28:
1. **Yes, by the ratio:** 1038x766 became 1299x958 on the 125 % monitor (with its borders, 1.25
   times 1052x773), and 1031x638 became 824x510 on the way back. Windows takes the size in our
   move as it stands and scales it after that: a move to another scale sends the size at the
   *old* scale.
2. **The surface at the new size comes first, its size 20 to 30 ms later,** some 110 to 150 ms
   after our move; the place alone is told before either (16 ms). On the way back a surface at
   the size sent came first, then the scaled one.
3. *Not seen:* a program that doesn't follow.
4. *Not seen:* menus and dialogs just after a move (the log has only tooltips there).

And what the design has to take in besides:
- **The borders are the monitor's:** 7 pixels at 100 %, 8 at 125 %. Sent with the 7 learnt
  before, the window crept: 2 pixels smaller and up to one to the right with each move
  (1299, 1297, 1295; and again after each resize). They have to be learnt anew after a change of scale.
- **The work area goes by the window's scale:** maximized there, the window was told 1536x864
  for a monitor of 1920x1080, as sizes were still taken 1:1.
- **Windows' Snap bar** over a dragged window was 1920 pixels wide the first time and 1535 the
  next (the monitor counted in units of 100 %), so it was no longer known by its width and
  showed black. Fixed (`Remote::is_scaled_bar`).

Another run the same day showed why the move must be sent once, and when:
- **A second move is taken at the new scale.** Told only the new place, we sent the same
  rectangle again; Windows, having scaled the window by then, took it as the size there. The
  window ended at 1255 pixels instead of 1580, or was scaled twice (1964).
- **Windows' own move loop ends late,** up to 200 ms after the button is let go, and puts the
  window back where it was as it does. A move sent before that sets off a round of scaling to
  and fro.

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

## As built (`crates/session/src/app/rail.rs`)
- `Remote::scale` is a window's own scale (`Rail::scale_of`; a popup has its window's), `Rail::told`
  a monitor's. `told_scales` tells each monitor's own, but on WSLg.
- `rail_place` sends the move, and first waits for Windows' move loop to be over (`in_loop`, one
  second at most). `Crossing` then keeps the window as it is until a size comes that is nearer
  to the scaled one than to the old (`follows_scale`), for a second at most; no second move goes
  out meanwhile. One that comes later is still followed, until a size is given here.
- `rail_rescale` gives it the new scale, and the last picture stays until the server has drawn
  one at exactly that size (`Local::settling`, `Gpu::window_drawn_at`): a new surface starts as
  a copy of the old picture, which doesn't count.
- The borders at the new scale are read off that move (`moved_borders`) and kept for each scale.
- **Whole pixels:** 877 pixels at 125 % are 702 logical ones, which are 878 on the screen. The
  buffer has those (`screen_pixels`), or the compositor would stretch it by one and blur it.
- **Office's dialogs are sized by us** (`Remote::sizes_by_hand`: owned, without a caption or
  frame of Windows'). Two tries with Word (2026-12-28) showed how they differ from its windows:
  - Taken to another scale, their *contents* are drawn at it, but their size stays. Waiting for
    a size, we showed them at the old scale: contents too small at 100 %, and a second's pause.
  - At more than 100 %, each move makes them taller by the scale, not wider (645 sent, 805
    told; 805, 1005; 1088, 1360); not the first one after they open, and not at 100 %.

  So such a dialog takes the scale of its monitor with the first answer from there, and is sent
  at the size it opened with, times the scale (`natural`). Seen to stretch (`stretched`), it is
  sent as much shorter. On a monitor of more than 100 % it isn't moved at all while it is on
  it, and it opens on its owner's screen, not on the largest one as before. So its borders
  may be unknown until it is first taken to another monitor: they are read off that answer
  (`seen_borders`). The same rectangle sent again tells nothing, as Windows doesn't answer it; the
  third try with Word had dialogs cut by 14 and 7 pixels at 100 % for that.
- **While still dragged** (`rail_end_held_over`): once a window is wholly on a screen of another
  scale, Windows' move loop is ended, and Windows draws it anew there while the desktop goes on
  moving it. Before that, and while it is on both screens, it shows at the scale it had.
- Any other window that comes back with another size than it was sent (`sizes_itself`) isn't sent
  again for a few pixels, and no picture is held in a window's first second.
- A window whose borders aren't known yet when it first changes scale ends some 13 pixels
  smaller, once. Mostly they are: they are learnt as it is first sent to its place.

## Steps
1. **The probe** (done; it needed Windows, about five minutes): a build that tells Windows each monitor's
   scale (`RUSTYTSC_OWN_SCALES=1`) and logs what comes back. On the larger scale its windows show
   too large, by that scale: expected, as nothing here follows yet. It answered 1 and 2 above.
2. **The test server learns it** (done): `rt-rail.c` sizes a window anew on a monitor of another scale,
   in the order and time seen in step 1, and has a window that doesn't follow.
3. (Done.) **A scale for each window,** with one scale still told: no change to be seen, and the smoke
   tests as they are.
4. (Done.) **Each monitor's own scale told,** with the table above. `rail-smoke.sh`'s case `scale`: a
   window sent over and back keeps its logical size and is drawn 1:1 on each screen; no frame
   between shows another size; one that doesn't follow is enlarged.
5. (Done, for windows and dialogs dragged over and back.) **Live with Word:** drag over and back, menus and Font on each screen, maximize on each,
   resize there.
