#ifndef TYPES_WLR_COMPOSITOR_H
#define TYPES_WLR_COMPOSITOR_H

#include <wlr/types/wlr_compositor.h>

/**
 * Tessel: the pace of a surface that no output shows, in milliseconds: one
 * refresh of the fastest output that showed it last (the outputs it entered
 * stay in current_outputs while it is hidden), 17 (60 Hz) if no output ever
 * showed it. The FIFO barrier timer (wlr_fifo_v1.c) and the frame callbacks
 * of hidden surfaces (types/scene/surface.c) both keep to it.
 */
int surface_hidden_refresh_msec(struct wlr_surface *surface);

#endif
