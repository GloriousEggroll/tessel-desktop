/*
 * This an unstable interface of wlroots. No guarantees are made regarding the
 * future consistency of this API.
 */
#ifndef WLR_USE_UNSTABLE
#error "Add -DWLR_USE_UNSTABLE to enable unstable wlroots features"
#endif

#ifndef WLR_TYPES_WLR_FIFO_V1_H
#define WLR_TYPES_WLR_FIFO_V1_H

#include <wayland-server-core.h>

struct wlr_surface;

/**
 * fifo-v1: a client can make a content update wait until the previous one has
 * been through a refresh cycle of the output ("FIFO" presentation without
 * frame callbacks).
 *
 * A content update with wp_fifo_v1.wait_barrier is held back while the
 * surface's barrier is set. A content update with wp_fifo_v1.set_barrier sets
 * the barrier when it is applied. The compositor clears it after the next
 * latching deadline of the output that paces the surface, by calling
 * wlr_fifo_v1_surface_clear_barrier(); wlr_scene does this for the surfaces
 * it shows.
 *
 * The barrier of a surface that is shown on no output is cleared by a timer,
 * at the pace of the output that showed it last, and a barrier that nobody
 * clears is dropped after a short while: clients always make progress.
 */
struct wlr_fifo_manager_v1 {
	struct wl_global *global;

	struct {
		struct wl_signal destroy;
	} events;

	struct {
		struct wl_listener display_destroy;
	} WLR_PRIVATE;
};

struct wlr_fifo_manager_v1 *wlr_fifo_manager_v1_create(
	struct wl_display *display, uint32_t version);

/**
 * The output that paces this surface has passed a latching deadline: clear
 * the surface's barrier, if it has one.
 *
 * The content updates that waited for the barrier are applied from an idle
 * callback of the event loop, never from inside this call, so it may be
 * called while iterating over surfaces.
 */
void wlr_fifo_v1_surface_clear_barrier(struct wlr_surface *surface);

/**
 * Whether the barrier of this surface is set.
 */
bool wlr_fifo_v1_surface_has_barrier(struct wlr_surface *surface);

#endif
