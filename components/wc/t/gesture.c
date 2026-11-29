// SPDX-License-Identifier: GPL-2.0-only
#include <setjmp.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <math.h>
#include <cmocka.h>
#include "config/gesturebind.h"

static void
test_names(void **state)
{
	(void)state;
	assert_int_equal(gesture_type_from_str("swipe"), LAB_GESTURE_TYPE_SWIPE);
	assert_int_equal(gesture_type_from_str("Pinch"), LAB_GESTURE_TYPE_PINCH);
	assert_int_equal(gesture_type_from_str("hold"), LAB_GESTURE_TYPE_INVALID);
	assert_int_equal(gesture_type_from_str(NULL), LAB_GESTURE_TYPE_INVALID);

	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_SWIPE, "Left"),
		LAB_GESTURE_DIRECTION_LEFT);
	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_SWIPE, "down"),
		LAB_GESTURE_DIRECTION_DOWN);
	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_PINCH, "out"),
		LAB_GESTURE_DIRECTION_OUT);
	/* a direction of the other type is not one */
	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_SWIPE, "in"),
		LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_PINCH, "left"),
		LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_INVALID, "left"),
		LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_direction_from_str(LAB_GESTURE_TYPE_SWIPE, NULL),
		LAB_GESTURE_DIRECTION_NONE);
}

static void
test_swipe(void **state)
{
	(void)state;
	double t = LAB_GESTURE_SWIPE_THRESHOLD;

	assert_int_equal(gesture_swipe_direction(0, 0), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_swipe_direction(t - 1, -(t - 1)),
		LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_swipe_direction(-t, 0), LAB_GESTURE_DIRECTION_LEFT);
	assert_int_equal(gesture_swipe_direction(t, 0), LAB_GESTURE_DIRECTION_RIGHT);
	assert_int_equal(gesture_swipe_direction(0, -t), LAB_GESTURE_DIRECTION_UP);
	assert_int_equal(gesture_swipe_direction(0, t), LAB_GESTURE_DIRECTION_DOWN);
	/* the longer axis decides */
	assert_int_equal(gesture_swipe_direction(-2 * t, t + 1),
		LAB_GESTURE_DIRECTION_LEFT);
	assert_int_equal(gesture_swipe_direction(t + 1, -2 * t),
		LAB_GESTURE_DIRECTION_UP);
	assert_int_equal(gesture_swipe_direction(NAN, t), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_swipe_direction(INFINITY, 0),
		LAB_GESTURE_DIRECTION_NONE);
}

static void
test_pinch(void **state)
{
	(void)state;
	assert_int_equal(gesture_pinch_direction(1.0), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_pinch_direction(0.9), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_pinch_direction(1.2), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_pinch_direction(LAB_GESTURE_PINCH_IN_SCALE),
		LAB_GESTURE_DIRECTION_IN);
	assert_int_equal(gesture_pinch_direction(0.3), LAB_GESTURE_DIRECTION_IN);
	assert_int_equal(gesture_pinch_direction(LAB_GESTURE_PINCH_OUT_SCALE),
		LAB_GESTURE_DIRECTION_OUT);
	assert_int_equal(gesture_pinch_direction(3.0), LAB_GESTURE_DIRECTION_OUT);
	assert_int_equal(gesture_pinch_direction(0), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_pinch_direction(-1), LAB_GESTURE_DIRECTION_NONE);
	assert_int_equal(gesture_pinch_direction(NAN), LAB_GESTURE_DIRECTION_NONE);
}

int main(int argc, char **argv)
{
	const struct CMUnitTest tests[] = {
		cmocka_unit_test(test_names),
		cmocka_unit_test(test_swipe),
		cmocka_unit_test(test_pinch),
	};

	return cmocka_run_group_tests(tests, NULL, NULL);
}
