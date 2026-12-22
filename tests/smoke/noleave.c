/* Test shim (LD_PRELOAD, built by launcher-smoke's R21): a compositor that says nothing
 * when the surface under the pointer goes. sway sends a wl_pointer.leave that names no
 * surface; the protocol has a leave name one, so others may send none, and the client
 * learns that the pointer left only from its next enter. The leaves with no surface are
 * dropped here. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <string.h>
#include <wayland-client.h>

static struct wl_pointer_listener shim;
static void (*real_leave)(void *, struct wl_pointer *, uint32_t, struct wl_surface *);

static void leave(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s) {
    if (s) real_leave(data, p, serial, s);
}

int wl_proxy_add_listener(struct wl_proxy *proxy, void (**impl)(void), void *data) {
    static int (*real)(struct wl_proxy *, void (**)(void), void *);
    if (!real) real = dlsym(RTLD_NEXT, "wl_proxy_add_listener");
    if (!strcmp(wl_proxy_get_class(proxy), "wl_pointer")) {
        /* One listener for every pointer: GTK's own. */
        memcpy(&shim, impl, sizeof shim);
        real_leave = shim.leave;
        shim.leave = leave;
        impl = (void (**)(void))&shim;
    }
    return real(proxy, impl, data);
}
