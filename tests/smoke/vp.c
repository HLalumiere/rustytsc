/* Test helper: a wlroots virtual pointer.
 *   vp W H X Y [BUTTON=272 [CLICKS=1]]   move to X Y (output pixels; W H the output's
 *                                       size), then click (CLICKS 0: only move)
 *   vp W H STEP...                      the steps, in order:
 *     @X,Y            move there
 *     ~X,Y[,N[,MS]]   glide there from the last @ or ~ point: N moves (10), MS apart (20)
 *     >DX,DY          relative motion only (fractions allowed): what a locked pointer gets
 *     dBTN / uBTN     press / release a button, where the pointer is (272 left, 273 right,
 *                     274 middle, 275 back, 276 forward)
 *     cBTN[*N]        N clicks (1) where the pointer is
 *     vN / hN         N wheel notches (signed: + is down or right, as in Wayland)
 *     VPX / HPX       PX pixels of finger (touchpad) scrolling, then its stop
 *     sMS             a round trip with the compositor, then a sleep
 *     w               a round trip, then "wait" on stdout, then wait for a line on stdin
 * Anything else is an error (status 2). A button still down at the end is released. */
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

static int digits(const char *s) {
    if (!*s) return 0;
    for (; *s; s++) if (*s < '0' || *s > '9') return 0;
    return 1;
}

/* A step's numbers, comma-separated (or '*' for c): at least min, at most max of them;
 * whole numbers unless frac. Returns how many, or -1. */
static int numbers(const char *s, double *out, int min, int max, int frac, char sep2) {
    int n = 0;
    for (;;) {
        char *end;
        double v = frac ? strtod(s, &end) : (double)strtol(s, &end, 10);
        if (end == s || n == max) return -1;
        out[n++] = v;
        if (!*end) return n >= min ? n : -1;
        if (*end != (sep2 ? sep2 : ',')) return -1;
        s = end + 1;
    }
}

static struct wl_display *dpy;
static struct zwlr_virtual_pointer_v1 *p;
static uint32_t W, H, t = 1000;
static int held[16];

static void frame(void) { zwlr_virtual_pointer_v1_frame(p); }
static void wait_ms(int ms) { wl_display_roundtrip(dpy); usleep(ms * 1000); }
static void button(uint32_t b, int down) {
    zwlr_virtual_pointer_v1_button(p, t += 10, b, down);
    frame();
    if (b >= 272 && b < 288) held[b - 272] = down;
}

/* Check (do == 0) or do one step. Returns 0, or 2 for a bad step. */
static int step(const char *a, int do_it, int *have_point, double *cx, double *cy) {
    double v[4];
    int n;
    switch (a[0]) {
    case '@':
        if (numbers(a + 1, v, 2, 2, 0, 0) != 2) return 2;
        *have_point = 1;
        if (do_it) {
            zwlr_virtual_pointer_v1_motion_absolute(p, t += 10, (uint32_t)v[0], (uint32_t)v[1], W, H);
            frame();
        }
        *cx = v[0]; *cy = v[1];
        return 0;
    case '~':
        if ((n = numbers(a + 1, v, 2, 4, 0, 0)) < 2 || !*have_point) return 2;
        if (do_it) {
            int steps = n > 2 ? (int)v[2] : 10, ms = n > 3 ? (int)v[3] : 20;
            if (steps < 1) steps = 1;
            for (int i = 1; i <= steps; i++) {
                double x = *cx + (v[0] - *cx) * i / steps, y = *cy + (v[1] - *cy) * i / steps;
                zwlr_virtual_pointer_v1_motion_absolute(p, t += 10, (uint32_t)(x + 0.5), (uint32_t)(y + 0.5), W, H);
                frame();
                wait_ms(ms);
            }
        }
        *cx = v[0]; *cy = v[1];
        return 0;
    case '>':
        if (numbers(a + 1, v, 2, 2, 1, 0) != 2) return 2;
        if (do_it) {
            zwlr_virtual_pointer_v1_motion(p, t += 10, wl_fixed_from_double(v[0]), wl_fixed_from_double(v[1]));
            frame();
        }
        return 0;
    case 'd': case 'u':
        if (!digits(a + 1)) return 2;
        if (do_it) button(atoi(a + 1), a[0] == 'd');
        return 0;
    case 'c':
        if ((n = numbers(a + 1, v, 1, 2, 0, '*')) < 1 || v[0] < 0 || (n == 2 && v[1] < 1)) return 2;
        if (do_it) {
            int clicks = n == 2 ? (int)v[1] : 1;
            for (int i = 0; i < clicks; i++) {
                button((uint32_t)v[0], 1);
                wait_ms(80);
                button((uint32_t)v[0], 0);
                wait_ms(i + 1 < clicks ? 60 : 0);
            }
        }
        return 0;
    case 'v': case 'h': case 'V': case 'H': {
        int frac = a[0] == 'V' || a[0] == 'H';
        if (numbers(a + 1, v, 1, 1, frac, 0) != 1) return 2;
        if (do_it) {
            uint32_t axis = (a[0] == 'v' || a[0] == 'V') ? WL_POINTER_AXIS_VERTICAL_SCROLL : WL_POINTER_AXIS_HORIZONTAL_SCROLL;
            /* wlroots files the source under the axis named last (axis, axis_discrete or
             * axis_stop), so it comes after the value, in the same frame. */
            if (frac) {
                zwlr_virtual_pointer_v1_axis(p, t += 10, axis, wl_fixed_from_double(v[0]));
                zwlr_virtual_pointer_v1_axis_source(p, WL_POINTER_AXIS_SOURCE_FINGER);
                frame();
                wait_ms(30);
                zwlr_virtual_pointer_v1_axis_stop(p, t += 10, axis);
                zwlr_virtual_pointer_v1_axis_source(p, WL_POINTER_AXIS_SOURCE_FINGER);
                frame();
            } else {
                zwlr_virtual_pointer_v1_axis_discrete(p, t += 10, axis, wl_fixed_from_double(15.0 * v[0]), (int32_t)v[0]);
                zwlr_virtual_pointer_v1_axis_source(p, WL_POINTER_AXIS_SOURCE_WHEEL);
                frame();
            }
        }
        return 0;
    }
    case 's':
        if (!digits(a + 1)) return 2;
        if (do_it) wait_ms(atoi(a + 1));
        return 0;
    case 'w':
        if (a[1]) return 2;
        if (do_it) {
            wl_display_roundtrip(dpy);
            puts("wait");
            fflush(stdout);
            char line[64];
            if (!fgets(line, sizeof line, stdin)) clearerr(stdin);
        }
        return 0;
    }
    return 2;
}

static int connect_pointer(void) {
    dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "vp: no display\n"); return 1; }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) { fprintf(stderr, "vp: no seat or virtual pointer manager\n"); return 1; }
    p = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(mgr, seat);
    return 0;
}

static void finish(void) {
    for (int b = 0; b < 16; b++)
        if (held[b]) { fprintf(stderr, "vp: button %d still down at the end: released\n", 272 + b); button(272 + b, 0); }
    wl_display_roundtrip(dpy);
    zwlr_virtual_pointer_v1_destroy(p);
    wl_display_roundtrip(dpy);
}

int main(int argc, char **argv) {
    if (argc < 4 || !digits(argv[1]) || !digits(argv[2])) {
        fprintf(stderr, "usage: vp W H X Y [BUTTON [CLICKS]], or vp W H STEP...\n");
        return 2;
    }
    W = atoi(argv[1]); H = atoi(argv[2]);
    if (argc >= 5 && digits(argv[3]) && digits(argv[4])) {
        /* The first form, as it always was. */
        uint32_t x = atoi(argv[3]), y = atoi(argv[4]);
        uint32_t b = argc > 5 ? atoi(argv[5]) : 272;
        int clicks = argc > 6 ? atoi(argv[6]) : 1;
        if (connect_pointer()) return 1;
        zwlr_virtual_pointer_v1_motion_absolute(p, t, x, y, W, H);
        frame();
        wl_display_roundtrip(dpy); usleep(200000);
        for (int i = 0; i < clicks; i++) {
            zwlr_virtual_pointer_v1_button(p, t += 50, b, 1);
            frame();
            wl_display_roundtrip(dpy); usleep(80000);
            zwlr_virtual_pointer_v1_button(p, t += 50, b, 0);
            frame();
            wl_display_roundtrip(dpy); usleep(i + 1 < clicks ? 60000 : 200000);
        }
        finish();
        return 0;
    }
    /* Every step checked before anything moves. */
    int have = 0;
    double cx = 0, cy = 0;
    for (int i = 3; i < argc; i++)
        if (step(argv[i], 0, &have, &cx, &cy)) { fprintf(stderr, "vp: bad step '%s'\n", argv[i]); return 2; }
    if (connect_pointer()) return 1;
    have = 0;
    for (int i = 3; i < argc; i++) {
        step(argv[i], 1, &have, &cx, &cy);
        wl_display_flush(dpy);
        usleep(30000);
    }
    finish();
    return 0;
}
