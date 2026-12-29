/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_SEND_KEYS_H
#define LABWC_SEND_KEYS_H

#include <stdbool.h>

/*
 * Tessel: the SendKeys action (issue #117, extra mouse buttons as keyboard
 * shortcuts). @keys is a key combination as in <keybind key="">, e.g. "C-c"
 * or "W-e". A compositor key binding of that combination runs its actions;
 * otherwise the keys are pressed and released for the focused window.
 */
bool send_keys_valid(const char *keys);
bool send_keys(const char *keys);

#endif /* LABWC_SEND_KEYS_H */
