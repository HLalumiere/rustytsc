/* scripts/compare-vnc.sh: the keyboard focus for the one program on an X server with no
 * window manager (TigerVNC's viewer on its Xwayland takes keys only once it has the
 * focus, which nobody gives it there). The topmost ordinary window gets it; tried for
 * five seconds. */
#include <X11/Xlib.h>
#include <unistd.h>

int main(void) {
    Display *d = XOpenDisplay(NULL);
    if (!d) return 2;
    for (int tries = 0; tries < 50; tries++) {
        Window root, parent, *kids = NULL;
        unsigned int n = 0;
        if (XQueryTree(d, DefaultRootWindow(d), &root, &parent, &kids, &n)) {
            for (unsigned int i = n; i-- > 0;) {
                XWindowAttributes a;
                if (XGetWindowAttributes(d, kids[i], &a) && a.map_state == IsViewable && !a.override_redirect && a.width >= 200) {
                    XSetInputFocus(d, kids[i], RevertToPointerRoot, CurrentTime);
                    XSync(d, False);
                    return 0;
                }
            }
            if (kids) XFree(kids);
        }
        usleep(100000);
    }
    return 1;
}
