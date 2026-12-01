#include <assert.h>
#include <stdlib.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_fifo_v1.h>
#include <wlr/types/wlr_output.h>
#include <wlr/util/addon.h>
#include "fifo-v1-protocol.h"

#define FIFO_MANAGER_VERSION 1

// A barrier is normally cleared within one refresh cycle. One that is still
// set after this long belongs to an output that produces no frames (session
// switched away, output being reconfigured): drop it, clients must not hang.
#define FIFO_BARRIER_TIMEOUT_MSEC 100

// The barrier of a surface that no output shows is cleared by a timer, after
// one refresh interval of the output that showed it last. This is the
// interval for a surface that has never been shown (60 Hz).
#define FIFO_HIDDEN_INTERVAL_MSEC 17

struct fifo_surface_state {
	bool set_barrier;
	bool wait_barrier;
};

// A content update that waits for the barrier
struct fifo_commit {
	uint32_t seq; // lock on the cached surface state
	struct wl_list link; // fifo_surface.waiting
};

// The state lives as long as the surface: the protocol keeps the surface
// state that was set through a wp_fifo_v1 object after that object is gone.
struct fifo_surface {
	struct wlr_surface *surface;
	struct wl_resource *resource; // NULL once the wp_fifo_v1 is destroyed
	struct wl_event_loop *event_loop;

	struct wlr_addon addon;
	struct wlr_surface_synced synced;
	struct fifo_surface_state pending, current;

	bool barrier;
	struct wl_list waiting; // fifo_commit.link, oldest first
	struct wl_event_source *timeout;
	struct wl_event_source *idle_release;

	struct wl_listener client_commit;
	struct wl_listener commit;
};

static const struct wp_fifo_v1_interface fifo_impl;
static const struct wp_fifo_manager_v1_interface manager_impl;

// Returns NULL if the wl_surface was destroyed
static struct fifo_surface *fifo_surface_from_resource(struct wl_resource *resource) {
	assert(wl_resource_instance_of(resource, &wp_fifo_v1_interface, &fifo_impl));
	return wl_resource_get_user_data(resource);
}

/**
 * Apply the content updates that no longer have anything to wait for. A
 * waiting content update is released once the barrier is clear and every
 * earlier content update of the surface has been applied: an earlier one may
 * set the barrier again.
 *
 * Releasing a content update can apply it, which runs fifo_surface_handle_commit()
 * and so this function again. That nested call sees the list without the
 * entry being released.
 */
static void fifo_surface_release(struct fifo_surface *fifo) {
	while (!fifo->barrier && !wl_list_empty(&fifo->waiting)) {
		struct fifo_commit *commit =
			wl_container_of(fifo->waiting.next, commit, link);
		if (commit->seq != fifo->surface->current.seq + 1) {
			break;
		}
		uint32_t seq = commit->seq;
		wl_list_remove(&commit->link);
		free(commit);
		wlr_surface_unlock_cached(fifo->surface, seq);
	}
}

static void fifo_surface_cancel_idle_release(struct fifo_surface *fifo) {
	if (fifo->idle_release != NULL) {
		wl_event_source_remove(fifo->idle_release);
		fifo->idle_release = NULL;
	}
}

static void fifo_surface_handle_idle_release(void *data) {
	struct fifo_surface *fifo = data;
	fifo->idle_release = NULL;
	fifo_surface_release(fifo);
}

static void fifo_surface_clear_barrier(struct fifo_surface *fifo) {
	if (!fifo->barrier) {
		return;
	}
	fifo->barrier = false;
	wl_event_source_timer_update(fifo->timeout, 0);
	if (!wl_list_empty(&fifo->waiting) && fifo->idle_release == NULL) {
		fifo->idle_release = wl_event_loop_add_idle(fifo->event_loop,
			fifo_surface_handle_idle_release, fifo);
	}
}

static int fifo_surface_handle_timeout(void *data) {
	struct fifo_surface *fifo = data;
	fifo_surface_clear_barrier(fifo);
	return 0;
}

static void fifo_surface_handle_client_commit(struct wl_listener *listener, void *data) {
	struct fifo_surface *fifo = wl_container_of(listener, fifo, client_commit);
	struct wlr_surface *surface = fifo->surface;

	if (!fifo->pending.wait_barrier) {
		return;
	}
	// "The constraint must be ignored if the surface is a subsurface in
	// synchronized mode."
	if (wlr_surface_is_synchronized(surface)) {
		return;
	}
	// Nothing to wait for: the barrier is clear and no earlier content update
	// is queued that could set it.
	if (!fifo->barrier && wl_list_empty(&surface->cached)) {
		return;
	}

	struct fifo_commit *commit = calloc(1, sizeof(*commit));
	if (commit == NULL) {
		wl_resource_post_no_memory(surface->resource);
		return;
	}
	commit->seq = wlr_surface_lock_pending(surface);
	wl_list_insert(fifo->waiting.prev, &commit->link);
}

/**
 * How long the barrier of a surface that no output shows stays: as long as
 * a refresh of the fastest output that showed it took.
 */
static int fifo_surface_hidden_interval(struct fifo_surface *fifo) {
	int32_t refresh = 0; // mHz
	struct wlr_surface_output *surface_output;
	wl_list_for_each(surface_output, &fifo->surface->current_outputs, link) {
		if (surface_output->output->refresh > refresh) {
			refresh = surface_output->output->refresh;
		}
	}
	if (refresh <= 0) {
		return FIFO_HIDDEN_INTERVAL_MSEC;
	}
	int msec = (1000000 + refresh - 1) / refresh;
	return msec < 1 ? 1 : msec;
}

static void fifo_surface_handle_commit(struct wl_listener *listener, void *data) {
	struct fifo_surface *fifo = wl_container_of(listener, fifo, commit);

	if (fifo->current.set_barrier) {
		fifo->current.set_barrier = false;
		fifo->barrier = true;
		fifo_surface_cancel_idle_release(fifo);

		struct wlr_output *output =
			wlr_surface_get_frame_pacing_output(fifo->surface);
		if (output != NULL) {
			wl_event_source_timer_update(fifo->timeout, FIFO_BARRIER_TIMEOUT_MSEC);
			// The barrier is cleared after the output's next frame, make sure
			// there is one even if this content update damaged nothing.
			wlr_output_schedule_frame(output);
		} else {
			// "If the surface is not being updated by the compositor
			// (off-screen, occluded) the compositor may ignore the
			// constraint." No refresh cycle will clear this barrier. Keeping
			// the client at the pace it had when it was shown costs nothing,
			// while ignoring the constraint lets a client that has no other
			// throttle render as fast as it can for nobody to see.
			wl_event_source_timer_update(fifo->timeout,
				fifo_surface_hidden_interval(fifo));
		}
	}

	// This content update is applied: the next one may be ready now.
	fifo_surface_release(fifo);
}

static void fifo_surface_destroy(struct fifo_surface *fifo) {
	struct fifo_commit *commit, *tmp;
	wl_list_for_each_safe(commit, tmp, &fifo->waiting, link) {
		// The surface is going away together with its cached states: there is
		// nothing left to unlock.
		wl_list_remove(&commit->link);
		free(commit);
	}
	fifo_surface_cancel_idle_release(fifo);
	wl_event_source_remove(fifo->timeout);
	wl_list_remove(&fifo->client_commit.link);
	wl_list_remove(&fifo->commit.link);
	wlr_addon_finish(&fifo->addon);
	wlr_surface_synced_finish(&fifo->synced);
	if (fifo->resource != NULL) {
		wl_resource_set_user_data(fifo->resource, NULL);
	}
	free(fifo);
}

static void surface_synced_move_state(void *_dst, void *_src) {
	struct fifo_surface_state *dst = _dst, *src = _src;
	*dst = *src;
	// Both requests apply to one content update only
	*src = (struct fifo_surface_state){0};
}

static const struct wlr_surface_synced_impl surface_synced_impl = {
	.state_size = sizeof(struct fifo_surface_state),
	.move_state = surface_synced_move_state,
};

static void surface_addon_destroy(struct wlr_addon *addon) {
	struct fifo_surface *fifo = wl_container_of(addon, fifo, addon);
	fifo_surface_destroy(fifo);
}

static const struct wlr_addon_interface surface_addon_impl = {
	.name = "wp_fifo_v1",
	.destroy = surface_addon_destroy,
};

static struct fifo_surface *fifo_surface_from_surface(struct wlr_surface *surface) {
	struct wlr_addon *addon =
		wlr_addon_find(&surface->addons, NULL, &surface_addon_impl);
	if (addon == NULL) {
		return NULL;
	}
	struct fifo_surface *fifo = wl_container_of(addon, fifo, addon);
	return fifo;
}

static void fifo_handle_set_barrier(struct wl_client *client,
		struct wl_resource *resource) {
	struct fifo_surface *fifo = fifo_surface_from_resource(resource);
	if (fifo == NULL) {
		wl_resource_post_error(resource, WP_FIFO_V1_ERROR_SURFACE_DESTROYED,
			"The wl_surface object has been destroyed");
		return;
	}
	fifo->pending.set_barrier = true;
}

static void fifo_handle_wait_barrier(struct wl_client *client,
		struct wl_resource *resource) {
	struct fifo_surface *fifo = fifo_surface_from_resource(resource);
	if (fifo == NULL) {
		wl_resource_post_error(resource, WP_FIFO_V1_ERROR_SURFACE_DESTROYED,
			"The wl_surface object has been destroyed");
		return;
	}
	fifo->pending.wait_barrier = true;
}

static void fifo_handle_destroy(struct wl_client *client,
		struct wl_resource *resource) {
	wl_resource_destroy(resource);
}

static const struct wp_fifo_v1_interface fifo_impl = {
	.set_barrier = fifo_handle_set_barrier,
	.wait_barrier = fifo_handle_wait_barrier,
	.destroy = fifo_handle_destroy,
};

static void fifo_handle_resource_destroy(struct wl_resource *resource) {
	struct fifo_surface *fifo = fifo_surface_from_resource(resource);
	if (fifo != NULL) {
		// "Surface state changes previously made by this protocol are
		// unaffected by this object's destruction."
		fifo->resource = NULL;
	}
}

static void manager_handle_destroy(struct wl_client *client,
		struct wl_resource *resource) {
	wl_resource_destroy(resource);
}

static void manager_handle_get_fifo(struct wl_client *client,
		struct wl_resource *manager_resource, uint32_t id,
		struct wl_resource *surface_resource) {
	struct wlr_surface *surface = wlr_surface_from_resource(surface_resource);

	struct fifo_surface *fifo = fifo_surface_from_surface(surface);
	if (fifo != NULL && fifo->resource != NULL) {
		wl_resource_post_error(manager_resource,
			WP_FIFO_MANAGER_V1_ERROR_ALREADY_EXISTS,
			"A wp_fifo_v1 object already exists for this surface");
		return;
	}

	uint32_t version = wl_resource_get_version(manager_resource);
	struct wl_resource *resource =
		wl_resource_create(client, &wp_fifo_v1_interface, version, id);
	if (resource == NULL) {
		wl_resource_post_no_memory(manager_resource);
		return;
	}
	wl_resource_set_implementation(resource, &fifo_impl, NULL,
		fifo_handle_resource_destroy);

	if (fifo == NULL) {
		fifo = calloc(1, sizeof(*fifo));
		if (fifo == NULL) {
			wl_resource_post_no_memory(manager_resource);
			return;
		}
		fifo->surface = surface;
		fifo->event_loop = wl_display_get_event_loop(wl_client_get_display(client));
		wl_list_init(&fifo->waiting);

		fifo->timeout = wl_event_loop_add_timer(fifo->event_loop,
			fifo_surface_handle_timeout, fifo);
		if (fifo->timeout == NULL) {
			free(fifo);
			wl_resource_post_no_memory(manager_resource);
			return;
		}
		if (!wlr_surface_synced_init(&fifo->synced, surface,
				&surface_synced_impl, &fifo->pending, &fifo->current)) {
			wl_event_source_remove(fifo->timeout);
			free(fifo);
			wl_resource_post_no_memory(manager_resource);
			return;
		}
		wlr_addon_init(&fifo->addon, &surface->addons, NULL, &surface_addon_impl);

		fifo->client_commit.notify = fifo_surface_handle_client_commit;
		wl_signal_add(&surface->events.client_commit, &fifo->client_commit);
		fifo->commit.notify = fifo_surface_handle_commit;
		wl_signal_add(&surface->events.commit, &fifo->commit);
	}

	fifo->resource = resource;
	wl_resource_set_user_data(resource, fifo);
}

static const struct wp_fifo_manager_v1_interface manager_impl = {
	.destroy = manager_handle_destroy,
	.get_fifo = manager_handle_get_fifo,
};

static void manager_bind(struct wl_client *client, void *data,
		uint32_t version, uint32_t id) {
	struct wlr_fifo_manager_v1 *manager = data;

	struct wl_resource *resource = wl_resource_create(client,
		&wp_fifo_manager_v1_interface, version, id);
	if (resource == NULL) {
		wl_client_post_no_memory(client);
		return;
	}
	wl_resource_set_implementation(resource, &manager_impl, manager, NULL);
}

static void manager_handle_display_destroy(struct wl_listener *listener, void *data) {
	struct wlr_fifo_manager_v1 *manager =
		wl_container_of(listener, manager, display_destroy);
	wl_signal_emit_mutable(&manager->events.destroy, NULL);
	assert(wl_list_empty(&manager->events.destroy.listener_list));
	wl_global_destroy(manager->global);
	wl_list_remove(&manager->display_destroy.link);
	free(manager);
}

struct wlr_fifo_manager_v1 *wlr_fifo_manager_v1_create(
		struct wl_display *display, uint32_t version) {
	assert(version <= FIFO_MANAGER_VERSION);

	struct wlr_fifo_manager_v1 *manager = calloc(1, sizeof(*manager));
	if (manager == NULL) {
		return NULL;
	}

	manager->global = wl_global_create(display, &wp_fifo_manager_v1_interface,
		version, manager, manager_bind);
	if (manager->global == NULL) {
		free(manager);
		return NULL;
	}

	wl_signal_init(&manager->events.destroy);

	manager->display_destroy.notify = manager_handle_display_destroy;
	wl_display_add_destroy_listener(display, &manager->display_destroy);

	return manager;
}

void wlr_fifo_v1_surface_clear_barrier(struct wlr_surface *surface) {
	struct fifo_surface *fifo = fifo_surface_from_surface(surface);
	if (fifo != NULL) {
		fifo_surface_clear_barrier(fifo);
	}
}

bool wlr_fifo_v1_surface_has_barrier(struct wlr_surface *surface) {
	struct fifo_surface *fifo = fifo_surface_from_surface(surface);
	return fifo != NULL && fifo->barrier;
}
