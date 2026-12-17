/* Test helper: click at X Y (output pixels) with a wlroots virtual pointer.
 * Arguments: W H X Y [BUTTON=272] [CLICKS=1]; W H the output's size. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client.h>
#include "vp-client.h"

static struct wl_seat *seat;
static struct zwlr_virtual_pointer_manager_v1 *mgr;
static void global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t v) {
    if (!strcmp(iface, wl_seat_interface.name)) seat = wl_registry_bind(r, name, &wl_seat_interface, 1);
    else if (!strcmp(iface, zwlr_virtual_pointer_manager_v1_interface.name)) mgr = wl_registry_bind(r, name, &zwlr_virtual_pointer_manager_v1_interface, 1);
}
static void global_remove(void *d, struct wl_registry *r, uint32_t name) {}
static const struct wl_registry_listener rl = { global, global_remove };

int main(int argc, char **argv) {
    if (argc < 5) { fprintf(stderr, "usage: rt-vp W H X Y [BUTTON]\n"); return 2; }
    uint32_t w = atoi(argv[1]), h = atoi(argv[2]), x = atoi(argv[3]), y = atoi(argv[4]);
    uint32_t button = argc > 5 ? atoi(argv[5]) : 272;
    int clicks = argc > 6 ? atoi(argv[6]) : 1;
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return 1;
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) { fprintf(stderr, "vp: no seat or virtual pointer manager\n"); return 1; }
    struct zwlr_virtual_pointer_v1 *p = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(mgr, seat);
    uint32_t t = 1000;
    zwlr_virtual_pointer_v1_motion_absolute(p, t, x, y, w, h);
    zwlr_virtual_pointer_v1_frame(p);
    wl_display_roundtrip(dpy); usleep(200000);
    for (int i = 0; i < clicks; i++) {
        zwlr_virtual_pointer_v1_button(p, t += 50, button, 1);
        zwlr_virtual_pointer_v1_frame(p);
        wl_display_roundtrip(dpy); usleep(80000);
        zwlr_virtual_pointer_v1_button(p, t += 50, button, 0);
        zwlr_virtual_pointer_v1_frame(p);
        wl_display_roundtrip(dpy); usleep(i + 1 < clicks ? 60000 : 200000);
    }
    zwlr_virtual_pointer_v1_destroy(p);
    wl_display_roundtrip(dpy);
    return 0;
}
