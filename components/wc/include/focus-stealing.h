/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_FOCUS_STEALING_H
#define LABWC_FOCUS_STEALING_H

#include <stdbool.h>
#include <sys/types.h>

struct view;
struct wlr_surface;
struct wlr_xdg_activation_token_v1;

/*
 * <focus><focusStealingPrevention> (Tessel): whether a window may take the
 * focus for itself. Only requests of programs are judged (xdg-activation,
 * _NET_ACTIVE_WINDOW); task bars, window switchers and key bindings choose a
 * window through other ways and always get it.
 */

/* The user pressed a key, button, finger or pen on @surface (may be NULL) */
void focus_stealing_note_input(struct wlr_surface *surface);

/* The user had the compositor start a program (key binding, menu) */
void focus_stealing_note_launch(void);

/* Whether the user has just used the program that made the token */
bool focus_stealing_token_is_backed(struct wlr_xdg_activation_token_v1 *token);

/*
 * Whether @view may take the focus. @token_is_backed: the request came with a
 * token for which focus_stealing_token_is_backed() was true when it was made.
 * A refused window is marked with view->wants_attention until it is focused.
 */
bool focus_stealing_allows(struct view *view, bool token_is_backed);

/* The same for an override-redirect X11 window, which has no view */
bool focus_stealing_allows_unmanaged(pid_t pid);

#endif /* LABWC_FOCUS_STEALING_H */
