// SPDX-License-Identifier: GPL-2.0-only
/*
 * A Wayland client for t/input-extras/run.sh (issues #114, #115, #117). It
 * prints what it gets, one line each, and does what it reads on stdin (one
 * command per line, each ends with a roundtrip and "ok"):
 *   client window APP_ID SHADE [float]   a toplevel filled with SHADE
 *       (maximized, or 400x300 with "float"). Prints "key-enter",
 *       "key-leave", "mods DEPRESSED", "key CODE STATE", "button CODE STATE",
 *       "pointer-enter"
 *   client input WIDTH HEIGHT   a virtual pointer on a layout of that size
 *       and a virtual keyboard
 *     move X Y, down CODE, up CODE, press CODE, release CODE (evdev codes),
 *     mods DEPRESSED, shake X Y DX COUNT (COUNT moves between X and X+DX,
 *     8 ms apart)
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
#include "input-extras-wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "input-extras-virtual-keyboard-unstable-v1-client-protocol.h"
#include "input-extras-xdg-shell-client-protocol.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct zwlr_virtual_pointer_manager_v1 *pointer_manager;
static struct zwp_virtual_keyboard_manager_v1 *keyboard_manager;
static struct wl_surface *surface;
static int width = 400, height = 300, shade = 0x60;
static bool done;

static void
draw(int w, int h)
{
	int stride = w * 4, size = stride * h;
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
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, w, h,
		stride, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, w, h);
	wl_surface_commit(surface);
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
	draw(width, height);
}
static const struct xdg_surface_listener xdg_surface_listener = {
	.configure = handle_xdg_configure,
};

static void
handle_size(void *data, struct xdg_toplevel *t, int32_t w, int32_t h,
		struct wl_array *states)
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
pointer_enter(void *d, struct wl_pointer *p, uint32_t serial,
		struct wl_surface *s, wl_fixed_t x, wl_fixed_t y)
{
	puts("pointer-enter");
}
static void pointer_leave(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s) { }
static void pointer_motion(void *d, struct wl_pointer *p, uint32_t t,
	wl_fixed_t x, wl_fixed_t y) { }
static void
pointer_button(void *d, struct wl_pointer *p, uint32_t serial, uint32_t t,
		uint32_t button, uint32_t state)
{
	printf("button %u %u\n", button, state);
}
static void pointer_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a,
	wl_fixed_t v) { }
static const struct wl_pointer_listener pointer_listener = {
	.enter = pointer_enter, .leave = pointer_leave, .motion = pointer_motion,
	.button = pointer_button, .axis = pointer_axis,
};

static void
keyboard_keymap(void *data, struct wl_keyboard *k, uint32_t format, int32_t fd,
		uint32_t size)
{
	close(fd);
}
static void
keyboard_enter(void *data, struct wl_keyboard *k, uint32_t serial,
		struct wl_surface *s, struct wl_array *keys)
{
	puts("key-enter");
}
static void
keyboard_leave(void *data, struct wl_keyboard *k, uint32_t serial,
		struct wl_surface *s)
{
	puts("key-leave");
}
static void
keyboard_key(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t t,
		uint32_t key, uint32_t state)
{
	printf("key %u %u\n", key, state);
}
static void
keyboard_modifiers(void *data, struct wl_keyboard *k, uint32_t serial,
		uint32_t depressed, uint32_t latched, uint32_t locked, uint32_t group)
{
	static uint32_t last = UINT32_MAX;
	if (depressed != last) {
		printf("mods %u\n", depressed);
		last = depressed;
	}
}
static void
keyboard_repeat(void *data, struct wl_keyboard *k, int32_t rate, int32_t delay)
{
}
static const struct wl_keyboard_listener keyboard_listener = {
	.keymap = keyboard_keymap, .enter = keyboard_enter,
	.leave = keyboard_leave, .key = keyboard_key,
	.modifiers = keyboard_modifiers, .repeat_info = keyboard_repeat,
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
	BIND(pointer_manager, zwlr_virtual_pointer_manager_v1_interface, 1)
	BIND(keyboard_manager, zwp_virtual_keyboard_manager_v1_interface, 1)
}
static void handle_global_remove(void *data, struct wl_registry *r, uint32_t name) { }
static const struct wl_registry_listener registry_listener = {
	.global = handle_global, .global_remove = handle_global_remove,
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
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);

	struct zwlr_virtual_pointer_v1 *pointer = NULL;
	struct zwp_virtual_keyboard_v1 *keyboard = NULL;
	if (!strcmp(role, "input") && argc > 3) {
		width = atoi(argv[2]);
		height = atoi(argv[3]);
		pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
			pointer_manager, seat);
		static const char keymap[] = "xkb_keymap {\n"
			"xkb_keycodes { include \"evdev+aliases(qwerty)\" };\n"
			"xkb_types { include \"complete\" };\n"
			"xkb_compat { include \"complete\" };\n"
			"xkb_symbols { include \"pc+us+inet(evdev)\" };\n"
			"};\n";
		int fd = memfd_create("keymap", MFD_CLOEXEC);
		if (fd < 0 || write(fd, keymap, sizeof(keymap)) != sizeof(keymap)) {
			return 3;
		}
		keyboard = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(
			keyboard_manager, seat);
		zwp_virtual_keyboard_v1_keymap(keyboard,
			WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, sizeof(keymap));
		close(fd);
		wl_display_roundtrip(display);
	} else if (!strcmp(role, "window") && argc > 3) {
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
		wl_pointer_add_listener(wl_seat_get_pointer(seat), &pointer_listener, NULL);
		wl_keyboard_add_listener(wl_seat_get_keyboard(seat), &keyboard_listener, NULL);
		surface = wl_compositor_create_surface(compositor);
		shade = atoi(argv[3]);
		struct xdg_surface *xdg_surface =
			xdg_wm_base_get_xdg_surface(wm_base, surface);
		xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
		struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg_surface);
		xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
		xdg_toplevel_set_app_id(toplevel, argv[2]);
		xdg_toplevel_set_title(toplevel, argv[2]);
		if (argc < 5 || strcmp(argv[4], "float")) {
			xdg_toplevel_set_maximized(toplevel);
		}
		wl_surface_commit(surface);
		wl_display_roundtrip(display);
		wl_display_roundtrip(display);
	} else {
		return 2;
	}
	puts("ready");

	struct pollfd fds[] = {
		{ .fd = wl_display_get_fd(display), .events = POLLIN },
		{ .fd = STDIN_FILENO, .events = POLLIN },
	};
	char buf[1024];
	size_t buffered = 0;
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
		ssize_t length = read(STDIN_FILENO, buf + buffered, sizeof(buf) - 1 - buffered);
		if (length <= 0) {
			break;
		}
		buffered += length;
		buf[buffered] = '\0';
		char *line = buf, *end;
		while ((end = strchr(line, '\n'))) {
			*end = '\0';
			int x, y, dx, count;
			if (pointer && sscanf(line, "move %d %d", &x, &y) == 2) {
				zwlr_virtual_pointer_v1_motion_absolute(pointer, now_msec(),
					x, y, width, height);
				zwlr_virtual_pointer_v1_frame(pointer);
			} else if (pointer && sscanf(line, "shake %d %d %d %d",
					&x, &y, &dx, &count) == 4) {
				for (int i = 0; i < count; i++) {
					zwlr_virtual_pointer_v1_motion_absolute(pointer,
						now_msec(), x + (i % 2) * dx, y, width, height);
					zwlr_virtual_pointer_v1_frame(pointer);
					wl_display_flush(display);
					usleep(8000);
				}
			} else if (pointer && (sscanf(line, "down %d", &x) == 1
					|| sscanf(line, "up %d", &x) == 1)) {
				zwlr_virtual_pointer_v1_button(pointer, now_msec(), x,
					line[0] == 'd' ? WL_POINTER_BUTTON_STATE_PRESSED
					: WL_POINTER_BUTTON_STATE_RELEASED);
				zwlr_virtual_pointer_v1_frame(pointer);
			} else if (keyboard && (sscanf(line, "press %d", &x) == 1
					|| sscanf(line, "release %d", &x) == 1)) {
				zwp_virtual_keyboard_v1_key(keyboard, now_msec(), x,
					line[0] == 'p' ? WL_KEYBOARD_KEY_STATE_PRESSED
					: WL_KEYBOARD_KEY_STATE_RELEASED);
			} else if (keyboard && sscanf(line, "mods %d", &x) == 1) {
				zwp_virtual_keyboard_v1_modifiers(keyboard, x, 0, 0, 0);
			}
			wl_display_roundtrip(display);
			puts("ok");
			line = end + 1;
		}
		buffered = strlen(line);
		memmove(buf, line, buffered + 1);
	}
	wl_display_disconnect(display);
	return 0;
}
