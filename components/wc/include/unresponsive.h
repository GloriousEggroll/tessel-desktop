/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_UNRESPONSIVE_H
#define LABWC_UNRESPONSIVE_H

struct wlr_layer_surface_v1;

/*
 * Tessel (issue #128): a program that stops answering must not keep the
 * keyboard or the screen. When the user presses a key while one of its
 * layer surfaces has the keyboard, or presses a button on one, the program
 * gets an xdg_wm_base ping. Unanswered after UNRESPONSIVE_TIMEOUT_MSEC, its
 * top and overlay layer surfaces that reserve no space (popups, their
 * click-catchers, launchers) are hidden and lose the keyboard, so input
 * reaches the desktop again. They come back once the ping is answered; the
 * keyboard stays where it went. Programs without xdg_wm_base are not
 * checked.
 */
#define UNRESPONSIVE_TIMEOUT_MSEC 3000

void unresponsive_init(void);
void unresponsive_finish(void);

/* The user pressed a key or button for @layer_surface */
void unresponsive_note_input(struct wlr_layer_surface_v1 *layer_surface);

#endif /* LABWC_UNRESPONSIVE_H */
