// A Wayland client with the real libwayland-client: a window, frames,
// the keymap, keys and the pointer. It prints what it gets ("wl: ...");
// q or the window's close button ends it; "wltest stubborn" ignores the
// close button (arcane cuts it off when it is clicked twice). Under the name
// jifox its window comes late, as Firefox's does.
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>

#include "xdg-shell-client-protocol.h"

#define W 320
#define H 200

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm;
static struct wl_surface *surface;
static struct wl_buffer *buffer;
static uint32_t *pixels;
static int running = 1, configured, frames, clicks, busy, stubborn;
static uint32_t colour = 0xff2a2a2a;

static void paint(void) {
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            int band = (x / 40 + frames / 4) % 8;
            pixels[y * W + x] = (y < 24) ? colour : 0xff000000 | (band * 0x1f << 16) | (0xe0 - band * 0x10) << 8 | 0x40;
        }
}

static void frame_done(void *data, struct wl_callback *cb, uint32_t time);
static const struct wl_callback_listener frame_listener = {frame_done};

static void draw(void) {
    paint();
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, W, H);
    struct wl_callback *cb = wl_surface_frame(surface);
    wl_callback_add_listener(cb, &frame_listener, NULL);
    wl_surface_commit(surface);
    busy = 1;
}

static void frame_done(void *data, struct wl_callback *cb, uint32_t time) {
    wl_callback_destroy(cb);
    frames++;
    if (frames == 30) printf("wl: 30 frames\n");
    draw();
}

static void buffer_release(void *data, struct wl_buffer *b) { busy = 0; }
static const struct wl_buffer_listener buffer_listener = {buffer_release};

static void wm_ping(void *data, struct xdg_wm_base *b, uint32_t serial) { xdg_wm_base_pong(b, serial); }
static const struct xdg_wm_base_listener wm_listener = {wm_ping};

static void xs_configure(void *data, struct xdg_surface *s, uint32_t serial) {
    xdg_surface_ack_configure(s, serial);
    if (!configured) {
        configured = 1;
        draw();
    }
}
static const struct xdg_surface_listener xs_listener = {xs_configure};

static void top_configure(void *data, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *states) {
    int activated = 0;
    uint32_t *st;
    wl_array_for_each(st, states) if (*st == XDG_TOPLEVEL_STATE_ACTIVATED) activated = 1;
    printf("wl: configure %dx%d%s\n", w, h, activated ? " activated" : "");
}
static void top_close(void *data, struct xdg_toplevel *t) {
    if (stubborn) {
        printf("wl: close ignored\n");
        return;
    }
    printf("wl: close asked\n");
    running = 0;
}
static void top_bounds(void *data, struct xdg_toplevel *t, int32_t w, int32_t h) {}
static void top_caps(void *data, struct xdg_toplevel *t, struct wl_array *caps) {}
static const struct xdg_toplevel_listener top_listener = {top_configure, top_close, top_bounds, top_caps};

static void kb_keymap(void *data, struct wl_keyboard *k, uint32_t format, int32_t fd, uint32_t size) {
    char *map = mmap(NULL, size, PROT_READ, MAP_PRIVATE, fd, 0);
    if (map == MAP_FAILED) {
        printf("wl: keymap mmap failed (%d)\n", errno);
    } else {
        int ok = format == WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 && strncmp(map, "xkb_keymap", 10) == 0 && map[size - 1] == 0;
        printf("wl: keymap %s (%u bytes)\n", ok ? "ok" : "bad", size);
        // Sealed: nobody may write it.
        printf("wl: keymap write %s\n", write(fd, "x", 1) < 0 ? "refused" : "allowed");
        munmap(map, size);
    }
    close(fd);
}
static void kb_enter(void *data, struct wl_keyboard *k, uint32_t serial, struct wl_surface *s, struct wl_array *keys) { printf("wl: keys here\n"); }
static void kb_leave(void *data, struct wl_keyboard *k, uint32_t serial, struct wl_surface *s) { printf("wl: keys gone\n"); }
static void kb_key(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t time, uint32_t key, uint32_t state) {
    printf("wl: key %u %s\n", key, state ? "down" : "up");
    if (key == 16 && !state) running = 0; // q
}
static void kb_mods(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t dep, uint32_t lat, uint32_t lock, uint32_t group) {
    if (dep || lock) printf("wl: mods %u %u\n", dep, lock);
}
static void kb_repeat(void *data, struct wl_keyboard *k, int32_t rate, int32_t delay) {}
static const struct wl_keyboard_listener kb_listener = {kb_keymap, kb_enter, kb_leave, kb_key, kb_mods, kb_repeat};

static void p_enter(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s, wl_fixed_t x, wl_fixed_t y) { printf("wl: pointer in\n"); }
static void p_leave(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s) {}
static void p_motion(void *data, struct wl_pointer *p, uint32_t time, wl_fixed_t x, wl_fixed_t y) {}
static void p_button(void *data, struct wl_pointer *p, uint32_t serial, uint32_t time, uint32_t button, uint32_t state) {
    if (state) {
        clicks++;
        colour = clicks % 2 ? 0xffe0301e : 0xff2a2a2a;
        printf("wl: button %#x\n", button);
    }
}
static void p_axis(void *data, struct wl_pointer *p, uint32_t time, uint32_t axis, wl_fixed_t v) { printf("wl: axis %u %d\n", axis, wl_fixed_to_int(v)); }
static void p_frame(void *data, struct wl_pointer *p) {}
static void p_source(void *data, struct wl_pointer *p, uint32_t s) { printf("wl: axis source %u\n", s); }
static void p_stop(void *data, struct wl_pointer *p, uint32_t t, uint32_t a) { printf("wl: axis %u stop\n", a); }
static void p_discrete(void *data, struct wl_pointer *p, uint32_t a, int32_t d) {}
static const struct wl_pointer_listener p_listener = {p_enter, p_leave, p_motion, p_button, p_axis, p_frame, p_source, p_stop, p_discrete};

static void global(void *data, struct wl_registry *r, uint32_t name, const char *iface, uint32_t version) {
    if (!strcmp(iface, wl_compositor_interface.name)) compositor = wl_registry_bind(r, name, &wl_compositor_interface, 4);
    else if (!strcmp(iface, wl_shm_interface.name)) shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    else if (!strcmp(iface, wl_seat_interface.name)) seat = wl_registry_bind(r, name, &wl_seat_interface, version < 5 ? version : 5);
    else if (!strcmp(iface, xdg_wm_base_interface.name)) wm = wl_registry_bind(r, name, &xdg_wm_base_interface, 1);
}
static void global_remove(void *data, struct wl_registry *r, uint32_t name) {}
static const struct wl_registry_listener reg_listener = {global, global_remove};

int main(int argc, char **argv) {
    stubborn = argc > 1 && !strcmp(argv[1], "stubborn");
    if (strstr(argv[0], "jifox")) sleep(4);
    struct wl_display *d = wl_display_connect(NULL);
    if (!d) {
        printf("wl: no compositor (%s)\n", strerror(errno));
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(d);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(d);
    if (!compositor || !shm || !seat || !wm) {
        printf("wl: missing globals\n");
        return 1;
    }
    xdg_wm_base_add_listener(wm, &wm_listener, NULL);
    wl_keyboard_add_listener(wl_seat_get_keyboard(seat), &kb_listener, NULL);
    wl_pointer_add_listener(wl_seat_get_pointer(seat), &p_listener, NULL);

    int fd = memfd_create("wltest", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, W * H * 4) < 0) return 1;
    pixels = mmap(NULL, W * H * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, W * H * 4);
    buffer = wl_shm_pool_create_buffer(pool, 0, W, H, W * 4, WL_SHM_FORMAT_XRGB8888);
    wl_buffer_add_listener(buffer, &buffer_listener, NULL);
    wl_shm_pool_destroy(pool);
    close(fd);

    surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(wm, surface);
    xdg_surface_add_listener(xs, &xs_listener, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xs);
    xdg_toplevel_add_listener(top, &top_listener, NULL);
    xdg_toplevel_set_title(top, "wl-test");
    wl_surface_commit(surface);
    printf("wl: connected, version %s\n", "1");
    while (running && wl_display_dispatch(d) != -1) {
    }
    if (running) {
        printf("wl: cut off (%s)\n", strerror(wl_display_get_error(d)));
        return 2;
    }
    printf("wl: done after %d frames, %d clicks\n", frames, clicks);
    xdg_toplevel_destroy(top);
    xdg_surface_destroy(xs);
    wl_surface_destroy(surface);
    wl_buffer_destroy(buffer);
    wl_display_roundtrip(d);
    wl_display_disconnect(d);
    return 0;
}
