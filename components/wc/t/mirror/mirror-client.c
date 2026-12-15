// SPDX-License-Identifier: GPL-2.0-only
/*
 * The Wayland client of t/mirror/run.sh:
 *   mirror-client outputs             the names of the wl_outputs, one a line
 *   mirror-client pattern OUTPUT      fills OUTPUT (a layer-shell background)
 *                                     with red, green / blue, white quarters
 *   mirror-client animate OUTPUT SEC  redraws OUTPUT with every frame callback
 *                                     and prints how many there were
 *   mirror-client lock                locks the session, every wl_output yellow,
 *                                     and prints "locked N" with N surfaces
 *                                     drawn; a line on stdin unlocks
 *   mirror-client pointer X Y W H     moves the pointer to X,Y of a W x H layout
 * "pattern" prints "ready" once drawn and runs until it is killed (120 s).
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
#include "mirror-ext-session-lock-v1-client-protocol.h"
#include "mirror-wlr-layer-shell-unstable-v1-client-protocol.h"
#include "mirror-wlr-virtual-pointer-unstable-v1-client-protocol.h"

#define MAX_OUTPUTS 16

struct screen {
	struct wl_output *output;
	uint32_t global;
	char name[64];
	struct wl_surface *surface;
	struct ext_session_lock_surface_v1 *lock_surface;
	bool drawn;
};

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct ext_session_lock_manager_v1 *lock_manager;
static struct ext_session_lock_v1 *lock;
static struct zwlr_virtual_pointer_manager_v1 *pointer_manager;
static struct screen screens[MAX_OUTPUTS];
static bool locked, animate;
static int frames, shown_width, shown_height;

static void
fail(const char *what)
{
	fprintf(stderr, "mirror-client: %s\n", what);
	exit(1);
}

static double
now(void)
{
	struct timespec time;
	clock_gettime(CLOCK_MONOTONIC, &time);
	return time.tv_sec + time.tv_nsec / 1e9;
}

static void
buffer_release(void *data, struct wl_buffer *buffer)
{
	wl_buffer_destroy(buffer);
}

static const struct wl_buffer_listener buffer_listener = {
	.release = buffer_release,
};

/* One colour, or with none the quarters */
static void
draw(struct wl_surface *surface, int width, int height, uint32_t colour)
{
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("mirror-client", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		fail("no memory");
	}
	uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (pixels == MAP_FAILED) {
		fail("no memory");
	}
	for (int y = 0; y < height; y++) {
		for (int x = 0; x < width; x++) {
			bool right = x >= width / 2, bottom = y >= height / 2;
			pixels[y * width + x] = colour ? colour
				: bottom ? (right ? 0xffffff : 0x0000ff)
				: (right ? 0x00ff00 : 0xff0000);
		}
	}
	munmap(pixels, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width,
		height, stride, WL_SHM_FORMAT_XRGB8888);
	wl_buffer_add_listener(buffer, &buffer_listener, NULL);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, width, height);
}

static void
ignore_int(void *data, struct wl_output *output, int32_t value)
{
}

static void
ignore_string(void *data, struct wl_output *output, const char *value)
{
}

static void
output_geometry(void *data, struct wl_output *output, int32_t x, int32_t y,
		int32_t width, int32_t height, int32_t subpixel,
		const char *make, const char *model, int32_t transform)
{
}

static void
output_mode(void *data, struct wl_output *output, uint32_t flags,
		int32_t width, int32_t height, int32_t refresh)
{
}

static void
output_done(void *data, struct wl_output *output)
{
}

static void
output_name(void *data, struct wl_output *output, const char *name)
{
	struct screen *screen = data;
	snprintf(screen->name, sizeof(screen->name), "%s", name);
}

static const struct wl_output_listener output_listener = {
	.geometry = output_geometry,
	.mode = output_mode,
	.done = output_done,
	.scale = ignore_int,
	.name = output_name,
	.description = ignore_string,
};

static void
lock_surface_configure(void *data, struct ext_session_lock_surface_v1 *lock_surface,
		uint32_t serial, uint32_t width, uint32_t height)
{
	struct screen *screen = data;
	ext_session_lock_surface_v1_ack_configure(lock_surface, serial);
	if (width && height) {
		draw(screen->surface, width, height, 0xffff00);
		wl_surface_commit(screen->surface);
		screen->drawn = true;
	}
}

static const struct ext_session_lock_surface_v1_listener lock_surface_listener = {
	.configure = lock_surface_configure,
};

static void
lock_screen(struct screen *screen)
{
	screen->surface = wl_compositor_create_surface(compositor);
	screen->lock_surface = ext_session_lock_v1_get_lock_surface(lock,
		screen->surface, screen->output);
	ext_session_lock_surface_v1_add_listener(screen->lock_surface,
		&lock_surface_listener, screen);
}

static void
registry_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, wl_seat_interface.name)) {
		seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
	} else if (!strcmp(interface, zwlr_layer_shell_v1_interface.name)) {
		layer_shell = wl_registry_bind(registry, name,
			&zwlr_layer_shell_v1_interface, 1);
	} else if (!strcmp(interface, ext_session_lock_manager_v1_interface.name)) {
		lock_manager = wl_registry_bind(registry, name,
			&ext_session_lock_manager_v1_interface, 1);
	} else if (!strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name)) {
		pointer_manager = wl_registry_bind(registry, name,
			&zwlr_virtual_pointer_manager_v1_interface, 1);
	} else if (!strcmp(interface, wl_output_interface.name)) {
		for (int i = 0; i < MAX_OUTPUTS; i++) {
			struct screen *screen = &screens[i];
			if (screen->output) {
				continue;
			}
			memset(screen, 0, sizeof(*screen));
			screen->global = name;
			screen->output = wl_registry_bind(registry, name,
				&wl_output_interface, 4);
			wl_output_add_listener(screen->output, &output_listener, screen);
			if (lock) {
				lock_screen(screen);
			}
			break;
		}
	}
}

static void
registry_global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
	for (int i = 0; i < MAX_OUTPUTS; i++) {
		struct screen *screen = &screens[i];
		if (!screen->output || screen->global != name) {
			continue;
		}
		if (screen->lock_surface) {
			ext_session_lock_surface_v1_destroy(screen->lock_surface);
			wl_surface_destroy(screen->surface);
		}
		wl_output_release(screen->output);
		memset(screen, 0, sizeof(*screen));
	}
}

static const struct wl_registry_listener registry_listener = {
	.global = registry_global,
	.global_remove = registry_global_remove,
};

static void frame_done(void *data, struct wl_callback *callback, uint32_t time);

static const struct wl_callback_listener frame_listener = {
	.done = frame_done,
};

static void
request_frame(struct wl_surface *surface)
{
	struct wl_callback *callback = wl_surface_frame(surface);
	wl_callback_add_listener(callback, &frame_listener, surface);
}

static void
frame_done(void *data, struct wl_callback *callback, uint32_t time)
{
	struct wl_surface *surface = data;
	wl_callback_destroy(callback);
	frames++;
	draw(surface, shown_width, shown_height,
		frames % 2 ? 0x808080 : 0x404040);
	request_frame(surface);
	wl_surface_commit(surface);
}

static void
layer_configure(void *data, struct zwlr_layer_surface_v1 *layer_surface,
		uint32_t serial, uint32_t width, uint32_t height)
{
	struct wl_surface *surface = data;
	bool first = !shown_width;
	zwlr_layer_surface_v1_ack_configure(layer_surface, serial);
	shown_width = width;
	shown_height = height;
	draw(surface, width, height, 0);
	if (animate && first) {
		request_frame(surface);
	}
	wl_surface_commit(surface);
	if (first && !animate) {
		printf("ready\n");
		fflush(stdout);
	}
}

static void
layer_closed(void *data, struct zwlr_layer_surface_v1 *layer_surface)
{
	exit(0);
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
	.configure = layer_configure,
	.closed = layer_closed,
};

static void
fill_output(const char *name)
{
	struct wl_output *output = NULL;
	for (int i = 0; i < MAX_OUTPUTS; i++) {
		if (screens[i].output && !strcmp(screens[i].name, name)) {
			output = screens[i].output;
		}
	}
	if (!output || !layer_shell) {
		fail("no such output");
	}
	struct wl_surface *surface = wl_compositor_create_surface(compositor);
	struct zwlr_layer_surface_v1 *layer_surface =
		zwlr_layer_shell_v1_get_layer_surface(layer_shell, surface, output,
			ZWLR_LAYER_SHELL_V1_LAYER_BACKGROUND, "mirror-test");
	zwlr_layer_surface_v1_add_listener(layer_surface, &layer_listener, surface);
	zwlr_layer_surface_v1_set_anchor(layer_surface, 15);
	zwlr_layer_surface_v1_set_exclusive_zone(layer_surface, -1);
	/* Clicks and the pointer's shape are not this window's business */
	struct wl_region *empty = wl_compositor_create_region(compositor);
	wl_surface_set_input_region(surface, empty);
	wl_region_destroy(empty);
	wl_surface_commit(surface);
}

static void
lock_locked(void *data, struct ext_session_lock_v1 *session_lock)
{
	locked = true;
}

static void
lock_finished(void *data, struct ext_session_lock_v1 *session_lock)
{
	fail("the lock was refused");
}

static const struct ext_session_lock_v1_listener lock_listener = {
	.locked = lock_locked,
	.finished = lock_finished,
};

/* Until @end, or until @input (unless -1) has something to read */
static bool
run(double end, int input)
{
	while (now() < end) {
		if (wl_display_dispatch_pending(display) < 0
				|| wl_display_flush(display) < 0) {
			fail("the compositor went away");
		}
		struct pollfd fds[] = {
			{ .fd = wl_display_get_fd(display), .events = POLLIN },
			{ .fd = input, .events = POLLIN },
		};
		poll(fds, 2, 20);
		if (fds[0].revents && wl_display_dispatch(display) < 0) {
			fail("the compositor went away");
		}
		if (fds[1].revents) {
			return true;
		}
	}
	return false;
}

int
main(int argc, char **argv)
{
	if (argc < 2) {
		fail("what?");
	}
	display = wl_display_connect(NULL);
	if (!display) {
		fail("no display");
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	wl_display_roundtrip(display);

	if (!strcmp(argv[1], "outputs")) {
		for (int i = 0; i < MAX_OUTPUTS; i++) {
			if (screens[i].output) {
				printf("%s\n", screens[i].name);
			}
		}
	} else if (!strcmp(argv[1], "pattern") && argc == 3) {
		fill_output(argv[2]);
		run(now() + 120, -1);
	} else if (!strcmp(argv[1], "animate") && argc == 4) {
		animate = true;
		fill_output(argv[2]);
		run(now() + atof(argv[3]), -1);
		printf("%d\n", frames);
	} else if (!strcmp(argv[1], "lock") && lock_manager) {
		lock = ext_session_lock_manager_v1_lock(lock_manager);
		ext_session_lock_v1_add_listener(lock, &lock_listener, NULL);
		for (int i = 0; i < MAX_OUTPUTS; i++) {
			if (screens[i].output) {
				lock_screen(&screens[i]);
			}
		}
		run(now() + 0.5, -1);
		int drawn = 0;
		for (int i = 0; i < MAX_OUTPUTS; i++) {
			drawn += screens[i].drawn;
		}
		if (!locked) {
			fail("not locked");
		}
		printf("locked %d\n", drawn);
		fflush(stdout);
		run(now() + 120, STDIN_FILENO);
		ext_session_lock_v1_unlock_and_destroy(lock);
		wl_display_roundtrip(display);
	} else if (!strcmp(argv[1], "pointer") && argc == 6 && pointer_manager) {
		struct zwlr_virtual_pointer_v1 *pointer =
			zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
				pointer_manager, seat);
		zwlr_virtual_pointer_v1_motion_absolute(pointer, 0, atoi(argv[2]),
			atoi(argv[3]), atoi(argv[4]), atoi(argv[5]));
		zwlr_virtual_pointer_v1_frame(pointer);
		wl_display_roundtrip(display);
		/* The pointer stays only while there is a device */
		printf("ready\n");
		fflush(stdout);
		run(now() + 120, -1);
	} else {
		fail("unknown request or missing protocol");
	}
	return 0;
}
