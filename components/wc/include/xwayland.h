/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_XWAYLAND_H
#define LABWC_XWAYLAND_H
#include "config.h"

#if HAVE_XWAYLAND
#include "view.h"

struct wlr_compositor;
struct wlr_output;
struct wlr_output_layout;

struct xwayland_unmanaged {
	struct wlr_xwayland_surface *xwayland_surface;
	struct wlr_scene_node *node;
	struct wl_list link;

	struct mappable mappable;

	struct wl_listener associate;
	struct wl_listener dissociate;
	struct wl_listener grab_focus;
	struct wl_listener request_activate;
	struct wl_listener request_configure;
/*	struct wl_listener request_fullscreen; */
	struct wl_listener set_geometry;
	struct wl_listener destroy;
	struct wl_listener set_override_redirect;

	/*
	 * True if the surface has performed a keyboard grab. labwc
	 * honors keyboard grabs and will give the surface focus when
	 * it's mapped (which may occur slightly later) and on top.
	 */
	bool ever_grabbed_focus;
};

struct xwayland_view {
	struct view base;
	struct wlr_xwayland_surface *xwayland_surface;
	bool focused_before_map;
	bool initial_geometry_set;

	/* Last tiled client placement request, consumed when entering fullscreen.
	 * Store coordinates rather than an output pointer to survive hot-unplug.
	 * A changed source output invalidates the request (e.g. a user move).
	 */
	struct wlr_box fullscreen_request_geometry;
	uint64_t fullscreen_request_from_output;

	/* The last configure request, in X11 units (XWayland native scaling) */
	struct wlr_box x_requested;

	/*
	 * A configure with a new size that the window has not shown yet
	 * (interactive resize pacing, issue #131; see view_resize_paced()):
	 * the size in X11 units, whether a commit of that size came, whether
	 * a _NET_WM_SYNC_REQUEST for it is unanswered, and a timeout.
	 */
	struct {
		bool in_flight;
		int width, height;
		bool committed;
		bool sync_waiting;
		struct wl_event_source *timeout;
	} configure;

	/* Events unique to XWayland views */
	struct wl_listener associate;
	struct wl_listener dissociate;
	struct wl_listener request_above;
	struct wl_listener request_activate;
	struct wl_listener request_close;
	struct wl_listener request_configure;
	struct wl_listener set_class;
	struct wl_listener set_decorations;
	struct wl_listener set_override_redirect;
	struct wl_listener set_strut_partial;
	struct wl_listener set_window_type;
	struct wl_listener set_icon;
	struct wl_listener focus_in;
	struct wl_listener sync_done;

	/* Not (yet) implemented */
/*	struct wl_listener set_role; */
/*	struct wl_listener set_hints; */

	/* Events coming in from the view itself */
	struct {
		struct wl_listener always_on_top;
	} on_view;

};

void xwayland_unmanaged_create(struct wlr_xwayland_surface *xsurface, bool mapped);

void xwayland_view_create(struct wlr_xwayland_surface *xsurface, bool mapped);

void xwayland_server_init(struct wlr_compositor *compositor);
void xwayland_server_finish(void);

void xwayland_adjust_usable_area(struct view *view,
	struct wlr_output_layout *layout, struct wlr_output *output,
	struct wlr_box *usable);

void xwayland_update_workarea(void);

/*
 * XWayland native scaling (rc.xml <core><xwaylandNativeScaling>): X11
 * coordinates are layout coordinates times xwayland_scale(), the largest
 * scale of the usable outputs (1 when the option is off). X11 programs see
 * outputs in their pixel sizes and draw in native pixels; their surfaces are
 * shown at 1/scale (wlr_surface.content_scale).
 */
double xwayland_scale(void);
int xwayland_to_x(int layout_value);
int xwayland_from_x(int x_value);
/* Recompute the scale; applies a change to Xwayland, its windows and Xft.dpi. */
void xwayland_update_scale(void);

void xwayland_flush(void);

#endif /* HAVE_XWAYLAND */
#endif /* LABWC_XWAYLAND_H */
