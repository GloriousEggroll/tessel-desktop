/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_OUTPUT_H
#define LABWC_OUTPUT_H

#include <wlr/types/wlr_output.h>
#include "common/edge.h"

#define LAB_NR_LAYERS (4)

struct output {
	struct wl_list link; /* server.outputs */
	struct wlr_output *wlr_output;
	struct wlr_output_state pending;
	bool hdr_reconfigure_pending;
	struct wlr_color_transform *color_transform, *color_pending;
	bool color_pending_valid;
	struct wlr_color_transform *color_description, *color_pending_description;
	char *color_profile, *color_pending_profile;
	const char *color_error;
    struct wlr_color_transform *hdr_correction, *hdr_correction_pending;
    char *hdr_correction_path, *hdr_correction_pending_path;
    char *hdr_correction_sha, *hdr_correction_pending_sha;
    uint64_t hdr_correction_identity, hdr_correction_pending_identity;
    bool hdr_correction_pending_valid;
    const char *hdr_correction_error;
	struct wlr_scene_output *scene_output;
	struct wlr_scene_tree *layer_tree[LAB_NR_LAYERS];
	struct wlr_scene_tree *layer_popup_tree;
	struct wlr_scene_tree *cycle_osd_tree;
	struct wlr_scene_tree *session_lock_tree;
	struct wlr_scene_buffer *workspace_osd;

	/* In output-relative scene coordinates */
	struct wlr_box usable_area;

	struct wl_list regions;  /* struct region.link */

	struct wl_listener destroy;
	struct wl_listener frame;
	struct wl_listener request_state;

	/*
	 * Unique power-of-two ID used in bitsets such as view->outputs.
	 * (This assumes there are never more than 64 outputs connected
	 * at once; wlr_scene_output has a similar limitation.)
	 *
	 * There's currently no attempt to maintain the same ID if the
	 * same physical output is disconnected and reconnected.
	 * However, IDs do get reused eventually if enough outputs are
	 * disconnected and connected again.
	 */
	uint64_t id_bit;

	/* Showing another output's picture instead of its own, output-mirror.c */
	struct output_mirror *mirror;
};

#undef LAB_NR_LAYERS

void output_init(void);
void output_finish(void);
struct output *output_from_wlr_output(struct wlr_output *wlr_output);
struct output *output_from_name(const char *name);
struct output *output_nearest_to(int lx, int ly);
struct output *output_nearest_to_cursor(void);

/**
 * output_get_adjacent() - get next output, in a given direction,
 * from a given output
 *
 * @output: reference output
 * @edge: direction in which to look for the nearest output
 * @wrap: if true, wrap around at layout edge
 *
 * Note: if output is NULL, the output nearest the cursor will be used as the
 * reference instead.
 */
struct output *output_get_adjacent(struct output *output,
	enum lab_edge edge, bool wrap);

/**
 * output_get_cycled() - Tessel: the next (@step 1) or previous (@step -1)
 * output after @output in the order of their connector names, compared as
 * people count ("DP-2" before "DP-10"), wrapping around. Only usable outputs
 * in the layout count; the arrangement of the outputs does not matter.
 * Returns NULL when there is no other one.
 */
struct output *output_get_cycled(struct output *output, int step);

bool output_is_usable(struct output *output);
void output_update_usable_area(struct output *output);
void output_update_all_usable_areas(bool layout_changed);
bool output_get_tearing_allowance(struct output *output);
struct wlr_box output_usable_area_in_layout_coords(struct output *output);
void handle_output_power_manager_set_mode(struct wl_listener *listener,
	void *data);
void output_enable_adaptive_sync(struct output *output, bool enabled);
void output_enable_hdr(struct output *output, struct wlr_output_state *os,
	bool enabled, bool silent);
/*
 * Whether HDR (PQ with BT.2020 primaries) can be turned on for the output; if
 * not, *unsupported_reason (when not NULL) says why.
 */
bool output_supports_hdr(const struct wlr_output *output,
	const char **unsupported_reason);
void output_state_setup_hdr(struct output *output, bool silent);
void output_reconfigure_hdr(void);
void output_reconfigure_adaptive_sync(void);

/**
 * Notifies whether a fullscreen view is displayed on the given output.
 * Depending on user config, this may enable/disable adaptive sync.
 *
 * Does nothing if output is NULL or disabled.
 */
void output_set_has_fullscreen_view(struct output *output,
	bool has_fullscreen_view);

/**
 * Check every output against the outputs that mirroring was asked for and
 * start, stop, blank or wake mirrors accordingly. Does nothing when no mirror
 * is wanted or shown.
 */
void output_mirrors_update(void);

/* The same, once the current event is handled */
void output_schedule_mirrors_update(void);

#endif // LABWC_OUTPUT_H
