// SPDX-License-Identifier: GPL-2.0-only
/*
 * tessel-workspace-capture-v1 (issue #119): the whole output layout as one
 * ext-image-capture-source-v1, for the ScreenCast portal's "Entire workspace".
 *
 * The source keeps one image of the layout's bounding box at the largest
 * output scale. While a capture session runs, every output's committed buffer
 * is drawn into its place in that image, only where the output's own frame
 * damage says it changed. Each such update is a frame of the source, with the
 * damage in image coordinates, so ext-image-copy-capture-v1 copies only what
 * changed and frames arrive as fast as the fastest output draws. Nothing is
 * rendered a second time: the outputs render as they always do, and the
 * capture only copies from their buffers (the same way the per-output source
 * of wlroots does).
 */
#define _POSIX_C_SOURCE 200809L
#include "workspace-capture.h"
#include <assert.h>
#include <drm_fourcc.h>
#include <math.h>
#include <stdlib.h>
#include <time.h>
#include <wayland-server-core.h>
#include <wlr/interfaces/wlr_ext_image_capture_source_v1.h>
#include <wlr/interfaces/wlr_output.h>
#include <wlr/render/allocator.h>
#include <wlr/render/drm_format_set.h>
#include <wlr/render/swapchain.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/types/wlr_ext_image_capture_source_v1.h>
#include <wlr/types/wlr_ext_image_copy_capture_v1.h>
#include <wlr/types/wlr_output.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/util/box.h>
#include <wlr/util/log.h>
#include <wlr/util/region.h>
#include <wlr/util/transform.h>
#include "common/macros.h"
#include "common/mem.h"
#include "labwc.h"
#include "tessel-workspace-capture-v1-protocol.h"

#define MANAGER_VERSION 1

/* How long the first frame waits for every output to draw once */
#define READY_TIMEOUT_MS 250

struct workspace_output {
	struct workspace_source *source;
	struct wlr_output *output;
	/* Where the output goes in the image */
	struct wlr_box dst;
	/* The image does not show this output yet: copy all of the next buffer */
	bool fresh;
	bool seen; /* still in the layout (layout_update) */
	bool cursors_locked;
	struct wl_listener commit;
	struct wl_listener destroy;
	struct wl_list link; /* workspace_source.outputs */
};

struct workspace_source {
	struct wlr_ext_image_capture_source_v1 base;

	size_t num_started;
	bool with_cursors;

	/* The image; its renderer is the one it was made with */
	struct wlr_renderer *renderer;
	struct wlr_swapchain *swapchain;
	struct wlr_buffer *buffer;

	/* The layout box the image shows, and its pixels per layout unit */
	struct wlr_box box;
	double scale;

	struct wl_list outputs; /* workspace_output.link */

	/* Every output has drawn into the image since it was (re)made */
	bool ready;

	struct wl_event_source *update_idle;
	struct wl_event_source *frame_idle;
	struct wl_event_source *ready_timer;

	struct wlr_output_layout *layout;
	struct wl_listener layout_change;
	struct wl_listener layout_destroy;
};

struct workspace_frame_event {
	struct wlr_ext_image_capture_source_v1_frame_event base;
	struct timespec when;
};

static struct workspace_source *workspace;
static struct wl_global *manager_global;
static struct wl_listener display_destroy;

/*
 * The image size: the layout box times the scale, scaled down so that
 * neither side exceeds WORKSPACE_CAPTURE_MAX_SIZE. Returns the scale used.
 */
static double
image_size(const struct wlr_box *box, double max_scale, int *width, int *height)
{
	double scale = max_scale > 0 ? max_scale : 1.0;
	int longest = box->width > box->height ? box->width : box->height;
	if (longest > 0 && longest * scale > WORKSPACE_CAPTURE_MAX_SIZE) {
		scale = (double)WORKSPACE_CAPTURE_MAX_SIZE / longest;
	}
	*width = lround(box->width * scale);
	*height = lround(box->height * scale);
	if (*width < 1) {
		*width = 1;
	}
	if (*height < 1) {
		*height = 1;
	}
	return scale;
}

/* Neighbouring layout boxes get neighbouring pixels, without gaps or overlap */
static void
image_box(const struct wlr_box *workspace_box, double scale,
		const struct wlr_box *box, struct wlr_box *dst)
{
	long x1 = lround((box->x - workspace_box->x) * scale);
	long y1 = lround((box->y - workspace_box->y) * scale);
	long x2 = lround((box->x + box->width - workspace_box->x) * scale);
	long y2 = lround((box->y + box->height - workspace_box->y) * scale);
	*dst = (struct wlr_box){
		.x = x1, .y = y1, .width = x2 - x1, .height = y2 - y1,
	};
}

/*
 * Output buffer damage to image coordinates. The buffer shows the output's
 * part of the layout turned by the output's transform; dst is that part in
 * the image. One pixel more on each side covers the bilinear filter.
 */
static void
damage_to_image(pixman_region32_t *image_damage, const pixman_region32_t *damage,
		int buffer_width, int buffer_height, enum wl_output_transform transform,
		const struct wlr_box *dst)
{
	wlr_region_transform(image_damage, damage,
		wlr_output_transform_invert(transform), buffer_width, buffer_height);
	int width = buffer_width, height = buffer_height;
	if (transform & WL_OUTPUT_TRANSFORM_90) {
		width = buffer_height;
		height = buffer_width;
	}
	if (width > 0 && height > 0) {
		wlr_region_scale_xy(image_damage, image_damage,
			(float)dst->width / width, (float)dst->height / height);
	}
	pixman_region32_translate(image_damage, dst->x, dst->y);
	wlr_region_expand(image_damage, image_damage, 1);
	pixman_region32_intersect_rect(image_damage, image_damage,
		dst->x, dst->y, dst->width, dst->height);
}

static void
emit_frame(struct workspace_source *source, const pixman_region32_t *damage)
{
	struct workspace_frame_event event = { .base = { .damage = damage } };
	clock_gettime(CLOCK_MONOTONIC, &event.when);
	wl_signal_emit_mutable(&source->base.events.frame, &event.base);
}

static void
emit_full_frame(struct workspace_source *source)
{
	if (!source->buffer) {
		return;
	}
	pixman_region32_t damage;
	pixman_region32_init_rect(&damage, 0, 0,
		source->buffer->width, source->buffer->height);
	emit_frame(source, &damage);
	pixman_region32_fini(&damage);
}

static void
check_ready(struct workspace_source *source)
{
	if (source->ready) {
		return;
	}
	struct workspace_output *output;
	wl_list_for_each(output, &source->outputs, link) {
		if (output->fresh) {
			return;
		}
	}
	source->ready = true;
	if (source->ready_timer) {
		wl_event_source_timer_update(source->ready_timer, 0);
	}
	emit_full_frame(source);
}

static int
handle_ready_timeout(void *data)
{
	struct workspace_source *source = data;
	if (!source->ready && source->num_started > 0) {
		/* An output that does not draw (switched off) stays black */
		wlr_log(WLR_DEBUG, "workspace capture: not every output drew, starting anyway");
		source->ready = true;
		emit_full_frame(source);
	}
	return 0;
}

static void
image_destroy(struct workspace_source *source)
{
	wlr_buffer_unlock(source->buffer);
	source->buffer = NULL;
	wlr_swapchain_destroy(source->swapchain);
	source->swapchain = NULL;
	source->renderer = NULL;
}

static bool
image_create(struct workspace_source *source, int width, int height)
{
	image_destroy(source);
	if (!server.renderer || !server.allocator) {
		return false;
	}
	/*
	 * 8-bit RGB, whatever the outputs use (10-bit or floating point ones
	 * are converted when drawn): every consumer takes it. An output's own
	 * format is best for the GPU when it is that already.
	 */
	const struct wlr_drm_format *format = NULL;
	struct wlr_output_layout_output *l_output;
	wl_list_for_each(l_output, &source->layout->outputs, link) {
		struct wlr_swapchain *swapchain = l_output->output->swapchain;
		if (l_output->output->enabled && swapchain
				&& (swapchain->format.format == DRM_FORMAT_XRGB8888
				|| swapchain->format.format == DRM_FORMAT_ARGB8888)) {
			format = &swapchain->format;
			break;
		}
	}
	struct wlr_drm_format_set implicit = {0};
	if (!format) {
		/* The driver's own choice of layout */
		wlr_drm_format_set_add(&implicit, DRM_FORMAT_XRGB8888, DRM_FORMAT_MOD_INVALID);
		format = wlr_drm_format_set_get(&implicit, DRM_FORMAT_XRGB8888);
	}
	if (!format) {
		wlr_log(WLR_ERROR, "workspace capture: no image format");
		return false;
	}
	source->swapchain = wlr_swapchain_create(server.allocator, width, height, format);
	wlr_drm_format_set_finish(&implicit);
	if (!source->swapchain) {
		wlr_log(WLR_ERROR, "workspace capture: cannot allocate a %dx%d image",
			width, height);
		return false;
	}
	source->buffer = wlr_swapchain_acquire(source->swapchain);
	if (!source->buffer) {
		wlr_log(WLR_ERROR, "workspace capture: cannot allocate a %dx%d image",
			width, height);
		image_destroy(source);
		return false;
	}
	source->renderer = server.renderer;
	/* Tells the sessions the new size */
	wlr_ext_image_capture_source_v1_set_constraints_from_swapchain(&source->base,
		source->swapchain, source->renderer);
	return true;
}

static void
image_clear(struct workspace_source *source)
{
	struct wlr_render_pass *pass = wlr_renderer_begin_buffer_pass(
		source->renderer, source->buffer, NULL);
	if (!pass) {
		return;
	}
	wlr_render_pass_add_rect(pass, &(struct wlr_render_rect_options){
		.box = { .width = source->buffer->width, .height = source->buffer->height },
		.color = { .r = 0, .g = 0, .b = 0, .a = 1 },
		.blend_mode = WLR_RENDER_BLEND_MODE_NONE,
	});
	wlr_render_pass_submit(pass);
}

static void schedule_update(struct workspace_source *source);

static void
output_draw(struct workspace_output *output, struct wlr_buffer *buffer,
		const pixman_region32_t *buffer_damage)
{
	struct workspace_source *source = output->source;
	pixman_region32_t damage;
	pixman_region32_init(&damage);
	damage_to_image(&damage, buffer_damage, buffer->width, buffer->height,
		output->output->transform, &output->dst);
	if (pixman_region32_empty(&damage)) {
		pixman_region32_fini(&damage);
		return;
	}

	bool ok = false;
	struct wlr_texture *texture = wlr_texture_from_buffer(source->renderer, buffer);
	if (texture) {
		struct wlr_render_pass *pass = wlr_renderer_begin_buffer_pass(
			source->renderer, source->buffer, NULL);
		if (pass) {
			wlr_render_pass_add_texture(pass, &(struct wlr_render_texture_options){
				.texture = texture,
				.src_box = { .width = buffer->width, .height = buffer->height },
				.dst_box = output->dst,
				.transform = wlr_output_transform_invert(output->output->transform),
				.clip = &damage,
				.filter_mode = WLR_SCALE_FILTER_BILINEAR,
				.blend_mode = WLR_RENDER_BLEND_MODE_NONE,
			});
			ok = wlr_render_pass_submit(pass);
		}
		wlr_texture_destroy(texture);
	}
	if (!ok) {
		wlr_log(WLR_DEBUG, "workspace capture: cannot copy from %s",
			output->output->name);
		pixman_region32_fini(&damage);
		return;
	}

	output->fresh = false;
	if (source->ready) {
		emit_frame(source, &damage);
	} else {
		check_ready(source);
	}
	pixman_region32_fini(&damage);
}

static void
handle_output_commit(struct wl_listener *listener, void *data)
{
	struct workspace_output *output = wl_container_of(listener, output, commit);
	struct workspace_source *source = output->source;
	struct wlr_output_event_commit *event = data;
	const struct wlr_output_state *state = event->state;

	if (state->committed & (WLR_OUTPUT_STATE_MODE | WLR_OUTPUT_STATE_SCALE
			| WLR_OUTPUT_STATE_TRANSFORM | WLR_OUTPUT_STATE_ENABLED)) {
		/* Its place in the image changes: draw it after the update */
		schedule_update(source);
		return;
	}
	if (!(state->committed & WLR_OUTPUT_STATE_BUFFER) || !state->buffer
			|| !source->buffer) {
		return;
	}
	if (source->renderer != server.renderer) {
		/* The GPU was reset: the image belongs to the old renderer */
		schedule_update(source);
		return;
	}

	struct wlr_buffer *buffer = state->buffer;
	pixman_region32_t damage;
	if (!output->fresh && (state->committed & WLR_OUTPUT_STATE_DAMAGE)) {
		pixman_region32_init(&damage);
		pixman_region32_copy(&damage, &state->damage);
	} else {
		pixman_region32_init_rect(&damage, 0, 0, buffer->width, buffer->height);
	}
	output_draw(output, buffer, &damage);
	pixman_region32_fini(&damage);
}

static void
output_remove(struct workspace_output *output, bool output_alive)
{
	if (output_alive) {
		wlr_output_lock_attach_render(output->output, false);
		if (output->cursors_locked) {
			wlr_output_lock_software_cursors(output->output, false);
		}
	}
	wl_list_remove(&output->commit.link);
	wl_list_remove(&output->destroy.link);
	wl_list_remove(&output->link);
	free(output);
}

static void
handle_output_destroy(struct wl_listener *listener, void *data)
{
	struct workspace_output *output = wl_container_of(listener, output, destroy);
	struct workspace_source *source = output->source;
	output_remove(output, false);
	schedule_update(source);
}

static struct workspace_output *
output_add(struct workspace_source *source, struct wlr_output *wlr_output)
{
	struct workspace_output *output = znew(*output);
	output->source = source;
	output->output = wlr_output;
	output->commit.notify = handle_output_commit;
	wl_signal_add(&wlr_output->events.commit, &output->commit);
	output->destroy.notify = handle_output_destroy;
	wl_signal_add(&wlr_output->events.destroy, &output->destroy);
	/* Composited frames only, so that every buffer can be copied from */
	wlr_output_lock_attach_render(wlr_output, true);
	if (source->with_cursors) {
		wlr_output_lock_software_cursors(wlr_output, true);
		output->cursors_locked = true;
	}
	wl_list_insert(source->outputs.prev, &output->link);
	return output;
}

static void
outputs_clear(struct workspace_source *source)
{
	struct workspace_output *output, *tmp;
	wl_list_for_each_safe(output, tmp, &source->outputs, link) {
		output_remove(output, true);
	}
}

/*
 * Follow the layout: which outputs, where, at what size. A new size makes a
 * new image and new buffer constraints; any change redraws the image from
 * every output's next frame, with black where no output is.
 */
static void
layout_update(struct workspace_source *source)
{
	if (source->update_idle) {
		wl_event_source_remove(source->update_idle);
		source->update_idle = NULL;
	}
	if (source->num_started == 0 || !source->layout) {
		return;
	}

	struct wlr_box box = {0};
	double max_scale = 0;
	bool any = false;
	struct wlr_output_layout_output *l_output;
	wl_list_for_each(l_output, &source->layout->outputs, link) {
		struct wlr_output *wlr_output = l_output->output;
		struct wlr_box output_box;
		wlr_output_layout_get_box(source->layout, wlr_output, &output_box);
		if (!wlr_output->enabled || wlr_box_empty(&output_box)) {
			continue;
		}
		if (any) {
			int x2 = MAX(box.x + box.width, output_box.x + output_box.width);
			int y2 = MAX(box.y + box.height, output_box.y + output_box.height);
			box.x = MIN(box.x, output_box.x);
			box.y = MIN(box.y, output_box.y);
			box.width = x2 - box.x;
			box.height = y2 - box.y;
		} else {
			box = output_box;
			any = true;
		}
		if (wlr_output->scale > max_scale) {
			max_scale = wlr_output->scale;
		}
	}
	if (!any) {
		/* No output to show: keep the last image and size until one is back */
		outputs_clear(source);
		return;
	}

	int width, height;
	double scale = image_size(&box, max_scale, &width, &height);
	if (!source->buffer || source->renderer != server.renderer
			|| source->buffer->width != width || source->buffer->height != height) {
		wlr_log(WLR_INFO, "workspace capture: %dx%d at %d,%d, %dx%d pixels",
			box.width, box.height, box.x, box.y, width, height);
		if (!image_create(source, width, height)) {
			outputs_clear(source);
			return;
		}
	}
	source->box = box;
	source->scale = scale;
	image_clear(source);

	struct workspace_output *output, *tmp;
	wl_list_for_each(output, &source->outputs, link) {
		output->seen = false;
	}
	wl_list_for_each(l_output, &source->layout->outputs, link) {
		struct wlr_output *wlr_output = l_output->output;
		struct wlr_box output_box;
		wlr_output_layout_get_box(source->layout, wlr_output, &output_box);
		if (!wlr_output->enabled || wlr_box_empty(&output_box)) {
			continue;
		}
		struct workspace_output *found = NULL;
		wl_list_for_each(output, &source->outputs, link) {
			if (output->output == wlr_output) {
				found = output;
				break;
			}
		}
		if (!found) {
			found = output_add(source, wlr_output);
		}
		found->seen = true;
		found->fresh = true;
		image_box(&source->box, source->scale, &output_box, &found->dst);
	}
	wl_list_for_each_safe(output, tmp, &source->outputs, link) {
		if (!output->seen) {
			output_remove(output, true);
		}
	}

	/* Every output draws its whole picture again into the cleared image */
	source->ready = false;
	wl_list_for_each(output, &source->outputs, link) {
		wlr_output_update_needs_frame(output->output);
	}
	if (source->ready_timer) {
		wl_event_source_timer_update(source->ready_timer, READY_TIMEOUT_MS);
	}
}

static void
handle_update_idle(void *data)
{
	struct workspace_source *source = data;
	source->update_idle = NULL;
	layout_update(source);
}

/* Layout changes come in bursts (one per output of a new configuration) */
static void
schedule_update(struct workspace_source *source)
{
	if (!source->update_idle && source->num_started > 0) {
		source->update_idle = wl_event_loop_add_idle(server.wl_event_loop,
			handle_update_idle, source);
	}
}

static void
handle_layout_change(struct wl_listener *listener, void *data)
{
	struct workspace_source *source = wl_container_of(listener, source, layout_change);
	schedule_update(source);
}

static void
layout_unwatch(struct workspace_source *source)
{
	if (source->layout) {
		wl_list_remove(&source->layout_change.link);
		wl_list_remove(&source->layout_destroy.link);
		source->layout = NULL;
	}
}

static void
handle_layout_destroy(struct wl_listener *listener, void *data)
{
	struct workspace_source *source = wl_container_of(listener, source, layout_destroy);
	layout_unwatch(source);
	outputs_clear(source);
}

static void
source_start(struct wlr_ext_image_capture_source_v1 *base, bool with_cursors)
{
	struct workspace_source *source = wl_container_of(base, source, base);
	if (source->num_started++ > 0) {
		/* Like the output sources of wlroots: the first session decides */
		return;
	}
	source->with_cursors = with_cursors;
	source->ready = false;
	if (server.output_layout) {
		source->layout = server.output_layout;
		source->layout_change.notify = handle_layout_change;
		wl_signal_add(&source->layout->events.change, &source->layout_change);
		source->layout_destroy.notify = handle_layout_destroy;
		wl_signal_add(&source->layout->events.destroy, &source->layout_destroy);
	}
	/* Now: the session sends the buffer constraints right after this */
	layout_update(source);
}

static void
source_stop(struct wlr_ext_image_capture_source_v1 *base)
{
	struct workspace_source *source = wl_container_of(base, source, base);
	assert(source->num_started > 0);
	if (--source->num_started > 0) {
		return;
	}
	layout_unwatch(source);
	outputs_clear(source);
	if (source->update_idle) {
		wl_event_source_remove(source->update_idle);
		source->update_idle = NULL;
	}
	if (source->frame_idle) {
		wl_event_source_remove(source->frame_idle);
		source->frame_idle = NULL;
	}
	wl_event_source_timer_update(source->ready_timer, 0);
	source->ready = false;
	/* Up to 16384x16384 pixels: not kept while nobody captures */
	image_destroy(source);
}

static void
handle_frame_idle(void *data)
{
	struct workspace_source *source = data;
	source->frame_idle = NULL;
	if (source->ready) {
		/* The image is current; the session's own damage says what to copy */
		pixman_region32_t damage;
		pixman_region32_init(&damage);
		emit_frame(source, &damage);
		pixman_region32_fini(&damage);
	}
}

static void
source_request_frame(struct wlr_ext_image_capture_source_v1 *base,
		bool schedule_frame)
{
	struct workspace_source *source = wl_container_of(base, source, base);
	if (!schedule_frame) {
		/* Nothing new for the client: the next output frame brings it */
		return;
	}
	if (source->ready) {
		if (!source->frame_idle) {
			source->frame_idle = wl_event_loop_add_idle(server.wl_event_loop,
				handle_frame_idle, source);
		}
		return;
	}
	struct workspace_output *output;
	wl_list_for_each(output, &source->outputs, link) {
		if (output->fresh) {
			wlr_output_update_needs_frame(output->output);
		}
	}
}

static void
source_copy_frame(struct wlr_ext_image_capture_source_v1 *base,
		struct wlr_ext_image_copy_capture_frame_v1 *frame,
		struct wlr_ext_image_capture_source_v1_frame_event *base_event)
{
	struct workspace_source *source = wl_container_of(base, source, base);
	struct workspace_frame_event *event = wl_container_of(base_event, event, base);
	if (!source->buffer) {
		wlr_ext_image_copy_capture_frame_v1_fail(frame,
			EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_UNKNOWN);
		return;
	}
	if (wlr_ext_image_copy_capture_frame_v1_copy_buffer(frame,
			source->buffer, source->renderer)) {
		wlr_ext_image_copy_capture_frame_v1_ready(frame,
			WL_OUTPUT_TRANSFORM_NORMAL, &event->when);
	}
}

static const struct wlr_ext_image_capture_source_v1_interface source_impl = {
	.start = source_start,
	.stop = source_stop,
	.request_frame = source_request_frame,
	.copy_frame = source_copy_frame,
};

static void
manager_handle_create_source(struct wl_client *client,
		struct wl_resource *manager_resource, uint32_t new_id)
{
	if (!wlr_ext_image_capture_source_v1_create_resource(
			workspace ? &workspace->base : NULL, client, new_id)) {
		wl_resource_post_no_memory(manager_resource);
	}
}

static void
manager_handle_destroy(struct wl_client *client, struct wl_resource *resource)
{
	wl_resource_destroy(resource);
}

static const struct tessel_workspace_capture_source_manager_v1_interface manager_impl = {
	.create_source = manager_handle_create_source,
	.destroy = manager_handle_destroy,
};

static void
manager_bind(struct wl_client *client, void *data, uint32_t version, uint32_t id)
{
	struct wl_resource *resource = wl_resource_create(client,
		&tessel_workspace_capture_source_manager_v1_interface, version, id);
	if (!resource) {
		wl_client_post_no_memory(client);
		return;
	}
	wl_resource_set_implementation(resource, &manager_impl, NULL, NULL);
}

static void
handle_display_destroy(struct wl_listener *listener, void *data)
{
	wl_list_remove(&display_destroy.link);
	if (workspace) {
		struct workspace_source *source = workspace;
		workspace = NULL;
		/* Ends the sessions, which stop the source */
		wlr_ext_image_capture_source_v1_finish(&source->base);
		layout_unwatch(source);
		outputs_clear(source);
		if (source->update_idle) {
			wl_event_source_remove(source->update_idle);
		}
		if (source->frame_idle) {
			wl_event_source_remove(source->frame_idle);
		}
		if (source->ready_timer) {
			wl_event_source_remove(source->ready_timer);
		}
		image_destroy(source);
		free(source);
	}
	manager_global = NULL;
}

void
workspace_capture_init(void)
{
	struct workspace_source *source = znew(*source);
	wlr_ext_image_capture_source_v1_init(&source->base, &source_impl);
	wl_list_init(&source->outputs);
	source->ready_timer = wl_event_loop_add_timer(server.wl_event_loop,
		handle_ready_timeout, source);
	workspace = source;

	manager_global = wl_global_create(server.wl_display,
		&tessel_workspace_capture_source_manager_v1_interface, MANAGER_VERSION,
		NULL, manager_bind);
	if (!manager_global) {
		wlr_log(WLR_ERROR, "cannot create the workspace capture global");
	}
	display_destroy.notify = handle_display_destroy;
	wl_display_add_destroy_listener(server.wl_display, &display_destroy);
}
