/* Test helper: type keys into a wlroots compositor through a virtual keyboard.
 * Arguments, done in order:
 *   +CODE   evdev key down          -CODE  up
 *   mMASK   depressed modifiers (xkb: Shift 1, Lock 2, Control 4, Mod1 8, Mod2 16, Mod4 64)
 *   lMASK   locked modifiers: Caps Lock 2, Num Lock 16. wlroots' virtual keyboard never
 *           works the locks out from keys (the lock keys pressed here lock nothing), so
 *           this is how they are set; they belong to this keyboard, and stay with it.
 *   sMS     a round trip with the compositor, then a sleep
 *   w       a round trip, then "wait" on stdout, then a line from stdin: its steps (as
 *           above) are done, then "wait" again ("bad" instead for a line with a bad
 *           step, done not at all), until an empty line or the end goes on with the
 *           arguments. So one keyboard can stay for a whole run, as a desktop's does: each
 *           new one, and each one that goes, makes sway send the windows' focus again.
 * Anything else is an error (status 2), so a typo can't make a check pass.
 * VK_SYMBOLS names the keymap's symbols (xkb, such as "pc+us(intl)+inet(evdev)": dead
 * keys, and AltGr as the level 3 shift, which is modifier Mod5, 128); "pc+us+inet(evdev)"
 * without it. */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/mman.h>
#include <wayland-client.h>
#include "vk-client.h"

static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *mgr;

static void global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t v) {
    if (!strcmp(iface, wl_seat_interface.name)) seat = wl_registry_bind(r, name, &wl_seat_interface, 1);
    else if (!strcmp(iface, zwp_virtual_keyboard_manager_v1_interface.name)) mgr = wl_registry_bind(r, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
}
static void global_remove(void *d, struct wl_registry *r, uint32_t name) {}
static const struct wl_registry_listener rl = { global, global_remove };

static char KEYMAP[1024];
static int make_keymap(void) {
    const char *symbols = getenv("VK_SYMBOLS");
    if (!symbols || !*symbols) symbols = "pc+us+inet(evdev)";
    if (strchr(symbols, '"') || strchr(symbols, '\\')) return 0;
    int n = snprintf(KEYMAP, sizeof KEYMAP,
        "xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; "
        "xkb_types { include \"complete\" }; xkb_compat { include \"complete\" }; "
        "xkb_symbols { include \"%s\" }; };", symbols);
    return n > 0 && (size_t)n < sizeof KEYMAP;
}

static struct wl_display *dpy;
static struct zwp_virtual_keyboard_v1 *kb;
static uint32_t t = 1000, depressed, locked;

/* A step other than w: a known letter, then digits only. */
static int valid(const char *a) {
    if (!a[0] || !strchr("+-mls", a[0]) || !a[1]) return 0;
    char *end;
    unsigned long v = strtoul(a + 1, &end, 10);
    return a[1] >= '0' && a[1] <= '9' && !*end && v <= 0xffffffffUL;
}

static void one(const char *a) {
    uint32_t n = (uint32_t)strtoul(a + 1, NULL, 10);
    if (a[0] == '+' || a[0] == '-') zwp_virtual_keyboard_v1_key(kb, t += 10, n, a[0] == '+');
    else if (a[0] == 'm' || a[0] == 'l') {
        if (a[0] == 'm') depressed = n; else locked = n;
        zwp_virtual_keyboard_v1_modifiers(kb, depressed, 0, locked, 0);
    } else if (a[0] == 's') { wl_display_roundtrip(dpy); usleep(n * 1000); }
    wl_display_flush(dpy);
    usleep(30000);
}

/* w: steps from stdin, a line at a time, until an empty line or the end. */
static void lines(void) {
    static char line[65536];
    static char *steps[8192];
    const char *status = "wait";
    for (;;) {
        wl_display_roundtrip(dpy);
        puts(status);
        fflush(stdout);
        if (!fgets(line, sizeof line, stdin)) { clearerr(stdin); return; }
        int n = 0, ok = 1;
        char *save = NULL;
        for (char *s = strtok_r(line, " \t\r\n", &save); s; s = strtok_r(NULL, " \t\r\n", &save)) {
            if (n == 8192 || !valid(s)) { fprintf(stderr, "vk: bad step '%s'\n", s); ok = 0; break; }
            steps[n++] = s;
        }
        if (ok && !n) return;
        status = ok ? "wait" : "bad";
        for (int j = 0; ok && j < n; j++) one(steps[j]);
    }
}

int main(int argc, char **argv) {
    dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "vk: no display\n"); return 1; }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) { fprintf(stderr, "vk: no seat or virtual keyboard manager\n"); return 1; }
    /* Every argument checked before anything is typed. */
    for (int i = 1; i < argc; i++)
        if (strcmp(argv[i], "w") && !valid(argv[i])) { fprintf(stderr, "vk: unknown argument '%s'\n", argv[i]); return 2; }
    kb = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(mgr, seat);
    if (!make_keymap()) { fprintf(stderr, "vk: VK_SYMBOLS is no name for a keymap's symbols\n"); return 2; }
    size_t len = strlen(KEYMAP) + 1;
    int fd = memfd_create("keymap", 0);
    if (fd < 0 || write(fd, KEYMAP, len) != (ssize_t)len) { perror("vk: keymap"); return 1; }
    zwp_virtual_keyboard_v1_keymap(kb, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, len);
    wl_display_roundtrip(dpy);
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "w")) lines();
        else one(argv[i]);
    }
    wl_display_roundtrip(dpy);
    zwp_virtual_keyboard_v1_destroy(kb);
    wl_display_roundtrip(dpy);
    return 0;
}
