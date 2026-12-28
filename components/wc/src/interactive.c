// SPDX-License-Identifier: GPL-2.0-only
#include "tiling.h"
#include <assert.h>
#include <math.h>
#include <string.h>
#include <time.h>
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_seat.h>
#include "common/macros.h"
#include "common/mem.h"
#include "config/rcxml.h"
#include "edges.h"
#include "input/keyboard.h"
#include "labwc.h"
#include "output.h"
#include "regions.h"
#include "resize-indicator.h"
#include "ssd.h"
#include "theme.h"
#include "view.h"
#include "window-rules.h"
#include "workspaces.h"

/*
 *   pos_old  pos_cursor
 *      v         v
 *      +---------+-------------------+
 *      <-----------size_old---------->
 *
 *      return value
 *           v
 *           +----+---------+
 *           <---size_new--->
 */
static int
max_move_scale(double pos_cursor, double pos_old, double size_old,
		double size_new)
{
	double anchor_frac = (pos_cursor - pos_old) / size_old;
	int pos_new = pos_cursor - (size_new * anchor_frac);
	if (pos_new < pos_old) {
		/* Clamp by using the old offsets of the maximized window */
		pos_new = pos_old;
	}
	return pos_new;
}

void
interactive_anchor_to_cursor(struct wlr_box *geo)
{
	assert(server.input_mode == LAB_INPUT_STATE_MOVE);
	if (wlr_box_empty(geo)) {
		return;
	}
	/* Resize grab_box while anchoring it to grab_{x,y} */
	server.grab_box.x = max_move_scale(server.grab_x, server.grab_box.x,
		server.grab_box.width, geo->width);
	server.grab_box.y = max_move_scale(server.grab_y, server.grab_box.y,
		server.grab_box.height, geo->height);
	server.grab_box.width = geo->width;
	server.grab_box.height = geo->height;

	geo->x = server.grab_box.x + (server.seat.cursor->x - server.grab_x);
	geo->y = server.grab_box.y + (server.seat.cursor->y - server.grab_y);
}

/*
 * Where the view was when a sticky move began, to put it back on Escape.
 * Only valid while seat->sticky_move is set (and just after it ends).
 */
static struct {
	struct wlr_box geometry;
	struct wlr_box natural_geometry;
	enum view_axis maximized;
	enum lab_edge tiled;
	char *region_name;
	struct output *output;
	struct workspace *workspace;
} sticky_saved;

/*
 * Whether any pointer button is down: one bound by the compositor, one
 * sent to a client, or a tablet tip/button press emulating one.
 */
static bool
pointer_button_held(struct seat *seat)
{
	return seat->bound_buttons.size > 0
		|| seat->wlr_seat->pointer_state.button_count > 0
		|| seat->pressed.ctx.view || seat->pressed.ctx.surface;
}

static void
sticky_save(struct view *view)
{
	sticky_saved.geometry = view->pending;
	sticky_saved.natural_geometry = view->natural_geometry;
	sticky_saved.maximized = view->maximized;
	sticky_saved.tiled = view->tiled;
	zfree(sticky_saved.region_name);
	if (view->tiled_region) {
		sticky_saved.region_name = xstrdup(view->tiled_region->name);
	} else if (view->tiled_region_evacuate) {
		sticky_saved.region_name = xstrdup(view->tiled_region_evacuate);
	}
	sticky_saved.output = view->output;
	sticky_saved.workspace = view->workspace;
}

/*
 * Called before interactive_begin() to set the initial grab parameters
 * (cursor position and view geometry). Once the cursor actually moves,
 * then interactive_begin() is called.
 */
void
interactive_set_grab_context(const struct cursor_context *ctx)
{
	if (!ctx->view) {
		return;
	}
	if (server.input_mode != LAB_INPUT_STATE_PASSTHROUGH) {
		return;
	}

	server.grabbed_view = ctx->view;
	server.grabbed_view_snap_to_output = false;
	server.grab_x = server.seat.cursor->x;
	server.grab_y = server.seat.cursor->y;
	server.grab_box = ctx->view->current;
	server.resize_edges =
		cursor_get_resize_edges(server.seat.cursor, ctx);
}

void
interactive_begin(struct view *view, enum input_mode mode, enum lab_edge edges)
{
	assert(view);
	/*
	 * This function sets up an interactive move or resize operation, where
	 * the compositor stops propagating pointer events to clients and
	 * instead consumes them itself, to move or resize windows.
	 */
	struct seat *seat = &server.seat;

	if (server.input_mode != LAB_INPUT_STATE_PASSTHROUGH
			|| view != server.grabbed_view) {
		return;
	}

	/* Prevent moving/resizing fixed-position and panel-like views */
	if (window_rules_get_property(view, "fixedPosition") == LAB_PROP_TRUE
			|| view_has_strut_partial(view)) {
		return;
	}

	enum lab_cursors cursor_shape = LAB_CURSOR_DEFAULT;

	/*
	 * A move begun with no button held (keybind, "move-window") is
	 * sticky: it follows the pointer until a click, Return or Escape.
	 */
	bool sticky = mode == LAB_INPUT_STATE_MOVE && !pointer_button_held(seat);

	switch (mode) {
	case LAB_INPUT_STATE_MOVE: {
		if (sticky) {
			sticky_save(view);
		}
		uint32_t modifiers = keyboard_get_all_modifiers(seat);
		server.grabbed_view_snap_to_output = view->fullscreen
			|| (view->maximized == VIEW_AXIS_BOTH
				&& (modifiers & WLR_MODIFIER_ALT));

		/* Store natural geometry at start of move */
		view_store_natural_geometry(view);

		/* Prevent region snapping when just moving via A-Left mousebind */
		seat->region_prevent_snap = modifiers;

		cursor_shape = LAB_CURSOR_GRAB;
		break;
	}
	case LAB_INPUT_STATE_RESIZE: {
		if (view->shaded || view->fullscreen) {
			/*
			 * We don't allow resizing while shaded or fullscreen.
			 * Maximized views are handled below by un-maximizing
			 * the axes being resized while keeping the current
			 * geometry as the starting point.
			 */
			return;
		}

		/*
		 * Override resize edges if specified explicitly.
		 * Otherwise, they were set already from cursor context.
		 */
		if (edges != LAB_EDGE_NONE) {
			server.resize_edges = edges;
		}

		/*
		 * If tiled or maximized, reset tiled state and un-maximize
		 * the axes that are being resized, but keep the same
		 * geometry as the starting point.
		 */
		enum view_axis maximized = view->maximized;
		if (server.resize_edges & LAB_EDGES_LEFT_RIGHT) {
			maximized &= ~VIEW_AXIS_HORIZONTAL;
		}
		if (server.resize_edges & LAB_EDGES_TOP_BOTTOM) {
			maximized &= ~VIEW_AXIS_VERTICAL;
		}
		view_set_maximized(view, maximized);
		view_set_untiled(view);
		cursor_shape = cursor_get_from_edge(server.resize_edges);
		break;
	}
	default:
		/* Should not be reached */
		return;
	}

	seat_focus_override_begin(seat, mode, cursor_shape);
	seat->sticky_move = sticky;
	if (mode == LAB_INPUT_STATE_RESIZE) {
		view_interactive_resize_begin(view, server.resize_edges);
	}

	/*
	 * Un-tile maximized/tiled view immediately if <unSnapThreshold> is
	 * zero. Otherwise, un-tile it later in cursor motion handler.
	 * If the natural geometry is unknown (possible with xdg-shell views),
	 * then we set a size of 0x0 here and determine the correct geometry
	 * later. See do_late_positioning() in xdg.c.
	 */
	if (mode == LAB_INPUT_STATE_MOVE && !server.grabbed_view_snap_to_output
			&& !view_is_floating(view)
			&& rc.unsnap_threshold <= 0) {
		struct wlr_box natural_geo = view->natural_geometry;
		interactive_anchor_to_cursor(&natural_geo);
		/* Shaded clients will not process resize events until unshaded */
		view_set_shade(view, false);
		view_set_maximized(view, VIEW_AXIS_NONE);
		view_set_untiled(view);
		view_move_resize(view, natural_geo);
	}

	if (rc.resize_indicator) {
		resize_indicator_show(view);
	}
	if (rc.window_edge_strength) {
		edges_calculate_visibility(view);
	}
}

bool
edge_from_cursor(struct seat *seat, struct output **dest_output,
		enum lab_edge *edge1, enum lab_edge *edge2)
{
	*dest_output = NULL;
	*edge1 = LAB_EDGE_NONE;
	*edge2 = LAB_EDGE_NONE;

	if (!view_is_floating(server.grabbed_view)) {
		return false;
	}

	if (rc.snap_edge_range_inner == 0 && rc.snap_edge_range_outer == 0) {
		return false;
	}

	struct output *output = output_nearest_to_cursor();
	if (!output_is_usable(output)) {
		wlr_log(WLR_ERROR, "output at cursor is unusable");
		return false;
	}
	*dest_output = output;

	double cursor_x = seat->cursor->x;
	double cursor_y = seat->cursor->y;

	int top_range = rc.snap_edge_range_outer;
	int bottom_range = rc.snap_edge_range_outer;
	int left_range = rc.snap_edge_range_outer;
	int right_range = rc.snap_edge_range_outer;
	if (wlr_output_layout_adjacent_output(server.output_layout, WLR_DIRECTION_UP,
			output->wlr_output, cursor_x, cursor_y)) {
		top_range = rc.snap_edge_range_inner;
	}
	if (wlr_output_layout_adjacent_output(server.output_layout, WLR_DIRECTION_DOWN,
			output->wlr_output, cursor_x, cursor_y)) {
		bottom_range = rc.snap_edge_range_inner;
	}
	if (wlr_output_layout_adjacent_output(server.output_layout, WLR_DIRECTION_LEFT,
			output->wlr_output, cursor_x, cursor_y)) {
		left_range = rc.snap_edge_range_inner;
	}
	if (wlr_output_layout_adjacent_output(server.output_layout, WLR_DIRECTION_RIGHT,
			output->wlr_output, cursor_x, cursor_y)) {
		right_range = rc.snap_edge_range_inner;
	}

	/* Translate into output local coordinates */
	wlr_output_layout_output_coords(server.output_layout,
		output->wlr_output, &cursor_x, &cursor_y);

	struct wlr_box *area = &output->usable_area;

	int top = cursor_y - area->y;
	int bottom = area->y + area->height - cursor_y;
	int left = cursor_x - area->x;
	int right = area->x + area->width - cursor_x;

	if (top < top_range) {
		*edge1 = LAB_EDGE_TOP;
	} else if (bottom < bottom_range) {
		*edge1 = LAB_EDGE_BOTTOM;
	} else if (left < left_range) {
		*edge1 = LAB_EDGE_LEFT;
	} else if (right < right_range) {
		*edge1 = LAB_EDGE_RIGHT;
	} else {
		return false;
	}

	if (*edge1 == LAB_EDGE_TOP || *edge1 == LAB_EDGE_BOTTOM) {
		if (left < rc.snap_edge_corner_range) {
			*edge2 = LAB_EDGE_LEFT;
		} else if (right < rc.snap_edge_corner_range) {
			*edge2 = LAB_EDGE_RIGHT;
		}
	} else if (*edge1 == LAB_EDGE_LEFT || *edge1 == LAB_EDGE_RIGHT) {
		if (top < rc.snap_edge_corner_range) {
			*edge2 = LAB_EDGE_TOP;
		} else if (bottom < rc.snap_edge_corner_range) {
			*edge2 = LAB_EDGE_BOTTOM;
		}
	}

	return true;
}

/*
 * Tessel: pointer barrier at an edge shared with another output while a
 * window is moved. Without it the pointer crosses into the next output, so
 * the <snapping><range inner=""> zone (a few pixels each side of the edge)
 * is nearly impossible to hit. The motion that reaches the edge stops there;
 * after <snapping><barrier> more pixels of push the pointer goes through, so
 * moving a window to the other output still takes one continuous drag.
 */
static struct {
	struct wlr_output *output; /* output the pointer is held on */
	bool vertical;             /* held at a top/bottom edge */
	double line;               /* held coordinate (x, or y if vertical) */
	double push;               /* motion pushed past the edge so far */
} barrier;

static void
edge_barrier_reset(void)
{
	barrier.output = NULL;
	barrier.push = 0;
}

void
interactive_edge_barrier(double *dx, double *dy)
{
	struct view *view = server.grabbed_view;
	if (server.input_mode != LAB_INPUT_STATE_MOVE || !view
			|| server.grabbed_view_snap_to_output
			|| rc.snap_edge_barrier <= 0
			|| rc.snap_edge_range_inner <= 0
			|| !view_is_floating(view) || tiling_is_managed(view)) {
		edge_barrier_reset();
		return;
	}

	struct wlr_cursor *cursor = server.seat.cursor;
	double cx = cursor->x, cy = cursor->y;
	double tx = cx + *dx, ty = cy + *dy;
	struct wlr_output *here = wlr_output_layout_output_at(
		server.output_layout, cx, cy);
	struct wlr_output *there = wlr_output_layout_output_at(
		server.output_layout, tx, ty);

	if (!here || !there || there == here) {
		/* Not crossing: forget the push once the pointer leaves the edge */
		if (barrier.output && (there != barrier.output
				|| fabs((barrier.vertical ? ty : tx) - barrier.line)
					> rc.snap_edge_range_inner)) {
			edge_barrier_reset();
		}
		return;
	}

	struct wlr_box box;
	wlr_output_layout_get_box(server.output_layout, here, &box);
	double nx = fmin(fmax(tx, box.x), box.x + box.width - 1);
	double ny = fmin(fmax(ty, box.y), box.y + box.height - 1);
	bool vertical = fabs(ty - ny) > fabs(tx - nx);
	double line = vertical ? ny : nx;
	double over = vertical ? fabs(ty - ny) : fabs(tx - nx);

	if (barrier.output == here && barrier.vertical == vertical
			&& barrier.line == line
			&& fabs((vertical ? cy : cx) - line) < 0.01) {
		/* Already held at this edge: count the push */
		barrier.push += over;
		if (barrier.push >= rc.snap_edge_barrier) {
			edge_barrier_reset();
			return;
		}
	} else {
		/* Reaching the edge: stop there, the push starts now */
		barrier.output = here;
		barrier.vertical = vertical;
		barrier.line = line;
		barrier.push = 0;
	}
	*dx = nx - cx;
	*dy = ny - cy;
}

/* Returns true if view was snapped to any edge */
static bool
snap_to_edge(struct view *view)
{
	struct output *output;
	enum lab_edge edge1, edge2;
	if (!edge_from_cursor(&server.seat, &output, &edge1, &edge2)) {
		return false;
	}
	enum lab_edge edge = edge1 | edge2;

	view_set_output(view, output);
	struct region *region = regions_from_edge_cursor(output);
	if (region) {
		/* Output with its own regions */
		view_snap_to_region(view, region);
	} else if (edge == LAB_EDGE_TOP && rc.snap_top_maximize) {
		/* <topMaximize> */
		view_maximize(view, VIEW_AXIS_BOTH);
	} else {
		view_snap_to_edge(view, edge, /*across_outputs*/ false,
			/*combine*/ false);
	}

	return true;
}

static bool
snap_to_region(struct view *view)
{
	if (!regions_should_snap()) {
		return false;
	}

	struct region *region = regions_from_cursor();
	if (region) {
		view_snap_to_region(view, region);
		return true;
	}
	return false;
}

void
interactive_finish(struct view *view)
{
	assert(view);

	if (server.grabbed_view != view) {
		return;
	}

	if (tiling_drag_finish(view)) {
		interactive_cancel(view);
		return;
	}
	bool snap_to_output = server.grabbed_view_snap_to_output;

	if (server.input_mode == LAB_INPUT_STATE_MOVE) {
		if (snap_to_output) {
			struct output *output = output_nearest_to_cursor();
			if (output_is_usable(output) && view->output != output) {
				view_move_to_output(view, output);
			}
		} else if (!snap_to_region(view)) {
			snap_to_edge(view);
		}
	}

	interactive_cancel(view);
}

/*
 * Cancels interactive move/resize without changing the state of the of
 * the view in any way. This may leave the tiled state inconsistent with
 * the actual geometry of the view.
 */
void
interactive_cancel(struct view *view)
{
	assert(view);

	if (server.grabbed_view != view) {
		return;
	}

	tiling_schedule();
	edge_barrier_reset();
	server.grabbed_view = NULL;
	server.grabbed_view_snap_to_output = false;
	server.seat.sticky_move = false;

	/*
	 * It's possible that grabbed_view was set but interactive_begin()
	 * wasn't called yet. In that case, we are done.
	 */
	if (server.input_mode != LAB_INPUT_STATE_MOVE
			&& server.input_mode != LAB_INPUT_STATE_RESIZE) {
		return;
	}

	overlay_finish(&server.seat);

	resize_indicator_hide(view);

	/* Restore keyboard/pointer focus */
	seat_focus_override_end(&server.seat, /*restore_focus*/ true);

	/* A resize goes on until the client has answered its last configure */
	view_interactive_resize_end(view);
}

static struct output *
sticky_saved_output(void)
{
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		if (output == sticky_saved.output) {
			return output_is_usable(output) ? output : NULL;
		}
	}
	return NULL;
}

static struct workspace *
sticky_saved_workspace(void)
{
	struct workspace *workspace;
	wl_list_for_each(workspace, &server.workspaces.all, link) {
		if (workspace == sticky_saved.workspace) {
			return workspace;
		}
	}
	return NULL;
}

/* Put the view back where it was when the sticky move began */
static void
sticky_restore(struct view *view)
{
	struct workspace *workspace = sticky_saved_workspace();
	if (workspace && workspace != view->workspace) {
		view_move_to_workspace(view, workspace);
	}
	if (view->fullscreen) {
		/* Keybind Move of a fullscreen view only changes its output */
		struct output *output = sticky_saved_output();
		if (output && output != view->output) {
			view_move_to_output(view, output);
		}
		return;
	}
	const char *region_name = view->tiled_region
		? view->tiled_region->name : view->tiled_region_evacuate;
	bool same_region = !region_name == !sticky_saved.region_name
		&& (!region_name || !strcmp(region_name, sticky_saved.region_name));
	if (view->maximized == sticky_saved.maximized
			&& view->tiled == sticky_saved.tiled && same_region
			&& view->output == sticky_saved.output
			&& wlr_box_equal(&view->pending, &sticky_saved.geometry)) {
		/* Not moved yet (e.g. still held by <unSnapThreshold>) */
		view->natural_geometry = sticky_saved.natural_geometry;
		tiling_schedule();
		return;
	}
	/* Reset to floating without touching the geometry, then re-apply */
	view_set_maximized(view, VIEW_AXIS_NONE);
	view_set_untiled(view);
	struct output *output = sticky_saved_output();
	if (output) {
		view_set_output(view, output);
	}
	struct region *region = sticky_saved.region_name && output_is_usable(view->output)
		? regions_from_name(sticky_saved.region_name, view->output) : NULL;
	if (sticky_saved.maximized != VIEW_AXIS_NONE) {
		view_maximize(view, sticky_saved.maximized);
	} else if (sticky_saved.tiled != LAB_EDGE_NONE) {
		view_snap_to_edge(view, sticky_saved.tiled,
			/*across_outputs*/ false, /*combine*/ false);
	} else if (region) {
		view_snap_to_region(view, region);
	} else {
		view_move_resize(view, sticky_saved.geometry);
	}
	/* The calls above may have stored the dragged geometry */
	view->natural_geometry = sticky_saved.natural_geometry;
	/* Tessel tiling puts an auto-tiled window back into its tile */
	tiling_schedule();
}

void
interactive_end_sticky_move(bool restore)
{
	struct view *view = server.grabbed_view;
	if (!server.seat.sticky_move || !view
			|| server.input_mode != LAB_INPUT_STATE_MOVE) {
		return;
	}
	if (!restore) {
		interactive_finish(view);
		return;
	}
	interactive_cancel(view);
	sticky_restore(view);
	cursor_update_focus();
}

const char *
interactive_move_window(struct view *view)
{
	struct seat *seat = &server.seat;
	const char *in_progress = "Another window operation is in progress.";
	const char *cannot = "This window cannot be moved.";

	if (!view || (!view->mapped && !view->minimized)) {
		return "No such window.";
	}
	if (view->fullscreen || !output_is_usable(view->output)
			|| window_rules_get_property(view, "fixedPosition") == LAB_PROP_TRUE
			|| view_has_strut_partial(view)) {
		return cannot;
	}
	if (server.input_mode != LAB_INPUT_STATE_PASSTHROUGH
			|| server.grabbed_view || seat->drag.active
			|| pointer_button_held(seat)) {
		return in_progress;
	}
	if (wlr_seat_pointer_has_grab(seat->wlr_seat)) {
		/*
		 * With no drag and no button down this is an open popup
		 * (e.g. the menu the request came from, whose close may
		 * arrive after the request). Close it as a click on a
		 * server-side decoration would.
		 */
		wlr_seat_pointer_end_grab(seat->wlr_seat);
	}

	if (view->minimized) {
		view_minimize(view, false);
	}
	if (!view->mapped || view->minimized) {
		return cannot;
	}
	desktop_focus_view(view, /*raise*/ true);
	if (server.input_mode != LAB_INPUT_STATE_PASSTHROUGH) {
		return in_progress;
	}

	/*
	 * Grab point: the middle of the title bar, or for a window
	 * without one, a little below its top edge. Layout coordinates
	 * are logical, so this holds at any output scale.
	 */
	struct wlr_box box = view->current;
	double x = box.x + box.width / 2.0;
	double y;
	if (view->ssd && view_titlebar_visible(view)) {
		y = box.y - rc.theme->titlebar_height / 2.0;
	} else {
		y = box.y + MIN(20, box.height / 2);
	}
	/* Keep the point on the window's own output if the window sticks out */
	struct wlr_box out_box;
	wlr_output_layout_get_box(server.output_layout, view->output->wlr_output,
		&out_box);
	if (!wlr_box_contains_point(&out_box, x, y)) {
		struct border margin = ssd_get_margin(view->ssd);
		struct wlr_box frame = {
			.x = box.x - margin.left,
			.y = box.y - margin.top,
			.width = box.width + margin.left + margin.right,
			.height = box.height + margin.top + margin.bottom,
		};
		struct wlr_box visible;
		if (!wlr_box_intersection(&visible, &frame, &out_box)) {
			visible = out_box;
		}
		/*
		 * The middle of the visible part, and away from the
		 * output's edges (a drop there would snap the window).
		 */
		int inset = MAX(rc.snap_edge_range_inner, rc.snap_edge_range_outer) + 1;
		if (x < visible.x || x >= visible.x + visible.width) {
			x = visible.x + visible.width / 2.0;
		}
		if (visible.height > 2 * inset) {
			y = MAX(visible.y + inset, MIN(y, visible.y + visible.height - 1 - inset));
		} else {
			y = visible.y + visible.height / 2.0;
		}
	}

	/*
	 * Warp, then process it like real motion (pointer focus, hover,
	 * cursor image) but without relative motion events.
	 */
	wlr_cursor_warp_closest(seat->cursor, NULL, x, y);
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	uint32_t time_msec = now.tv_sec * 1000 + now.tv_nsec / 1000000;
	double sx, sy;
	if (cursor_process_motion(time_msec, &sx, &sy)) {
		wlr_seat_pointer_notify_motion(seat->wlr_seat, time_msec, sx, sy);
	}
	wlr_seat_pointer_notify_frame(seat->wlr_seat);
	if (server.input_mode != LAB_INPUT_STATE_PASSTHROUGH) {
		return in_progress;
	}

	struct cursor_context ctx = { .view = view };
	interactive_set_grab_context(&ctx);
	interactive_begin(view, LAB_INPUT_STATE_MOVE, LAB_EDGE_NONE);
	if (server.input_mode != LAB_INPUT_STATE_MOVE
			|| server.grabbed_view != view) {
		interactive_cancel(view);
		return cannot;
	}
	return NULL;
}
