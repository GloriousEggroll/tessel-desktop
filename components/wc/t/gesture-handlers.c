// SPDX-License-Identifier: GPL-2.0-only
/*
 * Drives the touchpad gesture handlers of src/input/gestures.c with the
 * events a touchpad would send, to check which gestures run actions and
 * which are passed on to the client.
 */
#include <setjmp.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <cmocka.h>
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_pointer.h>
#include <wlr/types/wlr_pointer_gestures_v1.h>
#include "action.h"
#include "config/gesturebind.h"
#include "config/rcxml.h"
#include "idle.h"
#include "input/cursor.h"
#include "input/gestures.h"
#include "labwc.h"
#include "session-lock.h"

struct server server;
struct rcxml rc;

static struct session_lock_manager lock_manager;
static struct wlr_cursor cursor;
static struct seat test_seat;

/* What reached the client, and which actions ran */
static struct sent {
	int swipe_begin, swipe_update, swipe_end;
	int pinch_begin, pinch_update, pinch_end;
	int hold_begin, hold_end;
} sent;
static int ran;
static struct wl_list *last_ran;

void
idle_manager_notify_activity(struct wlr_seat *wlr_seat)
{
}

void
cursor_set_visible(struct seat *seat, bool visible)
{
}

void
actions_run(struct view *activator, struct wl_list *actions,
		struct cursor_context *ctx)
{
	ran++;
	last_ran = actions;
}

struct wlr_pointer_gestures_v1 *
wlr_pointer_gestures_v1_create(struct wl_display *display)
{
	return NULL;
}

void
wlr_pointer_gestures_v1_send_swipe_begin(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, uint32_t fingers)
{
	sent.swipe_begin++;
}

void
wlr_pointer_gestures_v1_send_swipe_update(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, double dx, double dy)
{
	sent.swipe_update++;
}

void
wlr_pointer_gestures_v1_send_swipe_end(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, bool cancelled)
{
	sent.swipe_end++;
}

void
wlr_pointer_gestures_v1_send_pinch_begin(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, uint32_t fingers)
{
	sent.pinch_begin++;
}

void
wlr_pointer_gestures_v1_send_pinch_update(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, double dx, double dy,
		double scale, double rotation)
{
	sent.pinch_update++;
}

void
wlr_pointer_gestures_v1_send_pinch_end(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, bool cancelled)
{
	sent.pinch_end++;
}

void
wlr_pointer_gestures_v1_send_hold_begin(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, uint32_t fingers)
{
	sent.hold_begin++;
}

void
wlr_pointer_gestures_v1_send_hold_end(struct wlr_pointer_gestures_v1 *gestures,
		struct wlr_seat *seat, uint32_t time_msec, bool cancelled)
{
	sent.hold_end++;
}

static void
bind(struct gesturebind *gesturebind, enum gesture_type type, uint32_t fingers,
		enum gesture_direction direction)
{
	gesturebind->type = type;
	gesturebind->fingers = fingers;
	gesturebind->direction = direction;
	wl_list_init(&gesturebind->actions);
	wl_list_insert(rc.gesturebinds.prev, &gesturebind->link);
}

static void
swipe_begin(uint32_t fingers)
{
	struct wlr_pointer_swipe_begin_event event = { .fingers = fingers };
	wl_signal_emit_mutable(&cursor.events.swipe_begin, &event);
}

static void
swipe_update(double dx, double dy)
{
	struct wlr_pointer_swipe_update_event event = { .dx = dx, .dy = dy };
	wl_signal_emit_mutable(&cursor.events.swipe_update, &event);
}

static void
swipe_end(bool cancelled)
{
	struct wlr_pointer_swipe_end_event event = { .cancelled = cancelled };
	wl_signal_emit_mutable(&cursor.events.swipe_end, &event);
}

static void
pinch_begin(uint32_t fingers)
{
	struct wlr_pointer_pinch_begin_event event = { .fingers = fingers };
	wl_signal_emit_mutable(&cursor.events.pinch_begin, &event);
}

static void
pinch_update(double scale)
{
	struct wlr_pointer_pinch_update_event event = { .scale = scale };
	wl_signal_emit_mutable(&cursor.events.pinch_update, &event);
}

static void
pinch_end(void)
{
	struct wlr_pointer_pinch_end_event event = {0};
	wl_signal_emit_mutable(&cursor.events.pinch_end, &event);
}

static int
setup(void **state)
{
	(void)state;
	wl_list_init(&rc.gesturebinds);
	lock_manager.locked = false;
	server.session_lock_manager = &lock_manager;
	wl_signal_init(&cursor.events.swipe_begin);
	wl_signal_init(&cursor.events.swipe_update);
	wl_signal_init(&cursor.events.swipe_end);
	wl_signal_init(&cursor.events.pinch_begin);
	wl_signal_init(&cursor.events.pinch_update);
	wl_signal_init(&cursor.events.pinch_end);
	wl_signal_init(&cursor.events.hold_begin);
	wl_signal_init(&cursor.events.hold_end);
	test_seat = (struct seat){ .cursor = &cursor };
	gestures_init(&test_seat);
	sent = (struct sent){0};
	ran = 0;
	last_ran = NULL;
	return 0;
}

static int
teardown(void **state)
{
	(void)state;
	gestures_finish(&test_seat);
	return 0;
}

static void
test_unbound_is_passed_on(void **state)
{
	(void)state;
	swipe_begin(3);
	swipe_update(-300, 0);
	swipe_end(false);
	pinch_begin(2);
	pinch_update(0.5);
	pinch_end();

	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin, 1);
	assert_int_equal(sent.swipe_update, 1);
	assert_int_equal(sent.swipe_end, 1);
	assert_int_equal(sent.pinch_begin, 1);
	assert_int_equal(sent.pinch_update, 1);
	assert_int_equal(sent.pinch_end, 1);
}

static void
test_bound_swipe_runs_once(void **state)
{
	(void)state;
	struct gesturebind left, right;
	bind(&left, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_LEFT);
	bind(&right, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_RIGHT);

	swipe_begin(3);
	swipe_update(-60, 5);
	assert_int_equal(ran, 0);
	/* the distance adds up over the updates */
	swipe_update(-60, 5);
	assert_int_equal(ran, 1);
	assert_ptr_equal(last_ran, &left.actions);
	/* going on, or back, does not run anything again */
	swipe_update(-300, 0);
	swipe_update(900, 0);
	assert_int_equal(ran, 1);
	swipe_end(false);

	/* the next gesture starts afresh */
	swipe_begin(3);
	swipe_update(150, 0);
	swipe_end(false);
	assert_int_equal(ran, 2);
	assert_ptr_equal(last_ran, &right.actions);

	/* nothing of a bound gesture reaches the client */
	assert_int_equal(sent.swipe_begin, 0);
	assert_int_equal(sent.swipe_update, 0);
	assert_int_equal(sent.swipe_end, 0);
}

static void
test_other_fingers_and_directions(void **state)
{
	(void)state;
	struct gesturebind left;
	bind(&left, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_LEFT);

	/* four fingers are not bound: the client gets the swipe */
	swipe_begin(4);
	swipe_update(-300, 0);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin, 1);
	assert_int_equal(sent.swipe_update, 1);
	assert_int_equal(sent.swipe_end, 1);

	/* three fingers upwards: claimed, but no action for that direction */
	swipe_begin(3);
	swipe_update(0, -300);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin, 1);

	/* a three-finger pinch is another gesture and is passed on */
	pinch_begin(3);
	pinch_update(0.5);
	pinch_end();
	assert_int_equal(ran, 0);
	assert_int_equal(sent.pinch_begin, 1);
	assert_int_equal(sent.pinch_update, 1);
	assert_int_equal(sent.pinch_end, 1);
}

static void
test_short_or_cancelled_swipe(void **state)
{
	(void)state;
	struct gesturebind left;
	bind(&left, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_LEFT);

	swipe_begin(3);
	swipe_update(-40, 0);
	swipe_end(true);
	/* what the short swipe moved is not carried over */
	swipe_begin(3);
	swipe_update(-70, 0);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin + sent.swipe_update + sent.swipe_end, 0);
}

static void
test_last_definition_wins(void **state)
{
	(void)state;
	struct gesturebind first, second;
	bind(&first, LAB_GESTURE_TYPE_SWIPE, 4, LAB_GESTURE_DIRECTION_DOWN);
	bind(&second, LAB_GESTURE_TYPE_SWIPE, 4, LAB_GESTURE_DIRECTION_DOWN);

	swipe_begin(4);
	swipe_update(0, 200);
	swipe_end(false);
	assert_int_equal(ran, 1);
	assert_ptr_equal(last_ran, &second.actions);
}

static void
test_pinch(void **state)
{
	(void)state;
	struct gesturebind in, out;
	bind(&in, LAB_GESTURE_TYPE_PINCH, 4, LAB_GESTURE_DIRECTION_IN);
	bind(&out, LAB_GESTURE_TYPE_PINCH, 4, LAB_GESTURE_DIRECTION_OUT);

	pinch_begin(4);
	pinch_update(0.95);
	assert_int_equal(ran, 0);
	pinch_update(0.7);
	assert_int_equal(ran, 1);
	assert_ptr_equal(last_ran, &in.actions);
	pinch_update(0.4);
	pinch_update(2.0);
	assert_int_equal(ran, 1);
	pinch_end();

	pinch_begin(4);
	pinch_update(1.4);
	pinch_end();
	assert_int_equal(ran, 2);
	assert_ptr_equal(last_ran, &out.actions);
	assert_int_equal(sent.pinch_begin + sent.pinch_update + sent.pinch_end, 0);

	/* a two-finger pinch still zooms in the client */
	pinch_begin(2);
	pinch_update(0.5);
	pinch_end();
	assert_int_equal(ran, 2);
	assert_int_equal(sent.pinch_begin, 1);
	assert_int_equal(sent.pinch_update, 1);
	assert_int_equal(sent.pinch_end, 1);
}

static void
test_locked_session(void **state)
{
	(void)state;
	struct gesturebind left;
	bind(&left, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_LEFT);

	/* locked: nothing runs, the lock screen gets the gesture */
	lock_manager.locked = true;
	swipe_begin(3);
	swipe_update(-300, 0);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin, 1);
	assert_int_equal(sent.swipe_update, 1);
	assert_int_equal(sent.swipe_end, 1);

	/* locked while the fingers are down: nothing runs either */
	lock_manager.locked = false;
	swipe_begin(3);
	lock_manager.locked = true;
	swipe_update(-300, 0);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin, 1);
	assert_int_equal(sent.swipe_end, 1);
}

static void
test_reconfigure_during_gesture(void **state)
{
	(void)state;
	struct gesturebind left;
	bind(&left, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_LEFT);

	/* bindings removed mid-gesture: the client must not get half of it */
	swipe_begin(3);
	wl_list_init(&rc.gesturebinds);
	swipe_update(-300, 0);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin + sent.swipe_update + sent.swipe_end, 0);

	/* bindings added mid-gesture: the client keeps the one it was given */
	swipe_begin(3);
	bind(&left, LAB_GESTURE_TYPE_SWIPE, 3, LAB_GESTURE_DIRECTION_LEFT);
	swipe_update(-300, 0);
	swipe_end(false);
	assert_int_equal(ran, 0);
	assert_int_equal(sent.swipe_begin, 1);
	assert_int_equal(sent.swipe_update, 1);
	assert_int_equal(sent.swipe_end, 1);
}

int main(int argc, char **argv)
{
	const struct CMUnitTest tests[] = {
		cmocka_unit_test_setup_teardown(test_unbound_is_passed_on, setup, teardown),
		cmocka_unit_test_setup_teardown(test_bound_swipe_runs_once, setup, teardown),
		cmocka_unit_test_setup_teardown(test_other_fingers_and_directions, setup, teardown),
		cmocka_unit_test_setup_teardown(test_short_or_cancelled_swipe, setup, teardown),
		cmocka_unit_test_setup_teardown(test_last_definition_wins, setup, teardown),
		cmocka_unit_test_setup_teardown(test_pinch, setup, teardown),
		cmocka_unit_test_setup_teardown(test_locked_session, setup, teardown),
		cmocka_unit_test_setup_teardown(test_reconfigure_during_gesture, setup, teardown),
	};

	return cmocka_run_group_tests(tests, NULL, NULL);
}
