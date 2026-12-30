// SPDX-License-Identifier: GPL-2.0-only
/*
 * Issue #128: wshowkeys was disconnected with "wrong configure serial". The
 * compositor arranges every layer surface of an output when one of them
 * maps or unmaps and used to configure each of them again, size unchanged.
 * A client that unmaps (commits no buffer, which drops the configures it has
 * not acked) while such a configure is on its way acks it afterwards, as
 * wshowkeys does, and wlroots rejects the serial.
 *
 * Two connections. A maps a 200x40 overlay surface. B maps and unmaps a
 * surface of its own three times: A must get no configure for it. Then A
 * reads nothing while B maps once more, unmaps itself, and only then reads
 * and acks what came meanwhile: A must stay connected. Then A maps again
 * (a configure is due) and asks for a new size (a configure is due).
 * One line per check, "ok ..." or "FAIL ...", exit 1 on any failure.
 */
#define _GNU_SOURCE
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "layer-configure-wlr-layer-shell-unstable-v1-client-protocol.h"

struct conn {
	struct wl_display *display;
	struct wl_compositor *compositor;
	struct wl_shm *shm;
	struct zwlr_layer_shell_v1 *layer_shell;
};

struct layer {
	struct conn *conn;
	struct wl_surface *surface;
	struct zwlr_layer_surface_v1 *layer;
	int configures;
	uint32_t width, height;
	bool map_on_configure;
};

static int failures;

static void
check(bool ok, const char *what)
{
	printf("%s %s\n", ok ? "ok  " : "FAIL", what);
	failures += !ok;
}

static void
draw(struct layer *layer, int width, int height)
{
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("layer-configure", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		exit(1);
	}
	struct wl_shm_pool *pool = wl_shm_create_pool(layer->conn->shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width,
		height, stride, WL_SHM_FORMAT_ARGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(layer->surface, buffer, 0, 0);
	wl_surface_damage_buffer(layer->surface, 0, 0, width, height);
	wl_surface_commit(layer->surface);
}

static void
unmap(struct layer *layer)
{
	wl_surface_attach(layer->surface, NULL, 0, 0);
	wl_surface_commit(layer->surface);
}

static void
handle_configure(void *data, struct zwlr_layer_surface_v1 *layer_surface,
		uint32_t serial, uint32_t w, uint32_t h)
{
	struct layer *layer = data;
	/* As wshowkeys: ack at once, whatever happened in between */
	zwlr_layer_surface_v1_ack_configure(layer_surface, serial);
	layer->configures++;
	layer->width = w;
	layer->height = h;
	if (layer->map_on_configure) {
		layer->map_on_configure = false;
		draw(layer, w, h);
	}
}

static void
handle_closed(void *data, struct zwlr_layer_surface_v1 *layer_surface)
{
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = handle_configure, .closed = handle_closed,
};

static void
handle_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	struct conn *conn = data;
	if (!strcmp(interface, wl_compositor_interface.name)) {
		conn->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		conn->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, zwlr_layer_shell_v1_interface.name)) {
		conn->layer_shell = wl_registry_bind(registry, name,
			&zwlr_layer_shell_v1_interface, 4);
	}
}
static void handle_global_remove(void *data, struct wl_registry *r, uint32_t name) { }
static const struct wl_registry_listener registry_listener = {
	.global = handle_global, .global_remove = handle_global_remove,
};

static void
connect_to(struct conn *conn)
{
	conn->display = wl_display_connect(NULL);
	if (!conn->display) {
		fprintf(stderr, "cannot connect\n");
		exit(1);
	}
	struct wl_registry *registry = wl_display_get_registry(conn->display);
	wl_registry_add_listener(registry, &registry_listener, conn);
	wl_display_roundtrip(conn->display);
	if (!conn->compositor || !conn->shm || !conn->layer_shell) {
		fprintf(stderr, "missing globals\n");
		exit(1);
	}
}

/* A surface centered on the overlay layer, mapped on its first configure */
static void
create(struct layer *layer, struct conn *conn, const char *namespace,
		uint32_t width, uint32_t height)
{
	layer->conn = conn;
	layer->surface = wl_compositor_create_surface(conn->compositor);
	layer->layer = zwlr_layer_shell_v1_get_layer_surface(conn->layer_shell,
		layer->surface, NULL, ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, namespace);
	zwlr_layer_surface_v1_set_size(layer->layer, width, height);
	zwlr_layer_surface_v1_add_listener(layer->layer, &layer_listener, layer);
	layer->map_on_configure = true;
	wl_surface_commit(layer->surface);
	wl_display_roundtrip(conn->display);
	wl_display_roundtrip(conn->display);
}

/* B's surface maps (first configure), then goes away */
static void
flash(struct conn *b, int round)
{
	struct layer other = { 0 };
	create(&other, b, "flash", 300, 100);
	wl_display_roundtrip(b->display);
	if (round % 2) {
		unmap(&other);
	}
	zwlr_layer_surface_v1_destroy(other.layer);
	wl_surface_destroy(other.surface);
	wl_display_roundtrip(b->display);
}

int
main(void)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	struct conn a = { 0 }, b = { 0 };
	connect_to(&a);
	connect_to(&b);

	struct layer keys = { 0 };
	create(&keys, &a, "keys", 200, 40);
	check(keys.configures == 1 && keys.width == 200 && keys.height == 40,
		"the surface got its first configure, 200x40");

	for (int i = 0; i < 3; i++) {
		flash(&b, i);
	}
	wl_display_roundtrip(a.display);
	char what[160];
	snprintf(what, sizeof(what), "no configure for other surfaces "
		"mapping and unmapping (got %d more)", keys.configures - 1);
	check(keys.configures == 1, what);

	/*
	 * The race: A does not read while B maps; then A unmaps and reads
	 * (and acks) whatever was sent to it meanwhile.
	 */
	int before = keys.configures;
	flash(&b, 0);
	unmap(&keys);
	wl_display_flush(a.display);
	wl_display_roundtrip(a.display);
	wl_display_roundtrip(a.display);
	int error = wl_display_get_error(a.display);
	snprintf(what, sizeof(what), "unmapping while other surfaces map: "
		"still connected (error %d, %d configures meanwhile)",
		error, keys.configures - before);
	check(error == 0, what);
	if (error) {
		return 1;
	}

	/* Mapped again: the first commit after the unmap gets a configure */
	before = keys.configures;
	keys.map_on_configure = true;
	wl_surface_commit(keys.surface);
	wl_display_roundtrip(a.display);
	wl_display_roundtrip(a.display);
	check(keys.configures == before + 1, "a configure after mapping again");

	/* A new size is configured, also one the compositor already sent */
	before = keys.configures;
	zwlr_layer_surface_v1_set_size(keys.layer, 260, 40);
	wl_surface_commit(keys.surface);
	wl_display_roundtrip(a.display);
	check(keys.configures == before + 1 && keys.width == 260,
		"a configure for a new size");
	draw(&keys, 260, 40);
	before = keys.configures;
	zwlr_layer_surface_v1_set_size(keys.layer, 200, 40);
	wl_surface_commit(keys.surface);
	wl_display_roundtrip(a.display);
	check(keys.configures == before + 1 && keys.width == 200,
		"a configure for the size before");
	draw(&keys, 200, 40);
	wl_display_roundtrip(a.display);
	check(wl_display_get_error(a.display) == 0
		&& wl_display_get_error(b.display) == 0, "both connections alive");

	wl_display_disconnect(b.display);
	wl_display_disconnect(a.display);
	return failures ? 1 : 0;
}
