/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_WORKSPACE_CAPTURE_H
#define LABWC_WORKSPACE_CAPTURE_H

/*
 * tessel-workspace-capture-v1: one ext-image-capture source covering the
 * whole output layout (issue #119), for the ScreenCast portal's "Entire
 * workspace". Call once in server_init(); the source finds the output
 * layout, renderer and allocator when a capture starts.
 */
void workspace_capture_init(void);

/* The largest side of the workspace image */
#define WORKSPACE_CAPTURE_MAX_SIZE 16384

#endif /* LABWC_WORKSPACE_CAPTURE_H */
