/* Test helper: type keys into a wlroots compositor through a virtual keyboard.
 * Arguments: +CODE (evdev key down), -CODE (up), mMASK (depressed modifiers), sMS (sleep). */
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

static const char *KEYMAP =
    "xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; "
    "xkb_types { include \"complete\" }; xkb_compat { include \"complete\" }; "
    "xkb_symbols { include \"pc+us+inet(evdev)\" }; };";

int main(int argc, char **argv) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "vk: no display\n"); return 1; }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) { fprintf(stderr, "vk: no seat or virtual keyboard manager\n"); return 1; }
    struct zwp_virtual_keyboard_v1 *kb = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(mgr, seat);
    size_t len = strlen(KEYMAP) + 1;
    int fd = memfd_create("keymap", 0);
    if (fd < 0 || write(fd, KEYMAP, len) != (ssize_t)len) { perror("vk: keymap"); return 1; }
    zwp_virtual_keyboard_v1_keymap(kb, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, len);
    wl_display_roundtrip(dpy);
    uint32_t t = 1000;
    for (int i = 1; i < argc; i++) {
        const char *a = argv[i];
        if (a[0] == '+' || a[0] == '-') zwp_virtual_keyboard_v1_key(kb, t += 10, atoi(a + 1), a[0] == '+');
        else if (a[0] == 'm') zwp_virtual_keyboard_v1_modifiers(kb, atoi(a + 1), 0, 0, 0);
        else if (a[0] == 's') { wl_display_roundtrip(dpy); usleep(atoi(a + 1) * 1000); }
        wl_display_flush(dpy);
        usleep(30000);
    }
    wl_display_roundtrip(dpy);
    zwp_virtual_keyboard_v1_destroy(kb);
    wl_display_roundtrip(dpy);
    return 0;
}
