// SPDX-License-Identifier: GPL-2.0-only
/*
 * An output that shows the same picture as another one ("Mirror" in the
 * display settings), for instance a projector next to a laptop.
 *
 * Each frame the source commits is drawn once more, from its finished buffer.
 * That is exactly what the source shows (windows, panels, lock screen,
 * magnifier), also when a fullscreen program's buffer goes to the source's
 * display directly, and costs the source nothing: it neither waits for the
 * mirror nor changes how it draws. The pointer is usually not in that buffer
 * but on a hardware plane, so it is drawn on top.
 *
 * The mirror draws at its own pace, always the newest frame, and only after
 * the source committed one.
 *
 * Which output mirrors which is kept by connector name until it is changed, so
 * that it holds again when a monitor comes back. output_mirrors_update() in
 * output.c compares it with the outputs there are.
 */
#include "output-mirror.h"
#include <assert.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <wlr/backend.h>
#include <wlr/render/allocator.h>
#include <wlr/render/color.h>
#include <wlr/render/drm_syncobj.h>
#include <wlr/render/pass.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/render/wlr_texture.h>
#include <wlr/types/wlr_buffer.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/util/log.h>
#include <wlr/util/transform.h>
#include "color-management.h"
#include "common/macros.h"
#include "common/mem.h"
#include "common/scene-helpers.h"
#include "labwc.h"
#include "output.h"
#include "output-virtual.h"

struct mirror_wish {
	struct wl_list link;
	char *output, *source; /* connector names */
};

static struct wl_list wishes = { &wishes, &wishes };

static struct mirror_wish *
wish_for(const char *name)
{
	struct mirror_wish *wish;
	wl_list_for_each(wish, &wishes, link) {
		if (!strcasecmp(wish->output, name)) {
			return wish;
		}
	}
	return NULL;
}

static void
wish_destroy(struct mirror_wish *wish)
{
	wl_list_remove(&wish->link);
	free(wish->output);
	free(wish->source);
	free(wish);
}

/* Any connected output, usable or not */
static struct output *
connected_output(const char *name)
{
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		if (!strcasecmp(output->wlr_output->name, name)
				&& !output_virtual_is_fallback(output->wlr_output)) {
			return output;
		}
	}
	return NULL;
}

struct output *
output_mirror_wanted(struct output *output)
{
	struct mirror_wish *wish = wish_for(output->wlr_output->name);
	struct output *source = wish ? connected_output(wish->source) : NULL;
	/*
	 * The source is in the layout: on, or only asleep. One that is to be a
	 * mirror itself is none to look at. output_mirror_request() keeps the
	 * wishes free of loops, so this ends.
	 */
	if (!source || source == output || !source->scene_output
			|| output_mirror_wanted(source)) {
		return NULL;
	}
	return source;
}

static void
drop_buffer(struct output_mirror *mirror)
{
	wlr_buffer_unlock(mirror->buffer);
	mirror->buffer = NULL;
	wlr_drm_syncobj_timeline_unref(mirror->wait_timeline);
	mirror->wait_timeline = NULL;
}

static void
take_buffer(struct output_mirror *mirror, const struct wlr_output_state *state)
{
	struct wlr_output *source = mirror->source->wlr_output;

	drop_buffer(mirror);
	mirror->buffer = wlr_buffer_lock(state->buffer);
	if (state->committed & WLR_OUTPUT_STATE_WAIT_TIMELINE) {
		mirror->wait_timeline =
			wlr_drm_syncobj_timeline_ref(state->wait_timeline);
		mirror->wait_point = state->wait_point;
	}

	/* An empty box means the whole buffer, at its own size */
	mirror->src_box = state->buffer_src_box;
	if (wlr_fbox_empty(&mirror->src_box)) {
		mirror->src_box = (struct wlr_fbox){
			.width = state->buffer->width,
			.height = state->buffer->height,
		};
	}
	mirror->dst_box = state->buffer_dst_box;
	if (wlr_box_empty(&mirror->dst_box)) {
		mirror->dst_box.width = mirror->src_box.width;
		mirror->dst_box.height = mirror->src_box.height;
	}
	mirror->width = source->width;
	mirror->height = source->height;
	mirror->transform = source->transform;
}

static void
handle_source_commit(struct wl_listener *listener, void *data)
{
	struct output_mirror *mirror =
		wl_container_of(listener, mirror, source_commit);
	const struct wlr_output_event_commit *event = data;
	const struct wlr_output_state *state = event->state;

	if (state->committed & WLR_OUTPUT_STATE_ENABLED) {
		/* Sleep or wake with the source */
		output_schedule_mirrors_update();
	}
	if (!event->output->enabled) {
		drop_buffer(mirror);
	} else if (state->committed & WLR_OUTPUT_STATE_BUFFER) {
		take_buffer(mirror, state);
	}
	if (mirror->output->wlr_output->enabled) {
		wlr_output_schedule_frame(mirror->output->wlr_output);
	}
}

static void
detach_source(struct output_mirror *mirror)
{
	if (mirror->source) {
		wl_list_remove(&mirror->source_commit.link);
		mirror->source = NULL;
	}
	/* Nothing of what it showed may stay */
	drop_buffer(mirror);
}

void
output_mirror_set_source(struct output *output, struct output *source)
{
	struct output_mirror *mirror = output->mirror;

	detach_source(mirror);
	mirror->source = source;
	mirror->source_commit.notify = handle_source_commit;
	wl_signal_add(&source->wlr_output->events.commit, &mirror->source_commit);

	if (output->wlr_output->enabled) {
		wlr_output_schedule_frame(output->wlr_output);
	}
	/* There is no way to ask for the buffer it shows, so draw a new one */
	if (source->scene_output && source->wlr_output->enabled) {
		lab_wlr_scene_output_damage_whole(source->scene_output);
		wlr_output_schedule_frame(source->wlr_output);
	}
}

/*
 * Panels and wallpapers stay on the output's scene trees until their programs
 * notice that it is gone. They must not show up on another output that takes
 * the place this one had.
 */
static void
show_trees(struct output *output, bool show)
{
	for (size_t i = 0; i < ARRAY_SIZE(output->layer_tree); i++) {
		wlr_scene_node_set_enabled(&output->layer_tree[i]->node, show);
	}
	wlr_scene_node_set_enabled(&output->layer_popup_tree->node, show);
	wlr_scene_node_set_enabled(&output->cycle_osd_tree->node, show);
	wlr_scene_node_set_enabled(&output->session_lock_tree->node, show);
}

void
output_mirror_create(struct output *output, struct output *source)
{
	assert(!output->mirror);
	struct wlr_output *wlr_output = output->wlr_output;
	struct output_mirror *mirror = znew(*mirror);

	mirror->output = output;
	output->mirror = mirror;
	show_trees(output, false);

	/* Explicit synchronization, where wlr_scene_output_create() uses it */
	int drm_fd = wlr_backend_get_drm_fd(wlr_output->backend);
	if (drm_fd >= 0 && wlr_output->backend->features.timeline
			&& wlr_output->renderer->features.timeline) {
		mirror->timeline = wlr_drm_syncobj_timeline_create(drm_fd);
	}
	output_mirror_set_source(output, source);
}

void
output_mirror_destroy(struct output *output)
{
	struct output_mirror *mirror = output->mirror;
	if (!mirror) {
		return;
	}
	detach_source(mirror);
	if (mirror->timeline) {
		wlr_drm_syncobj_timeline_signal(mirror->timeline, UINT64_MAX);
		wlr_drm_syncobj_timeline_unref(mirror->timeline);
	}
	wlr_color_transform_unref(mirror->lut);
	wlr_color_transform_unref(mirror->lut_base);
	wlr_color_transform_unref(mirror->lut_combined);
	free(mirror);
	output->mirror = NULL;
	show_trees(output, true);

	if (output->wlr_output->enabled && output->wlr_output->WLR_PRIVATE.color_transform) {
		/* The source's gamma table, not this output's */
		wlr_output_state_set_color_transform(&output->pending, NULL);
	}
}

void
output_mirror_handle_output_destroy(struct output *output)
{
	output_mirror_destroy(output);

	struct output *other;
	wl_list_for_each(other, &server.outputs, link) {
		if (other->mirror && other->mirror->source == output) {
			detach_source(other->mirror);
			output_schedule_mirrors_update();
		}
	}
}

void
output_mirror_finish(void)
{
	struct mirror_wish *wish, *next;
	wl_list_for_each_safe(wish, next, &wishes, link) {
		wish_destroy(wish);
	}
}

/*
 * Where the source's picture goes on an output of @width x @height (as seen,
 * not as the panel is mounted): as large as fits, in the middle.
 */
static struct wlr_box
fit(int source_width, int source_height, int width, int height)
{
	double scale = fmin((double)width / source_width,
		(double)height / source_height);
	struct wlr_box box = {
		.width = MIN(width, MAX(1, (int)round(source_width * scale))),
		.height = MIN(height, MAX(1, (int)round(source_height * scale))),
	};
	box.x = (width - box.width) / 2;
	box.y = (height - box.height) / 2;
	return box;
}

/* @box on the source, as seen, to its place inside @area */
static struct wlr_box
place(const struct wlr_box *box, int source_width, int source_height,
		const struct wlr_box *area)
{
	double sx = (double)area->width / source_width;
	double sy = (double)area->height / source_height;
	int left = round(box->x * sx), right = round((box->x + box->width) * sx);
	int top = round(box->y * sy), bottom = round((box->y + box->height) * sy);
	return (struct wlr_box){
		.x = area->x + left, .y = area->y + top,
		.width = MAX(1, right - left), .height = MAX(1, bottom - top),
	};
}

/* How the source's buffer is encoded, for conversion to this output's SDR */
static void
set_encoding(struct wlr_render_texture_options *options,
		const struct output *source, struct wlr_color_primaries *primaries,
		float *multiplier)
{
	const struct wlr_output_image_description *description =
		source->wlr_output->image_description;
	if (description) {
		struct wlr_color_luminances from, to;
		wlr_color_transfer_function_get_default_luminance(
			description->transfer_function, &from);
		wlr_color_transfer_function_get_default_luminance(
			WLR_COLOR_TRANSFER_FUNCTION_SRGB, &to);
		if (description->reference_luminance > 0) {
			from.reference = description->reference_luminance;
		}
		/* The source's SDR white becomes white; what is brighter clips */
		*multiplier = (to.reference / from.reference) * (from.max / to.max);
		wlr_color_primaries_from_named(primaries, description->primaries);
		options->transfer_function = description->transfer_function;
		options->primaries = primaries;
		options->luminance_multiplier = multiplier;
	} else if (source->color_transform && source->color_description
			&& server.renderer->features.input_color_transform) {
		/* Undo the source's ICC profile */
		options->color_transform = source->color_description;
	}
}

/*
 * The source's hardware may apply a gamma table (night light) to the buffer it
 * shows. Let this output's hardware do the same if it has the same kind of
 * table, else the renderer if it can.
 */
static struct wlr_color_transform *
output_transform(struct output *output, struct wlr_output_state *state)
{
	struct output_mirror *mirror = output->mirror;
	struct wlr_output *wlr_output = output->wlr_output;
	struct wlr_color_transform *base = output_color_get_transform(output, state);
	struct wlr_color_transform *lut = mirror->source && mirror->buffer
		? mirror->source->wlr_output->WLR_PRIVATE.color_transform : NULL;

	size_t size = wlr_output_get_gamma_size(wlr_output);
	bool hardware = !lut || (!mirror->lut_refused && size > 0
		&& size == wlr_output_get_gamma_size(mirror->source->wlr_output));
	struct wlr_color_transform *wanted = hardware ? lut : NULL;
	if (size > 0 && wlr_output->WLR_PRIVATE.color_transform != wanted) {
		wlr_output_state_set_color_transform(state, wanted);
	}
	if (hardware || !wlr_output->renderer->features.output_color_transform) {
		return base;
	}

	if (!mirror->lut_combined || mirror->lut != lut || mirror->lut_base != base) {
		wlr_color_transform_unref(mirror->lut);
		wlr_color_transform_unref(mirror->lut_base);
		wlr_color_transform_unref(mirror->lut_combined);
		mirror->lut = wlr_color_transform_ref(lut);
		mirror->lut_base = base ? wlr_color_transform_ref(base) : NULL;
		struct wlr_color_transform *encode = base
			? wlr_color_transform_ref(base)
			: wlr_color_transform_init_linear_to_inverse_eotf(
				WLR_COLOR_TRANSFER_FUNCTION_GAMMA22);
		struct wlr_color_transform *steps[] = { encode, lut };
		mirror->lut_combined = encode
			? wlr_color_transform_init_pipeline(steps, ARRAY_SIZE(steps))
			: NULL;
		wlr_color_transform_unref(encode);
	}
	return mirror->lut_combined ? mirror->lut_combined : base;
}

static void
draw_source(struct output *output, struct wlr_render_pass *pass,
		struct wlr_texture *texture, enum wl_output_transform transform,
		int width, int height)
{
	struct output_mirror *mirror = output->mirror;
	struct output *source = mirror->source;

	/* Both as seen: turned with their rotation */
	int source_width = mirror->width, source_height = mirror->height;
	wlr_output_transform_coords(mirror->transform, &source_width, &source_height);
	int seen_width = width, seen_height = height;
	wlr_output_transform_coords(transform, &seen_width, &seen_height);
	struct wlr_box area =
		fit(source_width, source_height, seen_width, seen_height);
	bool same_size = area.width == source_width && area.height == source_height;

	/* A program's own buffer may stick out of the source's screen */
	struct wlr_box visible;
	wlr_box_transform(&visible, &area, wlr_output_transform_invert(transform),
		seen_width, seen_height);
	pixman_region32_t clip;
	pixman_region32_init_rect(&clip, visible.x, visible.y,
		visible.width, visible.height);

	struct wlr_box box;
	wlr_box_transform(&box, &mirror->dst_box, mirror->transform,
		mirror->width, mirror->height);
	box = place(&box, source_width, source_height, &area);
	wlr_box_transform(&box, &box, wlr_output_transform_invert(transform),
		seen_width, seen_height);

	struct wlr_color_primaries primaries;
	float multiplier;
	struct wlr_render_texture_options options = {
		.texture = texture,
		.src_box = mirror->src_box,
		.dst_box = box,
		.clip = &clip,
		.transform = wlr_output_transform_compose(
			wlr_output_transform_invert(mirror->transform), transform),
		.filter_mode = same_size
			? WLR_SCALE_FILTER_NEAREST : WLR_SCALE_FILTER_BILINEAR,
		.wait_timeline = mirror->wait_timeline,
		.wait_point = mirror->wait_point,
	};
	set_encoding(&options, source, &primaries, &multiplier);
	wlr_render_pass_add_texture(pass, &options);

	/* Software cursors are in the source's buffer already */
	struct wlr_output_cursor *cursor = source->wlr_output->hardware_cursor;
	if (cursor && cursor->enabled && cursor->visible && cursor->texture) {
		box = (struct wlr_box){
			.x = cursor->x - cursor->hotspot_x,
			.y = cursor->y - cursor->hotspot_y,
			.width = cursor->width,
			.height = cursor->height,
		};
		box = place(&box, source_width, source_height, &area);
		wlr_box_transform(&box, &box, wlr_output_transform_invert(transform),
			seen_width, seen_height);
		wlr_render_pass_add_texture(pass, &(struct wlr_render_texture_options){
			.texture = cursor->texture,
			.src_box = cursor->src_box,
			.dst_box = box,
			.clip = &clip,
			.transform = wlr_output_transform_compose(
				wlr_output_transform_invert(cursor->transform), transform),
			.filter_mode = same_size
				? WLR_SCALE_FILTER_NEAREST : WLR_SCALE_FILTER_BILINEAR,
			.wait_timeline = cursor->wait_timeline,
			.wait_point = cursor->wait_point,
		});
	}
	pixman_region32_fini(&clip);
}

static bool
render(struct output *output, struct wlr_output_state *state)
{
	struct output_mirror *mirror = output->mirror;
	struct wlr_output *wlr_output = output->wlr_output;

	/* With direct scan-out the buffer is a program's, which has a texture */
	struct wlr_texture *texture = NULL, *own_texture = NULL;
	if (mirror->source && mirror->buffer) {
		struct wlr_client_buffer *client_buffer =
			wlr_client_buffer_get(mirror->buffer);
		if (client_buffer) {
			texture = client_buffer->texture;
		} else {
			texture = own_texture = wlr_texture_from_buffer(
				wlr_output->renderer, mirror->buffer);
		}
		if (!texture) {
			wlr_log(WLR_ERROR, "Cannot read the picture of %s for %s",
				mirror->source->wlr_output->name, wlr_output->name);
		}
	}

	struct wlr_buffer_pass_options options = {
		.color_transform = output_transform(output, state),
	};
	if (mirror->timeline) {
		options.signal_timeline = mirror->timeline;
		options.signal_point = ++mirror->point;
	}
	struct wlr_render_pass *pass =
		wlr_output_begin_render_pass(wlr_output, state, &options);
	if (!pass) {
		wlr_texture_destroy(own_texture);
		return false;
	}

	int width = state->buffer->width, height = state->buffer->height;
	wlr_render_pass_add_rect(pass, &(struct wlr_render_rect_options){
		.box = { .width = width, .height = height },
		.color = { .a = 1 },
		.blend_mode = WLR_RENDER_BLEND_MODE_NONE,
	});
	if (texture) {
		enum wl_output_transform transform =
			(state->committed & WLR_OUTPUT_STATE_TRANSFORM)
				? state->transform : wlr_output->transform;
		draw_source(output, pass, texture, transform, width, height);
	}
	bool ok = wlr_render_pass_submit(pass);
	wlr_texture_destroy(own_texture);
	if (ok && mirror->timeline) {
		wlr_output_state_set_wait_timeline(state, mirror->timeline,
			mirror->point);
	}
	return ok;
}

bool
output_mirror_commit(struct output *output)
{
	struct output_mirror *mirror = output->mirror;
	struct wlr_output *wlr_output = output->wlr_output;
	struct wlr_output_state *state = &output->pending;

	if (!render(output, state)) {
		output_color_commit(output, false);
		return false;
	}
	if ((state->committed & WLR_OUTPUT_STATE_COLOR_TRANSFORM)
			&& state->color_transform
			&& !wlr_output_test_state(wlr_output, state)) {
		/* Draw it with the table applied, or without night light */
		mirror->lut_refused = true;
		state->committed &= ~(WLR_OUTPUT_STATE_COLOR_TRANSFORM
			| WLR_OUTPUT_STATE_BUFFER | WLR_OUTPUT_STATE_WAIT_TIMELINE);
		if (!render(output, state)) {
			output_color_commit(output, false);
			return false;
		}
	}

	bool color_changed = output->color_pending_valid || (state->committed
		& (WLR_OUTPUT_STATE_IMAGE_DESCRIPTION | WLR_OUTPUT_STATE_RENDER_FORMAT
			| WLR_OUTPUT_STATE_ENABLED));
	bool committed = wlr_output_commit_state(wlr_output, state);
	output_color_commit(output, committed);
	if (color_changed) {
		output_color_write_status();
	}
	if (!committed) {
		wlr_log(WLR_INFO, "Failed to commit mirror %s", wlr_output->name);
		return false;
	}
	wlr_output_state_finish(state);
	wlr_output_state_init(state);
	return true;
}

void
output_mirror_frame(struct output *output)
{
	/* Only after the source committed a frame or this output changed */
	if (!output->wlr_output->needs_frame && !output->pending.committed) {
		return;
	}
	if (!output_mirror_commit(output)) {
		/* The source's next frame tries again, without the refused change */
		wlr_output_state_finish(&output->pending);
		wlr_output_state_init(&output->pending);
	}
}

const char *
output_mirror_request(const char *argument)
{
	const char *space = strchr(argument, ' ');
	if (!space || space == argument || !space[1]) {
		return "Invalid mirror request.";
	}
	char name[128];
	if ((size_t)(space - argument) >= sizeof(name)) {
		return "No such output.";
	}
	memcpy(name, argument, space - argument);
	name[space - argument] = '\0';
	const char *source_name = space + 1;

	struct mirror_wish *wish = wish_for(name);
	if (!strcmp(source_name, "off")) {
		if (wish) {
			wish_destroy(wish);
			output_mirrors_update();
		}
		return "";
	}

	struct output *output = connected_output(name);
	struct output *source = connected_output(source_name);
	if (!output || !source) {
		return "No such output.";
	}
	if (output == source) {
		return "A display cannot mirror itself.";
	}
	/* No loops, also not through outputs that are not connected now */
	for (struct mirror_wish *next = wish_for(source_name); next;
			next = wish_for(next->source)) {
		if (!strcasecmp(next->source, name)) {
			return "That display mirrors this one.";
		}
	}
	if (source->mirror) {
		return "That display is a mirror itself.";
	}

	if (!wish) {
		wish = znew(*wish);
		wish->output = xstrdup(output->wlr_output->name);
		wl_list_insert(wishes.prev, &wish->link);
	}
	free(wish->source);
	wish->source = xstrdup(source->wlr_output->name);
	output_mirrors_update();

	if (output_mirror_wanted(output) && !output->mirror && output->scene_output) {
		wish_destroy(wish);
		return "The display refused to show the picture.";
	}
	return "";
}

bool
output_mirror_list(size_t index, const char **output, const char **source,
		bool *active)
{
	struct mirror_wish *wish;
	wl_list_for_each(wish, &wishes, link) {
		if (index-- > 0) {
			continue;
		}
		struct output *mirror = connected_output(wish->output);
		*output = wish->output;
		*source = wish->source;
		*active = mirror && mirror->mirror && mirror->mirror->source
			&& !strcasecmp(mirror->mirror->source->wlr_output->name,
				wish->source);
		return true;
	}
	return false;
}
