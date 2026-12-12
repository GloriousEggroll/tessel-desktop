/* fifo-v1, commit-timing-v1 and presentation-time version 3, against a real
 * client connection in the same process: no GPU, no display, no socket in the
 * file system. The output is a headless one that is never started; the test
 * plays its refresh cycle by sending the present events itself.
 *
 * Also the frame callbacks of a wlr_scene surface that no output shows
 * (test_hidden_frame_callbacks), with a pixman renderer and a second headless
 * output that the scene shows.
 */
#define _GNU_SOURCE // for memfd_create()
#include <assert.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <wayland-server-core.h>
#include <wlr/backend/headless.h>
#include <wlr/interfaces/wlr_output.h>
#include <wlr/render/allocator.h>
#include <wlr/render/pixman.h>
#include <wlr/types/wlr_commit_timing_v1.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_fifo_v1.h>
#include <wlr/types/wlr_output.h>
#include <wlr/types/wlr_presentation_time.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_shm.h>
#include <wlr/types/wlr_subcompositor.h>
#include "commit-timing-v1-client-protocol.h"
#include "fifo-v1-client-protocol.h"
#include "presentation-time-client-protocol.h"

#define MSEC 1000000LL
#define SEC 1000000000LL

static int64_t now_nsec(void) {
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (int64_t)ts.tv_sec * SEC + ts.tv_nsec;
}

/* The compositor side */
static struct {
	struct wl_display *display;
	struct wl_event_loop *loop;
	struct wlr_backend *backend;
	struct wlr_output *output;
	struct wlr_commit_timing_manager_v1 *commit_timing;
	struct wl_listener new_surface;
	struct wlr_surface *last_surface;

	struct wlr_renderer *renderer;
	struct wlr_allocator *allocator;
	struct wlr_scene *scene;
	struct wlr_output *shown_output; // enabled, 120 Hz, in the scene at 0,0
	struct wlr_scene_output *scene_output;
} server;

/* A client and its one surface (plus what the tests need of it) */
struct client {
	struct wl_display *display;
	struct wl_registry *registry;
	struct wl_compositor *compositor;
	struct wl_subcompositor *subcompositor;
	struct wp_fifo_manager_v1 *fifo_manager;
	struct wp_commit_timing_manager_v1 *timing_manager;
	struct wp_presentation *presentation;
	uint32_t presentation_version;
	struct wl_shm *shm;

	struct wl_surface *surface;
	struct wp_fifo_v1 *fifo;
	struct wp_commit_timer_v1 *timer;
	struct wlr_surface *wlr_surface; // the same surface in the compositor
};

static void handle_new_surface(struct wl_listener *listener, void *data) {
	server.last_surface = data;
}

static void registry_handle_global(void *data, struct wl_registry *registry,
		uint32_t name, const char *interface, uint32_t version) {
	struct client *client = data;
	if (strcmp(interface, wl_compositor_interface.name) == 0) {
		client->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (strcmp(interface, wl_subcompositor_interface.name) == 0) {
		client->subcompositor =
			wl_registry_bind(registry, name, &wl_subcompositor_interface, 1);
	} else if (strcmp(interface, wp_fifo_manager_v1_interface.name) == 0) {
		client->fifo_manager =
			wl_registry_bind(registry, name, &wp_fifo_manager_v1_interface, 1);
	} else if (strcmp(interface, wp_commit_timing_manager_v1_interface.name) == 0) {
		client->timing_manager = wl_registry_bind(registry, name,
			&wp_commit_timing_manager_v1_interface, 1);
	} else if (strcmp(interface, wl_shm_interface.name) == 0) {
		client->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (strcmp(interface, wp_presentation_interface.name) == 0) {
		assert(version == 3);
		client->presentation = wl_registry_bind(registry, name,
			&wp_presentation_interface, client->presentation_version);
	}
}

static void registry_handle_global_remove(void *data, struct wl_registry *registry,
		uint32_t name) {
}

static const struct wl_registry_listener registry_listener = {
	.global = registry_handle_global,
	.global_remove = registry_handle_global_remove,
};

/* Let the compositor handle what the client sent and the client what the
 * compositor sent, without blocking. */
static void pump(struct client *client) {
	for (int i = 0; i < 4; i++) {
		// A client that got a protocol error can no longer be written to
		wl_display_flush(client->display);
		wl_event_loop_dispatch(server.loop, 0);
		wl_display_flush_clients(server.display);

		if (wl_display_prepare_read(client->display) == 0) {
			struct pollfd pfd = {.fd = wl_display_get_fd(client->display), .events = POLLIN};
			if (poll(&pfd, 1, 0) > 0) {
				wl_display_read_events(client->display);
			} else {
				wl_display_cancel_read(client->display);
			}
		}
		wl_display_dispatch_pending(client->display);
	}
}

/* Let time pass, with both sides running */
static void pump_for(struct client *client, int64_t nsec) {
	int64_t end = now_nsec() + nsec;
	do {
		pump(client);
		wl_event_loop_dispatch(server.loop, 1);
	} while (now_nsec() < end);
	pump(client);
}

static void client_connect(struct client *client, uint32_t presentation_version) {
	*client = (struct client){.presentation_version = presentation_version};
	int fds[2];
	assert(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, fds) == 0);
	assert(wl_client_create(server.display, fds[0]));
	client->display = wl_display_connect_to_fd(fds[1]);
	assert(client->display);

	client->registry = wl_display_get_registry(client->display);
	wl_registry_add_listener(client->registry, &registry_listener, client);
	pump(client);
	assert(client->compositor && client->subcompositor && client->fifo_manager &&
		client->timing_manager && client->presentation);

	server.last_surface = NULL;
	client->surface = wl_compositor_create_surface(client->compositor);
	client->fifo = wp_fifo_manager_v1_get_fifo(client->fifo_manager, client->surface);
	client->timer = wp_commit_timing_manager_v1_get_timer(client->timing_manager,
		client->surface);
	pump(client);
	assert(server.last_surface);
	client->wlr_surface = server.last_surface;
}

static void client_disconnect(struct client *client) {
	wl_display_disconnect(client->display);
	// The compositor notices the closed connection and destroys the client
	for (int i = 0; i < 4; i++) {
		wl_event_loop_dispatch(server.loop, 0);
	}
}

/* The protocol error the client got, or -1 */
static int client_protocol_error(struct client *client, const struct wl_interface *interface) {
	if (wl_display_get_error(client->display) == 0) {
		return -1;
	}
	const struct wl_interface *error_interface = NULL;
	uint32_t code = wl_display_get_protocol_error(client->display, &error_interface, NULL);
	assert(error_interface == interface);
	return (int)code;
}

static void set_timestamp(struct client *client, int64_t nsec) {
	wp_commit_timer_v1_set_timestamp(client->timer, (uint64_t)(nsec / SEC) >> 32,
		(uint32_t)(nsec / SEC), (uint32_t)(nsec % SEC));
}

/* Each content update of a test carries a mark (as its buffer scale), which
 * makes the one the compositor has applied last visible. 0: none yet. */
static void commit(struct client *client, int32_t mark) {
	wl_surface_set_buffer_scale(client->surface, mark + 1);
	wl_surface_commit(client->surface);
}

static int32_t applied(struct client *client) {
	return client->wlr_surface->current.scale - 1;
}

/* Play the output's refresh: a frame was shown at `when` */
static void output_present(int64_t when, int64_t refresh, bool vsync) {
	struct wlr_output_event_present event = {
		.commit_seq = server.output->commit_seq,
		.presented = true,
		.when = {.tv_sec = when / SEC, .tv_nsec = when % SEC},
		.refresh = (int)refresh,
		.flags = vsync ? WLR_OUTPUT_PRESENT_VSYNC : 0,
	};
	wlr_output_send_present(server.output, &event);
}

/* What wlr_scene does after a frame of the output */
static void output_frame_done(struct client *client) {
	wlr_fifo_v1_surface_clear_barrier(client->wlr_surface);
}

static void test_release_time(void) {
	// Nothing known: by the time alone
	assert(wlr_commit_timing_v1_release_time(NULL, 500) == 500);
	struct wlr_commit_timing_v1_clock clock = {.last_present = 1000, .refresh = 100};
	assert(wlr_commit_timing_v1_release_time(&clock, 5000) == 5000);

	// Fixed refresh at 1000, 1100, 1200, ...
	clock.valid = true;
	// A target that has passed, or is the last refresh itself: at once
	assert(wlr_commit_timing_v1_release_time(&clock, 900) <= 1000);
	assert(wlr_commit_timing_v1_release_time(&clock, 1000) <= 1000);
	// A target up to the next refresh: the next frame is the right one
	assert(wlr_commit_timing_v1_release_time(&clock, 1001) == 1000);
	assert(wlr_commit_timing_v1_release_time(&clock, 1100) == 1000);
	// One past it: only after the next refresh
	assert(wlr_commit_timing_v1_release_time(&clock, 1101) == 1100);
	assert(wlr_commit_timing_v1_release_time(&clock, 1200) == 1100);
	assert(wlr_commit_timing_v1_release_time(&clock, 1201) == 1200);

	// The safety margin grows with the distance from the last present event
	// and stops at a quarter of a refresh
	clock = (struct wlr_commit_timing_v1_clock){
		.valid = true, .last_present = 0, .refresh = 10 * MSEC,
	};
	// 1 s away: 50 ppm are 50 us
	assert(wlr_commit_timing_v1_release_time(&clock, 1010 * MSEC) ==
		1000 * MSEC + 50000);
	// 1000 s away: capped at 2.5 ms
	assert(wlr_commit_timing_v1_release_time(&clock, 1000010 * MSEC) ==
		1000000 * MSEC + 2500000);

	// Variable refresh, shortest interval 100: a frame cannot be shown
	// before 1100 anyway, later targets are met exactly
	clock = (struct wlr_commit_timing_v1_clock){
		.valid = true, .variable = true, .last_present = 1000, .refresh = 100,
	};
	assert(wlr_commit_timing_v1_release_time(&clock, 1050) <= 1000);
	assert(wlr_commit_timing_v1_release_time(&clock, 1100) <= 1000);
	assert(wlr_commit_timing_v1_release_time(&clock, 1101) == 1101);
	assert(wlr_commit_timing_v1_release_time(&clock, 1730) == 1730);
}

static void test_fifo(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);

	// The first content update has nothing to wait for and sets the barrier
	wp_fifo_v1_set_barrier(client.fifo);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 1);
	pump(&client);
	assert(applied(&client) == 1);
	assert(wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	// The next one waits for it, and one without a constraint may not
	// overtake it
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 2);
	commit(&client, 3);
	pump(&client);
	assert(applied(&client) == 1);

	// The output's frame clears the barrier. The content updates are applied
	// right after, not from inside that call.
	output_frame_done(&client);
	assert(!wlr_fifo_v1_surface_has_barrier(client.wlr_surface));
	assert(applied(&client) == 1);
	pump(&client);
	assert(applied(&client) == 3);

	// The requests applied to one content update: this one sets no barrier
	// and waits for none
	commit(&client, 4);
	pump(&client);
	assert(applied(&client) == 4);
	assert(!wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	client_disconnect(&client);
}

/* What Mesa's Vulkan swapchain sends in FIFO mode without timestamps: one
 * content update per image, each waiting for the one before it. */
static void test_fifo_queue(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);

	for (int image = 1; image <= 4; image++) {
		wp_fifo_v1_set_barrier(client.fifo);
		wp_fifo_v1_wait_barrier(client.fifo);
		commit(&client, image);
	}
	pump(&client);
	// One image per refresh, in order
	for (int image = 1; image <= 4; image++) {
		assert(applied(&client) == image);
		assert(wlr_fifo_v1_surface_has_barrier(client.wlr_surface));
		output_frame_done(&client);
		pump(&client);
	}
	assert(applied(&client) == 4);
	assert(!wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	client_disconnect(&client);
}

static void test_fifo_hidden(void) {
	struct client client;
	client_connect(&client, 3);

	// Shown on no output: no refresh clears the barrier. The client is neither
	// left hanging nor let loose, a timer keeps it at the pace of a display.
	int64_t start = now_nsec();
	for (int image = 1; image <= 3; image++) {
		wp_fifo_v1_set_barrier(client.fifo);
		wp_fifo_v1_wait_barrier(client.fifo);
		commit(&client, image);
	}
	pump(&client);
	assert(applied(&client) == 1);
	assert(wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	int64_t end = now_nsec() + 5 * SEC;
	while (applied(&client) != 3 && now_nsec() < end) {
		wl_event_loop_dispatch(server.loop, 1);
	}
	assert(applied(&client) == 3);
	// Two more images, a 60 Hz refresh apart each
	assert(now_nsec() - start >= 2 * 16 * MSEC);

	client_disconnect(&client);
}

static void test_fifo_timeout(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);

	wp_fifo_v1_set_barrier(client.fifo);
	commit(&client, 1);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 2);
	pump(&client);
	assert(applied(&client) == 1);

	// The output never produces a frame: the client is not left hanging
	pump_for(&client, 20 * MSEC);
	assert(applied(&client) == 1);
	int64_t end = now_nsec() + 5 * SEC;
	while (applied(&client) != 2 && now_nsec() < end) {
		pump_for(&client, 10 * MSEC);
	}
	assert(applied(&client) == 2);
	assert(!wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	client_disconnect(&client);
}

static void test_fifo_object(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);

	// A swapchain that is created anew destroys its object and gets a new
	// one. The barrier the old one set stays.
	wp_fifo_v1_set_barrier(client.fifo);
	commit(&client, 1);
	wp_fifo_v1_destroy(client.fifo);
	client.fifo = wp_fifo_manager_v1_get_fifo(client.fifo_manager, client.surface);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 2);
	pump(&client);
	assert(client_protocol_error(&client, &wp_fifo_manager_v1_interface) == -1);
	assert(applied(&client) == 1);
	output_frame_done(&client);
	pump(&client);
	assert(applied(&client) == 2);

	// A second object for the same surface is an error
	wp_fifo_manager_v1_get_fifo(client.fifo_manager, client.surface);
	pump(&client);
	assert(client_protocol_error(&client, &wp_fifo_manager_v1_interface) ==
		WP_FIFO_MANAGER_V1_ERROR_ALREADY_EXISTS);

	client_disconnect(&client);
}

static void test_fifo_synchronized_subsurface(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);

	// client.surface becomes a (synchronized) subsurface of a new parent
	struct wl_surface *parent = wl_compositor_create_surface(client.compositor);
	struct wl_subsurface *subsurface = wl_subcompositor_get_subsurface(
		client.subcompositor, client.surface, parent);
	pump(&client);

	wp_fifo_v1_set_barrier(client.fifo);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 2);
	wp_fifo_v1_set_barrier(client.fifo);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 3);
	pump(&client);
	assert(applied(&client) == 0);

	// The parent's content update applies both: the constraint is ignored
	wl_surface_commit(parent);
	pump(&client);
	assert(applied(&client) == 3);

	// Desynchronized, the subsurface is paced like any other surface
	wl_subsurface_set_desync(subsurface);
	output_frame_done(&client);
	pump(&client);
	wp_fifo_v1_set_barrier(client.fifo);
	commit(&client, 4);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 5);
	pump(&client);
	assert(applied(&client) == 4);
	output_frame_done(&client);
	pump(&client);
	assert(applied(&client) == 5);

	client_disconnect(&client);
}

static void test_timing_hidden(void) {
	struct client client;
	client_connect(&client, 3);

	// A time that has passed does not hold anything back
	set_timestamp(&client, now_nsec() - SEC);
	commit(&client, 1);
	pump(&client);
	assert(applied(&client) == 1);

	// Shown on no output: applied at its time, not before. An untimed content
	// update behind it does not overtake it.
	int64_t target = now_nsec() + 60 * MSEC;
	set_timestamp(&client, target);
	commit(&client, 2);
	commit(&client, 3);
	pump(&client);
	assert(applied(&client) == 1);

	// The loop looks every millisecond at most, so a content update that is
	// applied early is seen before its time.
	int64_t end = now_nsec() + 5 * SEC;
	while (applied(&client) == 1 && now_nsec() < end) {
		wl_event_loop_dispatch(server.loop, 1);
	}
	assert(now_nsec() >= target);
	assert(applied(&client) == 3);

	client_disconnect(&client);
}

static void test_timing_fixed_refresh(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);
	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_DISABLED;

	// A refresh every second, the last one 0.9 s ago: the next ones are in
	// 0.1 s and 1.1 s.
	int64_t now = now_nsec();
	output_present(now - 900 * MSEC, SEC, true);

	// A target before the next refresh (what Mesa sends: the refresh it aims
	// for, minus half a millisecond): the next frame is the right one
	set_timestamp(&client, now + 100 * MSEC - MSEC / 2);
	commit(&client, 1);
	pump(&client);
	assert(applied(&client) == 1);

	// A target after it belongs to the refresh in 1.1 s. Applying it now
	// would show it in 0.1 s, a whole refresh early.
	set_timestamp(&client, now + 500 * MSEC);
	commit(&client, 2);
	pump(&client);
	assert(applied(&client) == 1);
	// A frame of the output now does not take it either
	wlr_commit_timing_manager_v1_latch_output(server.commit_timing, server.output);
	assert(applied(&client) == 1);

	// The refresh happens (here: the output reports one at this moment,
	// which makes the next one the first at or after the target), and the
	// frame the output starts after it takes the content update.
	output_present(now_nsec(), SEC, true);
	assert(applied(&client) == 1);
	wlr_commit_timing_manager_v1_latch_output(server.commit_timing, server.output);
	assert(applied(&client) == 2);

	client_disconnect(&client);
}

static void test_timing_fixed_refresh_timer(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);
	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_DISABLED;

	// A refresh every 80 ms, the last one 60 ms ago: the next ones are in
	// 20 ms and 100 ms. The output is idle, no frame comes by itself.
	int64_t now = now_nsec();
	int64_t next_refresh = now + 20 * MSEC;
	output_present(now - 60 * MSEC, 80 * MSEC, true);

	// The target belongs to the refresh in 100 ms: the content update is
	// applied once the one in 20 ms has passed, without any frame of the
	// output asking for it.
	set_timestamp(&client, now + 50 * MSEC);
	commit(&client, 1);
	pump(&client);
	assert(applied(&client) != 1);

	int64_t end = now_nsec() + 5 * SEC;
	while (applied(&client) != 1 && now_nsec() < end) {
		wl_event_loop_dispatch(server.loop, 1);
	}
	assert(applied(&client) == 1);
	assert(now_nsec() >= next_refresh);

	client_disconnect(&client);
}

static void test_timing_variable_refresh(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);
	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_ENABLED;

	// The last frame was shown 5 ms ago, and the display takes at least
	// 10 ms per frame.
	int64_t now = now_nsec();
	output_present(now - 5 * MSEC, 10 * MSEC, true);

	// The display cannot show a frame before the target anyway
	set_timestamp(&client, now + 4 * MSEC);
	commit(&client, 1);
	pump(&client);
	assert(applied(&client) == 1);

	// A later target is met exactly: applied at that time, not before
	int64_t target = now_nsec() + 60 * MSEC;
	set_timestamp(&client, target);
	commit(&client, 2);
	pump(&client);
	assert(applied(&client) == 1);
	// The output's frames before the target do not take it
	wlr_commit_timing_manager_v1_latch_output(server.commit_timing, server.output);
	assert(applied(&client) == 1);

	int64_t end = now_nsec() + 5 * SEC;
	while (applied(&client) == 1 && now_nsec() < end) {
		wl_event_loop_dispatch(server.loop, 1);
	}
	assert(applied(&client) == 2);
	assert(now_nsec() >= target);

	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_DISABLED;
	client_disconnect(&client);
}

static void test_timing_far_future(void) {
	struct client client;
	client_connect(&client, 3);

	// A target an hour away is not waited for longer than a second
	int64_t start = now_nsec();
	set_timestamp(&client, start + 3600 * SEC);
	commit(&client, 1);
	pump(&client);
	assert(applied(&client) != 1);
	pump_for(&client, 300 * MSEC);
	assert(applied(&client) != 1);

	int64_t end = now_nsec() + 10 * SEC;
	while (applied(&client) != 1 && now_nsec() < end) {
		wl_event_loop_dispatch(server.loop, 10);
	}
	assert(applied(&client) == 1);
	assert(now_nsec() - start >= 900 * MSEC);

	client_disconnect(&client);
}

static void test_timing_errors(void) {
	struct client client;
	client_connect(&client, 3);

	// The timer object can be replaced, as a new swapchain does
	wp_commit_timer_v1_destroy(client.timer);
	client.timer = wp_commit_timing_manager_v1_get_timer(client.timing_manager,
		client.surface);
	set_timestamp(&client, now_nsec() - SEC);
	commit(&client, 1);
	pump(&client);
	assert(wl_display_get_error(client.display) == 0);
	assert(applied(&client) == 1);

	// Two timestamps for one content update
	set_timestamp(&client, now_nsec());
	set_timestamp(&client, now_nsec());
	pump(&client);
	assert(client_protocol_error(&client, &wp_commit_timer_v1_interface) ==
		WP_COMMIT_TIMER_V1_ERROR_TIMESTAMP_EXISTS);
	client_disconnect(&client);

	client_connect(&client, 3);
	wp_commit_timer_v1_set_timestamp(client.timer, 0, 1, 1000000000);
	pump(&client);
	assert(client_protocol_error(&client, &wp_commit_timer_v1_interface) ==
		WP_COMMIT_TIMER_V1_ERROR_INVALID_TIMESTAMP);
	client_disconnect(&client);

	client_connect(&client, 3);
	wp_commit_timing_manager_v1_get_timer(client.timing_manager, client.surface);
	pump(&client);
	assert(client_protocol_error(&client, &wp_commit_timing_manager_v1_interface) ==
		WP_COMMIT_TIMING_MANAGER_V1_ERROR_COMMIT_TIMER_EXISTS);
	client_disconnect(&client);

	// A surface that goes away with content updates still waiting
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);
	wp_fifo_v1_set_barrier(client.fifo);
	commit(&client, 1);
	set_timestamp(&client, now_nsec() + 500 * MSEC);
	wp_fifo_v1_wait_barrier(client.fifo);
	commit(&client, 2);
	pump(&client);
	assert(applied(&client) == 1);
	wl_surface_destroy(client.surface);
	pump(&client);
	// Both objects are inert now
	wp_fifo_v1_set_barrier(client.fifo);
	pump(&client);
	assert(client_protocol_error(&client, &wp_fifo_v1_interface) ==
		WP_FIFO_V1_ERROR_SURFACE_DESTROYED);
	client_disconnect(&client);
	// The timer that was set for the destroyed surface fires into nothing
	struct client other;
	client_connect(&other, 3);
	pump_for(&other, 600 * MSEC);
	client_disconnect(&other);
}

/* What Mesa's Vulkan swapchain sends in FIFO mode once it knows the refresh
 * cycle: per image a timed content update with both barrier requests, then an
 * empty one that waits for the barrier (it makes a hidden surface's images
 * get discarded). Every image must get exactly one refresh, the one it aims
 * for. */
static void test_mesa_fifo_with_timestamps(void) {
	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);
	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_DISABLED;

	// A refresh every second, the last one half a second ago
	int64_t now = now_nsec();
	int64_t refresh = SEC;
	int64_t last = now - 500 * MSEC;
	output_present(last, refresh, true);

	// Two images ahead: for the refreshes in 0.5 s and in 1.5 s
	for (int image = 1; image <= 2; image++) {
		set_timestamp(&client, last + image * refresh - MSEC / 2);
		wp_fifo_v1_set_barrier(client.fifo);
		wp_fifo_v1_wait_barrier(client.fifo);
		commit(&client, image * 10);
		wp_fifo_v1_wait_barrier(client.fifo);
		commit(&client, image * 10 + 1);
	}
	pump(&client);
	// The first image is in time for the next refresh; its empty content
	// update waits for the barrier.
	assert(applied(&client) == 10);
	assert(wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	// The output's frame: it latches image 1, and nothing else is ready
	wlr_commit_timing_manager_v1_latch_output(server.commit_timing, server.output);
	assert(applied(&client) == 10);
	output_frame_done(&client);
	pump(&client);
	// The empty content update went through. Image 2 has no barrier to wait
	// for any more, but its time has not come: it stays out of this refresh.
	assert(applied(&client) == 11);
	assert(!wlr_fifo_v1_surface_has_barrier(client.wlr_surface));

	// The refresh that showed image 1, and the frame after it. (The test does
	// not wait half a second for it: the output reports a refresh now, and
	// an interval that makes the next one the first after image 2's time.)
	output_present(now_nsec(), 2 * refresh, true);
	wlr_commit_timing_manager_v1_latch_output(server.commit_timing, server.output);
	assert(applied(&client) == 20);
	assert(wlr_fifo_v1_surface_has_barrier(client.wlr_surface));
	output_frame_done(&client);
	pump(&client);
	assert(applied(&client) == 21);

	client_disconnect(&client);
}

/* The same on a surface that is hidden: nothing may block. The barrier does
 * not exist, the timestamps alone pace the client. */
static void test_mesa_fifo_with_timestamps_hidden(void) {
	struct client client;
	client_connect(&client, 3);

	int64_t start = now_nsec();
	for (int image = 1; image <= 3; image++) {
		set_timestamp(&client, start + image * 20 * MSEC);
		wp_fifo_v1_set_barrier(client.fifo);
		wp_fifo_v1_wait_barrier(client.fifo);
		commit(&client, image * 10);
		wp_fifo_v1_wait_barrier(client.fifo);
		commit(&client, image * 10 + 1);
	}
	pump(&client);
	assert(applied(&client) < 31);

	int64_t end = now_nsec() + 5 * SEC;
	while (applied(&client) != 31 && now_nsec() < end) {
		wl_event_loop_dispatch(server.loop, 1);
	}
	assert(applied(&client) == 31);
	assert(now_nsec() - start >= 60 * MSEC);

	client_disconnect(&client);
}

struct feedback {
	bool done;
	bool presented;
	uint32_t flags;
	uint32_t refresh;
};

static void feedback_handle_sync_output(void *data,
		struct wp_presentation_feedback *feedback, struct wl_output *output) {
}

static void feedback_handle_presented(void *data,
		struct wp_presentation_feedback *wp_feedback, uint32_t tv_sec_hi,
		uint32_t tv_sec_lo, uint32_t tv_nsec, uint32_t refresh, uint32_t seq_hi,
		uint32_t seq_lo, uint32_t flags) {
	struct feedback *feedback = data;
	feedback->done = feedback->presented = true;
	feedback->flags = flags;
	feedback->refresh = refresh;
}

static void feedback_handle_discarded(void *data,
		struct wp_presentation_feedback *wp_feedback) {
	struct feedback *feedback = data;
	feedback->done = true;
}

static const struct wp_presentation_feedback_listener feedback_listener = {
	.sync_output = feedback_handle_sync_output,
	.presented = feedback_handle_presented,
	.discarded = feedback_handle_discarded,
};

/* One content update shown on the output; returns the feedback it got */
static struct feedback present_once(struct client *client, int64_t refresh) {
	struct feedback feedback = {0};
	struct wp_presentation_feedback *wp_feedback =
		wp_presentation_feedback(client->presentation, client->surface);
	wp_presentation_feedback_add_listener(wp_feedback, &feedback_listener, &feedback);
	wl_surface_commit(client->surface);
	pump(client);

	// What wlr_scene and the backend do for a frame that shows the surface
	wlr_presentation_surface_textured_on_output(client->wlr_surface, server.output);
	struct wlr_output_event_commit commit_event = {.output = server.output};
	wl_signal_emit_mutable(&server.output->events.commit, &commit_event);
	output_present(now_nsec(), refresh, true);
	pump(client);
	assert(feedback.done);
	return feedback;
}

static void test_presentation_refresh_kind(void) {
	const uint32_t kinds = WP_PRESENTATION_FEEDBACK_KIND_FIXED_RATE |
		WP_PRESENTATION_FEEDBACK_KIND_VARIABLE_RATE;

	struct client client;
	client_connect(&client, 3);
	wlr_surface_send_enter(client.wlr_surface, server.output);

	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_DISABLED;
	struct feedback feedback = present_once(&client, 16666666);
	assert(feedback.presented && feedback.refresh == 16666666);
	assert((feedback.flags & kinds) == WP_PRESENTATION_FEEDBACK_KIND_FIXED_RATE);
	assert(feedback.flags & WP_PRESENTATION_FEEDBACK_KIND_VSYNC);

	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_ENABLED;
	feedback = present_once(&client, 6944444);
	assert(feedback.presented && feedback.refresh == 6944444);
	assert((feedback.flags & kinds) == WP_PRESENTATION_FEEDBACK_KIND_VARIABLE_RATE);

	// No refresh interval known: neither kind
	server.output->adaptive_sync_status = WLR_OUTPUT_ADAPTIVE_SYNC_DISABLED;
	feedback = present_once(&client, 0);
	assert(feedback.presented && (feedback.flags & kinds) == 0);
	client_disconnect(&client);

	// A client of version 2 does not know the two flags
	client_connect(&client, 2);
	wlr_surface_send_enter(client.wlr_surface, server.output);
	feedback = present_once(&client, 16666666);
	assert(feedback.presented && feedback.refresh == 16666666);
	assert((feedback.flags & kinds) == 0);
	assert(feedback.flags & WP_PRESENTATION_FEEDBACK_KIND_VSYNC);
	client_disconnect(&client);
}

/* Frame callbacks of a surface that no output shows */

// A surface role that maps the surface once it has a buffer
static void test_role_commit(struct wlr_surface *surface) {
	if (wlr_surface_has_buffer(surface)) {
		wlr_surface_map(surface);
	}
}

static const struct wlr_surface_role test_role = {
	.name = "frame-timing-test",
	.no_object = true,
	.commit = test_role_commit,
};

static struct wl_buffer *create_shm_buffer(struct client *client, int width, int height) {
	int stride = width * 4, size = stride * height;
	int fd = memfd_create("frame-timing", MFD_CLOEXEC);
	assert(fd >= 0);
	assert(ftruncate(fd, size) == 0);
	struct wl_shm_pool *pool = wl_shm_create_pool(client->shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width, height,
		stride, WL_SHM_FORMAT_ARGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	return buffer;
}

static void frame_handle_done(void *data, struct wl_callback *callback, uint32_t time) {
	int *done = data;
	(*done)++;
	wl_callback_destroy(callback);
}

static const struct wl_callback_listener frame_listener = {
	.done = frame_handle_done,
};

/* Ask for a frame callback with the next content update, as EGL with a swap
 * interval and Mesa's Vulkan FIFO without fifo-v1 do for every frame. */
static void commit_with_frame(struct client *client, int *done) {
	struct wl_callback *callback = wl_surface_frame(client->surface);
	wl_callback_add_listener(callback, &frame_listener, done);
	wl_surface_commit(client->surface);
}

/* Run both sides until the frame callback came or `timeout` passed */
static bool wait_frame(struct client *client, int *done, int64_t timeout) {
	int64_t end = now_nsec() + timeout;
	while (*done == 0 && now_nsec() < end) {
		pump(client);
		wl_event_loop_dispatch(server.loop, 1);
	}
	pump(client);
	return *done != 0;
}

static void test_hidden_frame_callbacks(void) {
	struct client client;
	client_connect(&client, 3);
	assert(client.shm);
	assert(wlr_surface_set_role(client.wlr_surface, &test_role, NULL, 0));

	// A workspace that is not shown
	struct wlr_scene_tree *workspace = wlr_scene_tree_create(&server.scene->tree);
	assert(workspace);
	wlr_scene_node_set_enabled(&workspace->node, false);
	assert(wlr_scene_surface_create(workspace, client.wlr_surface));
	// The surface is in a second scene with no output too, as labwc puts
	// every window in a capture scene of its own: still one display's pace
	struct wlr_scene *capture = wlr_scene_create();
	assert(capture);
	assert(wlr_scene_surface_create(&capture->tree, client.wlr_surface));

	// Not mapped yet: no callback
	int done = 0;
	commit_with_frame(&client, &done);
	assert(!wait_frame(&client, &done, 100 * MSEC));

	// Mapped on the hidden workspace: the callback (the one pending and the
	// next) comes although no output shows the surface
	struct wl_buffer *buffer = create_shm_buffer(&client, 64, 64);
	wl_surface_attach(client.surface, buffer, 0, 0);
	wl_surface_damage_buffer(client.surface, 0, 0, 64, 64);
	commit_with_frame(&client, &done);
	pump(&client);
	assert(client.wlr_surface->mapped);
	assert(wlr_surface_get_frame_pacing_output(client.wlr_surface) == NULL);
	assert(wait_frame(&client, &done, SEC));

	// A client that asks for one after each: a display's pace (60 Hz for a
	// surface no output has shown yet), neither faster nor stopped
	int64_t start = now_nsec();
	for (int i = 0; i < 20; i++) {
		done = 0;
		commit_with_frame(&client, &done);
		assert(wait_frame(&client, &done, SEC));
	}
	int64_t took = now_nsec() - start;
	assert(took >= 19 * 16 * MSEC);
	assert(took < 5 * SEC);

	// Shown: the callbacks come from the output's frames only
	wlr_scene_node_set_enabled(&workspace->node, true);
	pump(&client);
	assert(wlr_surface_get_frame_pacing_output(client.wlr_surface) == server.shown_output);
	done = 0;
	commit_with_frame(&client, &done);
	assert(!wait_frame(&client, &done, 100 * MSEC));
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	wlr_scene_output_send_frame_done(server.scene_output, &now);
	assert(wait_frame(&client, &done, 100 * MSEC));
	assert(done == 1);

	// Hidden (workspace switched away, minimized) while it waits for one:
	// it comes without an output frame
	done = 0;
	commit_with_frame(&client, &done);
	pump(&client);
	assert(done == 0);
	wlr_scene_node_set_enabled(&workspace->node, false);
	assert(wlr_surface_get_frame_pacing_output(client.wlr_surface) == NULL);
	assert(wait_frame(&client, &done, SEC));

	// Now at the pace of the 120 Hz output that showed it last
	start = now_nsec();
	for (int i = 0; i < 20; i++) {
		done = 0;
		commit_with_frame(&client, &done);
		assert(wait_frame(&client, &done, SEC));
	}
	took = now_nsec() - start;
	assert(took >= 19 * 8 * MSEC);
	assert(took < 5 * SEC);

	// No callback asked for: none sent, nothing woken
	done = 0;
	wl_surface_commit(client.surface);
	pump_for(&client, 50 * MSEC);
	assert(done == 0);

	wl_buffer_destroy(buffer);
	client_disconnect(&client);
	wlr_scene_node_destroy(&workspace->node);
	wlr_scene_node_destroy(&capture->tree.node);
}

int main(void) {
	server.display = wl_display_create();
	assert(server.display);
	server.loop = wl_display_get_event_loop(server.display);
	server.backend = wlr_headless_backend_create(server.loop);
	assert(server.backend);
	server.output = wlr_headless_add_output(server.backend, 640, 480);
	assert(server.output);

	server.renderer = wlr_pixman_renderer_create();
	assert(server.renderer);
	server.allocator = wlr_allocator_autocreate(server.backend, server.renderer);
	assert(server.allocator);
	struct wlr_compositor *compositor =
		wlr_compositor_create(server.display, 4, server.renderer);
	assert(compositor);
	assert(wlr_shm_create_with_renderer(server.display, 1, server.renderer));
	server.new_surface.notify = handle_new_surface;
	wl_signal_add(&compositor->events.new_surface, &server.new_surface);
	assert(wlr_subcompositor_create(server.display));
	assert(wlr_fifo_manager_v1_create(server.display, 1));
	server.commit_timing = wlr_commit_timing_manager_v1_create(server.display, 1);
	assert(server.commit_timing);
	assert(wlr_presentation_create(server.display, server.backend, 3));
	// A compositor calls this for every frame of an output, from the first
	// one on; it is also what makes the output's refresh cycle known.
	wlr_commit_timing_manager_v1_latch_output(server.commit_timing, server.output);

	test_release_time();
	test_fifo();
	test_fifo_queue();
	test_fifo_hidden();
	test_fifo_timeout();
	test_fifo_object();
	test_fifo_synchronized_subsurface();
	test_timing_hidden();
	test_timing_fixed_refresh();
	test_timing_fixed_refresh_timer();
	test_timing_variable_refresh();
	test_timing_far_future();
	test_timing_errors();
	test_mesa_fifo_with_timestamps();
	test_mesa_fifo_with_timestamps_hidden();
	test_presentation_refresh_kind();

	// The scene and its output, for the frame callbacks of hidden surfaces
	server.scene = wlr_scene_create();
	assert(server.scene);
	server.shown_output = wlr_headless_add_output(server.backend, 640, 480);
	assert(server.shown_output);
	assert(wlr_output_init_render(server.shown_output, server.allocator, server.renderer));
	struct wlr_output_state state;
	wlr_output_state_init(&state);
	wlr_output_state_set_enabled(&state, true);
	wlr_output_state_set_custom_mode(&state, 640, 480, 120000);
	assert(wlr_output_commit_state(server.shown_output, &state));
	wlr_output_state_finish(&state);
	assert(server.shown_output->refresh == 120000);
	server.scene_output = wlr_scene_output_create(server.scene, server.shown_output);
	assert(server.scene_output);
	test_hidden_frame_callbacks();
	wlr_scene_node_destroy(&server.scene->tree.node);

	wl_list_remove(&server.new_surface.link);
	wlr_backend_destroy(server.backend);
	wl_display_destroy(server.display);
	wlr_allocator_destroy(server.allocator);
	wlr_renderer_destroy(server.renderer);
	printf("frame timing: all tests passed\n");
	return 0;
}
