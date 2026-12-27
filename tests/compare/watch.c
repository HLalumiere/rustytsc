/* scripts/compare-vnc.sh's eyes and finger: what a viewer puts on the screen, read off
 * the screen itself, so that every viewer is measured the same way and none has to say
 * anything about itself.
 *
 * The remote desktop carries three marks (tests/compare/answer.c and the films of
 * compare-vnc.sh draw them), all placed from the desktop's top left corner:
 *   - the locator, a magenta block of 48x24 at (0,0);
 *   - right of it, in a film, eight cells of 24x24, white for 1 and black for 0: the
 *     film's frame number as a Gray code, its lowest bit first. From one frame to the
 *     next one cell changes: a viewer that draws an update in pieces shows the old
 *     number or the new one, never a third;
 *   - the answer, a block of 160x120 at (1100,580) that is cyan or yellow and changes
 *     to the other at every key the remote desktop gets. Its colour is read near its
 *     corner, at (1120,600): the pointer is put on its middle, (1180,640), and the
 *     remote pointer's own shape is drawn there.
 * This program finds the locator on the output (wlr-screencopy), takes the picture's
 * scale from its width, and then:
 *
 *   watch locate            "origin X Y scale S answer AX AY": where the desktop's corner
 *                           and the answer are on the output, in its pixels
 *   watch run SECONDS KEYS  watches for SECONDS, pressing "a" KEYS times on a virtual
 *                           keyboard, and prints
 *     frames distinct=N skipped=N shown=N seconds=S longest_gap_ms=N stalls=N
 *       distinct: the film's frames that reached the screen; skipped: those that never
 *       did; shown: the output's frames with anything new; longest_gap_ms: the longest
 *       time the film stood still; stalls: the times it stood still for over 100 ms
 *     keys sent=N answered=N lost=N unseen=N median_ms=N p90_ms=N worst_ms=N
 *       from the key's press to the first frame of the output with the answer changed
 *       (lost: no change within three seconds; unseen: keys not pressed, because the
 *       answer wasn't on the screen in either colour, which is the measuring's fault
 *       and no viewer's)
 *   watch still LAST OUT MS...   waits for the film's frame LAST (its last: the film
 *                           then stands still), and saves the desktop's picture as the
 *                           output has it so many ms after that frame first showed, as
 *                           OUT-MS.ppm (1280x720; only where the picture is shown at
 *                           its own size and whole: that film has a second magenta
 *                           block in the desktop's bottom right corner, which has to
 *                           be on the output too), and prints
 *     still film_ms=N saved=N       or     still failed=WHY
 *
 * The output's frames come as the compositor makes them (copy_with_damage: one for each
 * frame that changed anything), so a time is exact to one frame of the output. Status 1
 * when the locator isn't found. */
#define _GNU_SOURCE
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "vk-client.h"
#include "sc-client.h"

static struct wl_display *dpy;
static struct wl_seat *seat;
static struct wl_shm *shm;
static struct wl_output *output;
static struct zwlr_screencopy_manager_v1 *copier;
static uint32_t copier_version;
static struct zwp_virtual_keyboard_manager_v1 *keyboards;

static void global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t v) {
    if (!strcmp(iface, wl_seat_interface.name) && !seat) seat = wl_registry_bind(r, name, &wl_seat_interface, 1);
    else if (!strcmp(iface, wl_shm_interface.name)) shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    else if (!strcmp(iface, wl_output_interface.name) && !output) output = wl_registry_bind(r, name, &wl_output_interface, 1);
    else if (!strcmp(iface, zwlr_screencopy_manager_v1_interface.name)) {
        copier_version = v < 3 ? v : 3;
        copier = wl_registry_bind(r, name, &zwlr_screencopy_manager_v1_interface, copier_version);
    } else if (!strcmp(iface, zwp_virtual_keyboard_manager_v1_interface.name))
        keyboards = wl_registry_bind(r, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
}
static void global_remove(void *d, struct wl_registry *r, uint32_t name) {}
static const struct wl_registry_listener registry_listener = { global, global_remove };

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

/* --- The output's picture -------------------------------------------------------------- */

static struct {
    uint32_t format, width, height, stride;
    uint8_t *data;
    size_t size;
    struct wl_buffer *buffer;
} pic;
static struct zwlr_screencopy_frame_v1 *frame; /* the one asked for, if any */
static int with_damage;                        /* how it is to be copied */
static int frame_state;                        /* 0 asked for, 1 there, -1 failed */
static int upside_down;

static void copy_now(void) {
    if (with_damage && copier_version >= 2) zwlr_screencopy_frame_v1_copy_with_damage(frame, pic.buffer);
    else zwlr_screencopy_frame_v1_copy(frame, pic.buffer);
}
static void on_buffer(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t format, uint32_t width, uint32_t height, uint32_t stride) {
    if (!pic.buffer || pic.format != format || pic.width != width || pic.height != height || pic.stride != stride) {
        if (pic.buffer) { wl_buffer_destroy(pic.buffer); munmap(pic.data, pic.size); }
        pic.format = format, pic.width = width, pic.height = height, pic.stride = stride;
        pic.size = (size_t)stride * height;
        int fd = memfd_create("watch", 0);
        if (fd < 0 || ftruncate(fd, (off_t)pic.size) < 0) { perror("watch: buffer"); exit(2); }
        pic.data = mmap(NULL, pic.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
        if (pic.data == MAP_FAILED) { perror("watch: mmap"); exit(2); }
        struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)pic.size);
        pic.buffer = wl_shm_pool_create_buffer(pool, 0, (int32_t)width, (int32_t)height, (int32_t)stride, format);
        wl_shm_pool_destroy(pool);
        close(fd);
    }
    if (copier_version < 3) copy_now();
}
static void on_flags(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t flags) { upside_down = flags & ZWLR_SCREENCOPY_FRAME_V1_FLAGS_Y_INVERT; }
static void on_ready(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t hi, uint32_t lo, uint32_t nsec) { frame_state = 1; }
static void on_failed(void *d, struct zwlr_screencopy_frame_v1 *f) { frame_state = -1; }
static void on_damage(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t x, uint32_t y, uint32_t w, uint32_t h) {}
static void on_dmabuf(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t format, uint32_t w, uint32_t h) {}
static void on_buffer_done(void *d, struct zwlr_screencopy_frame_v1 *f) { copy_now(); }
static const struct zwlr_screencopy_frame_v1_listener frame_listener = { on_buffer, on_flags, on_ready, on_failed, on_damage, on_dmabuf, on_buffer_done };

/* Events as they come, for up to `ms`. */
static void pump(int ms) {
    while (wl_display_prepare_read(dpy) != 0) wl_display_dispatch_pending(dpy);
    wl_display_flush(dpy);
    struct pollfd p = { wl_display_get_fd(dpy), POLLIN, 0 };
    if (poll(&p, 1, ms < 0 ? 0 : ms) > 0) wl_display_read_events(dpy);
    else wl_display_cancel_read(dpy);
    if (wl_display_dispatch_pending(dpy) < 0) { fprintf(stderr, "watch: the compositor is gone\n"); exit(2); }
}

/* The output's next frame: 1 once it is in `pic`, 0 if `ms` passed first (it stays asked
 * for, and the next call goes on waiting for it). */
static int grab(int damage, int ms) {
    double until = now() + ms / 1000.0;
    for (;;) {
        if (!frame) {
            with_damage = damage;
            frame_state = 0;
            frame = zwlr_screencopy_manager_v1_capture_output(copier, 0, output);
            zwlr_screencopy_frame_v1_add_listener(frame, &frame_listener, NULL);
        }
        if (frame_state) {
            int got = frame_state > 0;
            zwlr_screencopy_frame_v1_destroy(frame);
            frame = NULL;
            if (got) return 1;
            continue; /* failed (the output changed): asked for again */
        }
        double left = until - now();
        if (left <= 0) return 0;
        pump((int)(left * 1000) + 1);
    }
}

struct rgb { int r, g, b; };
static struct rgb pixel(int x, int y) {
    struct rgb c = { 0, 0, 0 };
    if (x < 0 || y < 0 || x >= (int)pic.width || y >= (int)pic.height) return c;
    if (upside_down) y = (int)pic.height - 1 - y;
    // Three bytes a pixel is what NVIDIA's GPU gives (SMOKE_RENDERER=gles2).
    const size_t bytes = pic.format == WL_SHM_FORMAT_BGR888 || pic.format == WL_SHM_FORMAT_RGB888 ? 3 : 4;
    const uint8_t *p = pic.data + (size_t)y * pic.stride + (size_t)x * bytes;
    switch (pic.format) {
    case WL_SHM_FORMAT_XRGB8888: case WL_SHM_FORMAT_ARGB8888: case WL_SHM_FORMAT_RGB888: c.r = p[2], c.g = p[1], c.b = p[0]; break;
    case WL_SHM_FORMAT_XBGR8888: case WL_SHM_FORMAT_ABGR8888: case WL_SHM_FORMAT_BGR888: c.r = p[0], c.g = p[1], c.b = p[2]; break;
    default: fprintf(stderr, "watch: the output's pixels come in a format this doesn't read (0x%x)\n", pic.format); exit(2);
    }
    return c;
}

/* --- The marks ------------------------------------------------------------------------- */

static int magenta(int x, int y) { struct rgb c = pixel(x, y); return c.r > 170 && c.b > 170 && c.g < 100; }

static int origin_x, origin_y;
static double scale;

/* The locator: a magenta block twice as wide as high, at least 24 wide. */
static int locate(void) {
    for (int y = 0; y < (int)pic.height; y += 4)
        for (int x = 0; x < (int)pic.width; x += 4) {
            if (!magenta(x, y)) continue;
            int left = x, top = y, right = x, bottom = y;
            while (magenta(left - 1, y)) left--;
            while (magenta(right + 1, y)) right++;
            int mid = (left + right) / 2;
            while (magenta(mid, top - 1)) top--;
            while (magenta(mid, bottom + 1)) bottom++;
            int w = right - left + 1, h = bottom - top + 1;
            if (w >= 24 && h >= 12 && w * 10 >= h * 16 && w * 10 <= h * 24) {
                origin_x = left, origin_y = top, scale = w / 48.0;
                return 1;
            }
            x = right; /* not it: on, past it */
        }
    return 0;
}
static int at_x(double x) { return origin_x + (int)(x * scale); }
static int at_y(double y) { return origin_y + (int)(y * scale); }

static int gray_to_number(int gray) {
    int n = gray;
    for (int shift = 1; shift < 8; shift++) n ^= gray >> shift;
    return n & 255;
}

/* The film's frame number, 0 to 255; -1 where a cell is neither black nor white (no
 * film, or a cell caught half drawn). */
static int counter(void) {
    int n = 0;
    for (int k = 0; k < 8; k++) {
        int x = at_x(48 + 24 * k + 12), y = at_y(12), sum = 0;
        for (int dy = -1; dy <= 1; dy++)
            for (int dx = -1; dx <= 1; dx++) {
                struct rgb c = pixel(x + dx, y + dy);
                sum += (c.r * 3 + c.g * 6 + c.b) / 10;
            }
        int luma = sum / 9;
        if (luma > 180) n |= 1 << k;
        else if (luma > 75) return -1;
    }
    return gray_to_number(n);
}

/* The answer: 0 cyan, 1 yellow, -1 neither. */
static int answer(void) {
    struct rgb c = pixel(at_x(1120), at_y(600));
    if (c.g > 150 && c.b > 150 && c.r < 100) return 0;
    if (c.g > 150 && c.r > 150 && c.b < 100) return 1;
    return -1;
}

/* --- The keyboard ---------------------------------------------------------------------- */

static struct zwp_virtual_keyboard_v1 *keyboard;
static uint32_t key_time = 1000;
static void make_keyboard(void) {
    static const char keymap[] =
        "xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; "
        "xkb_types { include \"complete\" }; xkb_compat { include \"complete\" }; "
        "xkb_symbols { include \"pc+us+inet(evdev)\" }; };";
    keyboard = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(keyboards, seat);
    int fd = memfd_create("keymap", 0);
    if (fd < 0 || write(fd, keymap, sizeof keymap) != (ssize_t)sizeof keymap) { perror("watch: keymap"); exit(2); }
    zwp_virtual_keyboard_v1_keymap(keyboard, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, sizeof keymap);
    zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
    wl_display_roundtrip(dpy);
    close(fd);
}
/* The key "a" (evdev 30), down or up. */
static void key(int down) {
    zwp_virtual_keyboard_v1_key(keyboard, key_time += 10, 30, down);
    wl_display_flush(dpy);
}

static int by_size(const void *a, const void *b) { double x = *(const double *)a, y = *(const double *)b; return (x > y) - (x < y); }

/* watch still: the film's last frame awaited, then the desktop's picture saved at each of
 * the times after it. The film's frame number is counted on from the eight bits that
 * show, so the film may be longer than 256 frames (as long as no more than 127 of them
 * are skipped at once). */
static int stand_still(int last_frame, const char *out, int count, char **at) {
    if (scale < 0.999 || scale > 1.001) { printf("still failed=scaled\n"); return 0; }
    if (origin_x + 1280 > (int)pic.width || origin_y + 720 > (int)pic.height) { printf("still failed=cut-off\n"); return 0; }
    int last = -1, total = 0;
    double start = now(), seen = 0;
    while (!seen) {
        if (now() - start > 90) { printf("still failed=the-film-never-ended-(frame-%d)\n", total); return 0; }
        if (!grab(1, 200)) continue;
        int n = counter();
        if (n < 0 || n == last) continue;
        if (last < 0) total = n;
        else if (((n - last) & 255) < 128) total += (n - last) & 255;
        last = n;
        if (total >= last_frame) seen = now();
    }
    /* All of the desktop, or nothing is said about it: a viewer whose window is smaller
     * shows a part, and what is beside it isn't the picture. */
    if (!magenta(origin_x + 1256, origin_y + 708)) { printf("still failed=cut-off\n"); return 0; }
    int saved = 0;
    for (int k = 0; k < count; k++) {
        /* The output's frames as they come until then: the last one is the picture
         * at that time. */
        double due = seen + atof(at[k]) / 1000;
        for (double left; (left = due - now()) > 0;) grab(1, (int)(left * 1000) + 1);
        char name[4096];
        snprintf(name, sizeof name, "%s-%s.ppm", out, at[k]);
        FILE *f = fopen(name, "wb");
        if (!f) { perror(name); return 2; }
        fprintf(f, "P6\n1280 720\n255\n");
        for (int y = 0; y < 720; y++)
            for (int x = 0; x < 1280; x++) {
                struct rgb c = pixel(origin_x + x, origin_y + y);
                fputc(c.r, f), fputc(c.g, f), fputc(c.b, f);
            }
        if (fclose(f)) { perror(name); return 2; }
        saved++;
    }
    printf("still film_ms=%.0f saved=%d\n", (seen - start) * 1000, saved);
    return 0;
}

int main(int argc, char **argv) {
    int run = argc == 4 && !strcmp(argv[1], "run");
    int still = argc >= 5 && !strcmp(argv[1], "still");
    if (!run && !still && !(argc == 2 && !strcmp(argv[1], "locate"))) {
        fprintf(stderr, "usage: watch locate | watch run SECONDS KEYS | watch still LAST OUT MS...\n");
        return 2;
    }
    double seconds = run ? atof(argv[2]) : 0;
    int keys = run ? atoi(argv[3]) : 0;
    if (run && (seconds <= 0 || seconds > 3600 || keys < 0 || keys > 1000)) { fprintf(stderr, "watch: SECONDS up to 3600, KEYS up to 1000\n"); return 2; }

    dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "watch: no display\n"); return 2; }
    struct wl_registry *registry = wl_display_get_registry(dpy);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !shm || !output || !copier || !keyboards) { fprintf(stderr, "watch: the compositor lacks an output, wlr-screencopy or a virtual keyboard\n"); return 2; }

    /* The locator, for up to ten seconds: a viewer takes its time to draw. */
    int found = 0;
    for (double until = now() + 10; !found && now() < until;) {
        if (grab(0, 1000)) found = locate();
        if (!found) pump(100);
    }
    if (!found) { fprintf(stderr, "watch: no locator on the output (a magenta block, 48x24)\n"); return 1; }
    if (still) return stand_still(atoi(argv[2]), argv[3], argc - 4, argv + 4);
    if (!run) {
        printf("origin %d %d scale %.3f answer %d %d\n", origin_x, origin_y, scale, at_x(1180), at_y(640));
        return 0;
    }

    if (keys) make_keyboard();
    double *took = calloc(keys ? keys : 1, sizeof *took);
    int sent = 0, answered = 0, lost = 0, unseen = 0, waiting = 0, before = -1;
    double pressed = 0;
    int distinct = 0, skipped = 0, shown = 0, stalls = 0, last = -1, state = answer();
    double start = now(), end = start + seconds, changed = 0, longest = 0;
    /* The keys spread over the run, the first after a second, the last with three
     * seconds left for its answer. */
    double first = 1.0, apart = keys > 1 ? (seconds - first - 3.0) / (keys - 1) : 0;
    if (apart < 0.25) apart = 0.25;

    for (;;) {
        double t = now();
        if (t >= end && !waiting) break;
        if (waiting && t - pressed > 3.0) { lost++, waiting = 0; key(0); }
        if (!waiting && sent < keys && t >= start + first + apart * sent && t < end) {
            if (state < 0) { sent++, unseen++; } /* the answer isn't on the screen */
            else { before = state, waiting = 1, sent++; key(1); pressed = now(); }
        }
        /* Until the next thing to do: a key's time, a key given up, the end. */
        double next = end;
        if (waiting) next = pressed + 3.0;
        else if (sent < keys && start + first + apart * sent < next) next = start + first + apart * sent;
        int ms = (int)((next - now()) * 1000) + 1;
        if (!grab(1, ms < 1 ? 1 : ms > 200 ? 200 : ms)) continue;
        t = now();
        shown++;
        int n = counter();
        if (n >= 0 && n != last) {
            if (last >= 0) {
                int step = (n - last) & 255;
                if (step > 1 && step < 128) skipped += step - 1;
                double gap = t - changed;
                if (gap > longest) longest = gap;
                if (gap > 0.1) stalls++;
            }
            distinct++, last = n, changed = t;
        }
        state = answer();
        if (waiting && state >= 0 && state != before) {
            took[answered++] = (t - pressed) * 1000;
            waiting = 0;
            key(0);
        }
    }
    double ran = now() - start;
    printf("frames distinct=%d skipped=%d shown=%d seconds=%.2f longest_gap_ms=%.0f stalls=%d\n", distinct, skipped, shown, ran, longest * 1000, stalls);
    qsort(took, answered, sizeof *took, by_size);
    printf("keys sent=%d answered=%d lost=%d unseen=%d median_ms=%.0f p90_ms=%.0f worst_ms=%.0f\n", sent, answered, lost, unseen,
        answered ? took[answered / 2] : 0, answered ? took[(answered * 9) / 10 < answered ? (answered * 9) / 10 : answered - 1] : 0, answered ? took[answered - 1] : 0);
    if (keyboard) { zwp_virtual_keyboard_v1_destroy(keyboard); wl_display_roundtrip(dpy); }
    return 0;
}
