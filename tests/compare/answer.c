/* scripts/compare-vnc.sh's marks on the remote desktop (an X server with no window
 * manager, 1280x720), for tests/compare/watch.c to find on a viewer's picture:
 *   - the locator: a magenta window of 48x24 at (0,0);
 *   - the answer: a window of 160x120 at (1100,580), cyan; every key pressed anywhere on
 *     the desktop changes it to yellow, or back: it grabs the keyboard, and takes the
 *     focus too, twice a second, so that a key reaches it wherever the pointer is and
 *     whatever a film's player does with the focus.
 * Both stay above what is started later (raised twice a second): a film covers the
 * rest. It runs until it is ended. */
#include <X11/Xlib.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>

static Window window(Display *d, int x, int y, int w, int h, unsigned long colour) {
    XSetWindowAttributes a;
    a.override_redirect = True;
    a.background_pixel = colour;
    a.event_mask = KeyPressMask | ExposureMask;
    Window win = XCreateWindow(d, DefaultRootWindow(d), x, y, w, h, 0, CopyFromParent, InputOutput, CopyFromParent,
        CWOverrideRedirect | CWBackPixel | CWEventMask, &a);
    XMapRaised(d, win);
    return win;
}

int main(void) {
    Display *d = XOpenDisplay(NULL);
    if (!d) { fprintf(stderr, "answer: no X display\n"); return 2; }
    const unsigned long magenta = 0xff00ff, cyan = 0x00ffff, yellow = 0xffff00;
    Window locator = window(d, 0, 0, 48, 24, magenta);
    Window answer = window(d, 1100, 580, 160, 120, cyan);
    XSync(d, False);
    XSetInputFocus(d, answer, RevertToPointerRoot, CurrentTime);
    int grabbed = 0, is_yellow = 0;
    struct pollfd p = { ConnectionNumber(d), POLLIN, 0 };
    for (;;) {
        /* The grab needs the window on the screen: tried until it holds. */
        if (!grabbed) grabbed = XGrabKeyboard(d, answer, False, GrabModeAsync, GrabModeAsync, CurrentTime) == GrabSuccess;
        while (XPending(d)) {
            XEvent e;
            XNextEvent(d, &e);
            if (e.type != KeyPress) continue;
            is_yellow = !is_yellow;
            XSetWindowBackground(d, answer, is_yellow ? yellow : cyan);
            XClearWindow(d, answer);
        }
        XFlush(d);
        if (poll(&p, 1, 500) == 0) {
            XRaiseWindow(d, locator);
            XRaiseWindow(d, answer);
            XSetInputFocus(d, answer, RevertToPointerRoot, CurrentTime);
        }
    }
}
