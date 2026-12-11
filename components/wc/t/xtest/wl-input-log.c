// SPDX-License-Identifier: GPL-2.0-only
/*
 * A fullscreen native Wayland window that prints the pointer and keyboard
 * input it gets, one event per line:
 *   ready | enter X Y | motion X Y | button CODE 1/0 | axis AXIS VALUE |
 *   key CODE 1/0 | focus 1/0 (keyboard enter/leave) |
 *   mods DEPRESSED FOCUSED (wl_keyboard.modifiers, FOCUSED 1/0)
 * It exits after "key 30 0" (the end marker of xtest-send) or 20 seconds.
 *   wl-input-log [TITLE]
 * With a TITLE the window is a normal (not fullscreen) one.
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
#include "xtest-xdg-shell-client-protocol.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct wl_surface *surface;
static struct xdg_toplevel *toplevel;
static bool configured, done, focused;
static int width = 64, height = 64;

static void
draw(void)
{
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("wl-input-log", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		perror("memfd");
		exit(1);
	}
	void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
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
	if (!configured) {
		configured = true;
		printf("ready\n");
		fflush(stdout);
	}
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
pointer_enter(void *data, struct wl_pointer *p, uint32_t serial,
		struct wl_surface *s, wl_fixed_t x, wl_fixed_t y)
{
	printf("enter %d %d\n", wl_fixed_to_int(x), wl_fixed_to_int(y));
	fflush(stdout);
}

static void
pointer_leave(void *data, struct wl_pointer *p, uint32_t serial,
		struct wl_surface *s)
{
	printf("leave\n");
	fflush(stdout);
}

static void
pointer_motion(void *data, struct wl_pointer *p, uint32_t time,
		wl_fixed_t x, wl_fixed_t y)
{
	printf("motion %d %d\n", wl_fixed_to_int(x), wl_fixed_to_int(y));
	fflush(stdout);
}

static void
pointer_button(void *data, struct wl_pointer *p, uint32_t serial,
		uint32_t time, uint32_t button, uint32_t state)
{
	printf("button %u %u\n", button, state);
	fflush(stdout);
}

static void
pointer_axis(void *data, struct wl_pointer *p, uint32_t time,
		uint32_t axis, wl_fixed_t value)
{
	printf("axis %u %d\n", axis, wl_fixed_to_int(value));
	fflush(stdout);
}

static void
pointer_frame(void *data, struct wl_pointer *p) { }

static void
pointer_axis_source(void *data, struct wl_pointer *p, uint32_t source) { }

static void
pointer_axis_stop(void *data, struct wl_pointer *p, uint32_t time, uint32_t axis) { }

static void
pointer_axis_discrete(void *data, struct wl_pointer *p, uint32_t axis,
		int32_t discrete) { }

static const struct wl_pointer_listener pointer_listener = {
	.enter = pointer_enter,
	.leave = pointer_leave,
	.motion = pointer_motion,
	.button = pointer_button,
	.axis = pointer_axis,
	.frame = pointer_frame,
	.axis_source = pointer_axis_source,
	.axis_stop = pointer_axis_stop,
	.axis_discrete = pointer_axis_discrete,
};

static void
keyboard_keymap(void *data, struct wl_keyboard *k, uint32_t format,
		int32_t fd, uint32_t size)
{
	close(fd);
}

static void
keyboard_key(void *data, struct wl_keyboard *k, uint32_t serial,
		uint32_t time, uint32_t key, uint32_t state)
{
	printf("key %u %u\n", key, state);
	fflush(stdout);
	if (key == 30 && state == 0) {
		done = true;
	}
}

static void
keyboard_enter(void *data, struct wl_keyboard *k, uint32_t serial,
		struct wl_surface *s, struct wl_array *keys)
{
	focused = true;
	printf("focus 1\n");
	fflush(stdout);
}

static void
keyboard_leave(void *data, struct wl_keyboard *k, uint32_t serial,
		struct wl_surface *s)
{
	focused = false;
	printf("focus 0\n");
	fflush(stdout);
}

static void
keyboard_modifiers(void *data, struct wl_keyboard *k, uint32_t serial,
		uint32_t depressed, uint32_t latched, uint32_t locked, uint32_t group)
{
	printf("mods %u %d\n", depressed, focused);
	fflush(stdout);
}

static void
keyboard_repeat_info(void *data, struct wl_keyboard *k, int32_t rate,
		int32_t delay) { }

static const struct wl_keyboard_listener keyboard_listener = {
	.keymap = keyboard_keymap,
	.enter = keyboard_enter,
	.leave = keyboard_leave,
	.key = keyboard_key,
	.modifiers = keyboard_modifiers,
	.repeat_info = keyboard_repeat_info,
};

/* Devices come and go: the XTEST ones appear with the first event */
static void
seat_capabilities(void *data, struct wl_seat *s, uint32_t caps)
{
	static struct wl_pointer *pointer;
	static struct wl_keyboard *keyboard;
	if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer) {
		pointer = wl_seat_get_pointer(s);
		wl_pointer_add_listener(pointer, &pointer_listener, NULL);
	} else if (!(caps & WL_SEAT_CAPABILITY_POINTER) && pointer) {
		wl_pointer_release(pointer);
		pointer = NULL;
	}
	if ((caps & WL_SEAT_CAPABILITY_KEYBOARD) && !keyboard) {
		keyboard = wl_seat_get_keyboard(s);
		wl_keyboard_add_listener(keyboard, &keyboard_listener, NULL);
	} else if (!(caps & WL_SEAT_CAPABILITY_KEYBOARD) && keyboard) {
		wl_keyboard_release(keyboard);
		keyboard = NULL;
	}
}

static void
seat_name(void *data, struct wl_seat *s, const char *name) { }

static const struct wl_seat_listener seat_listener = {
	.capabilities = seat_capabilities,
	.name = seat_name,
};

static void
registry_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, wl_seat_interface.name)) {
		seat = wl_registry_bind(registry, name, &wl_seat_interface, 5);
	} else if (!strcmp(interface, xdg_wm_base_interface.name)) {
		wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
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
	const char *title = argc > 1 ? argv[1] : NULL;
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		fprintf(stderr, "cannot connect to the Wayland display\n");
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	if (!compositor || !shm || !seat || !wm_base) {
		fprintf(stderr, "missing globals\n");
		return 1;
	}
	wl_seat_add_listener(seat, &seat_listener, NULL);

	surface = wl_compositor_create_surface(compositor);
	struct xdg_surface *xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, surface);
	xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
	toplevel = xdg_surface_get_toplevel(xdg_surface);
	xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
	xdg_toplevel_set_title(toplevel, title ? title : "wl-input-log");
	if (!title) {
		xdg_toplevel_set_fullscreen(toplevel, NULL);
	}
	wl_surface_commit(surface);

	struct timespec start, now;
	clock_gettime(CLOCK_MONOTONIC, &start);
	while (!done) {
		wl_display_flush(display);
		struct pollfd pfd = { wl_display_get_fd(display), POLLIN, 0 };
		if (poll(&pfd, 1, 200) > 0 && wl_display_dispatch(display) < 0) {
			break;
		}
		clock_gettime(CLOCK_MONOTONIC, &now);
		if (now.tv_sec - start.tv_sec > 20) {
			printf("timeout\n");
			break;
		}
	}
	fflush(stdout);
	return 0;
}
