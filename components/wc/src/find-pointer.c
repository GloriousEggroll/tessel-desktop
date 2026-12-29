// SPDX-License-Identifier: GPL-2.0-only
/*
 * Tessel: help to find the pointer (issue #114). See include/find-pointer.h
 * and TESSEL.md "Finding the pointer".
 *
 * Nothing is allocated and no timer runs until an effect is shown; with both
 * options off the input hooks return at once.
 */
#define _POSIX_C_SOURCE 200809L
#include "find-pointer.h"
#include <cairo.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_xcursor_manager.h>
#include <wlr/util/log.h>
#include <wlr/xcursor.h>
#include <xkbcommon/xkbcommon.h>
#include "buffer.h"
#include "common/macros.h"
#include "common/scene-helpers.h"
#include "config/rcxml.h"
#include "input/cursor.h"
#include "input/ime.h"
#include "input/keyboard.h"
#include "input/key-state.h"
#include "labwc.h"
#include "output.h"

/* A Ctrl press longer than this is a held modifier, not a request */
#define CTRL_TAP_MAX_MS 600
#define FRAME_MS 16

#define PULSE_MS 700
/* The second ring follows the first by this part of the pulse */
#define PULSE_DELAY 0.3

/* Shake: the path within SHAKE_WINDOW_MS is this many times the diagonal */
#define SHAKE_WINDOW_MS 800
#define SHAKE_RATIO 3.5
#define SHAKE_MIN_DIAGONAL 30.0
#define SHAKE_SAMPLES 32
#define MAGNIFICATION 3.0
#define GROW_MS 120
#define SHRINK_MS 250
/* Bigger for this long after the last shake */
#define HOLD_MS 600

static struct {
	bool armed;
	uint32_t keycode;
	uint32_t time_msec;
} ctrl_tap;

struct sample {
	double x, y;
	uint32_t time_msec;
};

static struct {
	struct wlr_scene_tree *tree;
	struct wl_event_source *timer;

	/* The rings */
	struct wlr_scene_buffer *pulse;
	bool pulsing;
	uint64_t pulse_start;
	int pulse_size;

	/* The bigger pointer */
	struct wlr_scene_buffer *big;
	struct lab_data_buffer *big_buffer;
	float big_scale;
	/* Logical size and hotspot of the bigger image */
	double big_width, big_height, big_hot_x, big_hot_y;
	bool magnified;
	double factor;
	uint64_t last_shake;
	uint64_t last_tick;

	struct sample samples[SHAKE_SAMPLES];
	int nr_samples;
} state;

static uint64_t
now_msec(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return (uint64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static bool
never_accepts_input(struct wlr_scene_buffer *buffer, double *sx, double *sy)
{
	return false;
}

static double
pointer_size(void)
{
	struct wlr_xcursor_manager *manager = server.seat.xcursor_manager;
	return manager && manager->size ? manager->size : 24;
}

static float
pointer_scale(void)
{
	struct output *output = output_nearest_to_cursor();
	return output_is_usable(output) ? output->wlr_output->scale : 1;
}

static void schedule(void);

static void
ensure_tree(void)
{
	if (!state.tree) {
		state.tree = lab_wlr_scene_tree_create(&server.scene->tree);
	}
	/* Above everything, also what was created after it */
	wlr_scene_node_raise_to_top(&state.tree->node);
	wlr_scene_node_set_enabled(&state.tree->node, true);
}

static struct wlr_scene_buffer *
create_buffer_node(void)
{
	struct wlr_scene_buffer *node =
		lab_wlr_scene_buffer_create(state.tree, NULL);
	node->point_accepts_input = never_accepts_input;
	return node;
}

/* ---- the rings ---------------------------------------------------------- */

static double
ease_out(double t)
{
	return 1 - (1 - t) * (1 - t);
}

static void
draw_pulse(double t)
{
	double size = pointer_size();
	double outer = size * 2.5, inner = size * 0.35;
	double width = 2 * (outer + 6);
	float scale = pointer_scale();
	struct lab_data_buffer *buffer =
		buffer_create_cairo(ceil(width), ceil(width), scale);
	if (!buffer) {
		return;
	}
	cairo_t *cairo = cairo_create(buffer->surface);
	double c = width / 2;
	for (int ring = 0; ring < 2; ring++) {
		double p = (t - ring * PULSE_DELAY) / (1 - PULSE_DELAY);
		if (p < 0 || p > 1) {
			continue;
		}
		double r = outer - (outer - inner) * ease_out(p);
		double alpha = p < 0.7 ? 1 : (1 - p) / 0.3;
		cairo_new_sub_path(cairo);
		cairo_arc(cairo, c, c, r, 0, 2 * 3.14159265358979);
		cairo_set_line_width(cairo, MAX(size / 4.0, 5));
		cairo_set_source_rgba(cairo, 0, 0, 0, 0.5 * alpha);
		cairo_stroke_preserve(cairo);
		cairo_set_line_width(cairo, MAX(size / 9.0, 2.5));
		cairo_set_source_rgba(cairo, 1, 1, 1, 0.95 * alpha);
		cairo_stroke(cairo);
	}
	cairo_destroy(cairo);
	cairo_surface_flush(buffer->surface);
	wlr_scene_buffer_set_buffer(state.pulse, &buffer->base);
	wlr_buffer_drop(&buffer->base);
	state.pulse_size = ceil(width);
	wlr_scene_buffer_set_dest_size(state.pulse, state.pulse_size, state.pulse_size);
	struct wlr_cursor *cursor = server.seat.cursor;
	wlr_scene_node_set_position(&state.pulse->node,
		lround(cursor->x - state.pulse_size / 2.0),
		lround(cursor->y - state.pulse_size / 2.0));
}

static void
stop_pulse(void)
{
	state.pulsing = false;
	if (state.pulse) {
		wlr_scene_node_destroy(&state.pulse->node);
		state.pulse = NULL;
	}
}

void
find_pointer_pulse(void)
{
	if (!server.seat.cursor) {
		return;
	}
	ensure_tree();
	if (!state.pulse) {
		state.pulse = create_buffer_node();
	}
	state.pulsing = true;
	state.pulse_start = now_msec();
	wlr_log(WLR_DEBUG, "find-pointer: rings at %.0f,%.0f",
		server.seat.cursor->x, server.seat.cursor->y);
	draw_pulse(0);
	schedule();
}

/* ---- the bigger pointer ------------------------------------------------- */

static void
drop_big_image(void)
{
	if (state.big_buffer) {
		wlr_buffer_drop(&state.big_buffer->base);
		state.big_buffer = NULL;
	}
}

static struct wlr_xcursor_image *
cursor_image(struct wlr_xcursor *xcursor)
{
	return xcursor && xcursor->image_count ? xcursor->images[0] : NULL;
}

static struct wlr_xcursor *
default_cursor(struct wlr_xcursor_theme *theme)
{
	struct wlr_xcursor *xcursor = wlr_xcursor_theme_get_cursor(theme, "default");
	return xcursor ? xcursor : wlr_xcursor_theme_get_cursor(theme, "left_ptr");
}

/*
 * The theme's arrow MAGNIFICATION times as big as the pointer is shown at
 * @scale, drawn from the theme's biggest fitting image.
 */
static bool
load_big_image(float scale)
{
	if (state.big_buffer && state.big_scale == scale) {
		return true;
	}
	drop_big_image();
	struct wlr_xcursor_manager *manager = server.seat.xcursor_manager;
	if (!manager) {
		return false;
	}
	wlr_xcursor_manager_load(manager, scale);
	struct wlr_xcursor_image *small = cursor_image(
		wlr_xcursor_manager_get_xcursor(manager, "default", scale));
	if (!small) {
		small = cursor_image(wlr_xcursor_manager_get_xcursor(manager,
			"left_ptr", scale));
	}
	if (!small) {
		return false;
	}
	int wanted = lround(manager->size * scale * MAGNIFICATION);
	struct wlr_xcursor_theme *theme = wlr_xcursor_theme_load(manager->name, wanted);
	struct wlr_xcursor_image *image = theme ? cursor_image(default_cursor(theme)) : NULL;
	if (!image) {
		/* The pointer's own image, scaled */
		image = small;
	}
	state.big_width = small->width / scale * MAGNIFICATION;
	state.big_height = small->height / scale * MAGNIFICATION;
	state.big_hot_x = small->hotspot_x / scale * MAGNIFICATION;
	state.big_hot_y = small->hotspot_y / scale * MAGNIFICATION;
	struct lab_data_buffer *buffer = buffer_create_cairo(ceil(state.big_width),
		ceil(state.big_height), scale);
	if (buffer) {
		cairo_surface_t *source = cairo_image_surface_create_for_data(
			image->buffer, CAIRO_FORMAT_ARGB32, image->width,
			image->height, image->width * 4);
		cairo_t *cairo = cairo_create(buffer->surface);
		cairo_scale(cairo, state.big_width / image->width,
			state.big_height / image->height);
		cairo_set_source_surface(cairo, source, 0, 0);
		cairo_pattern_set_filter(cairo_get_source(cairo), CAIRO_FILTER_GOOD);
		cairo_paint(cairo);
		cairo_destroy(cairo);
		cairo_surface_destroy(source);
		cairo_surface_flush(buffer->surface);
	}
	if (theme) {
		wlr_xcursor_theme_destroy(theme);
	}
	state.big_buffer = buffer;
	state.big_scale = scale;
	return buffer;
}

static void
place_big(void)
{
	double part = state.factor / MAGNIFICATION;
	int width = MAX(1, lround(state.big_width * part));
	int height = MAX(1, lround(state.big_height * part));
	wlr_scene_buffer_set_dest_size(state.big, width, height);
	struct wlr_cursor *cursor = server.seat.cursor;
	wlr_scene_node_set_position(&state.big->node,
		lround(cursor->x - state.big_hot_x * part),
		lround(cursor->y - state.big_hot_y * part));
}

static void
stop_magnify(void)
{
	if (!state.magnified) {
		return;
	}
	state.magnified = false;
	state.factor = 1;
	if (state.big) {
		wlr_scene_node_destroy(&state.big->node);
		state.big = NULL;
	}
	/* The pointer's own image again (a client's is asked for again) */
	cursor_update_image(&server.seat);
}

static void
start_magnify(uint64_t now)
{
	state.last_shake = now;
	if (state.magnified) {
		return;
	}
	if (!load_big_image(pointer_scale())) {
		return;
	}
	ensure_tree();
	state.big = create_buffer_node();
	wlr_scene_buffer_set_buffer(state.big, &state.big_buffer->base);
	state.magnified = true;
	state.factor = 1;
	state.last_tick = now;
	wlr_log(WLR_DEBUG, "find-pointer: bigger pointer at %.0f,%.0f",
		server.seat.cursor->x, server.seat.cursor->y);
	place_big();
	/* Hidden now: cursor_update_image() sees find_pointer_cursor_hidden() */
	cursor_update_image(&server.seat);
	schedule();
}

bool
find_pointer_cursor_hidden(void)
{
	return state.magnified;
}

/* ---- animation ---------------------------------------------------------- */

static int
handle_tick(void *data)
{
	uint64_t now = now_msec();
	if (state.pulsing) {
		double t = (double)(now - state.pulse_start) / PULSE_MS;
		if (t >= 1) {
			stop_pulse();
		} else {
			draw_pulse(t);
		}
	}
	if (state.magnified) {
		double elapsed = MAX(1.0, (double)(now - state.last_tick));
		bool grow = now - state.last_shake < HOLD_MS;
		if (grow) {
			state.factor = MIN(MAGNIFICATION, state.factor
				+ (MAGNIFICATION - 1) * elapsed / GROW_MS);
		} else {
			state.factor -= (MAGNIFICATION - 1) * elapsed / SHRINK_MS;
		}
		if (state.factor <= 1) {
			stop_magnify();
		} else {
			place_big();
		}
	}
	state.last_tick = now;
	if (state.pulsing || state.magnified) {
		wl_event_source_timer_update(state.timer, FRAME_MS);
	} else if (state.tree) {
		wlr_scene_node_set_enabled(&state.tree->node, false);
	}
	return 0;
}

static void
schedule(void)
{
	if (!state.timer) {
		state.timer = wl_event_loop_add_timer(server.wl_event_loop,
			handle_tick, NULL);
	}
	wl_event_source_timer_update(state.timer, FRAME_MS);
}

/* ---- input -------------------------------------------------------------- */

static bool
is_ctrl(struct wlr_keyboard *keyboard, uint32_t keycode)
{
	if (!keyboard->keymap) {
		return false;
	}
	const xkb_keysym_t *syms;
	int count = xkb_keymap_key_get_syms_by_level(keyboard->keymap,
		keycode + 8, 0, 0, &syms);
	for (int i = 0; i < count; i++) {
		if (syms[i] == XKB_KEY_Control_L || syms[i] == XKB_KEY_Control_R) {
			return true;
		}
	}
	return false;
}

void
find_pointer_notify_key(struct keyboard *keyboard,
		struct wlr_keyboard_key_event *event)
{
	if (!rc.find_pointer_ctrl) {
		ctrl_tap.armed = false;
		return;
	}
	/* An input method only repeats the keys of the others */
	if (input_method_emulates_keyboard(keyboard)) {
		return;
	}
	if (event->state == WL_KEYBOARD_KEY_STATE_PRESSED) {
		/* Ctrl alone: no other key and no button held */
		ctrl_tap.armed = is_ctrl(keyboard->wlr_keyboard, event->keycode)
			&& key_state_nr_pressed_keys() == 0
			&& server.seat.wlr_seat->pointer_state.button_count == 0;
		ctrl_tap.keycode = event->keycode;
		ctrl_tap.time_msec = event->time_msec;
		return;
	}
	if (ctrl_tap.armed && event->keycode == ctrl_tap.keycode
			&& event->time_msec - ctrl_tap.time_msec <= CTRL_TAP_MAX_MS) {
		find_pointer_pulse();
	}
	ctrl_tap.armed = false;
}

void
find_pointer_notify_button(void)
{
	ctrl_tap.armed = false;
}

/* The shake: a long path in a small box within a short time */
static bool
detect_shake(double x, double y, uint32_t time_msec)
{
	/* Forget old samples */
	int keep = 0;
	for (int i = 0; i < state.nr_samples; i++) {
		if (time_msec - state.samples[i].time_msec <= SHAKE_WINDOW_MS) {
			state.samples[keep++] = state.samples[i];
		}
	}
	state.nr_samples = keep;

	/* A move in the same direction as the last one only extends it */
	if (state.nr_samples >= 2) {
		struct sample *a = &state.samples[state.nr_samples - 2];
		struct sample *b = &state.samples[state.nr_samples - 1];
		bool same_x = (b->x - a->x) * (x - b->x) >= 0;
		bool same_y = (b->y - a->y) * (y - b->y) >= 0;
		if (same_x && same_y) {
			b->x = x;
			b->y = y;
			b->time_msec = time_msec;
			goto measure;
		}
	}
	if (state.nr_samples == SHAKE_SAMPLES) {
		memmove(state.samples, state.samples + 1,
			sizeof(state.samples[0]) * (SHAKE_SAMPLES - 1));
		state.nr_samples--;
	}
	state.samples[state.nr_samples++] =
		(struct sample){ .x = x, .y = y, .time_msec = time_msec };

measure:
	if (state.nr_samples < 4) {
		return false;
	}
	double left = x, right = x, top = y, bottom = y, path = 0;
	for (int i = 0; i < state.nr_samples; i++) {
		struct sample *s = &state.samples[i];
		left = MIN(left, s->x);
		right = MAX(right, s->x);
		top = MIN(top, s->y);
		bottom = MAX(bottom, s->y);
		if (i) {
			path += hypot(s->x - state.samples[i - 1].x,
				s->y - state.samples[i - 1].y);
		}
	}
	double diagonal = hypot(right - left, bottom - top);
	if (diagonal < SHAKE_MIN_DIAGONAL || path / diagonal < SHAKE_RATIO) {
		return false;
	}
	/* Start counting again: a new shake extends it */
	state.samples[0] = state.samples[state.nr_samples - 1];
	state.nr_samples = 1;
	return true;
}

void
find_pointer_notify_motion(struct seat *seat, uint32_t time_msec)
{
	if (!rc.find_pointer_shake) {
		state.nr_samples = 0;
		if (!state.magnified && !state.pulsing) {
			return;
		}
	} else if (detect_shake(seat->cursor->x, seat->cursor->y, time_msec)) {
		start_magnify(now_msec());
	}
	if (state.magnified) {
		place_big();
	}
	if (state.pulsing) {
		wlr_scene_node_set_position(&state.pulse->node,
			lround(seat->cursor->x - state.pulse_size / 2.0),
			lround(seat->cursor->y - state.pulse_size / 2.0));
	}
}

void
find_pointer_reconfigure(void)
{
	/* The cursor theme or its size may be another one now */
	stop_magnify();
	drop_big_image();
	if (!rc.find_pointer_ctrl) {
		stop_pulse();
		ctrl_tap.armed = false;
	}
	state.nr_samples = 0;
}

void
find_pointer_finish(void)
{
	stop_pulse();
	if (state.big) {
		wlr_scene_node_destroy(&state.big->node);
		state.big = NULL;
	}
	state.magnified = false;
	drop_big_image();
	if (state.timer) {
		wl_event_source_remove(state.timer);
		state.timer = NULL;
	}
	state.tree = NULL;
}
