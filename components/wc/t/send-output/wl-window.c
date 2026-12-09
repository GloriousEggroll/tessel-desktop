// SPDX-License-Identifier: GPL-2.0-only
/*
 * A native Wayland window for t/send-output/run.sh:
 *   wl-window normal APP_ID WIDTH HEIGHT
 *   wl-window maximized APP_ID
 *   wl-window fullscreen APP_ID
 *   wl-window minimized APP_ID      (asks to be minimized once mapped)
 *   wl-window panel OUTPUT HEIGHT   (layer-shell bar at the top of OUTPUT
 *                                    with an exclusive zone of HEIGHT)
 * It prints "ready" after its first configure and draws a buffer of each
 * configured size, until it is closed or killed (60 s at most).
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
#include "xdg-shell-client-protocol.h"
#include "wlr-layer-shell-unstable-v1-client-protocol.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct wl_surface *surface;
static struct xdg_toplevel *toplevel;
static bool configured, done, minimize;
static int width = 64, height = 64;
static const char *want_output;
static struct wl_output *panel_output;

static void
draw(void)
{
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("wl-window", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		perror("memfd");
		exit(1);
	}
	void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (data == MAP_FAILED) {
		perror("mmap");
		exit(1);
	}
	memset(data, 0x80, size);
	munmap(data, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width,
		height, stride, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, width, height);
	wl_surface_commit(surface);
}

static void
ready(void)
{
	if (!configured) {
		configured = true;
		printf("ready\n");
		fflush(stdout);
	}
}

static void
wm_base_ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
	xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = {
	.ping = wm_base_ping,
};

static void
xdg_surface_configure(void *data, struct xdg_surface *xdg_surface, uint32_t serial)
{
	xdg_surface_ack_configure(xdg_surface, serial);
	draw();
	if (!configured && minimize) {
		/* Mapped by the commit of draw() above, which comes first */
		xdg_toplevel_set_minimized(toplevel);
		wl_surface_commit(surface);
	}
	ready();
}

static const struct xdg_surface_listener xdg_surface_listener = {
	.configure = xdg_surface_configure,
};

static void
toplevel_configure(void *data, struct xdg_toplevel *t, int32_t w, int32_t h,
		struct wl_array *states)
{
	if (w > 0 && h > 0) {
		width = w;
		height = h;
	}
}

static void
toplevel_close(void *data, struct xdg_toplevel *t)
{
	done = true;
}

static const struct xdg_toplevel_listener toplevel_listener = {
	.configure = toplevel_configure,
	.close = toplevel_close,
};

static void
layer_configure(void *data, struct zwlr_layer_surface_v1 *layer,
		uint32_t serial, uint32_t w, uint32_t h)
{
	zwlr_layer_surface_v1_ack_configure(layer, serial);
	if (w > 0 && h > 0) {
		width = w;
		height = h;
	}
	draw();
	ready();
}

static void
layer_closed(void *data, struct zwlr_layer_surface_v1 *layer)
{
	done = true;
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = layer_configure,
	.closed = layer_closed,
};

static void output_geometry(void *data, struct wl_output *o, int32_t x, int32_t y,
	int32_t pw, int32_t ph, int32_t subpixel, const char *make,
	const char *model, int32_t transform) { }
static void output_mode(void *data, struct wl_output *o, uint32_t flags,
	int32_t w, int32_t h, int32_t refresh) { }
static void output_done(void *data, struct wl_output *o) { }
static void output_scale(void *data, struct wl_output *o, int32_t factor) { }
static void output_description(void *data, struct wl_output *o, const char *d) { }

static void
output_name(void *data, struct wl_output *o, const char *name)
{
	if (want_output && !strcmp(name, want_output)) {
		panel_output = o;
	}
}

static const struct wl_output_listener output_listener = {
	.geometry = output_geometry,
	.mode = output_mode,
	.done = output_done,
	.scale = output_scale,
	.name = output_name,
	.description = output_description,
};

static void
registry_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, xdg_wm_base_interface.name)) {
		wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
	} else if (!strcmp(interface, zwlr_layer_shell_v1_interface.name)) {
		layer_shell = wl_registry_bind(registry, name,
			&zwlr_layer_shell_v1_interface, 1);
	} else if (!strcmp(interface, wl_output_interface.name) && version >= 4) {
		struct wl_output *output = wl_registry_bind(registry, name,
			&wl_output_interface, 4);
		wl_output_add_listener(output, &output_listener, NULL);
	}
}

static void
registry_global_remove(void *data, struct wl_registry *registry, uint32_t name) { }

static const struct wl_registry_listener registry_listener = {
	.global = registry_global,
	.global_remove = registry_global_remove,
};

static void
usage(void)
{
	fprintf(stderr, "usage: wl-window normal|maximized|fullscreen|minimized APP_ID [W H]\n"
		"       wl-window panel OUTPUT HEIGHT\n");
	exit(2);
}

int
main(int argc, char *argv[])
{
	if (argc < 3) {
		usage();
	}
	const char *mode = argv[1];
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		fprintf(stderr, "cannot connect to the compositor\n");
		return 1;
	}
	bool panel = !strcmp(mode, "panel");
	if (panel) {
		if (argc < 4) {
			usage();
		}
		want_output = argv[2];
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	wl_display_roundtrip(display);
	if (!compositor || !shm || !wm_base || (panel && (!layer_shell || !panel_output))) {
		fprintf(stderr, "missing globals or output\n");
		return 1;
	}
	surface = wl_compositor_create_surface(compositor);
	if (panel) {
		int zone = atoi(argv[3]);
		struct zwlr_layer_surface_v1 *layer = zwlr_layer_shell_v1_get_layer_surface(
			layer_shell, surface, panel_output, ZWLR_LAYER_SHELL_V1_LAYER_TOP, "panel");
		zwlr_layer_surface_v1_set_anchor(layer, ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP
			| ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
		zwlr_layer_surface_v1_set_size(layer, 0, zone);
		zwlr_layer_surface_v1_set_exclusive_zone(layer, zone);
		zwlr_layer_surface_v1_add_listener(layer, &layer_listener, NULL);
	} else {
		struct xdg_surface *xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, surface);
		xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, display);
		toplevel = xdg_surface_get_toplevel(xdg_surface);
		xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
		xdg_toplevel_set_app_id(toplevel, argv[2]);
		xdg_toplevel_set_title(toplevel, argv[2]);
		if (!strcmp(mode, "normal")) {
			if (argc < 5) {
				usage();
			}
			width = atoi(argv[3]);
			height = atoi(argv[4]);
		} else if (!strcmp(mode, "maximized")) {
			xdg_toplevel_set_maximized(toplevel);
		} else if (!strcmp(mode, "fullscreen")) {
			xdg_toplevel_set_fullscreen(toplevel, NULL);
		} else if (!strcmp(mode, "minimized")) {
			width = 300;
			height = 200;
			minimize = true;
		} else {
			usage();
		}
	}
	wl_surface_commit(surface);

	struct timespec start;
	clock_gettime(CLOCK_MONOTONIC, &start);
	struct pollfd fds = { .fd = wl_display_get_fd(display), .events = POLLIN };
	while (!done) {
		struct timespec now;
		clock_gettime(CLOCK_MONOTONIC, &now);
		if (now.tv_sec - start.tv_sec > 60) {
			break;
		}
		while (wl_display_prepare_read(display) != 0) {
			wl_display_dispatch_pending(display);
		}
		wl_display_flush(display);
		if (poll(&fds, 1, 100) > 0) {
			if (wl_display_read_events(display) < 0) {
				break;
			}
		} else {
			wl_display_cancel_read(display);
		}
		if (wl_display_dispatch_pending(display) < 0) {
			break;
		}
	}
	wl_display_disconnect(display);
	return 0;
}
