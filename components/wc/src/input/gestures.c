// SPDX-License-Identifier: GPL-2.0-only
#include "input/gestures.h"
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_pointer_gestures_v1.h>
#include "action.h"
#include "common/macros.h"
#include "config/gesturebind.h"
#include "config/rcxml.h"
#include "labwc.h"
#include "idle.h"
#include "session-lock.h"

/*
 * Touchpad gestures bound in <touchpad><gesture> are handled here and not
 * passed on to the client. A gesture is claimed when it begins and stays
 * claimed until it ends, so that the client sees either the whole gesture
 * or nothing of it, also when the configuration is reloaded in between.
 */
static bool
gesture_is_bound(enum gesture_type type, uint32_t fingers)
{
	if (server.session_lock_manager->locked) {
		return false;
	}
	struct gesturebind *gesturebind;
	wl_list_for_each(gesturebind, &rc.gesturebinds, link) {
		if (gesturebind->type == type && gesturebind->fingers == fingers) {
			return true;
		}
	}
	return false;
}

static void
gesture_begin(struct gesture_tracker *tracker, enum gesture_type type,
		uint32_t fingers)
{
	*tracker = (struct gesture_tracker){
		.captured = gesture_is_bound(type, fingers),
		.fingers = fingers,
	};
}

/* Runs the actions of a claimed gesture once its direction is known */
static void
gesture_fire(struct gesture_tracker *tracker, enum gesture_type type,
		enum gesture_direction direction)
{
	if (tracker->fired || direction == LAB_GESTURE_DIRECTION_NONE) {
		return;
	}
	tracker->fired = true;
	if (server.session_lock_manager->locked) {
		return;
	}
	/* As with key and mouse bindings, a later definition wins */
	struct gesturebind *gesturebind;
	wl_list_for_each_reverse(gesturebind, &rc.gesturebinds, link) {
		if (gesturebind->type == type
				&& gesturebind->fingers == tracker->fingers
				&& gesturebind->direction == direction) {
			actions_run(NULL, &gesturebind->actions, NULL);
			return;
		}
	}
}

static void
handle_pinch_begin(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, pinch_begin);
	struct wlr_pointer_pinch_begin_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	gesture_begin(&seat->pinch_gesture, LAB_GESTURE_TYPE_PINCH, event->fingers);
	if (seat->pinch_gesture.captured) {
		return;
	}

	wlr_pointer_gestures_v1_send_pinch_begin(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->fingers);
}

static void
handle_pinch_update(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, pinch_update);
	struct wlr_pointer_pinch_update_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	if (seat->pinch_gesture.captured) {
		gesture_fire(&seat->pinch_gesture, LAB_GESTURE_TYPE_PINCH,
			gesture_pinch_direction(event->scale));
		return;
	}

	wlr_pointer_gestures_v1_send_pinch_update(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->dx, event->dy,
		event->scale, event->rotation);
}

static void
handle_pinch_end(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, pinch_end);
	struct wlr_pointer_pinch_end_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	if (seat->pinch_gesture.captured) {
		seat->pinch_gesture = (struct gesture_tracker){0};
		return;
	}

	wlr_pointer_gestures_v1_send_pinch_end(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->cancelled);
}

static void
handle_swipe_begin(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, swipe_begin);
	struct wlr_pointer_swipe_begin_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	gesture_begin(&seat->swipe_gesture, LAB_GESTURE_TYPE_SWIPE, event->fingers);
	if (seat->swipe_gesture.captured) {
		return;
	}

	wlr_pointer_gestures_v1_send_swipe_begin(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->fingers);
}

static void
handle_swipe_update(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, swipe_update);
	struct wlr_pointer_swipe_update_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	if (seat->swipe_gesture.captured) {
		struct gesture_tracker *tracker = &seat->swipe_gesture;
		if (!tracker->fired) {
			tracker->dx += event->dx;
			tracker->dy += event->dy;
			gesture_fire(tracker, LAB_GESTURE_TYPE_SWIPE,
				gesture_swipe_direction(tracker->dx, tracker->dy));
		}
		return;
	}

	wlr_pointer_gestures_v1_send_swipe_update(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->dx, event->dy);
}

static void
handle_swipe_end(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, swipe_end);
	struct wlr_pointer_swipe_end_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	if (seat->swipe_gesture.captured) {
		seat->swipe_gesture = (struct gesture_tracker){0};
		return;
	}

	wlr_pointer_gestures_v1_send_swipe_end(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->cancelled);
}

static void
handle_hold_begin(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, hold_begin);
	struct wlr_pointer_hold_begin_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	wlr_pointer_gestures_v1_send_hold_begin(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->fingers);
}

static void
handle_hold_end(struct wl_listener *listener, void *data)
{
	struct seat *seat = wl_container_of(listener, seat, hold_end);
	struct wlr_pointer_hold_end_event *event = data;

	idle_manager_notify_activity(seat->wlr_seat);
	cursor_set_visible(seat, /* visible */ true);

	wlr_pointer_gestures_v1_send_hold_end(seat->pointer_gestures,
		seat->wlr_seat, event->time_msec, event->cancelled);
}

void
gestures_init(struct seat *seat)
{
	seat->pointer_gestures = wlr_pointer_gestures_v1_create(server.wl_display);

	CONNECT_SIGNAL(seat->cursor, seat, pinch_begin);
	CONNECT_SIGNAL(seat->cursor, seat, pinch_update);
	CONNECT_SIGNAL(seat->cursor, seat, pinch_end);
	CONNECT_SIGNAL(seat->cursor, seat, swipe_begin);
	CONNECT_SIGNAL(seat->cursor, seat, swipe_update);
	CONNECT_SIGNAL(seat->cursor, seat, swipe_end);
	CONNECT_SIGNAL(seat->cursor, seat, hold_begin);
	CONNECT_SIGNAL(seat->cursor, seat, hold_end);
}

void
gestures_finish(struct seat *seat)
{
	wl_list_remove(&seat->pinch_begin.link);
	wl_list_remove(&seat->pinch_update.link);
	wl_list_remove(&seat->pinch_end.link);
	wl_list_remove(&seat->swipe_begin.link);
	wl_list_remove(&seat->swipe_update.link);
	wl_list_remove(&seat->swipe_end.link);
	wl_list_remove(&seat->hold_begin.link);
	wl_list_remove(&seat->hold_end.link);
}
