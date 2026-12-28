// SPDX-License-Identifier: GPL-2.0-only
/*
 * Two ext_background_effect_surface_v1 objects for one wl_surface, as GTK
 * 4.24 and Tessel's blur client create them in the same process: the newer
 * takes over, the older one's requests are ignored, and nothing is a
 * protocol error. Exits 0 and prints "ok" when all checks pass.
 */
#include <stdio.h>
#include <string.h>
#include <wayland-client.h>
#include "blur-twice-ext-background-effect-v1-client-protocol.h"

static struct wl_compositor *compositor;
static struct ext_background_effect_manager_v1 *effects;

static void
global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, ext_background_effect_manager_v1_interface.name)) {
		effects = wl_registry_bind(registry, name,
			&ext_background_effect_manager_v1_interface, 1);
	}
}

static void
global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
}

static const struct wl_registry_listener registry_listener = {
	.global = global,
	.global_remove = global_remove,
};

static int
check(struct wl_display *display, const char *what)
{
	if (wl_display_roundtrip(display) < 0 || wl_display_get_error(display)) {
		const struct wl_interface *interface = NULL;
		uint32_t id = 0;
		int code = wl_display_get_protocol_error(display, &interface, &id);
		fprintf(stderr, "FAIL %s: error %d on %s#%u\n", what, code,
			interface ? interface->name : "?", id);
		return 1;
	}
	return 0;
}

int
main(void)
{
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		fprintf(stderr, "FAIL connect\n");
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	if (!compositor || !effects) {
		fprintf(stderr, "FAIL globals: compositor %p, effects %p\n",
			(void *)compositor, (void *)effects);
		return 1;
	}

	struct wl_surface *surface = wl_compositor_create_surface(compositor);
	struct wl_region *region = wl_compositor_create_region(compositor);
	wl_region_add(region, 0, 0, 10, 10);

	/* GTK's object first, then Tessel's for the same surface. */
	struct ext_background_effect_surface_v1 *first =
		ext_background_effect_manager_v1_get_background_effect(effects, surface);
	struct ext_background_effect_surface_v1 *second =
		ext_background_effect_manager_v1_get_background_effect(effects, surface);
	if (check(display, "second object for one surface")) {
		return 1;
	}
	ext_background_effect_surface_v1_set_blur_region(second, region);
	ext_background_effect_surface_v1_set_blur_region(first, NULL);
	wl_surface_commit(surface);
	if (check(display, "requests on both objects")) {
		return 1;
	}
	/* The replaced object can be destroyed at any time. */
	ext_background_effect_surface_v1_destroy(first);
	if (check(display, "destroying the replaced object")) {
		return 1;
	}
	/* A third object replaces the second one too. */
	struct ext_background_effect_surface_v1 *third =
		ext_background_effect_manager_v1_get_background_effect(effects, surface);
	ext_background_effect_surface_v1_set_blur_region(second, region);
	ext_background_effect_surface_v1_set_blur_region(third, region);
	wl_surface_commit(surface);
	if (check(display, "third object")) {
		return 1;
	}
	ext_background_effect_surface_v1_destroy(second);
	ext_background_effect_surface_v1_destroy(third);
	wl_surface_commit(surface);
	/* With no object left a new one is ordinary. */
	struct ext_background_effect_surface_v1 *fourth =
		ext_background_effect_manager_v1_get_background_effect(effects, surface);
	ext_background_effect_surface_v1_set_blur_region(fourth, region);
	wl_surface_commit(surface);
	if (check(display, "new object after all were destroyed")) {
		return 1;
	}
	/* The surface goes first; requests then report surface_destroyed as before. */
	wl_surface_destroy(surface);
	ext_background_effect_surface_v1_destroy(fourth);
	wl_region_destroy(region);
	if (check(display, "surface destroyed before its object")) {
		return 1;
	}
	wl_display_disconnect(display);
	puts("ok");
	return 0;
}
