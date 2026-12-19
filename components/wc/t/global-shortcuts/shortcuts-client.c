// SPDX-License-Identifier: GPL-2.0-only
/*
 * Watches keys through tessel-global-shortcuts-v1 and prints "NAME pressed"
 * and "NAME released".
 *   shortcuts-client NAME KEYSYM MODIFIERS MODE...
 * KEYSYM: an xkbcommon name; MODIFIERS, MODE: the protocol's numbers.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>
#include "global-shortcuts-client-protocol.h"

static struct tessel_global_shortcuts_manager_v1 *manager;

static void
pressed(void *data, struct tessel_global_shortcut_v1 *shortcut, uint32_t time)
{
	printf("%s pressed\n", (const char *)data);
	fflush(stdout);
}

static void
released(void *data, struct tessel_global_shortcut_v1 *shortcut, uint32_t time)
{
	printf("%s released\n", (const char *)data);
	fflush(stdout);
}

static const struct tessel_global_shortcut_v1_listener listener = {
	.pressed = pressed,
	.released = released,
};

static void
registry_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	if (!strcmp(interface, tessel_global_shortcuts_manager_v1_interface.name)) {
		manager = wl_registry_bind(registry, name,
			&tessel_global_shortcuts_manager_v1_interface, 1);
	}
}

static void
registry_global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
}

static const struct wl_registry_listener registry_listener = {
	.global = registry_global,
	.global_remove = registry_global_remove,
};

int
main(int argc, char *argv[])
{
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		return 1;
	}
	wl_registry_add_listener(wl_display_get_registry(display),
		&registry_listener, NULL);
	wl_display_roundtrip(display);
	if (!manager) {
		fprintf(stderr, "no tessel_global_shortcuts_manager_v1\n");
		return 1;
	}
	for (int i = 1; i + 3 < argc; i += 4) {
		struct tessel_global_shortcut_v1 *shortcut =
			tessel_global_shortcuts_manager_v1_add_shortcut(manager,
				xkb_keysym_from_name(argv[i + 1], XKB_KEYSYM_NO_FLAGS),
				atoi(argv[i + 2]), atoi(argv[i + 3]));
		tessel_global_shortcut_v1_add_listener(shortcut, &listener, argv[i]);
	}
	if (wl_display_roundtrip(display) < 0) {
		fprintf(stderr, "error %d\n", wl_display_get_error(display));
		return 1;
	}
	printf("ready\n");
	fflush(stdout);
	while (wl_display_dispatch(display) >= 0) {
	}
	return 0;
}
