#include <assert.h>
#include <stdlib.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>
#include <wlr/types/wlr_commit_timing_v1.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_output.h>
#include <wlr/util/addon.h>
#include <wlr/util/log.h>
#include "commit-timing-v1-protocol.h"

#define COMMIT_TIMING_MANAGER_VERSION 1

#define NSEC_PER_SEC 1000000000LL

// A content update is never held back for longer than this, whatever its
// target time: a client cannot pile up content updates (and their buffers)
// behind a target time that is far away.
#define COMMIT_TIMING_MAX_DELAY_NSEC NSEC_PER_SEC

// A timed content update that waits for its time
struct timed_commit {
	uint32_t seq; // lock on the cached surface state
	int64_t target;
	struct wl_list link; // commit_timer_surface.commits
};

// The state lives as long as the surface: the protocol keeps the timing
// constraints that were set through a wp_commit_timer_v1 after it is gone.
struct commit_timer_surface {
	struct wlr_commit_timing_manager_v1 *manager;
	struct wlr_surface *surface;
	struct wl_resource *resource; // NULL once the wp_commit_timer_v1 is destroyed
	struct wlr_addon addon;

	// The timestamp of the pending content update
	bool has_timestamp;
	int64_t timestamp;

	struct wl_list commits; // timed_commit.link, oldest first
	struct wl_list link; // wlr_commit_timing_manager_v1.waiting, while commits is not empty

	struct wl_listener client_commit;
	struct wl_listener manager_destroy;
};

// The refresh cycle of an output, from its present events
struct output_clock {
	struct wlr_output *output;
	struct wlr_addon addon; // wlr_output.addons, owned by the manager
	bool valid;
	bool vsync;
	int64_t last_present;
	int64_t refresh;

	struct wl_listener present;
	struct wl_listener manager_destroy;
};

static const struct wp_commit_timer_v1_interface timer_impl;
static const struct wp_commit_timing_manager_v1_interface manager_impl;

static int64_t timespec_to_nsec(const struct timespec *ts) {
	return (int64_t)ts->tv_sec * NSEC_PER_SEC + ts->tv_nsec;
}

static int64_t now_nsec(void) {
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return timespec_to_nsec(&now);
}

int64_t wlr_commit_timing_v1_release_time(
		const struct wlr_commit_timing_v1_clock *clock, int64_t target) {
	if (clock == NULL || !clock->valid || clock->refresh <= 0) {
		// Nothing is known about when frames are shown: go by the time alone
		return target;
	}

	if (clock->variable) {
		// The output shows a frame as soon as it gets one, but not sooner
		// than one (shortest) refresh interval after the last one. A frame
		// made before that moment is shown at it.
		if (target <= clock->last_present + clock->refresh) {
			return clock->last_present;
		}
		return target;
	}

	if (target <= clock->last_present) {
		return target;
	}

	// The refreshes of the output are at last_present + n * refresh. The
	// content update belongs to the first one at or after its target time, and
	// a frame is shown at the first refresh after it was made: the content
	// update may be applied once the refresh before its own has passed.
	int64_t n = (target - clock->last_present + clock->refresh - 1) / clock->refresh;
	int64_t elapsed = (n - 1) * clock->refresh;

	// The further the last present event lies back, the less exactly the
	// refresh before the content update's own is known (the refresh interval
	// is not exact). Applying the content update a moment too early could show
	// it a whole refresh early, so stay clear of that refresh by the possible
	// error: 50 ppm of the extrapolated time, at most a quarter of a refresh.
	int64_t margin = elapsed / 20000;
	if (margin > clock->refresh / 4) {
		margin = clock->refresh / 4;
	}

	return clock->last_present + elapsed + margin;
}

static void output_clock_destroy(struct output_clock *clock) {
	wl_list_remove(&clock->present.link);
	wl_list_remove(&clock->manager_destroy.link);
	wlr_addon_finish(&clock->addon);
	free(clock);
}

static void output_clock_addon_destroy(struct wlr_addon *addon) {
	struct output_clock *clock = wl_container_of(addon, clock, addon);
	output_clock_destroy(clock);
}

static const struct wlr_addon_interface output_clock_addon_impl = {
	.name = "wlr_commit_timing_v1_output_clock",
	.destroy = output_clock_addon_destroy,
};

static void output_clock_handle_present(struct wl_listener *listener, void *data) {
	struct output_clock *clock = wl_container_of(listener, clock, present);
	const struct wlr_output_event_present *event = data;
	if (!event->presented) {
		return;
	}
	clock->valid = true;
	clock->vsync = event->flags & WLR_OUTPUT_PRESENT_VSYNC;
	clock->last_present = timespec_to_nsec(&event->when);
	clock->refresh = event->refresh;
}

static void output_clock_handle_manager_destroy(struct wl_listener *listener, void *data) {
	struct output_clock *clock = wl_container_of(listener, clock, manager_destroy);
	output_clock_destroy(clock);
}

static struct output_clock *output_clock_get(
		struct wlr_commit_timing_manager_v1 *manager, struct wlr_output *output) {
	struct wlr_addon *addon =
		wlr_addon_find(&output->addons, manager, &output_clock_addon_impl);
	if (addon != NULL) {
		struct output_clock *clock = wl_container_of(addon, clock, addon);
		return clock;
	}

	struct output_clock *clock = calloc(1, sizeof(*clock));
	if (clock == NULL) {
		return NULL;
	}
	clock->output = output;
	wlr_addon_init(&clock->addon, &output->addons, manager, &output_clock_addon_impl);
	clock->present.notify = output_clock_handle_present;
	wl_signal_add(&output->events.present, &clock->present);
	clock->manager_destroy.notify = output_clock_handle_manager_destroy;
	wl_signal_add(&manager->events.destroy, &clock->manager_destroy);
	return clock;
}

// Returns NULL if the wl_surface was destroyed
static struct commit_timer_surface *timer_surface_from_resource(
		struct wl_resource *resource) {
	assert(wl_resource_instance_of(resource, &wp_commit_timer_v1_interface,
		&timer_impl));
	return wl_resource_get_user_data(resource);
}

/**
 * When a content update of this surface with this target time may be applied.
 */
static int64_t timer_surface_release_time(struct commit_timer_surface *timer,
		int64_t target) {
	struct wlr_output *output = wlr_surface_get_frame_pacing_output(timer->surface);
	if (output == NULL) {
		return wlr_commit_timing_v1_release_time(NULL, target);
	}

	struct wlr_commit_timing_v1_clock clock = {0};
	struct output_clock *output_clock = output_clock_get(timer->manager, output);
	if (output_clock != NULL) {
		clock = (struct wlr_commit_timing_v1_clock){
			.valid = output_clock->valid,
			// A tearing page flip is shown at once as well
			.variable = !output_clock->vsync ||
				output->adaptive_sync_status == WLR_OUTPUT_ADAPTIVE_SYNC_ENABLED,
			.last_present = output_clock->last_present,
			.refresh = output_clock->refresh,
		};
	}
	return wlr_commit_timing_v1_release_time(&clock, target);
}

/**
 * Apply the content updates of this surface whose time has come. They are in
 * the order the client made them, and a content update never overtakes an
 * earlier one, so the first one that still has to wait ends the search.
 */
static void timer_surface_release(struct commit_timer_surface *timer, int64_t now) {
	while (!wl_list_empty(&timer->commits)) {
		struct timed_commit *commit =
			wl_container_of(timer->commits.next, commit, link);
		if (timer_surface_release_time(timer, commit->target) > now) {
			break;
		}
		uint32_t seq = commit->seq;
		wl_list_remove(&commit->link);
		free(commit);
		if (wl_list_empty(&timer->commits)) {
			wl_list_remove(&timer->link);
			wl_list_init(&timer->link);
		}
		wlr_surface_unlock_cached(timer->surface, seq);
	}
}

/**
 * Arm the timer for the moment the next content update may be applied.
 */
static void manager_update_timer(struct wlr_commit_timing_manager_v1 *manager) {
	bool armed = false;
	int64_t earliest = 0;
	struct commit_timer_surface *timer;
	wl_list_for_each(timer, &manager->waiting, link) {
		struct timed_commit *commit =
			wl_container_of(timer->commits.next, commit, link);
		int64_t release = timer_surface_release_time(timer, commit->target);
		if (!armed || release < earliest) {
			earliest = release;
			armed = true;
		}
	}

	struct itimerspec spec = {0};
	if (armed) {
		// A time in the past makes the timer fire at once; zero would disarm it
		if (earliest < 1) {
			earliest = 1;
		}
		spec.it_value.tv_sec = earliest / NSEC_PER_SEC;
		spec.it_value.tv_nsec = earliest % NSEC_PER_SEC;
	}
	if (timerfd_settime(manager->timer_fd, TFD_TIMER_ABSTIME, &spec, NULL) != 0) {
		wlr_log_errno(WLR_ERROR, "timerfd_settime() failed");
	}
}

static int manager_handle_timer(int fd, uint32_t mask, void *data) {
	struct wlr_commit_timing_manager_v1 *manager = data;

	uint64_t expirations;
	if (read(fd, &expirations, sizeof(expirations)) < 0) {
		// Not expired after all (the timer was set again in the meantime)
	}

	int64_t now = now_nsec();
	struct commit_timer_surface *timer, *tmp;
	wl_list_for_each_safe(timer, tmp, &manager->waiting, link) {
		timer_surface_release(timer, now);
	}
	manager_update_timer(manager);
	return 0;
}

void wlr_commit_timing_manager_v1_latch_output(
		struct wlr_commit_timing_manager_v1 *manager, struct wlr_output *output) {
	// Follow the output's refresh cycle from its first frame on, so that it is
	// known by the time a client sends its first timed content update.
	output_clock_get(manager, output);

	if (wl_list_empty(&manager->waiting)) {
		return;
	}

	int64_t now = now_nsec();
	struct commit_timer_surface *timer, *tmp;
	wl_list_for_each_safe(timer, tmp, &manager->waiting, link) {
		if (wlr_surface_get_frame_pacing_output(timer->surface) == output) {
			timer_surface_release(timer, now);
		}
	}
	manager_update_timer(manager);
}

static void timer_surface_handle_client_commit(struct wl_listener *listener,
		void *data) {
	struct commit_timer_surface *timer =
		wl_container_of(listener, timer, client_commit);
	struct wlr_surface *surface = timer->surface;

	if (!timer->has_timestamp) {
		return;
	}
	timer->has_timestamp = false;

	// A synchronized subsurface is applied together with its parent, a time
	// of its own has no meaning.
	if (wlr_surface_is_synchronized(surface)) {
		return;
	}

	int64_t now = now_nsec();
	int64_t target = timer->timestamp;
	if (target > now + COMMIT_TIMING_MAX_DELAY_NSEC) {
		target = now + COMMIT_TIMING_MAX_DELAY_NSEC;
	}
	if (timer_surface_release_time(timer, target) <= now) {
		return;
	}

	struct timed_commit *commit = calloc(1, sizeof(*commit));
	if (commit == NULL) {
		wl_resource_post_no_memory(surface->resource);
		return;
	}
	commit->target = target;
	commit->seq = wlr_surface_lock_pending(surface);
	if (wl_list_empty(&timer->commits)) {
		wl_list_remove(&timer->link);
		wl_list_insert(timer->manager->waiting.prev, &timer->link);
	}
	wl_list_insert(timer->commits.prev, &commit->link);
	manager_update_timer(timer->manager);
}

static void timer_surface_destroy(struct commit_timer_surface *timer) {
	struct timed_commit *commit, *tmp;
	wl_list_for_each_safe(commit, tmp, &timer->commits, link) {
		// The surface (or the compositor) is going away: there is nothing
		// left to unlock.
		wl_list_remove(&commit->link);
		free(commit);
	}
	wl_list_remove(&timer->link);
	wl_list_remove(&timer->client_commit.link);
	wl_list_remove(&timer->manager_destroy.link);
	wlr_addon_finish(&timer->addon);
	if (timer->resource != NULL) {
		wl_resource_set_user_data(timer->resource, NULL);
	}
	free(timer);
}

static void timer_surface_handle_manager_destroy(struct wl_listener *listener,
		void *data) {
	struct commit_timer_surface *timer =
		wl_container_of(listener, timer, manager_destroy);
	timer_surface_destroy(timer);
}

static void surface_addon_destroy(struct wlr_addon *addon) {
	struct commit_timer_surface *timer = wl_container_of(addon, timer, addon);
	timer_surface_destroy(timer);
}

static const struct wlr_addon_interface surface_addon_impl = {
	.name = "wp_commit_timer_v1",
	.destroy = surface_addon_destroy,
};

static struct commit_timer_surface *timer_surface_from_surface(
		struct wlr_surface *surface) {
	struct wlr_addon *addon =
		wlr_addon_find(&surface->addons, NULL, &surface_addon_impl);
	if (addon == NULL) {
		return NULL;
	}
	struct commit_timer_surface *timer = wl_container_of(addon, timer, addon);
	return timer;
}

static void timer_handle_set_timestamp(struct wl_client *client,
		struct wl_resource *resource, uint32_t tv_sec_hi, uint32_t tv_sec_lo,
		uint32_t tv_nsec) {
	struct commit_timer_surface *timer = timer_surface_from_resource(resource);
	if (timer == NULL) {
		wl_resource_post_error(resource,
			WP_COMMIT_TIMER_V1_ERROR_SURFACE_DESTROYED,
			"The wl_surface object has been destroyed");
		return;
	}
	if (tv_nsec >= NSEC_PER_SEC) {
		wl_resource_post_error(resource,
			WP_COMMIT_TIMER_V1_ERROR_INVALID_TIMESTAMP,
			"tv_nsec is not less than one second");
		return;
	}
	if (timer->has_timestamp) {
		wl_resource_post_error(resource,
			WP_COMMIT_TIMER_V1_ERROR_TIMESTAMP_EXISTS,
			"The content update already has a timestamp");
		return;
	}

	uint64_t tv_sec = (uint64_t)tv_sec_hi << 32 | tv_sec_lo;
	timer->has_timestamp = true;
	if (tv_sec >= (uint64_t)(INT64_MAX / NSEC_PER_SEC)) {
		timer->timestamp = INT64_MAX;
	} else {
		timer->timestamp = (int64_t)tv_sec * NSEC_PER_SEC + tv_nsec;
	}
}

static void timer_handle_destroy(struct wl_client *client,
		struct wl_resource *resource) {
	wl_resource_destroy(resource);
}

static const struct wp_commit_timer_v1_interface timer_impl = {
	.set_timestamp = timer_handle_set_timestamp,
	.destroy = timer_handle_destroy,
};

static void timer_handle_resource_destroy(struct wl_resource *resource) {
	struct commit_timer_surface *timer = timer_surface_from_resource(resource);
	if (timer != NULL) {
		// "Existing timing constraints are not affected by the destruction."
		timer->resource = NULL;
	}
}

static struct wlr_commit_timing_manager_v1 *manager_from_resource(
		struct wl_resource *resource) {
	assert(wl_resource_instance_of(resource,
		&wp_commit_timing_manager_v1_interface, &manager_impl));
	return wl_resource_get_user_data(resource);
}

static void manager_handle_destroy(struct wl_client *client,
		struct wl_resource *resource) {
	wl_resource_destroy(resource);
}

static void manager_handle_get_timer(struct wl_client *client,
		struct wl_resource *manager_resource, uint32_t id,
		struct wl_resource *surface_resource) {
	struct wlr_commit_timing_manager_v1 *manager =
		manager_from_resource(manager_resource);
	struct wlr_surface *surface = wlr_surface_from_resource(surface_resource);

	struct commit_timer_surface *timer = timer_surface_from_surface(surface);
	if (timer != NULL && timer->resource != NULL) {
		wl_resource_post_error(manager_resource,
			WP_COMMIT_TIMING_MANAGER_V1_ERROR_COMMIT_TIMER_EXISTS,
			"A wp_commit_timer_v1 object already exists for this surface");
		return;
	}

	uint32_t version = wl_resource_get_version(manager_resource);
	struct wl_resource *resource =
		wl_resource_create(client, &wp_commit_timer_v1_interface, version, id);
	if (resource == NULL) {
		wl_resource_post_no_memory(manager_resource);
		return;
	}
	wl_resource_set_implementation(resource, &timer_impl, NULL,
		timer_handle_resource_destroy);

	if (timer == NULL) {
		timer = calloc(1, sizeof(*timer));
		if (timer == NULL) {
			wl_resource_post_no_memory(manager_resource);
			return;
		}
		timer->manager = manager;
		timer->surface = surface;
		wl_list_init(&timer->commits);
		wl_list_init(&timer->link);
		wlr_addon_init(&timer->addon, &surface->addons, NULL, &surface_addon_impl);

		timer->client_commit.notify = timer_surface_handle_client_commit;
		wl_signal_add(&surface->events.client_commit, &timer->client_commit);
		timer->manager_destroy.notify = timer_surface_handle_manager_destroy;
		wl_signal_add(&manager->events.destroy, &timer->manager_destroy);
	}

	timer->resource = resource;
	wl_resource_set_user_data(resource, timer);
}

static const struct wp_commit_timing_manager_v1_interface manager_impl = {
	.destroy = manager_handle_destroy,
	.get_timer = manager_handle_get_timer,
};

static void manager_bind(struct wl_client *client, void *data,
		uint32_t version, uint32_t id) {
	struct wlr_commit_timing_manager_v1 *manager = data;

	struct wl_resource *resource = wl_resource_create(client,
		&wp_commit_timing_manager_v1_interface, version, id);
	if (resource == NULL) {
		wl_client_post_no_memory(client);
		return;
	}
	wl_resource_set_implementation(resource, &manager_impl, manager, NULL);
}

static void manager_handle_display_destroy(struct wl_listener *listener, void *data) {
	struct wlr_commit_timing_manager_v1 *manager =
		wl_container_of(listener, manager, display_destroy);
	// Frees the surfaces' and the outputs' state
	wl_signal_emit_mutable(&manager->events.destroy, NULL);
	assert(wl_list_empty(&manager->events.destroy.listener_list));
	assert(wl_list_empty(&manager->waiting));

	wl_event_source_remove(manager->timer);
	close(manager->timer_fd);
	wl_global_destroy(manager->global);
	wl_list_remove(&manager->display_destroy.link);
	free(manager);
}

struct wlr_commit_timing_manager_v1 *wlr_commit_timing_manager_v1_create(
		struct wl_display *display, uint32_t version) {
	assert(version <= COMMIT_TIMING_MANAGER_VERSION);

	struct wlr_commit_timing_manager_v1 *manager = calloc(1, sizeof(*manager));
	if (manager == NULL) {
		return NULL;
	}
	wl_list_init(&manager->waiting);
	wl_signal_init(&manager->events.destroy);
	manager->event_loop = wl_display_get_event_loop(display);

	// wl_event_loop timers count in milliseconds, which is too coarse here:
	// at 240 Hz a refresh takes four of them.
	manager->timer_fd = timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC | TFD_NONBLOCK);
	if (manager->timer_fd < 0) {
		wlr_log_errno(WLR_ERROR, "timerfd_create() failed");
		free(manager);
		return NULL;
	}
	manager->timer = wl_event_loop_add_fd(manager->event_loop, manager->timer_fd,
		WL_EVENT_READABLE, manager_handle_timer, manager);
	if (manager->timer == NULL) {
		close(manager->timer_fd);
		free(manager);
		return NULL;
	}

	manager->global = wl_global_create(display,
		&wp_commit_timing_manager_v1_interface, version, manager, manager_bind);
	if (manager->global == NULL) {
		wl_event_source_remove(manager->timer);
		close(manager->timer_fd);
		free(manager);
		return NULL;
	}

	manager->display_destroy.notify = manager_handle_display_destroy;
	wl_display_add_destroy_listener(display, &manager->display_destroy);

	return manager;
}
