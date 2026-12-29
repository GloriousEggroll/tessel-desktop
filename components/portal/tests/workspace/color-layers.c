/*
 * color-layers: one full-output layer-shell surface per output, in a colour
 * that says which output it is, for tests/workspace/run.sh (issue #119).
 *   HEADLESS-1 red, HEADLESS-2 green, HEADLESS-3 blue above yellow (top and
 *   bottom half of the surface: shows whether a rotated output lands upright),
 *   any other output grey.
 * A 32x32 square in the top left corner of HEADLESS-1 blinks between white and
 * red every 40 ms, so the outputs keep drawing and the stream keeps getting
 * (small, damaged) frames. Prints "ready" once every surface has a buffer.
 * Runs until killed (120 s at most).
 */
#define _GNU_SOURCE
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "wlr-layer-shell-unstable-v1-client-protocol.h"

struct out {
	struct wl_output *output;
	char *name;
	struct wl_surface *surface;
	struct zwlr_layer_surface_v1 *layer;
	int width, height;
	bool drawn;
	struct out *next;
};

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct out *outs;
static bool blink;

static uint32_t color_at(const struct out *o, int x, int y) {
	if (!o->name) {
		return 0xff808080;
	}
	if (strcmp(o->name, "HEADLESS-1") == 0) {
		if (x < 32 && y < 32 && blink) {
			return 0xffffffff;
		}
		return 0xffff0000;
	}
	if (strcmp(o->name, "HEADLESS-2") == 0) {
		return 0xff00ff00;
	}
	if (strcmp(o->name, "HEADLESS-3") == 0) {
		return y < o->height / 2 ? 0xff0000ff : 0xffffff00;
	}
	return 0xff808080;
}

static void draw(struct out *o, bool only_square) {
	int stride = o->width * 4, size = stride * o->height;
	int fd = memfd_create("color-layers", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		exit(1);
	}
	uint32_t *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (data == MAP_FAILED) {
		exit(1);
	}
	for (int y = 0; y < o->height; y++) {
		for (int x = 0; x < o->width; x++) {
			data[y * o->width + x] = color_at(o, x, y);
		}
	}
	munmap(data, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, o->width, o->height,
		stride, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(o->surface, buffer, 0, 0);
	if (only_square) {
		wl_surface_damage_buffer(o->surface, 0, 0, 32, 32);
	} else {
		wl_surface_damage_buffer(o->surface, 0, 0, o->width, o->height);
	}
	wl_surface_commit(o->surface);
	wl_buffer_destroy(buffer); /* released by the compositor when done */
	o->drawn = true;
}

static void layer_configure(void *data, struct zwlr_layer_surface_v1 *layer,
		uint32_t serial, uint32_t width, uint32_t height) {
	struct out *o = data;
	zwlr_layer_surface_v1_ack_configure(layer, serial);
	o->width = width;
	o->height = height;
	draw(o, false);
}

static void layer_closed(void *data, struct zwlr_layer_surface_v1 *layer) {
	struct out *o = data;
	o->drawn = true; /* the output went away */
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = layer_configure,
	.closed = layer_closed,
};

static void output_geometry(void *data, struct wl_output *o, int32_t x, int32_t y,
	int32_t pw, int32_t ph, int32_t sub, const char *make, const char *model, int32_t t) {}
static void output_mode(void *data, struct wl_output *o, uint32_t flags, int32_t w,
	int32_t h, int32_t refresh) {}
static void output_done(void *data, struct wl_output *o) {}
static void output_scale(void *data, struct wl_output *o, int32_t scale) {}
static void output_name(void *data, struct wl_output *o, const char *name) {
	struct out *out = data;
	free(out->name);
	out->name = strdup(name);
}
static void output_description(void *data, struct wl_output *o, const char *d) {}

static const struct wl_output_listener output_listener = {
	.geometry = output_geometry,
	.mode = output_mode,
	.done = output_done,
	.scale = output_scale,
	.name = output_name,
	.description = output_description,
};

static void registry_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version) {
	if (strcmp(interface, wl_compositor_interface.name) == 0) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (strcmp(interface, wl_shm_interface.name) == 0) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (strcmp(interface, zwlr_layer_shell_v1_interface.name) == 0) {
		layer_shell = wl_registry_bind(registry, name, &zwlr_layer_shell_v1_interface, 1);
	} else if (strcmp(interface, wl_output_interface.name) == 0 && version >= 4) {
		struct out *o = calloc(1, sizeof(*o));
		o->output = wl_registry_bind(registry, name, &wl_output_interface, 4);
		wl_output_add_listener(o->output, &output_listener, o);
		o->next = outs;
		outs = o;
	}
}

static void registry_global_remove(void *data, struct wl_registry *registry, uint32_t name) {}

static const struct wl_registry_listener registry_listener = {
	.global = registry_global,
	.global_remove = registry_global_remove,
};

int main(void) {
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		fprintf(stderr, "color-layers: no Wayland display\n");
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	wl_display_roundtrip(display);
	if (!compositor || !shm || !layer_shell || !outs) {
		fprintf(stderr, "color-layers: missing globals\n");
		return 1;
	}
	for (struct out *o = outs; o; o = o->next) {
		o->surface = wl_compositor_create_surface(compositor);
		o->layer = zwlr_layer_shell_v1_get_layer_surface(layer_shell, o->surface, o->output,
			ZWLR_LAYER_SHELL_V1_LAYER_BOTTOM, "color-layers");
		zwlr_layer_surface_v1_add_listener(o->layer, &layer_listener, o);
		zwlr_layer_surface_v1_set_anchor(o->layer, ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP
			| ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
			| ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
		zwlr_layer_surface_v1_set_exclusive_zone(o->layer, -1);
		wl_surface_commit(o->surface);
	}
	bool ready = false;
	struct timespec start, now;
	clock_gettime(CLOCK_MONOTONIC, &start);
	while (true) {
		wl_display_flush(display);
		struct pollfd pfd = { .fd = wl_display_get_fd(display), .events = POLLIN };
		if (poll(&pfd, 1, 40) > 0 && wl_display_dispatch(display) < 0) {
			break;
		}
		wl_display_dispatch_pending(display);
		if (!ready) {
			ready = true;
			for (struct out *o = outs; o; o = o->next) {
				ready = ready && o->drawn;
			}
			if (ready) {
				printf("ready\n");
				fflush(stdout);
			}
		} else {
			blink = !blink;
			for (struct out *o = outs; o; o = o->next) {
				if (o->name && strcmp(o->name, "HEADLESS-1") == 0 && o->width > 0) {
					draw(o, true);
				}
			}
		}
		clock_gettime(CLOCK_MONOTONIC, &now);
		if (now.tv_sec - start.tv_sec > 120) {
			break;
		}
	}
	return 0;
}
