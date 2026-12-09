/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_XWAYLAND_EIS_H
#define LABWC_XWAYLAND_EIS_H
#include "config.h"

/*
 * An EIS (libei) server only Xwayland can reach. Xwayland sends the XTEST
 * input of X clients (xdotool, Steam Input's desktop mouse) to it, and it
 * goes through the compositor like any other pointer and keyboard input:
 * the real cursor moves and Wayland windows get the clicks. Without it,
 * Xwayland handles XTEST on its own, and only X11 windows see the input.
 */
#if HAVE_XWAYLAND && HAVE_LIBEIS

/* Returns the descriptor Xwayland reaches the server through, or -1 */
int xwayland_eis_init(void);
void xwayland_eis_finish(void);
/* Outputs or the X11 scale changed: absolute pointer regions follow */
void xwayland_eis_update_regions(void);

#else

static inline int xwayland_eis_init(void) { return -1; }
static inline void xwayland_eis_finish(void) { }
static inline void xwayland_eis_update_regions(void) { }

#endif
#endif /* LABWC_XWAYLAND_EIS_H */
