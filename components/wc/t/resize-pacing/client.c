// SPDX-License-Identifier: GPL-2.0-only
/*
 * A Wayland client for t/resize-pacing/run.sh (issue #131: interactive
 * resizing of slow clients). Roles:
 *
 *   client window APP_ID DELAY_MS [SHADOW]
 *       A toplevel that repaints DELAY_MS after a configure, as a slow
 *       Electron or Zed window does: it then acks the newest configure,
 *       draws a buffer of that size and commits. With SHADOW > 0 the
 *       buffer has a transparent margin of that many pixels around the
 *       window geometry (xdg_surface.set_window_geometry), as a CSD client
 *       with shadows has. The window is drawn in its body colour with
 *       bars of their own colours along each edge (see check.py).
 *       A left button press within 12 px of an edge starts an interactive
 *       resize from that edge (xdg_toplevel.resize), as client-side
 *       decorations do. Prints one line each:
 *         "configure SERIAL W H MSEC UNACKED" (UNACKED: configures received
 *             before this one and not acked yet)
 *         "commit SERIAL W H MSEC" (a buffer of that window size, acked)
 *         "resize EDGES"
 *       Reads "delay MS" (a new delay) and "quit".
 *   client input WIDTH HEIGHT
 *       A virtual pointer on a layout of that size. Reads
 *         "move X Y", "down", "up" (the left button),
 *         "glide X0 Y0 X1 Y1 STEPS MSEC" (STEPS motions MSEC apart),
 *         "pause MSEC"
 *       and prints "done" after each command.
 */
#define _GNU_SOURCE
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "resize-pacing-wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "resize-pacing-xdg-shell-client-protocol.h"

#define BTN_LEFT 0x110
#define EDGE_GRIP 12

/* Colours: see check.py */
#define BODY 0xff306090
#define BAR_TOP 0xffd02020
#define BAR_BOTTOM 0xff20d020
#define BAR_LEFT 0xffd0d020
#define BAR_RIGHT 0xffd020d0
#define BAR 6

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct zwlr_virtual_pointer_manager_v1 *pointer_manager;
static struct wl_surface *surface;
static struct xdg_surface *xdg_surface;
static struct xdg_toplevel *toplevel;
static int width = 400, height = 300, shadow, delay_ms;
static int pending_width, pending_height;
static uint32_t newest_serial;
static int unacked;
static bool configured, mapped, done;
static int timer_fd = -1;
static double pointer_x, pointer_y;

static uint32_t
now_msec(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static void
fill(uint32_t *pixels, int stride, int x, int y, int w, int h, uint32_t colour)
{
	for (int row = y; row < y + h; row++) {
		for (int col = x; col < x + w; col++) {
			pixels[row * stride + col] = colour;
		}
	}
}

static void
handle_buffer_release(void *data, struct wl_buffer *buffer)
{
	wl_buffer_destroy(buffer);
}
static const struct wl_buffer_listener buffer_listener = {
	.release = handle_buffer_release,
};

static void
draw(int w, int h)
{
	int bw = w + 2 * shadow, bh = h + 2 * shadow;
	int stride = bw * 4, size = stride * bh;
	int fd = memfd_create("client", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		exit(1);
	}
	uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (pixels == MAP_FAILED) {
		exit(1);
	}
	memset(pixels, 0, size); /* the shadow: transparent */
	fill(pixels, bw, shadow, shadow, w, h, BODY);
	fill(pixels, bw, shadow, shadow, w, BAR, BAR_TOP);
	fill(pixels, bw, shadow, shadow + h - BAR, w, BAR, BAR_BOTTOM);
	fill(pixels, bw, shadow, shadow + BAR, BAR, h - 2 * BAR, BAR_LEFT);
	fill(pixels, bw, shadow + w - BAR, shadow + BAR, BAR, h - 2 * BAR, BAR_RIGHT);
	munmap(pixels, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, bw, bh,
		stride, WL_SHM_FORMAT_ARGB8888);
	wl_buffer_add_listener(buffer, &buffer_listener, NULL);
	wl_shm_pool_destroy(pool);
	close(fd);
	if (shadow > 0) {
		xdg_surface_set_window_geometry(xdg_surface, shadow, shadow, w, h);
	}
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, bw, bh);
	wl_surface_commit(surface);
}

static void
repaint(void)
{
	xdg_surface_ack_configure(xdg_surface, newest_serial);
	unacked = 0;
	width = pending_width;
	height = pending_height;
	draw(width, height);
	printf("commit %u %d %d %u\n", newest_serial, width, height, now_msec());
	mapped = true;
}

static void
handle_ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
	xdg_wm_base_pong(base, serial);
}
static const struct xdg_wm_base_listener wm_base_listener = { .ping = handle_ping };

static void
handle_xdg_configure(void *data, struct xdg_surface *s, uint32_t serial)
{
	printf("configure %u %d %d %u %d\n", serial, pending_width,
		pending_height, now_msec(), unacked);
	newest_serial = serial;
	unacked++;
	if (!mapped || delay_ms <= 0) {
		repaint();
		return;
	}
	/* The first configure of a batch starts the repaint timer */
	struct itimerspec spec = { 0 };
	timerfd_gettime(timer_fd, &spec);
	if (spec.it_value.tv_sec == 0 && spec.it_value.tv_nsec == 0) {
		spec.it_value.tv_sec = delay_ms / 1000;
		spec.it_value.tv_nsec = (long)(delay_ms % 1000) * 1000000;
		timerfd_settime(timer_fd, 0, &spec, NULL);
	}
}
static const struct xdg_surface_listener xdg_surface_listener = {
	.configure = handle_xdg_configure,
};

static void
handle_toplevel_configure(void *data, struct xdg_toplevel *t, int32_t w,
		int32_t h, struct wl_array *states)
{
	pending_width = w > 0 ? w : width;
	pending_height = h > 0 ? h : height;
}
static void
handle_close(void *data, struct xdg_toplevel *t)
{
	done = true;
}
static const struct xdg_toplevel_listener toplevel_listener = {
	.configure = handle_toplevel_configure, .close = handle_close,
};

static void
pointer_enter(void *d, struct wl_pointer *p, uint32_t serial,
		struct wl_surface *s, wl_fixed_t x, wl_fixed_t y)
{
	pointer_x = wl_fixed_to_double(x);
	pointer_y = wl_fixed_to_double(y);
}
static void pointer_leave(void *d, struct wl_pointer *p, uint32_t s, struct wl_surface *f) { }
static void
pointer_motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t x, wl_fixed_t y)
{
	pointer_x = wl_fixed_to_double(x);
	pointer_y = wl_fixed_to_double(y);
}
static void
pointer_button(void *d, struct wl_pointer *p, uint32_t serial, uint32_t t,
		uint32_t button, uint32_t state)
{
	if (button != BTN_LEFT || state != WL_POINTER_BUTTON_STATE_PRESSED) {
		return;
	}
	double x = pointer_x - shadow, y = pointer_y - shadow;
	uint32_t edges = 0;
	if (y < EDGE_GRIP) {
		edges |= XDG_TOPLEVEL_RESIZE_EDGE_TOP;
	} else if (y >= height - EDGE_GRIP) {
		edges |= XDG_TOPLEVEL_RESIZE_EDGE_BOTTOM;
	}
	if (x < EDGE_GRIP) {
		edges |= XDG_TOPLEVEL_RESIZE_EDGE_LEFT;
	} else if (x >= width - EDGE_GRIP) {
		edges |= XDG_TOPLEVEL_RESIZE_EDGE_RIGHT;
	}
	if (edges) {
		xdg_toplevel_resize(toplevel, seat, serial, edges);
		printf("resize %u\n", edges);
	}
}
static void pointer_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a, wl_fixed_t v) { }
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
	BIND(pointer_manager, zwlr_virtual_pointer_manager_v1_interface, 1)
}
static void handle_global_remove(void *data, struct wl_registry *r, uint32_t name) { }
static const struct wl_registry_listener registry_listener = {
	.global = handle_global, .global_remove = handle_global_remove,
};

static void
sleep_msec(int msec)
{
	struct timespec t = { msec / 1000, (long)(msec % 1000) * 1000000 };
	nanosleep(&t, NULL);
}

static int
run_input(int layout_w, int layout_h)
{
	struct zwlr_virtual_pointer_v1 *pointer =
		zwlr_virtual_pointer_manager_v1_create_virtual_pointer(pointer_manager, seat);
	wl_display_roundtrip(display);
	char line[256];
	while (fgets(line, sizeof(line), stdin)) {
		int x0, y0, x1, y1, steps, msec;
#define MOVE(x, y) do { \
		zwlr_virtual_pointer_v1_motion_absolute(pointer, now_msec(), \
			(x), (y), layout_w, layout_h); \
		zwlr_virtual_pointer_v1_frame(pointer); \
		wl_display_flush(display); } while (0)
		if (sscanf(line, "glide %d %d %d %d %d %d", &x0, &y0, &x1, &y1,
				&steps, &msec) == 6) {
			for (int i = 1; i <= steps; i++) {
				MOVE(x0 + (x1 - x0) * i / steps, y0 + (y1 - y0) * i / steps);
				sleep_msec(msec);
			}
		} else if (sscanf(line, "move %d %d", &x0, &y0) == 2) {
			MOVE(x0, y0);
		} else if (sscanf(line, "pause %d", &msec) == 1) {
			sleep_msec(msec);
		} else if (!strncmp(line, "down", 4) || !strncmp(line, "up", 2)) {
			zwlr_virtual_pointer_v1_button(pointer, now_msec(), BTN_LEFT,
				line[0] == 'd' ? WL_POINTER_BUTTON_STATE_PRESSED
				: WL_POINTER_BUTTON_STATE_RELEASED);
			zwlr_virtual_pointer_v1_frame(pointer);
		}
		wl_display_roundtrip(display);
		printf("done\n");
	}
	return 0;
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

	if (!strcmp(role, "input") && argc > 3) {
		return run_input(atoi(argv[2]), atoi(argv[3]));
	}
	if (strcmp(role, "window") || argc < 4) {
		fprintf(stderr, "usage: client window APP_ID DELAY_MS [SHADOW] | input W H\n");
		return 2;
	}
	delay_ms = atoi(argv[3]);
	shadow = argc > 4 ? atoi(argv[4]) : 0;
	timer_fd = timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC);

	xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
	wl_pointer_add_listener(wl_seat_get_pointer(seat), &pointer_listener, NULL);
	surface = wl_compositor_create_surface(compositor);
	xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, surface);
	xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
	toplevel = xdg_surface_get_toplevel(xdg_surface);
	xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
	xdg_toplevel_set_app_id(toplevel, argv[2]);
	xdg_toplevel_set_title(toplevel, argv[2]);
	wl_surface_commit(surface);
	(void)configured;

	struct pollfd fds[3] = {
		{ .fd = wl_display_get_fd(display), .events = POLLIN },
		{ .fd = timer_fd, .events = POLLIN },
		{ .fd = STDIN_FILENO, .events = POLLIN },
	};
	char line[256];
	while (!done) {
		wl_display_flush(display);
		if (poll(fds, 3, -1) < 0) {
			break;
		}
		if (fds[0].revents & POLLIN) {
			if (wl_display_dispatch(display) < 0) {
				break;
			}
		} else if (fds[0].revents & (POLLERR | POLLHUP)) {
			break;
		}
		if (fds[1].revents & POLLIN) {
			uint64_t expirations;
			if (read(timer_fd, &expirations, sizeof(expirations)) > 0) {
				repaint();
			}
		}
		if (fds[2].revents & POLLIN) {
			if (!fgets(line, sizeof(line), stdin)) {
				fds[2].fd = -1;
				continue;
			}
			int value;
			if (sscanf(line, "delay %d", &value) == 1) {
				delay_ms = value;
			} else if (!strncmp(line, "quit", 4)) {
				done = true;
			}
		} else if (fds[2].revents & (POLLERR | POLLHUP)) {
			fds[2].fd = -1;
		}
	}
	return 0;
}
