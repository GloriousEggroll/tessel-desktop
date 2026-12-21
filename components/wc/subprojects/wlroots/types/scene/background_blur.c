#include <drm_fourcc.h>
#include <math.h>
#include <stdlib.h>
#include <wlr/render/allocator.h>
#include <wlr/render/color.h>
#include <wlr/render/drm_format_set.h>
#include <wlr/render/wlr_texture.h>
#include <wlr/types/wlr_buffer.h>
#include <wlr/types/wlr_output.h>
#include <wlr/util/log.h>
#include <wlr/util/region.h>
#include "render/drm_format_set.h"
#include "render/wlr_renderer.h"
#include "types/scene_background_blur.h"

#define BLUR_LEVELS 7
#define BLUR_MEMORY_LIMIT (256u * 1024u * 1024u)

struct blur_target {
	struct wlr_buffer *buffer;
	struct wlr_texture *texture;
};

struct scene_background_blur {
	struct wlr_scene_output *output;
	struct wlr_renderer *renderer;
	struct wlr_allocator *allocator;
	struct wl_listener renderer_destroy, allocator_destroy;
	struct wlr_color_transform *linear_transform;
	struct blur_target targets[BLUR_LEVELS + 1];
	int width, height;
	bool ready;
	// Tessel: targets[0] holds the whole previous composition, so a frame
	// needs to redraw only its damage there.
	bool contents_valid;
	// Tessel: what this frame redraws in targets[0], and what it copies to
	// the output buffer (that buffer's own damage).
	pixman_region32_t frame_damage, output_damage;
};

void scene_background_blur_destroy(struct wlr_scene_output *output) {
	struct scene_background_blur *blur = output->background_blur;
	if (!blur) {
		return;
	}
	output->background_blur = NULL;
	output->background_blur_active = false;
	wl_list_remove(&blur->renderer_destroy.link);
	wl_list_remove(&blur->allocator_destroy.link);
	for (size_t i = 0; i <= BLUR_LEVELS; i++) {
		wlr_texture_destroy(blur->targets[i].texture);
		if (blur->targets[i].buffer) {
			wlr_buffer_drop(blur->targets[i].buffer);
		}
	}
	wlr_color_transform_unref(blur->linear_transform);
	pixman_region32_fini(&blur->frame_damage);
	pixman_region32_fini(&blur->output_damage);
	free(blur);
}

static void handle_renderer_destroy(struct wl_listener *listener, void *data) {
	struct scene_background_blur *blur = wl_container_of(listener, blur, renderer_destroy);
	scene_background_blur_destroy(blur->output);
}

static void handle_allocator_destroy(struct wl_listener *listener, void *data) {
	struct scene_background_blur *blur = wl_container_of(listener, blur, allocator_destroy);
	scene_background_blur_destroy(blur->output);
}

static bool scratch_format(struct wlr_renderer *renderer, struct wlr_allocator *allocator,
		struct wlr_drm_format *format) {
	if (!renderer || !allocator) {
		return false;
	}
	uint32_t fourcc = renderer->features.output_color_transform ?
		DRM_FORMAT_ABGR16161616F : DRM_FORMAT_ARGB8888;
	const struct wlr_drm_format_set *render_formats = wlr_renderer_get_render_formats(renderer);
	const struct wlr_drm_format_set *texture_formats =
		wlr_renderer_get_texture_formats(renderer, allocator->buffer_caps);
	const struct wlr_drm_format *render_format = render_formats ?
		wlr_drm_format_set_get(render_formats, fourcc) : NULL;
	const struct wlr_drm_format *texture_format = texture_formats ?
		wlr_drm_format_set_get(texture_formats, fourcc) : NULL;
	return render_format && texture_format &&
		wlr_drm_format_intersect(format, render_format, texture_format);
}

bool wlr_scene_background_blur_supported(struct wlr_renderer *renderer,
		struct wlr_allocator *allocator) {
	struct wlr_drm_format format = {0};
	bool supported = scratch_format(renderer, allocator, &format);
	wlr_drm_format_finish(&format);
	return supported;
}

bool scene_background_blur_prepare(struct wlr_scene_output *output, int width, int height) {
	struct scene_background_blur *blur = output->background_blur;
	struct wlr_renderer *renderer = output->output->renderer;
	struct wlr_allocator *allocator = output->output->allocator;
	if (blur && blur->renderer == renderer && blur->allocator == allocator &&
			blur->width == width && blur->height == height) {
		return blur->ready;
	}
	scene_background_blur_destroy(output);
	if (!allocator || width <= 0 || height <= 0) {
		return false;
	}
	blur = calloc(1, sizeof(*blur));
	if (!blur) {
		return false;
	}
	output->background_blur = blur;
	pixman_region32_init(&blur->frame_damage);
	pixman_region32_init(&blur->output_damage);
	blur->output = output;
	blur->renderer = renderer;
	blur->allocator = allocator;
	blur->width = width;
	blur->height = height;
	blur->renderer_destroy.notify = handle_renderer_destroy;
	wl_signal_add(&renderer->events.destroy, &blur->renderer_destroy);
	blur->allocator_destroy.notify = handle_allocator_destroy;
	wl_signal_add(&allocator->events.destroy, &blur->allocator_destroy);

	// HDR-capable renderers compose into linear half-float buffers. No tone
	// mapping or output transform occurs until the final output pass.
	bool linear = renderer->features.output_color_transform;
	struct wlr_drm_format format = {0};
	if (!scratch_format(renderer, allocator, &format)) {
		wlr_log(WLR_INFO, "Background blur unavailable: no compatible scratch format");
		return false;
	}
	if ((uint64_t)width * height * (linear ? 8 : 4) * 4 / 3 > BLUR_MEMORY_LIMIT) {
		wlr_log(WLR_INFO, "Background blur scratch buffers exceed memory budget");
		wlr_drm_format_finish(&format);
		return false;
	}
	if (linear) {
		blur->linear_transform = wlr_color_transform_init_linear_to_inverse_eotf(
			WLR_COLOR_TRANSFER_FUNCTION_EXT_LINEAR);
		if (!blur->linear_transform) {
			wlr_drm_format_finish(&format);
			return false;
		}
	}
	for (size_t i = 0; i <= BLUR_LEVELS; i++) {
		struct blur_target *target = &blur->targets[i];
		target->buffer = wlr_allocator_create_buffer(allocator, width, height, &format);
		if (!target->buffer) {
			break;
		}
		target->texture = wlr_texture_from_buffer(renderer, target->buffer);
		if (!target->texture) {
			break;
		}
		if (i == BLUR_LEVELS) {
			blur->ready = true;
		}
		width = (width + 1) / 2;
		height = (height + 1) / 2;
	}
	wlr_drm_format_finish(&format);
	if (!blur->ready) {
		// Cache failure for this output configuration, but release allocations.
		for (size_t i = 0; i <= BLUR_LEVELS; i++) {
			wlr_texture_destroy(blur->targets[i].texture);
			blur->targets[i].texture = NULL;
			if (blur->targets[i].buffer) {
				wlr_buffer_drop(blur->targets[i].buffer);
				blur->targets[i].buffer = NULL;
			}
		}
		wlr_log(WLR_ERROR, "Failed to allocate background blur buffers");
	}
	return blur->ready;
}

struct wlr_render_pass *scene_background_blur_begin(struct scene_background_blur *blur) {
	return wlr_renderer_begin_buffer_pass(blur->renderer, blur->targets[0].buffer,
		&(struct wlr_buffer_pass_options){ .color_transform = blur->linear_transform });
}

static void add_target(struct scene_background_blur *blur, struct wlr_render_pass *pass,
		struct blur_target *source, int width, int height, const pixman_region32_t *clip,
		float alpha) {
	wlr_render_pass_add_texture(pass, &(struct wlr_render_texture_options){
		.texture = source->texture,
		.dst_box = { .width = width, .height = height },
		.clip = clip,
		.alpha = &alpha,
		.blend_mode = alpha == 1.0f ? WLR_RENDER_BLEND_MODE_NONE :
			WLR_RENDER_BLEND_MODE_PREMULTIPLIED,
		.filter_mode = WLR_SCALE_FILTER_BILINEAR,
		.transfer_function = blur->linear_transform ?
			WLR_COLOR_TRANSFER_FUNCTION_EXT_LINEAR : WLR_COLOR_TRANSFER_FUNCTION_SRGB,
	});
}

static bool scale_target(struct scene_background_blur *blur, int source, int destination,
		float alpha, const pixman_region32_t *clip) {
	struct blur_target *target = &blur->targets[destination];
	struct wlr_render_pass *pass = wlr_renderer_begin_buffer_pass(blur->renderer,
		target->buffer, &(struct wlr_buffer_pass_options){
			.color_transform = blur->linear_transform,
		});
	if (!pass) {
		return false;
	}
	add_target(blur, pass, &blur->targets[source], target->buffer->width,
		target->buffer->height, clip, alpha);
	return wlr_render_pass_submit(pass);
}

// Tessel: tests compare the clipped pyramid passes with whole ones.
static bool whole_passes;

void scene_background_blur_set_whole_passes(bool whole) {
	whole_passes = whole;
}

/*
 * Tessel (issue #105): the part of pyramid level `level` that the blurred
 * image of a region depends on: the region expanded by its reach (`reached`,
 * level 0 buffer coordinates), scaled to the level and grown by two texels.
 * A blurred pixel depends on level i within (3 << levels) >> i texels (the
 * downscale of each level reads the one below within one texel and twice the
 * distance, the upscale reads the level above within one texel), less than the
 * (4 << levels) >> i of the reach, so drawing each level only there gives the
 * blurred region the same pixels as drawing every level whole. Before, every
 * level was drawn whole, so a blurred dock cost as much as a blurred screen
 * whenever a video under it needed it blurred again.
 */
static void level_clip(struct scene_background_blur *blur, const pixman_region32_t *reached,
		int level, pixman_region32_t *clip) {
	struct wlr_buffer *buffer = blur->targets[level].buffer;
	double sx = (double)buffer->width / blur->width;
	double sy = (double)buffer->height / blur->height;
	pixman_region32_clear(clip);
	int count;
	const pixman_box32_t *rects = pixman_region32_rectangles(reached, &count);
	for (int i = 0; i < count; i++) {
		int x1 = (int)floor(rects[i].x1 * sx) - 2;
		int y1 = (int)floor(rects[i].y1 * sy) - 2;
		int x2 = (int)ceil(rects[i].x2 * sx) + 2;
		int y2 = (int)ceil(rects[i].y2 * sy) + 2;
		pixman_region32_union_rect(clip, clip, x1, y1, x2 - x1, y2 - y1);
	}
	pixman_region32_intersect_rect(clip, clip, 0, 0, buffer->width, buffer->height);
}

static int blur_levels(float radius) {
	radius = fmaxf(1.0f, fminf(1 << BLUR_LEVELS, radius));
	int levels = fmaxf(1, ceilf(log2f(radius)));
	return levels > BLUR_LEVELS ? BLUR_LEVELS : levels;
}

/*
 * Tessel: how far (in buffer pixels) the blurred image of a region reaches
 * for its samples. Each level of the pyramid averages 2x2 texels of the one
 * below and the way back up samples bilinearly, so a blurred pixel depends on
 * the backdrop within about 3 << levels pixels; 4 << levels leaves a margin.
 */
int scene_background_blur_reach(float radius) {
	return 4 << blur_levels(radius);
}

bool scene_background_blur_contents_valid(struct scene_background_blur *blur) {
	return blur->contents_valid;
}

void scene_background_blur_set_contents_valid(struct scene_background_blur *blur, bool valid) {
	blur->contents_valid = valid;
}

pixman_region32_t *scene_background_blur_frame_damage(struct scene_background_blur *blur) {
	return &blur->frame_damage;
}

pixman_region32_t *scene_background_blur_output_damage(struct scene_background_blur *blur) {
	return &blur->output_damage;
}

struct wlr_render_pass *scene_background_blur_apply(struct scene_background_blur *blur,
		struct wlr_render_pass *pass, const pixman_region32_t *region, float radius) {
	// Submit the already composed lower scene before sampling it. These passes
	// use implicit synchronization, including when the final output uses an
	// explicit timeline. No client foreground is included in its own backdrop.
	if (!wlr_render_pass_submit(pass)) {
		return NULL;
	}
	radius = fmaxf(1.0f, fminf(1 << BLUR_LEVELS, radius));
	int levels = blur_levels(radius);
	// Blend the two neighboring pyramid strengths, avoiding abrupt jumps
	// when the radius crosses a power of two while reusing the same targets.
	float strength = radius / (1 << (levels - 1)) - 1;
	pixman_region32_t reached;
	pixman_region32_init(&reached);
	wlr_region_expand(&reached, region, scene_background_blur_reach(radius));
	pixman_region32_intersect_rect(&reached, &reached, 0, 0, blur->width, blur->height);
	pixman_region32_t clips[BLUR_LEVELS + 1];
	for (int i = 1; i <= levels; i++) {
		pixman_region32_init(&clips[i]);
		level_clip(blur, &reached, i, &clips[i]);
	}
	pixman_region32_fini(&reached);
	bool ok = true;
	for (int i = 1; i <= levels && ok; i++) {
		ok = scale_target(blur, i - 1, i, 1.0f, whole_passes ? NULL : &clips[i]);
	}
	for (int i = levels - 1; i >= 1 && ok; i--) {
		ok = scale_target(blur, i + 1, i, i == levels - 1 ? strength : 1.0f,
			whole_passes ? NULL : &clips[i]);
	}
	for (int i = 1; i <= levels; i++) {
		pixman_region32_fini(&clips[i]);
	}
	if (!ok) {
		return NULL;
	}
	pass = scene_background_blur_begin(blur);
	if (pass) {
		add_target(blur, pass, &blur->targets[1], blur->width, blur->height, region,
			levels == 1 ? strength : 1.0f);
	}
	return pass;
}

void scene_background_blur_finish(struct scene_background_blur *blur,
		struct wlr_render_pass *output_pass, const pixman_region32_t *clip) {
	add_target(blur, output_pass, &blur->targets[0], blur->width, blur->height, clip, 1.0f);
}
