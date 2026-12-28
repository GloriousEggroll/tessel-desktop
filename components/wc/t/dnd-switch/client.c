// SPDX-License-Identifier: GPL-2.0-only
/*
 * A Wayland client for t/dnd-switch/run.sh (issue #67: Alt+Tab while a
 * drag and drop is held). It prints what it gets, one line each, and does
 * what it reads on stdin (one command per line):
 *   client window APP_ID SHADE [float]    a maximized toplevel (400x300
 *       with "float"). Prints
 *       "key-enter", "key-leave", "mods DEPRESSED", "key CODE STATE",
 *       "activated 1|0" (its xdg_toplevel state),
 *       "dnd-enter", "dnd-leave", "dropped DATA" (a drop it took),
 *       "drop-performed", "source-finished", "source-cancelled" (its drag)
 *     drag                  start a drag with the last button press
 *   client overlay          a layer-shell overlay that wants all keys, as
 *                           the shell's window switcher; same lines
 *     activate APP_ID       activate a window (wlr-foreign-toplevel)
 *     close                 unmap and destroy the overlay
 *   client panel            a layer-shell bar of the top layer, 40 px high
 *                           at the bottom; same lines
 *   client input WIDTH HEIGHT    a virtual pointer on a layout of that size
 *                           and a virtual keyboard
 *     move X Y, down CODE, up CODE, press CODE, release CODE (evdev codes),
 *     mods DEPRESSED (a virtual keyboard sends its modifiers itself)
 * Every command ends with a roundtrip.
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
#include "dnd-switch-wlr-foreign-toplevel-management-unstable-v1-client-protocol.h"
#include "dnd-switch-wlr-layer-shell-unstable-v1-client-protocol.h"
#include "dnd-switch-wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "dnd-switch-virtual-keyboard-unstable-v1-client-protocol.h"
#include "dnd-switch-xdg-shell-client-protocol.h"

#define MIME "text/plain;charset=utf-8"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct zwlr_virtual_pointer_manager_v1 *pointer_manager;
static struct zwp_virtual_keyboard_manager_v1 *keyboard_manager;
static struct zwlr_foreign_toplevel_manager_v1 *toplevel_manager;
static struct wl_data_device_manager *data_device_manager;
static struct wl_data_device *data_device;
static struct wl_surface *surface;
static struct zwlr_layer_surface_v1 *layer;
static uint32_t button_serial;
static int width = 400, height = 300, shade = 0x60;
static bool done;

struct toplevel {
	struct zwlr_foreign_toplevel_handle_v1 *handle;
	char app_id[64];
	struct toplevel *next;
};
static struct toplevel *toplevels;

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
	static int was_activated = -1;
	int activated = 0;
	uint32_t *state;
	wl_array_for_each(state, states) {
		activated |= *state == XDG_TOPLEVEL_STATE_ACTIVATED;
	}
	if (activated != was_activated) {
		printf("activated %d\n", activated);
		was_activated = activated;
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
handle_layer_configure(void *data, struct zwlr_layer_surface_v1 *l,
		uint32_t serial, uint32_t w, uint32_t h)
{
	zwlr_layer_surface_v1_ack_configure(l, serial);
	draw(w, h);
}
static void
handle_layer_closed(void *data, struct zwlr_layer_surface_v1 *l)
{
	done = true;
}
static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = handle_layer_configure, .closed = handle_layer_closed,
};

static void pointer_enter(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s, wl_fixed_t x, wl_fixed_t y) { }
static void pointer_leave(void *d, struct wl_pointer *p, uint32_t serial,
	struct wl_surface *s) { }
static void pointer_motion(void *d, struct wl_pointer *p, uint32_t t,
	wl_fixed_t x, wl_fixed_t y) { }
static void
pointer_button(void *d, struct wl_pointer *p, uint32_t serial, uint32_t t,
		uint32_t button, uint32_t state)
{
	if (state == WL_POINTER_BUTTON_STATE_PRESSED) {
		button_serial = serial;
	}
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
	printf("mods %u\n", depressed);
}
static void keyboard_repeat(void *data, struct wl_keyboard *k, int32_t rate,
	int32_t delay) { }
static const struct wl_keyboard_listener keyboard_listener = {
	.keymap = keyboard_keymap, .enter = keyboard_enter,
	.leave = keyboard_leave, .key = keyboard_key,
	.modifiers = keyboard_modifiers, .repeat_info = keyboard_repeat,
};

/* The drag this client started */
static void source_target(void *d, struct wl_data_source *s, const char *mime) { }
static void
source_send(void *d, struct wl_data_source *s, const char *mime, int32_t fd)
{
	const char text[] = "payload-67";
	if (write(fd, text, sizeof(text) - 1) < 0) {
		perror("write");
	}
	close(fd);
}
static void
source_cancelled(void *d, struct wl_data_source *s)
{
	puts("source-cancelled");
	wl_data_source_destroy(s);
}
static void
source_drop_performed(void *d, struct wl_data_source *s)
{
	puts("drop-performed");
}
static void
source_finished(void *d, struct wl_data_source *s)
{
	puts("source-finished");
	wl_data_source_destroy(s);
}
static void source_action(void *d, struct wl_data_source *s, uint32_t a) { }
static const struct wl_data_source_listener source_listener = {
	.target = source_target, .send = source_send,
	.cancelled = source_cancelled,
	.dnd_drop_performed = source_drop_performed,
	.dnd_finished = source_finished, .action = source_action,
};

/* Drags over this client */
static struct wl_data_offer *offer;
static int drop_fd = -1;
static char drop_text[128];
static size_t drop_length;

static void offer_offer(void *d, struct wl_data_offer *o, const char *mime) { }
static void offer_source_actions(void *d, struct wl_data_offer *o, uint32_t a) { }
static void offer_action(void *d, struct wl_data_offer *o, uint32_t a) { }
static const struct wl_data_offer_listener offer_listener = {
	.offer = offer_offer, .source_actions = offer_source_actions,
	.action = offer_action,
};

static void
device_data_offer(void *d, struct wl_data_device *dev, struct wl_data_offer *o)
{
	wl_data_offer_add_listener(o, &offer_listener, NULL);
}
static void
device_enter(void *d, struct wl_data_device *dev, uint32_t serial,
		struct wl_surface *s, wl_fixed_t x, wl_fixed_t y,
		struct wl_data_offer *o)
{
	puts("dnd-enter");
	offer = o;
	if (o) {
		wl_data_offer_accept(o, serial, MIME);
		wl_data_offer_set_actions(o, WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY,
			WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY);
	}
}
static void
device_leave(void *d, struct wl_data_device *dev)
{
	puts("dnd-leave");
	if (offer && drop_fd < 0) {
		wl_data_offer_destroy(offer);
		offer = NULL;
	}
}
static void device_motion(void *d, struct wl_data_device *dev, uint32_t t,
	wl_fixed_t x, wl_fixed_t y) { }
static void
device_drop(void *d, struct wl_data_device *dev)
{
	if (!offer) {
		puts("dropped (no offer)");
		return;
	}
	int fds[2];
	if (pipe(fds) < 0) {
		exit(1);
	}
	wl_data_offer_receive(offer, MIME, fds[1]);
	close(fds[1]);
	/* Read in the main loop: the source may be this client */
	drop_fd = fds[0];
	drop_length = 0;
}

static void
read_drop(void)
{
	ssize_t n = read(drop_fd, drop_text + drop_length,
		sizeof(drop_text) - 1 - drop_length);
	if (n > 0 && drop_length + n < sizeof(drop_text) - 1) {
		drop_length += n;
		return;
	}
	close(drop_fd);
	drop_fd = -1;
	drop_text[drop_length] = '\0';
	printf("dropped %s\n", drop_text);
	wl_data_offer_finish(offer);
	wl_data_offer_destroy(offer);
	offer = NULL;
}

static void device_selection(void *d, struct wl_data_device *dev,
	struct wl_data_offer *o) { if (o) { wl_data_offer_destroy(o); } }
static const struct wl_data_device_listener device_listener = {
	.data_offer = device_data_offer, .enter = device_enter,
	.leave = device_leave, .motion = device_motion, .drop = device_drop,
	.selection = device_selection,
};

/* Windows, for "activate" */
static void
toplevel_title(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, const char *t) { }
static void
toplevel_app_id(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, const char *id)
{
	struct toplevel *toplevel = d;
	snprintf(toplevel->app_id, sizeof(toplevel->app_id), "%s", id);
}
static void toplevel_output_enter(void *d, struct zwlr_foreign_toplevel_handle_v1 *h,
	struct wl_output *o) { }
static void toplevel_output_leave(void *d, struct zwlr_foreign_toplevel_handle_v1 *h,
	struct wl_output *o) { }
static void toplevel_state(void *d, struct zwlr_foreign_toplevel_handle_v1 *h,
	struct wl_array *s) { }
static void toplevel_done(void *d, struct zwlr_foreign_toplevel_handle_v1 *h) { }
static void
toplevel_closed(void *d, struct zwlr_foreign_toplevel_handle_v1 *h)
{
	struct toplevel *toplevel = d;
	toplevel->app_id[0] = '\0';
}
static void toplevel_parent(void *d, struct zwlr_foreign_toplevel_handle_v1 *h,
	struct zwlr_foreign_toplevel_handle_v1 *p) { }
static const struct zwlr_foreign_toplevel_handle_v1_listener handle_listener = {
	.title = toplevel_title, .app_id = toplevel_app_id,
	.output_enter = toplevel_output_enter, .output_leave = toplevel_output_leave,
	.state = toplevel_state, .done = toplevel_done, .closed = toplevel_closed,
	.parent = toplevel_parent,
};
static void
manager_toplevel(void *d, struct zwlr_foreign_toplevel_manager_v1 *m,
		struct zwlr_foreign_toplevel_handle_v1 *h)
{
	struct toplevel *toplevel = calloc(1, sizeof(*toplevel));
	toplevel->handle = h;
	toplevel->next = toplevels;
	toplevels = toplevel;
	zwlr_foreign_toplevel_handle_v1_add_listener(h, &handle_listener, toplevel);
}
static void manager_finished(void *d, struct zwlr_foreign_toplevel_manager_v1 *m) { }
static const struct zwlr_foreign_toplevel_manager_v1_listener manager_listener = {
	.toplevel = manager_toplevel, .finished = manager_finished,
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
	BIND(layer_shell, zwlr_layer_shell_v1_interface, 1)
	BIND(pointer_manager, zwlr_virtual_pointer_manager_v1_interface, 1)
	BIND(keyboard_manager, zwp_virtual_keyboard_manager_v1_interface, 1)
	BIND(toplevel_manager, zwlr_foreign_toplevel_manager_v1_interface, 3)
	BIND(data_device_manager, wl_data_device_manager_interface, 3)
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
	display = wl_display_connect(NULL);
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
		/* The seat has no keyboard yet: a keymap of our own */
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
	} else {
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
		wl_pointer_add_listener(wl_seat_get_pointer(seat), &pointer_listener, NULL);
		wl_keyboard_add_listener(wl_seat_get_keyboard(seat), &keyboard_listener, NULL);
		data_device = wl_data_device_manager_get_data_device(data_device_manager, seat);
		wl_data_device_add_listener(data_device, &device_listener, NULL);
		surface = wl_compositor_create_surface(compositor);
		if (!strcmp(role, "window") && argc > 3) {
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
				zwlr_layer_surface_v1_set_exclusive_zone(layer, -1);
				zwlr_layer_surface_v1_set_keyboard_interactivity(layer, 1);
				zwlr_foreign_toplevel_manager_v1_add_listener(
					toplevel_manager, &manager_listener, NULL);
			} else {
				zwlr_layer_surface_v1_set_exclusive_zone(layer, 40);
			}
			zwlr_layer_surface_v1_add_listener(layer, &layer_listener, NULL);
		} else {
			return 2;
		}
		wl_surface_commit(surface);
		wl_display_roundtrip(display);
		wl_display_roundtrip(display);
	}
	puts("ready");

	struct pollfd fds[] = {
		{ .fd = wl_display_get_fd(display), .events = POLLIN },
		{ .fd = STDIN_FILENO, .events = POLLIN },
		{ .fd = -1, .events = POLLIN },
	};
	char buf[1024];
	size_t buffered = 0;
	while (!done && wl_display_flush(display) >= 0) {
		fds[2].fd = drop_fd;
		if (poll(fds, 3, -1) < 0) {
			break;
		}
		if (fds[0].revents && wl_display_dispatch(display) < 0) {
			break;
		}
		if (drop_fd >= 0 && fds[2].revents) {
			read_drop();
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
			} else if (keyboard && (sscanf(line, "press %d", &x) == 1
					|| sscanf(line, "release %d", &x) == 1)) {
				zwp_virtual_keyboard_v1_key(keyboard, now_msec(), x,
					line[0] == 'p' ? WL_KEYBOARD_KEY_STATE_PRESSED
					: WL_KEYBOARD_KEY_STATE_RELEASED);
			} else if (keyboard && sscanf(line, "mods %d", &x) == 1) {
				zwp_virtual_keyboard_v1_modifiers(keyboard, x, 0, 0, 0);
			} else if (!strcmp(line, "drag")) {
				struct wl_data_source *source =
					wl_data_device_manager_create_data_source(data_device_manager);
				wl_data_source_add_listener(source, &source_listener, NULL);
				wl_data_source_offer(source, MIME);
				wl_data_source_set_actions(source,
					WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY
					| WL_DATA_DEVICE_MANAGER_DND_ACTION_MOVE);
				wl_data_device_start_drag(data_device, source, surface,
					NULL, button_serial);
			} else if (!strncmp(line, "activate ", 9)) {
				for (struct toplevel *t = toplevels; t; t = t->next) {
					if (!strcmp(t->app_id, line + 9)) {
						zwlr_foreign_toplevel_handle_v1_activate(t->handle, seat);
					}
				}
			} else if (!strcmp(line, "close") && layer) {
				zwlr_layer_surface_v1_destroy(layer);
				wl_surface_destroy(surface);
				layer = NULL;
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
