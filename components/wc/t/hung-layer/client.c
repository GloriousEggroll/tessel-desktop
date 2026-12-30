// SPDX-License-Identifier: GPL-2.0-only
/*
 * A layer-shell popup as Tessel's tray popups make them (issue #128): a
 * full-screen, transparent click-catcher on the overlay layer that takes no
 * keys, then the popup itself above it, on the overlay layer with on-demand
 * keyboard interactivity. Escape closes both. One line per event:
 *   ready | focus 1/0 | key CODE 1/0 | click | closed
 *   hung-layer-client [nobind]
 * With "nobind" it does not bind xdg_wm_base, so it cannot answer a ping.
 * t/hung-layer/run.sh stops it with SIGSTOP to make it hang.
 */
#define _GNU_SOURCE
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "hung-layer-wlr-layer-shell-unstable-v1-client-protocol.h"
#include "hung-layer-xdg-shell-client-protocol.h"

struct layer {
	struct wl_surface *surface;
	struct zwlr_layer_surface_v1 *layer;
	bool configured;
};

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct layer backdrop, popup;
static bool bind_wm_base = true, ready, done;

static void
draw(struct wl_surface *surface, int width, int height, uint32_t pixel)
{
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("hung-layer", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		exit(1);
	}
	uint32_t *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (data == MAP_FAILED) {
		exit(1);
	}
	for (int i = 0; i < width * height; i++) {
		data[i] = pixel;
	}
	munmap(data, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width,
		height, stride, WL_SHM_FORMAT_ARGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, width, height);
	wl_surface_commit(surface);
}

static void
handle_layer_configure(void *data, struct zwlr_layer_surface_v1 *layer_surface,
		uint32_t serial, uint32_t w, uint32_t h)
{
	struct layer *layer = data;
	zwlr_layer_surface_v1_ack_configure(layer_surface, serial);
	/* The backdrop is transparent, the popup opaque */
	draw(layer->surface, w ? w : 300, h ? h : 200,
		layer == &backdrop ? 0x00000000 : 0xff406080);
	layer->configured = true;
	if (backdrop.configured && popup.configured && !ready) {
		ready = true;
		puts("ready");
	}
}

static void
handle_layer_closed(void *data, struct zwlr_layer_surface_v1 *layer_surface)
{
	done = true;
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = handle_layer_configure, .closed = handle_layer_closed,
};

static void
create_layer(struct layer *layer, bool is_popup)
{
	layer->surface = wl_compositor_create_surface(compositor);
	layer->layer = zwlr_layer_shell_v1_get_layer_surface(layer_shell,
		layer->surface, NULL, ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY,
		is_popup ? "desktop-applet" : "desktop-applet-dismiss");
	uint32_t all = ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP
		| ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM
		| ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
		| ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT;
	if (is_popup) {
		zwlr_layer_surface_v1_set_anchor(layer->layer,
			ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM
			| ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
		zwlr_layer_surface_v1_set_size(layer->layer, 300, 200);
		zwlr_layer_surface_v1_set_keyboard_interactivity(layer->layer,
			ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_ON_DEMAND);
	} else {
		zwlr_layer_surface_v1_set_anchor(layer->layer, all);
		zwlr_layer_surface_v1_set_size(layer->layer, 0, 0);
	}
	zwlr_layer_surface_v1_set_exclusive_zone(layer->layer, -1);
	zwlr_layer_surface_v1_add_listener(layer->layer, &layer_listener, layer);
	wl_surface_commit(layer->surface);
}

static void
close_popup(void)
{
	zwlr_layer_surface_v1_destroy(popup.layer);
	wl_surface_destroy(popup.surface);
	zwlr_layer_surface_v1_destroy(backdrop.layer);
	wl_surface_destroy(backdrop.surface);
	puts("closed");
	done = true;
}

static void kb_keymap(void *d, struct wl_keyboard *k, uint32_t format,
	int32_t fd, uint32_t size) { close(fd); }
static void kb_enter(void *d, struct wl_keyboard *k, uint32_t serial,
	struct wl_surface *s, struct wl_array *keys) { puts("focus 1"); }
static void kb_leave(void *d, struct wl_keyboard *k, uint32_t serial,
	struct wl_surface *s) { puts("focus 0"); }
static void
kb_key(void *d, struct wl_keyboard *k, uint32_t serial, uint32_t time,
	uint32_t key, uint32_t state)
{
	printf("key %u %u\n", key, state);
	if (key == 1 && state == WL_KEYBOARD_KEY_STATE_PRESSED) {
		close_popup();
	}
}
static void kb_modifiers(void *d, struct wl_keyboard *k, uint32_t serial,
	uint32_t dep, uint32_t lat, uint32_t lock, uint32_t group) { }
static void kb_repeat(void *d, struct wl_keyboard *k, int32_t rate,
	int32_t delay) { }
static const struct wl_keyboard_listener keyboard_listener = {
	.keymap = kb_keymap, .enter = kb_enter, .leave = kb_leave,
	.key = kb_key, .modifiers = kb_modifiers, .repeat_info = kb_repeat,
};

static void p_enter(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s, wl_fixed_t x, wl_fixed_t y) { }
static void p_leave(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s) { }
static void p_motion(void *d, struct wl_pointer *p, uint32_t t,
	wl_fixed_t x, wl_fixed_t y) { }
static void
p_button(void *d, struct wl_pointer *p, uint32_t serial, uint32_t t,
	uint32_t button, uint32_t state)
{
	if (state == WL_POINTER_BUTTON_STATE_RELEASED) {
		puts("click");
	}
}
static void p_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a,
	wl_fixed_t v) { }
static const struct wl_pointer_listener pointer_listener = {
	.enter = p_enter, .leave = p_leave, .motion = p_motion,
	.button = p_button, .axis = p_axis,
};

static void
handle_ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
	xdg_wm_base_pong(base, serial);
}
static const struct xdg_wm_base_listener wm_base_listener = { .ping = handle_ping };

static void
handle_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, wl_seat_interface.name)) {
		seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
	} else if (!strcmp(interface, xdg_wm_base_interface.name) && bind_wm_base) {
		wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
	} else if (!strcmp(interface, zwlr_layer_shell_v1_interface.name)) {
		layer_shell = wl_registry_bind(registry, name,
			&zwlr_layer_shell_v1_interface, 4);
	}
}
static void handle_global_remove(void *data, struct wl_registry *r, uint32_t name) { }
static const struct wl_registry_listener registry_listener = {
	.global = handle_global, .global_remove = handle_global_remove,
};

int
main(int argc, char *argv[])
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	bind_wm_base = !(argc > 1 && !strcmp(argv[1], "nobind"));
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	if (!compositor || !shm || !seat || !layer_shell) {
		return 1;
	}
	wl_keyboard_add_listener(wl_seat_get_keyboard(seat), &keyboard_listener, NULL);
	wl_pointer_add_listener(wl_seat_get_pointer(seat), &pointer_listener, NULL);
	/* The click-catcher first: map order is stacking order */
	create_layer(&backdrop, false);
	wl_display_roundtrip(display);
	create_layer(&popup, true);
	while (!done && wl_display_dispatch(display) >= 0) {
	}
	wl_display_roundtrip(display);
	wl_display_disconnect(display);
	return 0;
}
