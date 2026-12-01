/*
 * This an unstable interface of wlroots. No guarantees are made regarding the
 * future consistency of this API.
 */
#ifndef WLR_USE_UNSTABLE
#error "Add -DWLR_USE_UNSTABLE to enable unstable wlroots features"
#endif

#ifndef WLR_TYPES_WLR_COMMIT_TIMING_V1_H
#define WLR_TYPES_WLR_COMMIT_TIMING_V1_H

#include <stdbool.h>
#include <stdint.h>
#include <wayland-server-core.h>

struct wlr_output;

/**
 * commit-timing-v1: a client can give a content update a target time. The
 * content update is presented as closely as possible to that time, but not
 * before it.
 *
 * A timed content update is held back until the frame it would be part of is
 * one that the output shows at or after the target time:
 *
 * - On an output with a fixed refresh rate this is the first refresh at or
 *   after the target time. The refresh cycle is taken from the output's
 *   present events.
 * - On an output with a variable refresh rate (and on one whose refresh cycle
 *   is not known) the content update is applied at the target time, and the
 *   compositor is expected to show it right away.
 * - A surface that is shown on no output gets its content updates applied at
 *   their target times.
 *
 * The compositor must call wlr_commit_timing_manager_v1_latch_output() at the
 * start of every frame of an output, before it reads the surfaces' contents.
 */
struct wlr_commit_timing_manager_v1 {
	struct wl_global *global;

	struct {
		struct wl_signal destroy;
	} events;

	struct {
		struct wl_event_loop *event_loop;
		int timer_fd;
		struct wl_event_source *timer;
		struct wl_list waiting; // surfaces with timed content updates
		struct wl_listener display_destroy;
	} WLR_PRIVATE;
};

struct wlr_commit_timing_manager_v1 *wlr_commit_timing_manager_v1_create(
	struct wl_display *display, uint32_t version);

/**
 * The compositor is about to latch the surfaces' contents for a frame of this
 * output: apply the timed content updates that this frame is on time for.
 */
void wlr_commit_timing_manager_v1_latch_output(
	struct wlr_commit_timing_manager_v1 *manager, struct wlr_output *output);

/**
 * What is known about the refresh cycle of the output that paces a surface.
 * Times are CLOCK_MONOTONIC nanoseconds.
 */
struct wlr_commit_timing_v1_clock {
	// Whether last_present and refresh are known
	bool valid;
	// Whether the output shows a frame as soon as it gets one
	bool variable;
	// When the output last showed a frame
	int64_t last_present;
	// The refresh interval; the shortest one if the output is variable
	int64_t refresh;
};

/**
 * When a content update with this target time may be applied, so that it is
 * shown as closely as possible to its target time but not before it. A time
 * that is not after `now` means it may be applied now. `clock` is NULL for a
 * surface that is shown on no output.
 *
 * This is the whole timing policy; it is public so that it can be tested.
 */
int64_t wlr_commit_timing_v1_release_time(
	const struct wlr_commit_timing_v1_clock *clock, int64_t target);

#endif
