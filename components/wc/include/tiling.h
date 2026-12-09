/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_TILING_H
#define LABWC_TILING_H
#include <stdbool.h>
#include "common/edge.h"
struct view;
struct output;
struct wlr_box;
void tiling_init(void);
void tiling_finish(void);
void tiling_schedule(void);
void tiling_update_outline(struct view *view);
void tiling_constrain_geometry(struct view *view, struct wlr_box *box);
void tiling_forget(struct view *view);
void tiling_action(struct view *view, const char *command);
bool tiling_is_managed(struct view *view);
void tiling_place_on_output(struct view *view, struct output *output, const struct wlr_box *box, bool maximize);
bool tiling_drag_finish(struct view *view);
void tiling_output_changed(struct view *view, struct output *from, struct output *to);
bool tiling_resize_motion(struct view *view, double dx, double dy);
enum lab_edge tiling_divider_edge(double x, double y);
bool tiling_begin_divider_drag(double x, double y);
#endif
