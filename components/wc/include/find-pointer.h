/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_FIND_POINTER_H
#define LABWC_FIND_POINTER_H

#include <stdbool.h>
#include <stdint.h>

struct keyboard;
struct seat;
struct wlr_keyboard_key_event;

/*
 * Tessel: help to find the pointer (issue #114), both off by default:
 * - <findPointer ctrl="yes"/>: pressing and releasing Ctrl alone shows rings
 *   that close in on the pointer;
 * - <findPointer shake="yes"/>: shaking the mouse makes the pointer bigger
 *   for a moment.
 * Drawn in the scene above everything, they never take input or the focus.
 */

/* Every key event of a keyboard, before the compositor handles it */
void find_pointer_notify_key(struct keyboard *keyboard,
	struct wlr_keyboard_key_event *event);
/* A button or scroll: Ctrl was part of a chord */
void find_pointer_notify_button(void);
/* After the cursor moved */
void find_pointer_notify_motion(struct seat *seat, uint32_t time_msec);

/* The rings around the pointer, as a Ctrl press does */
void find_pointer_pulse(void);

/* While the pointer is shown bigger, the cursor itself is hidden */
bool find_pointer_cursor_hidden(void);

/* rc.xml was read again (the cursor theme or the options may have changed) */
void find_pointer_reconfigure(void);
void find_pointer_finish(void);

#endif /* LABWC_FIND_POINTER_H */
