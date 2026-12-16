// SPDX-License-Identifier: GPL-2.0-only
/*
 * A Wayland client for t/windows/run.sh that does what it reads on stdin:
 *   client window APP_ID SHADE    a toplevel of 400x300 in the grey SHADE,
 *                           its title (it prints "ready")
 *   client panel            a layer-shell bar, 40 px high, at the bottom
 *     token                 make an xdg-activation token of its own surface with
 *                           the last serial it got from the seat; prints it
 *     activate TOKEN        ask for the focus with it
 *   client overlay          a layer-shell overlay that wants all keys
 *     popup                 open a menu that grabs the input (window, overlay)
 *     dismissed             prints whether the compositor closed it
 *     presses               prints how many button presses it got so far
 *     exclusive             give up the keyboard and ask for it again (overlay)
 *   client pointer WIDTH HEIGHT    a virtual pointer on a layout of that size
 *     move X Y, down CODE, up CODE
 */
#define _GNU_SOURCE
#include <poll.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "windows-wlr-layer-shell-unstable-v1-client-protocol.h"
#include "windows-wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "windows-xdg-activation-v1-client-protocol.h"
#include "windows-xdg-shell-client-protocol.h"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct xdg_activation_v1 *activation;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct zwlr_virtual_pointer_manager_v1 *pointer_manager;
static struct wl_surface *surface;
static uint32_t last_serial;
static int width = 400, height = 300, shade = 0x60;
static int presses;
static bool mapped, done, dismissed;
static struct xdg_surface *window_surface;
static struct zwlr_layer_surface_v1 *layer;

static void
draw(struct wl_surface *surface, int width, int height)
{
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("client", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		exit(1);
	}
	void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (data == MAP_FAILED) {
		exit(1);
	}
	memset(data, shade, size);
	munmap(data, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width,
		height, stride, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, width, height);
	wl_surface_commit(surface);
	if (!mapped) {
		mapped = true;
		puts("ready");
	}
}

static void
handle_popup_configure(void *data, struct xdg_popup *popup, int32_t x,
	int32_t y, int32_t w, int32_t h) { }
static void
handle_popup_done(void *data, struct xdg_popup *popup)
{
	dismissed = true;
}
static const struct xdg_popup_listener popup_listener = {
	.configure = handle_popup_configure, .popup_done = handle_popup_done,
};

static void
handle_popup_surface_configure(void *data, struct xdg_surface *xdg_surface,
		uint32_t serial)
{
	xdg_surface_ack_configure(xdg_surface, serial);
	draw(data, 80, 60);
}
static const struct xdg_surface_listener popup_surface_listener = {
	.configure = handle_popup_surface_configure,
};

static void
open_popup(void)
{
	struct xdg_positioner *positioner = xdg_wm_base_create_positioner(wm_base);
	xdg_positioner_set_size(positioner, 80, 60);
	xdg_positioner_set_anchor_rect(positioner, 100, 100, 1, 1);
	struct wl_surface *popup_surface = wl_compositor_create_surface(compositor);
	struct xdg_surface *xdg_surface =
		xdg_wm_base_get_xdg_surface(wm_base, popup_surface);
	xdg_surface_add_listener(xdg_surface, &popup_surface_listener, popup_surface);
	struct xdg_popup *popup =
		xdg_surface_get_popup(xdg_surface, window_surface, positioner);
	xdg_popup_add_listener(popup, &popup_listener, NULL);
	if (layer) {
		zwlr_layer_surface_v1_get_popup(layer, popup);
	}
	xdg_popup_grab(popup, seat, last_serial);
	wl_surface_commit(popup_surface);
	wl_display_roundtrip(display);
	wl_display_roundtrip(display);
}

static void
handle_ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
	xdg_wm_base_pong(base, serial);
}
static const struct xdg_wm_base_listener wm_base_listener = { .ping = handle_ping };

static void
handle_xdg_configure(void *data, struct xdg_surface *xdg_surface, uint32_t serial)
{
	xdg_surface_ack_configure(xdg_surface, serial);
	draw(surface, width, height);
}
static const struct xdg_surface_listener xdg_surface_listener = {
	.configure = handle_xdg_configure,
};

static void
handle_size(void *data, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *states)
{
	if (w > 0 && h > 0) {
		width = w;
		height = h;
	}
}

static void
handle_close(void *data, struct xdg_toplevel *t)
{
	done = true;
}
static const struct xdg_toplevel_listener toplevel_listener = {
	.configure = handle_size, .close = handle_close,
};

static void
handle_layer_configure(void *data, struct zwlr_layer_surface_v1 *layer,
		uint32_t serial, uint32_t w, uint32_t h)
{
	zwlr_layer_surface_v1_ack_configure(layer, serial);
	width = w;
	height = h;
	draw(surface, width, height);
}

static void
handle_layer_closed(void *data, struct zwlr_layer_surface_v1 *layer)
{
	done = true;
}
static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = handle_layer_configure, .closed = handle_layer_closed,
};

static void pointer_enter(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s, wl_fixed_t x, wl_fixed_t y) { last_serial = serial; }
static void pointer_leave(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s) { }
static void pointer_motion(void *d, struct wl_pointer *p, uint32_t t,
	wl_fixed_t x, wl_fixed_t y) { }
static void pointer_button(void *d, struct wl_pointer *p, uint32_t serial,
	uint32_t t, uint32_t button, uint32_t state)
{
	last_serial = serial;
	presses += state == WL_POINTER_BUTTON_STATE_PRESSED;
}
static void pointer_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a,
	wl_fixed_t v) { }
static const struct wl_pointer_listener pointer_listener = {
	.enter = pointer_enter, .leave = pointer_leave, .motion = pointer_motion,
	.button = pointer_button, .axis = pointer_axis,
};

static void
handle_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
#define BIND(var, iface, v) if (!strcmp(interface, iface.name)) { \
	var = wl_registry_bind(registry, name, &iface, v); }
	BIND(compositor, wl_compositor_interface, 4)
	BIND(shm, wl_shm_interface, 1)
	BIND(seat, wl_seat_interface, 1)
	BIND(wm_base, xdg_wm_base_interface, 1)
	BIND(activation, xdg_activation_v1_interface, 1)
	BIND(layer_shell, zwlr_layer_shell_v1_interface, 1)
	BIND(pointer_manager, zwlr_virtual_pointer_manager_v1_interface, 1)
}
static void handle_global_remove(void *data, struct wl_registry *r, uint32_t name) { }
static const struct wl_registry_listener registry_listener = {
	.global = handle_global, .global_remove = handle_global_remove,
};

static void
handle_token(void *data, struct xdg_activation_token_v1 *token, const char *name)
{
	puts(name);
	xdg_activation_token_v1_destroy(token);
}
static const struct xdg_activation_token_v1_listener token_listener = {
	.done = handle_token,
};

static uint32_t
now_msec(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

int
main(int argc, char *argv[])
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	const char *role = argc > 1 ? argv[1] : "";
	display = wl_display_connect(NULL);
	if (!display) {
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);

	struct zwlr_virtual_pointer_v1 *pointer = NULL;
	if (!strcmp(role, "pointer") && argc > 3) {
		width = atoi(argv[2]);
		height = atoi(argv[3]);
		pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
			pointer_manager, seat);
		puts("ready");
	} else {
		/* Needs a pointer on the seat: the pointer client comes first */
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
		wl_pointer_add_listener(wl_seat_get_pointer(seat), &pointer_listener, NULL);
		surface = wl_compositor_create_surface(compositor);
		if (!strcmp(role, "window") && argc > 3) {
			shade = atoi(argv[3]);
			struct xdg_surface *xdg_surface = window_surface =
				xdg_wm_base_get_xdg_surface(wm_base, surface);
			xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
			struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg_surface);
			xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
			xdg_toplevel_set_app_id(toplevel, argv[2]);
			xdg_toplevel_set_title(toplevel, argv[3]);
		} else if (!strcmp(role, "panel") || !strcmp(role, "overlay")) {
			bool overlay = !strcmp(role, "overlay");
			layer = zwlr_layer_shell_v1_get_layer_surface(layer_shell, surface,
					NULL, overlay ? ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY
					: ZWLR_LAYER_SHELL_V1_LAYER_TOP, role);
			zwlr_layer_surface_v1_set_anchor(layer,
				(overlay ? ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP : 0)
				| ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM
				| ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
				| ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
			zwlr_layer_surface_v1_set_size(layer, 0, overlay ? 0 : 40);
			if (overlay) {
				zwlr_layer_surface_v1_set_keyboard_interactivity(layer, 1);
			}
			zwlr_layer_surface_v1_add_listener(layer, &layer_listener, NULL);
		} else {
			return 2;
		}
		wl_surface_commit(surface);
	}

	struct pollfd fds[] = {
		{ .fd = wl_display_get_fd(display), .events = POLLIN },
		{ .fd = STDIN_FILENO, .events = POLLIN },
	};
	char line[512];
	while (!done && wl_display_flush(display) >= 0) {
		if (poll(fds, 2, -1) < 0) {
			break;
		}
		if (fds[0].revents && wl_display_dispatch(display) < 0) {
			break;
		}
		if (!fds[1].revents) {
			continue;
		}
		/* One command at a time: the test waits for what it does */
		ssize_t length = read(STDIN_FILENO, line, sizeof(line) - 1);
		if (length <= 0) {
			break;
		}
		line[length] = '\0';
		line[strcspn(line, "\n")] = '\0';
		int x, y;
		if (pointer && sscanf(line, "move %d %d", &x, &y) == 2) {
			zwlr_virtual_pointer_v1_motion_absolute(pointer, now_msec(),
				x, y, width, height);
			zwlr_virtual_pointer_v1_frame(pointer);
		} else if (pointer && (sscanf(line, "down %d", &x) == 1
				|| sscanf(line, "up %d", &x) == 1)) {
			zwlr_virtual_pointer_v1_button(pointer, now_msec(), x,
				line[0] == 'd' ? WL_POINTER_BUTTON_STATE_PRESSED
				: WL_POINTER_BUTTON_STATE_RELEASED);
			zwlr_virtual_pointer_v1_frame(pointer);
		} else if (!strcmp(line, "token")) {
			struct xdg_activation_token_v1 *token =
				xdg_activation_v1_get_activation_token(activation);
			xdg_activation_token_v1_add_listener(token, &token_listener, NULL);
			xdg_activation_token_v1_set_serial(token, last_serial, seat);
			xdg_activation_token_v1_commit(token);
		} else if (!strncmp(line, "activate ", 9)) {
			xdg_activation_v1_activate(activation, line + 9, surface);
		} else if (!strcmp(line, "popup")) {
			open_popup();
			puts("ok");
		} else if (!strcmp(line, "presses")) {
			wl_display_roundtrip(display);
			printf("%d\n", presses);
		} else if (!strcmp(line, "dismissed")) {
			wl_display_roundtrip(display);
			puts(dismissed ? "yes" : "no");
		} else if (!strcmp(line, "exclusive")) {
			for (int on = 0; on < 2; on++) {
				zwlr_layer_surface_v1_set_keyboard_interactivity(layer, on);
				wl_surface_commit(surface);
				wl_display_roundtrip(display);
			}
			puts("ok");
		}
		wl_display_roundtrip(display);
		if (pointer || line[0] == 'a') {
			puts("ok");
		}
	}
	wl_display_disconnect(display);
	return 0;
}
