/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_GLOBAL_SHORTCUTS_H
#define LABWC_GLOBAL_SHORTCUTS_H

#include <stdbool.h>
#include <stdint.h>

struct wlr_keyboard;

/* tessel-global-shortcuts-v1: keys applications get without the focus */
void global_shortcuts_init(void);
void global_shortcuts_finish(void);

/**
 * global_shortcuts_press - report a pressed key to the shortcuts it triggers
 * @inhibited: the focused surface inhibits the compositor's shortcuts
 *
 * Returns true when the focused client must not get the key.
 */
bool global_shortcuts_press(struct wlr_keyboard *keyboard,
	uint32_t evdev_keycode, uint32_t time_msec, bool inhibited);

/* Report a released key to the shortcuts its press triggered */
void global_shortcuts_release(uint32_t evdev_keycode, uint32_t time_msec);

#endif /* LABWC_GLOBAL_SHORTCUTS_H */
