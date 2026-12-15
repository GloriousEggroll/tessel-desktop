/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_OUTPUT_MIRROR_H
#define LABWC_OUTPUT_MIRROR_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <wayland-server-core.h>
#include <wlr/types/wlr_output.h>
#include <wlr/util/box.h>

struct output;

/*
 * An output that shows the picture of another one (its source), scaled to fit
 * on black. It is enabled but not in the output layout and has no scene
 * output, so it is not usable: no wl_output, windows, panels or lock surface.
 */
struct output_mirror {
	struct output *output;
	struct output *source; /* NULL once it went away */
	/* Off because the source is off (output power management) */
	bool asleep;

	struct wl_listener source_commit;

	/*
	 * The buffer the source shows, and how. It is only ever the newest
	 * one, which the source's backend holds as well, so the source's
	 * swapchain does not run out of buffers.
	 */
	struct wlr_buffer *buffer;
	struct wlr_fbox src_box; /* in the buffer */
	struct wlr_box dst_box;  /* on the source */
	int width, height;       /* of the source's mode */
	enum wl_output_transform transform;
	struct wlr_drm_syncobj_timeline *wait_timeline;
	uint64_t wait_point;

	/* Signalled when this output's own frame is drawn */
	struct wlr_drm_syncobj_timeline *timeline;
	uint64_t point;

	/* The source's gamma table (night light) where this renderer applies it */
	struct wlr_color_transform *lut, *lut_base, *lut_combined;
	bool lut_refused; /* by this output's hardware */
};

/* Life cycle, for output.c */
void output_mirror_create(struct output *output, struct output *source);
void output_mirror_destroy(struct output *output);
void output_mirror_set_source(struct output *output, struct output *source);
void output_mirror_handle_output_destroy(struct output *output);
void output_mirror_finish(void);

/* The output that this one is to show now: asked for, there and a screen itself */
struct output *output_mirror_wanted(struct output *output);

/* Draw the source's picture, black without one, and commit the pending state */
bool output_mirror_commit(struct output *output);
void output_mirror_frame(struct output *output);

/*
 * The control socket's "mirror-output <output> <source>|off". Returns why not,
 * or "".
 */
const char *output_mirror_request(const char *argument);

/* The mirrors asked for, by index. False past the last one. */
bool output_mirror_list(size_t index, const char **output, const char **source,
	bool *active);

#endif /* LABWC_OUTPUT_MIRROR_H */
