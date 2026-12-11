// SPDX-License-Identifier: GPL-2.0-only
/*
 * The EIS server Xwayland sends XTEST input to (see xwayland-eis.h).
 *
 * Xwayland (21.1.0 and later, built with libei) opens one libei connection
 * per X client that uses XTEST, to the socket in LIBEI_SOCKET, and falls
 * back to handling XTEST itself when that fails. KWin hands Xwayland its
 * EIS socket the same way.
 *
 * Only Xwayland can connect: the socket's path is unlinked right after it
 * is created, and Xwayland reaches it through an O_PATH descriptor it
 * inherits (LIBEI_SOCKET=/proc/self/fd/<n>, set by wlroots when it starts
 * Xwayland). (The peer's pid cannot tell more: wlroots does not know the
 * pid of the Xwayland it double-forks, and the Wayland connection's
 * credentials are the compositor's own, from socketpair().) X clients could
 * already send each other synthetic input through XTEST; this lets that
 * input reach the compositor too, no more.
 *
 * Every connection gets a seat with a relative pointer, an absolute
 * pointer (one region per output, in X11 coordinates) and a keyboard, and
 * the devices are resumed at once: Xwayland waits for all three before it
 * sends anything. The events go into a wlr_pointer and a wlr_keyboard of
 * the connection's own, made on the first event. The pointer is a virtual
 * input device of the seat; the keyboard joins the seat's keyboard group,
 * as the uinput keyboard of libextest did, so keybindings and modifiers
 * work as with a physical keyboard (issue #70).
 */
#define _GNU_SOURCE /* O_PATH */
#include "xwayland-eis.h"
#include <errno.h>
#include <fcntl.h>
#include <libeis.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <wayland-server-core.h>
#include <wlr/interfaces/wlr_keyboard.h>
#include <wlr/interfaces/wlr_pointer.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/util/log.h>
#include "common/mem.h"
#include "labwc.h"
#include "output.h"
#include "xwayland.h"

#define EIS_SCROLL_STEP 120 /* libei's logical scroll step, as wl_pointer's v120 */

struct eis_conn {
	struct wl_list link; /* xwl_eis.conns */
	struct eis_client *client;
	struct eis_seat *seat;
	struct eis_device *rel, *abs, *kbd;
	bool bound_rel, bound_abs, bound_kbd;

	bool has_pointer, has_keyboard;
	struct wlr_pointer pointer;
	struct wlr_keyboard keyboard;
	char name[64];
};

static struct {
	struct eis *eis;
	struct wl_event_source *source;
	int fd; /* O_PATH descriptor of the (unlinked) socket, for Xwayland */
	struct wl_list conns;
	struct wl_listener layout_change;
	/* The X11 scale the absolute devices' regions were made with */
	double regions_scale;
} xwl_eis = { .fd = -1 };

static const struct wlr_pointer_impl eis_pointer_impl = {
	.name = "xwayland-eis-pointer",
};

static const struct wlr_keyboard_impl eis_keyboard_impl = {
	.name = "xwayland-eis-keyboard",
};

static void
eis_log(struct eis *eis, enum eis_log_priority priority, const char *message,
		struct eis_log_context *context)
{
	wlr_log(priority >= EIS_LOG_PRIORITY_WARNING ? WLR_ERROR : WLR_DEBUG,
		"libeis: %s", message);
}

static struct wlr_pointer *
conn_pointer(struct eis_conn *conn)
{
	if (!conn->has_pointer) {
		wlr_pointer_init(&conn->pointer, &eis_pointer_impl, conn->name);
		conn->has_pointer = true;
		seat_add_virtual_device(&server.seat, &conn->pointer.base);
	}
	return &conn->pointer;
}

static struct wlr_keyboard *
conn_keyboard(struct eis_conn *conn)
{
	if (!conn->has_keyboard) {
		wlr_keyboard_init(&conn->keyboard, &eis_keyboard_impl, conn->name);
		conn->has_keyboard = true;
		seat_add_virtual_device(&server.seat, &conn->keyboard.base);
	}
	return &conn->keyboard;
}

/*
 * Releases the keys the connection holds, updating the modifiers (which
 * wlr_keyboard_finish() does not do): an X client that goes away, or
 * drops its keyboard, with Alt held must not leave Alt held on the seat
 * (whose keyboard group shares it) or in the focused client.
 */
static void
conn_release_keys(struct eis_conn *conn)
{
	if (!conn->has_keyboard) {
		return;
	}
	struct wlr_keyboard *keyboard = &conn->keyboard;
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	while (keyboard->num_keycodes > 0) {
		struct wlr_keyboard_key_event key = {
			.time_msec = (uint32_t)(now.tv_sec * 1000
				+ now.tv_nsec / 1000000),
			.keycode = keyboard->keycodes[keyboard->num_keycodes - 1],
			.update_state = true,
			.state = WL_KEYBOARD_KEY_STATE_RELEASED,
		};
		wlr_keyboard_notify_key(keyboard, &key); /* drops the keycode */
	}
}

static void
device_drop(struct eis_device **device)
{
	if (*device) {
		eis_device_remove(*device);
		*device = eis_device_unref(*device);
	}
}

static struct eis_device *
device_new(struct eis_conn *conn, const char *name,
		enum eis_device_capability cap)
{
	struct eis_device *device = eis_seat_new_device(conn->seat);
	eis_device_configure_name(device, name);
	eis_device_configure_capability(device, cap);
	if (cap != EIS_DEVICE_CAP_KEYBOARD) {
		eis_device_configure_capability(device, EIS_DEVICE_CAP_BUTTON);
		eis_device_configure_capability(device, EIS_DEVICE_CAP_SCROLL);
	}
	return device;
}

static void
device_start(struct eis_device *device)
{
	eis_device_add(device);
	eis_device_resume(device);
}

static void
abs_device_make(struct eis_conn *conn)
{
	struct eis_device *device = device_new(conn, "Tessel absolute pointer",
		EIS_DEVICE_CAP_POINTER_ABSOLUTE);
	double scale = xwayland_scale();
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		if (!output_is_usable(output)) {
			continue;
		}
		struct wlr_box box;
		wlr_output_layout_get_box(server.output_layout,
			output->wlr_output, &box);
		if (wlr_box_empty(&box) || box.x < 0 || box.y < 0) {
			continue;
		}
		struct eis_region *region = eis_device_new_region(device);
		eis_region_set_offset(region, (uint32_t)(box.x * scale),
			(uint32_t)(box.y * scale));
		eis_region_set_size(region, (uint32_t)(box.width * scale),
			(uint32_t)(box.height * scale));
		eis_region_set_physical_scale(region, output->wlr_output->scale);
		eis_region_add(region);
		eis_region_unref(region);
	}
	device_start(device);
	conn->abs = device;
}

static void
conn_update_devices(struct eis_conn *conn)
{
	if (conn->bound_rel && !conn->rel) {
		conn->rel = device_new(conn, "Tessel pointer",
			EIS_DEVICE_CAP_POINTER);
		device_start(conn->rel);
	} else if (!conn->bound_rel) {
		device_drop(&conn->rel);
	}
	if (conn->bound_abs && !conn->abs) {
		abs_device_make(conn);
	} else if (!conn->bound_abs) {
		device_drop(&conn->abs);
	}
	if (conn->bound_kbd && !conn->kbd) {
		conn->kbd = device_new(conn, "Tessel keyboard",
			EIS_DEVICE_CAP_KEYBOARD);
		device_start(conn->kbd);
	} else if (!conn->bound_kbd) {
		device_drop(&conn->kbd);
	}

	/*
	 * The seat's devices, ready before the first event: a window gets
	 * a wl_pointer/wl_keyboard only once the seat has the capability.
	 */
	if (conn->rel || conn->abs) {
		conn_pointer(conn);
	}
	if (conn->kbd) {
		conn_keyboard(conn);
	}
}

static void
conn_create(struct eis_client *client)
{
	/* Xwayland only sends; a client that wants to receive input is not it */
	if (!eis_client_is_sender(client)) {
		wlr_log(WLR_ERROR, "xwayland-eis: refused receiver %s",
			eis_client_get_name(client));
		eis_client_disconnect(client);
		return;
	}

	struct eis_conn *conn = znew(*conn);
	conn->client = eis_client_ref(client);
	snprintf(conn->name, sizeof(conn->name), "xwayland-xtest %s",
		eis_client_get_name(client) ? eis_client_get_name(client) : "");
	eis_client_set_user_data(client, conn);
	wl_list_insert(&xwl_eis.conns, &conn->link);
	wlr_log(WLR_INFO, "xwayland-eis: %s connected", conn->name);

	eis_client_connect(client);
	conn->seat = eis_client_new_seat(client, "seat0");
	eis_seat_configure_capability(conn->seat, EIS_DEVICE_CAP_POINTER);
	eis_seat_configure_capability(conn->seat, EIS_DEVICE_CAP_POINTER_ABSOLUTE);
	eis_seat_configure_capability(conn->seat, EIS_DEVICE_CAP_BUTTON);
	eis_seat_configure_capability(conn->seat, EIS_DEVICE_CAP_SCROLL);
	eis_seat_configure_capability(conn->seat, EIS_DEVICE_CAP_KEYBOARD);
	eis_seat_add(conn->seat);
}

static void
conn_destroy(struct eis_conn *conn)
{
	wlr_log(WLR_INFO, "xwayland-eis: %s gone", conn->name);
	/* Releases what is still pressed; the seat drops the devices */
	conn_release_keys(conn);
	if (conn->has_pointer) {
		wlr_pointer_finish(&conn->pointer);
	}
	if (conn->has_keyboard) {
		wlr_keyboard_finish(&conn->keyboard);
	}
	eis_device_unref(conn->rel);
	eis_device_unref(conn->abs);
	eis_device_unref(conn->kbd);
	eis_seat_unref(conn->seat);
	eis_client_set_user_data(conn->client, NULL);
	eis_client_unref(conn->client);
	wl_list_remove(&conn->link);
	free(conn);
}

static uint32_t
event_msec(struct eis_event *event)
{
	return (uint32_t)(eis_event_get_time(event) / 1000);
}

static void
pointer_axis(struct eis_conn *conn, uint32_t time, enum wl_pointer_axis axis,
		enum wl_pointer_axis_source source, double delta, int32_t discrete)
{
	struct wlr_pointer *pointer = conn_pointer(conn);
	struct wlr_pointer_axis_event event = {
		.pointer = pointer,
		.time_msec = time,
		.source = source,
		.orientation = axis,
		.relative_direction = WL_POINTER_AXIS_RELATIVE_DIRECTION_IDENTICAL,
		.delta = delta,
		.delta_discrete = discrete,
	};
	wl_signal_emit_mutable(&pointer->events.axis, &event);
}

static void
handle_input_event(struct eis_conn *conn, struct eis_event *event)
{
	enum eis_event_type type = eis_event_get_type(event);
	/* Only input events (and frames) carry a time */
	if (type < EIS_EVENT_FRAME || type == EIS_EVENT_DEVICE_START_EMULATING
			|| type == EIS_EVENT_DEVICE_STOP_EMULATING) {
		return;
	}
	uint32_t time = event_msec(event);
	double scale = xwayland_scale();

	switch (type) {
	case EIS_EVENT_POINTER_MOTION: {
		struct wlr_pointer *pointer = conn_pointer(conn);
		double dx = eis_event_pointer_get_dx(event) / scale;
		double dy = eis_event_pointer_get_dy(event) / scale;
		struct wlr_pointer_motion_event motion = {
			.pointer = pointer,
			.time_msec = time,
			.delta_x = dx,
			.delta_y = dy,
			.unaccel_dx = dx,
			.unaccel_dy = dy,
		};
		wl_signal_emit_mutable(&pointer->events.motion, &motion);
		break;
	}
	case EIS_EVENT_POINTER_MOTION_ABSOLUTE: {
		struct wlr_box box;
		wlr_output_layout_get_box(server.output_layout, NULL, &box);
		if (wlr_box_empty(&box)) {
			break;
		}
		struct wlr_pointer *pointer = conn_pointer(conn);
		double x = eis_event_pointer_get_absolute_x(event) / scale;
		double y = eis_event_pointer_get_absolute_y(event) / scale;
		struct wlr_pointer_motion_absolute_event motion = {
			.pointer = pointer,
			.time_msec = time,
			.x = (x - box.x) / box.width,
			.y = (y - box.y) / box.height,
		};
		wl_signal_emit_mutable(&pointer->events.motion_absolute, &motion);
		break;
	}
	case EIS_EVENT_BUTTON_BUTTON: {
		struct wlr_pointer *pointer = conn_pointer(conn);
		struct wlr_pointer_button_event button = {
			.pointer = pointer,
			.time_msec = time,
			.button = eis_event_button_get_button(event),
			.state = eis_event_button_get_is_press(event)
				? WL_POINTER_BUTTON_STATE_PRESSED
				: WL_POINTER_BUTTON_STATE_RELEASED,
		};
		wlr_pointer_notify_button(pointer, &button);
		break;
	}
	case EIS_EVENT_SCROLL_DISCRETE: {
		int32_t dx = eis_event_scroll_get_discrete_dx(event);
		int32_t dy = eis_event_scroll_get_discrete_dy(event);
		/* 15 is the scroll distance of one wheel step (libinput's) */
		if (dy) {
			pointer_axis(conn, time, WL_POINTER_AXIS_VERTICAL_SCROLL,
				WL_POINTER_AXIS_SOURCE_WHEEL,
				15.0 * dy / EIS_SCROLL_STEP, dy);
		}
		if (dx) {
			pointer_axis(conn, time, WL_POINTER_AXIS_HORIZONTAL_SCROLL,
				WL_POINTER_AXIS_SOURCE_WHEEL,
				15.0 * dx / EIS_SCROLL_STEP, dx);
		}
		break;
	}
	case EIS_EVENT_SCROLL_DELTA: {
		double dx = eis_event_scroll_get_dx(event) / scale;
		double dy = eis_event_scroll_get_dy(event) / scale;
		if (dy != 0) {
			pointer_axis(conn, time, WL_POINTER_AXIS_VERTICAL_SCROLL,
				WL_POINTER_AXIS_SOURCE_CONTINUOUS, dy, 0);
		}
		if (dx != 0) {
			pointer_axis(conn, time, WL_POINTER_AXIS_HORIZONTAL_SCROLL,
				WL_POINTER_AXIS_SOURCE_CONTINUOUS, dx, 0);
		}
		break;
	}
	case EIS_EVENT_SCROLL_STOP:
	case EIS_EVENT_SCROLL_CANCEL:
		/* A zero delta ends a continuous scroll */
		if (eis_event_scroll_get_stop_y(event)) {
			pointer_axis(conn, time, WL_POINTER_AXIS_VERTICAL_SCROLL,
				WL_POINTER_AXIS_SOURCE_CONTINUOUS, 0, 0);
		}
		if (eis_event_scroll_get_stop_x(event)) {
			pointer_axis(conn, time, WL_POINTER_AXIS_HORIZONTAL_SCROLL,
				WL_POINTER_AXIS_SOURCE_CONTINUOUS, 0, 0);
		}
		break;
	case EIS_EVENT_FRAME: {
		struct eis_device *device = eis_event_get_device(event);
		if (conn->has_pointer && device && device != conn->kbd) {
			wl_signal_emit_mutable(&conn->pointer.events.frame,
				&conn->pointer);
		}
		break;
	}
	case EIS_EVENT_KEYBOARD_KEY: {
		struct wlr_keyboard *keyboard = conn_keyboard(conn);
		struct wlr_keyboard_key_event key = {
			.time_msec = time,
			.keycode = eis_event_keyboard_get_key(event),
			.update_state = true,
			.state = eis_event_keyboard_get_key_is_press(event)
				? WL_KEYBOARD_KEY_STATE_PRESSED
				: WL_KEYBOARD_KEY_STATE_RELEASED,
		};
		wlr_keyboard_notify_key(keyboard, &key);
		break;
	}
	default:
		break;
	}
}

static void
handle_event(struct eis_event *event)
{
	struct eis_client *client = eis_event_get_client(event);
	struct eis_conn *conn = client ? eis_client_get_user_data(client) : NULL;

	switch (eis_event_get_type(event)) {
	case EIS_EVENT_CLIENT_CONNECT:
		conn_create(client);
		return;
	case EIS_EVENT_CLIENT_DISCONNECT:
		if (conn) {
			conn_destroy(conn);
		}
		return;
	case EIS_EVENT_SEAT_BIND:
		if (conn) {
			conn->bound_rel = eis_event_seat_has_capability(event,
				EIS_DEVICE_CAP_POINTER);
			conn->bound_abs = eis_event_seat_has_capability(event,
				EIS_DEVICE_CAP_POINTER_ABSOLUTE);
			conn->bound_kbd = eis_event_seat_has_capability(event,
				EIS_DEVICE_CAP_KEYBOARD);
			conn_update_devices(conn);
		}
		return;
	case EIS_EVENT_DEVICE_CLOSED:
		if (conn) {
			struct eis_device *device = eis_event_get_device(event);
			struct eis_device **slots[] = { &conn->rel, &conn->abs, &conn->kbd };
			if (device && device == conn->kbd) {
				conn_release_keys(conn);
			}
			for (size_t i = 0; i < 3; i++) {
				if (*slots[i] == device) {
					device_drop(slots[i]);
				}
			}
		}
		return;
	default:
		if (conn) {
			handle_input_event(conn, event);
		}
		return;
	}
}

static int
handle_eis_readable(int fd, uint32_t mask, void *data)
{
	eis_dispatch(xwl_eis.eis);
	struct eis_event *event;
	while ((event = eis_get_event(xwl_eis.eis))) {
		handle_event(event);
		eis_event_unref(event);
	}
	return 0;
}

/* Regions are fixed once a device is added: make new absolute devices */
static void
rebuild_abs_devices(void)
{
	xwl_eis.regions_scale = xwayland_scale();
	struct eis_conn *conn;
	wl_list_for_each(conn, &xwl_eis.conns, link) {
		if (conn->abs) {
			device_drop(&conn->abs);
			abs_device_make(conn);
		}
	}
}

void
xwayland_eis_update_regions(void)
{
	if (xwl_eis.eis && xwayland_scale() != xwl_eis.regions_scale) {
		rebuild_abs_devices();
	}
}

static void
handle_layout_change(struct wl_listener *listener, void *data)
{
	rebuild_abs_devices();
}

int
xwayland_eis_init(void)
{
	const char *runtime_dir = getenv("XDG_RUNTIME_DIR");
	if (!runtime_dir || runtime_dir[0] != '/') {
		wlr_log(WLR_ERROR, "xwayland-eis: no XDG_RUNTIME_DIR");
		return -1;
	}
	char path[108];
	int len = snprintf(path, sizeof(path), "%s/tessel-wc-xwayland-eis-%d",
		runtime_dir, (int)getpid());
	if (len < 0 || (size_t)len >= sizeof(path) - 6) {
		wlr_log(WLR_ERROR, "xwayland-eis: socket path too long");
		return -1;
	}
	char lock[sizeof(path) + 8];
	snprintf(lock, sizeof(lock), "%s.lock", path);

	xwl_eis.eis = eis_new(NULL);
	if (!xwl_eis.eis) {
		return -1;
	}
	eis_log_set_handler(xwl_eis.eis, eis_log);
	eis_log_set_priority(xwl_eis.eis, EIS_LOG_PRIORITY_INFO);
	unlink(path);
	int rc = eis_setup_backend_socket(xwl_eis.eis, path);
	if (rc != 0) {
		wlr_log(WLR_ERROR, "xwayland-eis: cannot listen on %s: %s",
			path, strerror(-rc));
		goto fail;
	}
	/* Xwayland's way in; then no other process can find the socket */
	xwl_eis.fd = open(path, O_PATH | O_CLOEXEC);
	int open_errno = errno;
	unlink(path);
	unlink(lock);
	if (xwl_eis.fd < 0) {
		wlr_log(WLR_ERROR, "xwayland-eis: cannot open %s: %s",
			path, strerror(open_errno));
		goto fail;
	}

	xwl_eis.source = wl_event_loop_add_fd(server.wl_event_loop,
		eis_get_fd(xwl_eis.eis), WL_EVENT_READABLE,
		handle_eis_readable, NULL);
	wl_list_init(&xwl_eis.conns);
	xwl_eis.layout_change.notify = handle_layout_change;
	wl_signal_add(&server.output_layout->events.change,
		&xwl_eis.layout_change);
	xwl_eis.regions_scale = xwayland_scale();
	wlr_log(WLR_INFO, "xwayland-eis: XTEST input of X11 clients goes through the compositor");
	return xwl_eis.fd;

fail:
	if (xwl_eis.fd >= 0) {
		close(xwl_eis.fd);
		xwl_eis.fd = -1;
	}
	xwl_eis.eis = eis_unref(xwl_eis.eis);
	return -1;
}

void
xwayland_eis_finish(void)
{
	if (!xwl_eis.eis) {
		return;
	}
	struct eis_conn *conn, *next;
	wl_list_for_each_safe(conn, next, &xwl_eis.conns, link) {
		conn_destroy(conn);
	}
	wl_list_remove(&xwl_eis.layout_change.link);
	wl_event_source_remove(xwl_eis.source);
	xwl_eis.source = NULL;
	xwl_eis.eis = eis_unref(xwl_eis.eis);
	close(xwl_eis.fd);
	xwl_eis.fd = -1;
}
