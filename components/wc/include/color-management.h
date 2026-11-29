/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_COLOR_MANAGEMENT_H
#define LABWC_COLOR_MANAGEMENT_H

#include <stdbool.h>
#include <libxml/tree.h>
#include <wayland-server-core.h>

struct output;
struct wlr_output_state;
struct wlr_color_transform;

struct output_color_config {
	struct wl_list link;
	char *name;
	char *profile;
	bool calibration;
	int sdr_bit_depth;
};

void color_config_parse(xmlNode *node);
struct wlr_output_image_description;
void hdr_config_parse(xmlNode *node);
void output_color_hdr_description(const struct output *output,
	struct wlr_output_image_description *description);
void color_config_finish(void);
const struct output_color_config *color_config_get(const char *name);
void output_color_load(struct output *output);
void output_color_reconfigure(void);
struct wlr_color_transform *output_color_get_transform(struct output *output,
	const struct wlr_output_state *state);
void output_color_commit(struct output *output, bool success);
void output_color_finish(struct output *output);
void output_color_write_status(void);

#endif
