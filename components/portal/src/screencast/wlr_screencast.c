#include "wlr_screencast.h"

#include "linux-dmabuf-unstable-v1-client-protocol.h"
#include "color-management-v1-client-protocol.h"
#include "wlr-screencopy-unstable-v1-client-protocol.h"
#include "xdg-output-unstable-v1-client-protocol.h"
#include "ext-image-capture-source-v1-client-protocol.h"
#include "ext-image-copy-capture-v1-client-protocol.h"
#include "ext-foreign-toplevel-list-v1-client-protocol.h"
#include "tessel-workspace-capture-v1-client-protocol.h"
#include <drm_fourcc.h>
#include <fcntl.h>
#include <limits.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/param.h>
#include <sys/stat.h>
#include <assert.h>
#include <wayland-client-protocol.h>
#include <xf86drm.h>

#include "screencast.h"
#include "wlr_screencopy.h"
#include "ext_image_copy.h"
#include "xdpw.h"
#include "logger.h"
#include "fps_limit.h"
#include "pipewire_screencast.h"

static void wlr_frame_capture_start(struct xdpw_screencast_instance *cast) {
	fps_limit_measure_start(&cast->fps_limit, cast->framerate);
	if (cast->ctx->ext_image_copy_capture_manager
			&& cast->ctx->ext_output_image_capture_source_manager) {
		xdpw_ext_ic_frame_capture(cast);
	} else if (cast->ctx->screencopy_manager) {
		xdpw_wlr_sc_frame_capture(cast);
	}
}

static void wlr_frame_capture_timer(void *data) {
	wlr_frame_capture_start((struct xdpw_screencast_instance *)data);
}

void xdpw_wlr_frame_capture(struct xdpw_screencast_instance *cast) {
	uint64_t delay_ns = fps_limit_measure_end(&cast->fps_limit, cast->framerate);
	if (delay_ns > 0) {
		xdpw_add_timer(cast->ctx->state, delay_ns, wlr_frame_capture_timer, cast);
	} else {
		wlr_frame_capture_start(cast);
	}
}

void xdpw_wlr_session_close(struct xdpw_screencast_instance *cast) {
	if (cast->ctx->ext_image_copy_capture_manager
			&& cast->ctx->ext_output_image_capture_source_manager) {
		xdpw_ext_ic_session_close(cast);
	} else if (cast->ctx->screencopy_manager) {
		xdpw_wlr_sc_session_close(cast);
	}
}

void xdpw_wlr_frame_cancel(struct xdpw_screencast_instance *cast) {
	if (cast->ctx->ext_image_copy_capture_manager
			&& cast->ctx->ext_output_image_capture_source_manager) {
		xdpw_ext_ic_frame_cancel(cast);
	} else if (cast->ctx->screencopy_manager) {
		// a wlr-screencopy session is nothing but its frame
		xdpw_wlr_sc_session_close(cast);
	}
}

int xdpw_wlr_session_init(struct xdpw_screencast_instance *cast) {
	if (cast->ctx->ext_image_copy_capture_manager
			&& cast->ctx->ext_output_image_capture_source_manager) {
		return xdpw_ext_ic_session_init(cast);
	} else if (cast->ctx->screencopy_manager) {
		return xdpw_wlr_sc_session_init(cast);
	}
	return -1;
}

static void wlr_output_handle_geometry(void *data, struct wl_output *wl_output,
		int32_t x, int32_t y, int32_t phys_width, int32_t phys_height,
		int32_t subpixel, const char *make, const char *model, int32_t transform) {
	struct xdpw_wlr_output *output = data;
	output->transformation = transform;
}

static void wlr_output_handle_mode(void *data, struct wl_output *wl_output,
		uint32_t flags, int32_t width, int32_t height, int32_t refresh) {
	if (flags & WL_OUTPUT_MODE_CURRENT) {
		struct xdpw_wlr_output *output = data;
		output->framerate = (float)refresh/1000;
	}
}

static void wlr_output_handle_done(void *data, struct wl_output *wl_output) {
	/* Nothing to do */
}

static void wlr_output_handle_scale(void *data, struct wl_output *wl_output,
		int32_t factor) {
	/* Nothing to do */
}

static void wlr_output_handle_name(void *data, struct wl_output *wl_output,
		const char *name) {
	struct xdpw_wlr_output *output = data;
	output->name = strdup(name);
}

static void wlr_output_handle_description(void *data, struct wl_output *wl_output,
		const char *description) {
	struct xdpw_wlr_output *output = data;
	free(output->description);
	output->description = strdup(description);
}

static const struct wl_output_listener wlr_output_listener = {
	.geometry = wlr_output_handle_geometry,
	.mode = wlr_output_handle_mode,
	.done = wlr_output_handle_done,
	.scale = wlr_output_handle_scale,
	.name = wlr_output_handle_name,
	.description = wlr_output_handle_description,
};

static void xdg_output_handle_logical_position(void *data, struct zxdg_output_v1 *xdg_output_v1,
		int32_t x, int32_t y) {
	struct xdpw_wlr_output *output = data;
	output->x = x;
	output->y = y;
}

static void xdg_output_handle_logical_size(void *data, struct zxdg_output_v1 *xdg_output_v1,
		int32_t width, int32_t height) {
	struct xdpw_wlr_output *output = data;
	output->width = width;
	output->height = height;
}

static void xdg_output_handle_done(void *data, struct zxdg_output_v1 *xdg_output_v1) {
	/* Nothing to do */
}

static void xdg_output_handle_name(void *data, struct zxdg_output_v1 *xdg_output_v1,
		const char *name) {
	/* Nothing to do */
}

static void xdg_output_handle_description(void *data, struct zxdg_output_v1 *xdg_output_v1,
		const char *description) {
	/* Nothing to do */
}

static const struct zxdg_output_v1_listener xdg_output_listener = {
	.logical_position = xdg_output_handle_logical_position,
	.logical_size = xdg_output_handle_logical_size,
	.done = xdg_output_handle_done,
	.name = xdg_output_handle_name,
	.description = xdg_output_handle_description,
};

static enum spa_video_color_primaries color_primaries_from_wayland(
		uint32_t primaries) {
	switch (primaries) {
	case WP_COLOR_MANAGER_V1_PRIMARIES_SRGB:
		return SPA_VIDEO_COLOR_PRIMARIES_BT709;
	case WP_COLOR_MANAGER_V1_PRIMARIES_PAL_M:
		return SPA_VIDEO_COLOR_PRIMARIES_BT470M;
	case WP_COLOR_MANAGER_V1_PRIMARIES_PAL:
		return SPA_VIDEO_COLOR_PRIMARIES_BT470BG;
	case WP_COLOR_MANAGER_V1_PRIMARIES_NTSC:
		return SPA_VIDEO_COLOR_PRIMARIES_SMPTE170M;
	case WP_COLOR_MANAGER_V1_PRIMARIES_GENERIC_FILM:
		return SPA_VIDEO_COLOR_PRIMARIES_FILM;
	case WP_COLOR_MANAGER_V1_PRIMARIES_BT2020:
		return SPA_VIDEO_COLOR_PRIMARIES_BT2020;
	case WP_COLOR_MANAGER_V1_PRIMARIES_CIE1931_XYZ:
		return SPA_VIDEO_COLOR_PRIMARIES_SMPTEST428;
	case WP_COLOR_MANAGER_V1_PRIMARIES_DCI_P3:
		return SPA_VIDEO_COLOR_PRIMARIES_SMPTERP431;
	case WP_COLOR_MANAGER_V1_PRIMARIES_DISPLAY_P3:
		return SPA_VIDEO_COLOR_PRIMARIES_SMPTEEG432;
	case WP_COLOR_MANAGER_V1_PRIMARIES_ADOBE_RGB:
		return SPA_VIDEO_COLOR_PRIMARIES_ADOBERGB;
	default:
		return SPA_VIDEO_COLOR_PRIMARIES_UNKNOWN;
	}
}

static enum spa_video_transfer_function color_transfer_from_wayland(uint32_t tf) {
	switch (tf) {
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_GAMMA22:
		return SPA_VIDEO_TRANSFER_GAMMA22;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_GAMMA28:
		return SPA_VIDEO_TRANSFER_GAMMA28;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST240:
		return SPA_VIDEO_TRANSFER_SMPTE240M;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_EXT_LINEAR:
		return SPA_VIDEO_TRANSFER_GAMMA10;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_LOG_100:
		return SPA_VIDEO_TRANSFER_LOG100;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_LOG_316:
		return SPA_VIDEO_TRANSFER_LOG316;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_SRGB:
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_EXT_SRGB:
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_XVYCC:
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_COMPOUND_POWER_2_4:
		return SPA_VIDEO_TRANSFER_SRGB;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ:
		return SPA_VIDEO_TRANSFER_SMPTE2084;
	case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_HLG:
		return SPA_VIDEO_TRANSFER_ARIB_STD_B67;
	default:
		return SPA_VIDEO_TRANSFER_UNKNOWN;
	}
}

static bool colorimetry_equal(const struct xdpw_output_colorimetry *a,
		const struct xdpw_output_colorimetry *b) {
	return a->valid == b->valid && a->range == b->range &&
		a->matrix == b->matrix &&
		a->transfer_function == b->transfer_function &&
		a->color_primaries == b->color_primaries;
}

static void output_colorimetry_commit(struct xdpw_wlr_output *output,
		const struct xdpw_output_colorimetry *colorimetry) {
	if (colorimetry_equal(&output->colorimetry, colorimetry)) {
		// Consumers are not told the reference white; only our own
		// conversion uses it, and reads it for every frame.
		if (output->colorimetry.reference_luminance != colorimetry->reference_luminance) {
			logprint(INFO, "wayland: output %s reference white: %g nits",
				output->name ? output->name : "(unknown)",
				colorimetry->reference_luminance);
		}
		output->colorimetry.reference_luminance = colorimetry->reference_luminance;
		return;
	}

	output->colorimetry = *colorimetry;
	if (colorimetry->valid) {
		logprint(INFO, "wayland: output %s colorimetry: range=%u matrix=%u transfer=%u primaries=%u"
			" reference white=%g nits",
			output->name ? output->name : "(unknown)", colorimetry->range,
			colorimetry->matrix, colorimetry->transfer_function,
			colorimetry->color_primaries, colorimetry->reference_luminance);
	} else {
		logprint(DEBUG, "wayland: output %s colorimetry is unavailable",
			output->name ? output->name : "(unknown)");
	}

	struct xdpw_screencast_instance *cast;
	wl_list_for_each(cast, &output->ctx->screencast_instances, link) {
		if (cast->target != NULL && cast->target->type == MONITOR &&
				cast->target->output == output && cast->stream != NULL) {
			pwr_update_stream_param(cast);
		}
	}
}

static void image_description_info_handle_done(void *data,
		struct wp_image_description_info_v1 *info) {
	struct xdpw_wlr_output *output = data;
	if (output->image_description_info != info) {
		return;
	}

	output->image_description_info = NULL;
	wp_image_description_info_v1_destroy(info);
	output->pending_colorimetry.valid =
		output->pending_colorimetry.transfer_function != SPA_VIDEO_TRANSFER_UNKNOWN &&
		output->pending_colorimetry.color_primaries != SPA_VIDEO_COLOR_PRIMARIES_UNKNOWN;
	if (output->pending_colorimetry.valid) {
		output->pending_colorimetry.range = SPA_VIDEO_COLOR_RANGE_0_255;
		output->pending_colorimetry.matrix = SPA_VIDEO_COLOR_MATRIX_RGB;
	}
	output_colorimetry_commit(output, &output->pending_colorimetry);

	if (output->image_description != NULL) {
		wp_image_description_v1_destroy(output->image_description);
		output->image_description = NULL;
	}
}

static void image_description_info_handle_icc_file(void *data,
		struct wp_image_description_info_v1 *info, int32_t icc, uint32_t icc_size) {
	close(icc);
}

static void image_description_info_handle_primaries(void *data,
		struct wp_image_description_info_v1 *info, int32_t r_x, int32_t r_y,
		int32_t g_x, int32_t g_y, int32_t b_x, int32_t b_y,
		int32_t w_x, int32_t w_y) {
}

static void image_description_info_handle_primaries_named(void *data,
		struct wp_image_description_info_v1 *info, uint32_t primaries) {
	struct xdpw_wlr_output *output = data;
	output->pending_colorimetry.color_primaries =
		color_primaries_from_wayland(primaries);
}

static void image_description_info_handle_tf_power(void *data,
		struct wp_image_description_info_v1 *info, uint32_t eexp) {
	struct xdpw_wlr_output *output = data;
	switch (eexp) {
	case 10000:
		output->pending_colorimetry.transfer_function = SPA_VIDEO_TRANSFER_GAMMA10;
		break;
	case 18000:
		output->pending_colorimetry.transfer_function = SPA_VIDEO_TRANSFER_GAMMA18;
		break;
	case 20000:
		output->pending_colorimetry.transfer_function = SPA_VIDEO_TRANSFER_GAMMA20;
		break;
	case 22000:
		output->pending_colorimetry.transfer_function = SPA_VIDEO_TRANSFER_GAMMA22;
		break;
	case 28000:
		output->pending_colorimetry.transfer_function = SPA_VIDEO_TRANSFER_GAMMA28;
		break;
	default:
		output->pending_colorimetry.transfer_function = SPA_VIDEO_TRANSFER_UNKNOWN;
		break;
	}
}

static void image_description_info_handle_tf_named(void *data,
		struct wp_image_description_info_v1 *info, uint32_t tf) {
	struct xdpw_wlr_output *output = data;
	output->pending_colorimetry.transfer_function = color_transfer_from_wayland(tf);
}

static void image_description_info_handle_luminances(void *data,
		struct wp_image_description_info_v1 *info, uint32_t min_lum,
		uint32_t max_lum, uint32_t reference_lum) {
	struct xdpw_wlr_output *output = data;
	output->pending_colorimetry.reference_luminance = reference_lum;
}

static void image_description_info_handle_target_primaries(void *data,
		struct wp_image_description_info_v1 *info, int32_t r_x, int32_t r_y,
		int32_t g_x, int32_t g_y, int32_t b_x, int32_t b_y,
		int32_t w_x, int32_t w_y) {
}

static void image_description_info_handle_target_luminance(void *data,
		struct wp_image_description_info_v1 *info, uint32_t min_lum,
		uint32_t max_lum) {
}

static void image_description_info_handle_target_max_cll(void *data,
		struct wp_image_description_info_v1 *info, uint32_t max_cll) {
}

static void image_description_info_handle_target_max_fall(void *data,
		struct wp_image_description_info_v1 *info, uint32_t max_fall) {
}

static const struct wp_image_description_info_v1_listener image_description_info_listener = {
	.done = image_description_info_handle_done,
	.icc_file = image_description_info_handle_icc_file,
	.primaries = image_description_info_handle_primaries,
	.primaries_named = image_description_info_handle_primaries_named,
	.tf_power = image_description_info_handle_tf_power,
	.tf_named = image_description_info_handle_tf_named,
	.luminances = image_description_info_handle_luminances,
	.target_primaries = image_description_info_handle_target_primaries,
	.target_luminance = image_description_info_handle_target_luminance,
	.target_max_cll = image_description_info_handle_target_max_cll,
	.target_max_fall = image_description_info_handle_target_max_fall,
};

static void image_description_ready(struct xdpw_wlr_output *output,
		struct wp_image_description_v1 *image_description) {
	if (output->image_description != image_description) {
		return;
	}

	output->image_description_info =
		wp_image_description_v1_get_information(image_description);
	if (output->image_description_info == NULL ||
			wp_image_description_info_v1_add_listener(
				output->image_description_info,
				&image_description_info_listener, output) < 0) {
		logprint(WARN, "wayland: failed to query output colorimetry");
		if (output->image_description_info != NULL) {
			wp_image_description_info_v1_destroy(output->image_description_info);
			output->image_description_info = NULL;
		}
		wp_image_description_v1_destroy(output->image_description);
		output->image_description = NULL;
		struct xdpw_output_colorimetry unknown = {0};
		output_colorimetry_commit(output, &unknown);
	}
}

static void image_description_handle_failed(void *data,
		struct wp_image_description_v1 *image_description, uint32_t cause,
		const char *msg) {
	struct xdpw_wlr_output *output = data;
	if (output->image_description != image_description) {
		return;
	}

	logprint(WARN, "wayland: output colorimetry query failed: %s (cause %u)",
		msg, cause);
	wp_image_description_v1_destroy(image_description);
	output->image_description = NULL;
	struct xdpw_output_colorimetry unknown = {0};
	output_colorimetry_commit(output, &unknown);
}

static void image_description_handle_ready(void *data,
		struct wp_image_description_v1 *image_description, uint32_t identity) {
	image_description_ready(data, image_description);
}

static void image_description_handle_ready2(void *data,
		struct wp_image_description_v1 *image_description, uint32_t identity_hi,
		uint32_t identity_lo) {
	image_description_ready(data, image_description);
}

static const struct wp_image_description_v1_listener image_description_listener = {
	.failed = image_description_handle_failed,
	.ready = image_description_handle_ready,
	.ready2 = image_description_handle_ready2,
};

static void output_request_colorimetry(struct xdpw_wlr_output *output) {
	if (output->image_description_info != NULL) {
		wp_image_description_info_v1_destroy(output->image_description_info);
		output->image_description_info = NULL;
	}
	if (output->image_description != NULL) {
		wp_image_description_v1_destroy(output->image_description);
		output->image_description = NULL;
	}
	memset(&output->pending_colorimetry, 0, sizeof(output->pending_colorimetry));

	output->image_description =
		wp_color_management_output_v1_get_image_description(output->color_output);
	if (output->image_description == NULL ||
			wp_image_description_v1_add_listener(output->image_description,
				&image_description_listener, output) < 0) {
		logprint(WARN, "wayland: failed to request output colorimetry");
		if (output->image_description != NULL) {
			wp_image_description_v1_destroy(output->image_description);
			output->image_description = NULL;
		}
		struct xdpw_output_colorimetry unknown = {0};
		output_colorimetry_commit(output, &unknown);
	}
}

static void color_output_handle_image_description_changed(void *data,
		struct wp_color_management_output_v1 *color_output) {
	struct xdpw_wlr_output *output = data;
	output_request_colorimetry(output);
}

static const struct wp_color_management_output_v1_listener color_output_listener = {
	.image_description_changed = color_output_handle_image_description_changed,
};

static void output_attach_color_manager(struct xdpw_wlr_output *output) {
	if (output->ctx->color_manager == NULL || output->color_output != NULL) {
		return;
	}

	output->color_output = wp_color_manager_v1_get_output(
		output->ctx->color_manager, output->output);
	if (output->color_output == NULL ||
			wp_color_management_output_v1_add_listener(output->color_output,
				&color_output_listener, output) < 0) {
		logprint(WARN, "wayland: failed to attach color management to output");
		if (output->color_output != NULL) {
			wp_color_management_output_v1_destroy(output->color_output);
			output->color_output = NULL;
		}
		return;
	}
	output_request_colorimetry(output);
}

static void color_manager_handle_value(void *data,
		struct wp_color_manager_v1 *color_manager, uint32_t value) {
}

static void color_manager_handle_done(void *data,
		struct wp_color_manager_v1 *color_manager) {
}

static const struct wp_color_manager_v1_listener color_manager_listener = {
	.supported_intent = color_manager_handle_value,
	.supported_feature = color_manager_handle_value,
	.supported_tf_named = color_manager_handle_value,
	.supported_primaries_named = color_manager_handle_value,
	.done = color_manager_handle_done,
};

struct xdpw_wlr_output *xdpw_wlr_output_find_by_name(struct wl_list *output_list, const char *name) {
	struct xdpw_wlr_output *output, *tmp;
	wl_list_for_each_safe(output, tmp, output_list, link) {
		if (strcmp(output->name, name) == 0) {
			return output;
		}
	}
	return NULL;
}

static struct xdpw_wlr_output *xdpw_wlr_output_find(struct xdpw_screencast_context *ctx,
		struct wl_output *out, uint32_t id) {
	struct xdpw_wlr_output *output, *tmp;
	wl_list_for_each_safe(output, tmp, &ctx->output_list, link) {
		if ((output->output == out) || (output->id == id)) {
			return output;
		}
	}
	return NULL;
}

bool xdpw_workspace_box(struct xdpw_screencast_context *ctx, struct xdpw_workspace_rect *box) {
	size_t count = wl_list_length(&ctx->output_list);
	if (count == 0) {
		return false;
	}
	struct xdpw_workspace_rect *rects = calloc(count, sizeof(*rects));
	if (rects == NULL) {
		return false;
	}
	size_t i = 0;
	struct xdpw_wlr_output *output;
	wl_list_for_each(output, &ctx->output_list, link) {
		rects[i++] = (struct xdpw_workspace_rect){
			output->x, output->y, output->width, output->height,
		};
	}
	bool ok = xdpw_workspace_bounds(rects, count, box);
	free(rects);
	return ok;
}

bool xdpw_workspace_available(struct xdpw_screencast_context *ctx) {
	return ctx->workspace_capture_source_manager != NULL
		&& ctx->ext_image_copy_capture_manager != NULL
		&& wl_list_length(&ctx->output_list) > 1;
}

float xdpw_workspace_framerate(struct xdpw_screencast_context *ctx) {
	float framerate = 0;
	struct xdpw_wlr_output *output;
	wl_list_for_each(output, &ctx->output_list, link) {
		if (output->framerate > framerate) {
			framerate = output->framerate;
		}
	}
	return framerate;
}

bool xdpw_wlr_target_from_data(struct xdpw_screencast_context *ctx, struct xdpw_screencast_target *target,
		struct xdpw_screencast_restore_data *data) {
	if (data->workspace) {
		// with one output left, the workspace is that output
		if (ctx->workspace_capture_source_manager == NULL
				|| ctx->ext_image_copy_capture_manager == NULL
				|| wl_list_empty(&ctx->output_list)) {
			return false;
		}
		target->type = MONITOR;
		target->workspace = true;
		return true;
	}
	if (data->output_name == NULL) {
		return false;
	}
	struct xdpw_wlr_output *out = NULL;
	out = xdpw_wlr_output_find_by_name(&ctx->output_list, data->output_name);

	if (!out) {
		return false;
	}
	target->type = MONITOR;
	target->output = out;
	return true;
}

static void wlr_remove_output(struct xdpw_wlr_output *out) {
	if (out->image_description_info) {
		wp_image_description_info_v1_destroy(out->image_description_info);
	}
	if (out->image_description) {
		wp_image_description_v1_destroy(out->image_description);
	}
	if (out->color_output) {
		wp_color_management_output_v1_destroy(out->color_output);
	}
	free(out->name);
	free(out->description);
	if (out->xdg_output) {
		zxdg_output_v1_destroy(out->xdg_output);
	}
	wl_output_destroy(out->output);
	wl_list_remove(&out->link);
	free(out);
}

static void wlr_format_modifier_pair_add(struct xdpw_screencast_context *ctx,
		uint32_t format, uint64_t modifier) {
	struct xdpw_format_modifier_pair *fm_pair;
	wl_array_for_each(fm_pair, &ctx->format_modifier_pairs) {
		if (fm_pair->fourcc == format && fm_pair->modifier == modifier) {
			logprint(TRACE, "wlroots: skipping duplicated format %u (%lu)", fm_pair->fourcc, fm_pair->modifier);
			return;
		}
	}

	fm_pair = wl_array_add(&ctx->format_modifier_pairs, sizeof(struct xdpw_format_modifier_pair));
	fm_pair->fourcc = format;
	fm_pair->modifier = modifier;
	logprint(TRACE, "wlroots: format %u (%lu)", fm_pair->fourcc, fm_pair->modifier);
}

static void linux_dmabuf_handle_modifier(void *data,
		struct zwp_linux_dmabuf_v1 *zwp_linux_dmabuf_v1,
		uint32_t format, uint32_t modifier_hi, uint32_t modifier_lo) {
	struct xdpw_screencast_context *ctx = data;

	logprint(TRACE, "wlroots: linux_dmabuf_handle_modifier called");

	uint64_t modifier = (((uint64_t)modifier_hi) << 32) | modifier_lo;
	wlr_format_modifier_pair_add(ctx, format, modifier);
}

static void noop() {
       // This space intentionally left blank
}

static const struct zwp_linux_dmabuf_v1_listener linux_dmabuf_listener = {
	.format = noop,
	.modifier = linux_dmabuf_handle_modifier,
};

static void linux_dmabuf_feedback_handle_main_device(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1, struct wl_array *device_arr) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_handle_main_device called");

	assert(ctx->gbm == NULL);

	dev_t device;
	assert(device_arr->size == sizeof(device));
	memcpy(&device, device_arr->data, sizeof(device));

	drmDevice *drmDev;
	if (drmGetDeviceFromDevId(device, /* flags */ 0, &drmDev) != 0) {
		logprint(WARN, "wlroots: unable to open main device");
		ctx->state->config->screencast_conf.force_mod_linear = true;
		return;
	}
	ctx->gbm = xdpw_gbm_device_create(drmDev);
}

static void linux_dmabuf_feedback_format_table(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1, int fd, uint32_t size) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_format_table called");

	wl_array_release(&ctx->format_modifier_pairs);
	wl_array_init(&ctx->format_modifier_pairs);

	ctx->feedback_data.format_table_data = mmap(NULL , size, PROT_READ, MAP_PRIVATE, fd, 0);
	if (ctx->feedback_data.format_table_data == MAP_FAILED) {
		ctx->feedback_data.format_table_data = NULL;
		ctx->feedback_data.format_table_size = 0;
		return;
	}
	ctx->feedback_data.format_table_size = size;
}

static void linux_dmabuf_feedback_handle_done(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_handle_done called");

	if (ctx->feedback_data.format_table_data) {
		munmap(ctx->feedback_data.format_table_data, ctx->feedback_data.format_table_size);
	}
	ctx->feedback_data.format_table_data = NULL;
	ctx->feedback_data.format_table_size = 0;
}

static void linux_dmabuf_feedback_tranche_target_devices(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1, struct wl_array *device_arr) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_tranche_target_devices called");

	dev_t device;
	assert(device_arr->size == sizeof(device));
	memcpy(&device, device_arr->data, sizeof(device));

	drmDevice *drmDev;
	if (drmGetDeviceFromDevId(device, /* flags */ 0, &drmDev) != 0) {
		return;
	}

	if (ctx->gbm) {
		drmDevice *drmDevRenderer = NULL;
		drmGetDevice2(gbm_device_get_fd(ctx->gbm), /* flags */ 0, &drmDevRenderer);
		ctx->feedback_data.device_used = drmDevicesEqual(drmDevRenderer, drmDev);
	} else {
		ctx->gbm = xdpw_gbm_device_create(drmDev);
		ctx->feedback_data.device_used = ctx->gbm != NULL;
	}
}

static void linux_dmabuf_feedback_tranche_flags(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1, uint32_t flags) {
	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_tranche_flags called");
}

static void linux_dmabuf_feedback_tranche_formats(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1, struct wl_array *indices) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_tranche_formats called");

	if (!ctx->feedback_data.device_used || !ctx->feedback_data.format_table_data) {
		return;
	}
	struct fm_entry {
		uint32_t format;
		uint32_t padding;
		uint64_t modifier;
	};
	// An entry in the table has to be 16 bytes long
	assert(sizeof(struct fm_entry) == 16);

	uint32_t n_modifiers = ctx->feedback_data.format_table_size/sizeof(struct fm_entry);
	struct fm_entry *fm_entry = ctx->feedback_data.format_table_data;
	uint16_t *idx;
	wl_array_for_each(idx, indices) {
		if (*idx >= n_modifiers) {
			continue;
		}
		wlr_format_modifier_pair_add(ctx, (fm_entry + *idx)->format, (fm_entry + *idx)->modifier);
	}
}

static void linux_dmabuf_feedback_tranche_done(void *data,
		struct zwp_linux_dmabuf_feedback_v1 *zwp_linux_dmabuf_feedback_v1) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: linux_dmabuf_feedback_tranche_done called");

	ctx->feedback_data.device_used = false;
}

static const struct zwp_linux_dmabuf_feedback_v1_listener linux_dmabuf_listener_feedback = {
	.main_device = linux_dmabuf_feedback_handle_main_device,
	.format_table = linux_dmabuf_feedback_format_table,
	.done = linux_dmabuf_feedback_handle_done,
	.tranche_target_device = linux_dmabuf_feedback_tranche_target_devices,
	.tranche_flags = linux_dmabuf_feedback_tranche_flags,
	.tranche_formats = linux_dmabuf_feedback_tranche_formats,
	.tranche_done = linux_dmabuf_feedback_tranche_done,
};

// Notes an app ID that only this toplevel has, when it gets or loses it
static void foreign_toplevel_note_app(struct xdpw_toplevel *toplevel) {
	if (toplevel->app_id == NULL) {
		return;
	}
	struct xdpw_toplevel *other;
	wl_list_for_each(other, &toplevel->ctx->toplevels, link) {
		if (other != toplevel && other->app_id != NULL
				&& strcmp(other->app_id, toplevel->app_id) == 0) {
			return;
		}
	}
	toplevel->ctx->toplevel_apps_changed = true;
}

static void foreign_toplevel_destroy(struct xdpw_toplevel *toplevel) {
	wl_list_remove(&toplevel->link);
	ext_foreign_toplevel_handle_v1_destroy(toplevel->handle);
	free(toplevel->title);
	free(toplevel->app_id);
	free(toplevel->identifier);
	free(toplevel);
}

static void foreign_toplevel_handle_closed(void *data,
		struct ext_foreign_toplevel_handle_v1 *handle) {
	struct xdpw_toplevel *toplevel = data;
	foreign_toplevel_note_app(toplevel);
	foreign_toplevel_destroy(toplevel);
}

static void foreign_toplevel_handle_done(void *data,
		struct ext_foreign_toplevel_handle_v1 *handle) {
}

static void foreign_toplevel_handle_title(void *data,
		struct ext_foreign_toplevel_handle_v1 *handle, const char *title) {
	struct xdpw_toplevel *toplevel = data;
	free(toplevel->title);
	toplevel->title = strdup(title);
}

static void foreign_toplevel_handle_app_id(void *data,
		struct ext_foreign_toplevel_handle_v1 *handle, const char *app_id) {
	struct xdpw_toplevel *toplevel = data;
	if (toplevel->app_id != NULL && strcmp(toplevel->app_id, app_id) == 0) {
		return;
	}
	foreign_toplevel_note_app(toplevel);
	free(toplevel->app_id);
	toplevel->app_id = strdup(app_id);
	foreign_toplevel_note_app(toplevel);
}

static void foreign_toplevel_handle_identifier(void *data,
		struct ext_foreign_toplevel_handle_v1 *handle, const char *identifier) {
	struct xdpw_toplevel *toplevel = data;
	free(toplevel->identifier);
	toplevel->identifier = strdup(identifier);
}

static const struct ext_foreign_toplevel_handle_v1_listener foreign_toplevel_handle_listener = {
	.closed = foreign_toplevel_handle_closed,
	.done = foreign_toplevel_handle_done,
	.title = foreign_toplevel_handle_title,
	.app_id = foreign_toplevel_handle_app_id,
	.identifier = foreign_toplevel_handle_identifier,
};

static void foreign_toplevel_list_handle_toplevel(void *data,
		struct ext_foreign_toplevel_list_v1 *list,
		struct ext_foreign_toplevel_handle_v1 *handle) {
	struct xdpw_screencast_context *ctx = data;

	struct xdpw_toplevel *toplevel = calloc(1, sizeof(*toplevel));
	if (toplevel == NULL) {
		return;
	}

	toplevel->ctx = ctx;
	toplevel->handle = handle;
	wl_list_insert(&ctx->toplevels, &toplevel->link);
	ext_foreign_toplevel_handle_v1_add_listener(handle, &foreign_toplevel_handle_listener, toplevel);
}

static void foreign_toplevel_list_handle_finished(void *data,
		struct ext_foreign_toplevel_list_v1 *list) {
	struct xdpw_screencast_context *ctx = data;

	struct xdpw_toplevel *toplevel, *toplevel_tmp;
	wl_list_for_each_safe(toplevel, toplevel_tmp, &ctx->toplevels, link) {
		foreign_toplevel_destroy(toplevel);
	}

	ext_foreign_toplevel_list_v1_destroy(ctx->ext_foreign_toplevel_list);
	ctx->ext_foreign_toplevel_list = NULL;
}

static const struct ext_foreign_toplevel_list_v1_listener foreign_toplevel_list_listener = {
	.toplevel = foreign_toplevel_list_handle_toplevel,
	.finished = foreign_toplevel_list_handle_finished,
};

static void wlr_registry_handle_add(void *data, struct wl_registry *reg,
		uint32_t id, const char *interface, uint32_t ver) {
	struct xdpw_screencast_context *ctx = data;

	logprint(DEBUG, "wlroots: interface to register %s  (Version: %u)",interface, ver);
	if (!strcmp(interface, wl_output_interface.name)) {
		struct xdpw_wlr_output *output = calloc(1, sizeof(*output));

		output->ctx = ctx;
		output->id = id;
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, WL_OUTPUT_VERSION);
		output->output = wl_registry_bind(reg, id, &wl_output_interface, WL_OUTPUT_VERSION);

		if (ctx->xdg_output_manager) {
			output->xdg_output = zxdg_output_manager_v1_get_xdg_output(
				ctx->xdg_output_manager, output->output);
			zxdg_output_v1_add_listener(output->xdg_output, &xdg_output_listener, output);
		}

		wl_output_add_listener(output->output, &wlr_output_listener, output);
		wl_list_insert(&ctx->output_list, &output->link);
		output_attach_color_manager(output);
	}

	if (!strcmp(interface, wp_color_manager_v1_interface.name)) {
		uint32_t version = ver < 2 ? ver : 2;
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, version);
		ctx->color_manager = wl_registry_bind(
			reg, id, &wp_color_manager_v1_interface, version);
		wp_color_manager_v1_add_listener(ctx->color_manager,
			&color_manager_listener, ctx);

		struct xdpw_wlr_output *output;
		wl_list_for_each(output, &ctx->output_list, link) {
			output_attach_color_manager(output);
		}
	}

	if (!strcmp(interface, zwlr_screencopy_manager_v1_interface.name)) {
		uint32_t version = ver;
		if (SC_MANAGER_VERSION < ver) {
			version = SC_MANAGER_VERSION;
		} else if (ver < SC_MANAGER_VERSION_MIN) {
			version = SC_MANAGER_VERSION_MIN;
		}
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, version);
		ctx->screencopy_manager = wl_registry_bind(
			reg, id, &zwlr_screencopy_manager_v1_interface, version);
	}

	if (!strcmp(interface, ext_output_image_capture_source_manager_v1_interface.name)) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, ver);
		ctx->ext_output_image_capture_source_manager = wl_registry_bind(
				reg, id, &ext_output_image_capture_source_manager_v1_interface, 1);
	}

	if (!strcmp(interface, ext_foreign_toplevel_image_capture_source_manager_v1_interface.name)) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, ver);
		ctx->ext_foreign_toplevel_image_capture_source_manager = wl_registry_bind(
				reg, id, &ext_foreign_toplevel_image_capture_source_manager_v1_interface, 1);
	}

	if (!strcmp(interface, ext_image_copy_capture_manager_v1_interface.name)) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, ver);
		ctx->ext_image_copy_capture_manager = wl_registry_bind(
				reg, id, &ext_image_copy_capture_manager_v1_interface, 1);
	}

	if (!strcmp(interface, tessel_workspace_capture_source_manager_v1_interface.name)) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, ver);
		ctx->workspace_capture_source_manager = wl_registry_bind(
				reg, id, &tessel_workspace_capture_source_manager_v1_interface, 1);
	}

	if (!strcmp(interface, ext_foreign_toplevel_list_v1_interface.name)) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, ver);
		ctx->ext_foreign_toplevel_list = wl_registry_bind(
				reg, id, &ext_foreign_toplevel_list_v1_interface, 1);
		ext_foreign_toplevel_list_v1_add_listener(ctx->ext_foreign_toplevel_list,
				&foreign_toplevel_list_listener, ctx);
	}

	if (strcmp(interface, wl_shm_interface.name) == 0) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, WL_SHM_VERSION);
		ctx->shm = wl_registry_bind(reg, id, &wl_shm_interface, WL_SHM_VERSION);
	}

	if (strcmp(interface, zwp_linux_dmabuf_v1_interface.name) == 0) {
		uint32_t version = ver;
		if (LINUX_DMABUF_VERSION < ver) {
			version = LINUX_DMABUF_VERSION;
		} else if (LINUX_DMABUF_VERSION_MIN > ver) {
			logprint(INFO, "wlroots: interface %s (Version %u) is required for DMA-BUF screencast", interface, LINUX_DMABUF_VERSION_MIN);
			return;
		}
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, version);
		ctx->linux_dmabuf = wl_registry_bind(reg, id, &zwp_linux_dmabuf_v1_interface, version);
	}

	if (strcmp(interface, zxdg_output_manager_v1_interface.name) == 0
			&& ver >= XDG_OUTPUT_VERSION_MIN) {
		uint32_t version = ver;
		if (XDG_OUTPUT_VERSION < ver) {
			version = XDG_OUTPUT_VERSION;
		}
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, version);
		ctx->xdg_output_manager = wl_registry_bind(
			reg, id, &zxdg_output_manager_v1_interface, version);
	}
}

static void wlr_registry_handle_remove(void *data, struct wl_registry *reg,
		uint32_t id) {
	struct xdpw_screencast_context *ctx = data;
	struct xdpw_wlr_output *output = xdpw_wlr_output_find(ctx, NULL, id);
	if (output) {
		logprint(DEBUG, "wlroots: output removed (%s)", output->name);
		struct xdpw_screencast_instance *cast, *tmp;
		wl_list_for_each_safe(cast, tmp, &ctx->screencast_instances, link) {
			if (cast->target->output == output) {
				// screencopy might be in process for this instance
				xdpw_screencast_instance_destroy(cast);
			}
		}
		wlr_remove_output(output);
	}
}

static const struct wl_registry_listener wlr_registry_listener = {
	.global = wlr_registry_handle_add,
	.global_remove = wlr_registry_handle_remove,
};

int xdpw_wlr_screencopy_init(struct xdpw_state *state) {
	struct xdpw_screencast_context *ctx = &state->screencast;

	wl_list_init(&ctx->output_list);
	wl_list_init(&ctx->screencast_instances);
	wl_list_init(&ctx->toplevels);
	wl_array_init(&ctx->format_modifier_pairs);

	// retrieve registry
	ctx->registry = wl_display_get_registry(state->wl_display);
	wl_registry_add_listener(ctx->registry, &wlr_registry_listener, ctx);

	wl_display_roundtrip(state->wl_display);

	logprint(DEBUG, "wayland: registry listeners run");

	if (ctx->ext_image_copy_capture_manager && ctx->ext_output_image_capture_source_manager) {
		logprint(DEBUG, "wayland: using ext_image_copy_capture");
	} else if (ctx->screencopy_manager && ctx->linux_dmabuf) {
		if (zwp_linux_dmabuf_v1_get_version(ctx->linux_dmabuf) >= ZWP_LINUX_DMABUF_V1_GET_DEFAULT_FEEDBACK_SINCE_VERSION) {
			ctx->linux_dmabuf_feedback = zwp_linux_dmabuf_v1_get_default_feedback(ctx->linux_dmabuf);
			zwp_linux_dmabuf_feedback_v1_add_listener(ctx->linux_dmabuf_feedback, &linux_dmabuf_listener_feedback, ctx);
		} else {
			zwp_linux_dmabuf_v1_add_listener(ctx->linux_dmabuf, &linux_dmabuf_listener, ctx);
		}

		wl_display_roundtrip(state->wl_display);

		logprint(DEBUG, "wayland: dmabuf_feedback listeners run");

		// make sure we have a gbm device
		if (!ctx->gbm) {
			ctx->gbm = xdpw_gbm_device_create(NULL);
			if (!ctx->gbm) {
				logprint(ERROR, "System doesn't support gbm!");
			}
		}
	} else {
		logprint(ERROR, "Compositor supports neither ext_image_copy_capture or wlr_screencopy!");
		return -1;
	}

	if (ctx->ext_image_copy_capture_manager && ctx->ext_foreign_toplevel_image_capture_source_manager) {
		state->screencast_source_types |= WINDOW;
	}

	// make sure our wlroots supports shm protocol
	if (!ctx->shm) {
		logprint(ERROR, "Compositor doesn't support %s!", "wl_shm");
		return -1;
	}

	if (ctx->xdg_output_manager) {
		struct xdpw_wlr_output *output;
		wl_list_for_each(output, &ctx->output_list, link) {
			if (!output->xdg_output) {
				output->xdg_output = zxdg_output_manager_v1_get_xdg_output(
					ctx->xdg_output_manager, output->output);
				zxdg_output_v1_add_listener(output->xdg_output, &xdg_output_listener, output);
			}
		}
		wl_display_roundtrip(state->wl_display);
		logprint(DEBUG, "wayland: xdg_output listeners run");
	}

	if (ctx->color_manager) {
		/* One roundtrip receives image-description readiness; the next
		 * receives the information requested by the ready callback. */
		wl_display_roundtrip(state->wl_display);
		wl_display_roundtrip(state->wl_display);
		logprint(DEBUG, "wayland: output colorimetry listeners run");
	}

	return 0;
}

void xdpw_wlr_screencopy_finish(struct xdpw_screencast_context *ctx) {
	wl_array_release(&ctx->format_modifier_pairs);

	struct xdpw_screencast_instance *cast, *tmp_c;
	wl_list_for_each_safe(cast, tmp_c, &ctx->screencast_instances, link) {
		xdpw_screencast_instance_destroy(cast);
	}

	struct xdpw_wlr_output *output, *tmp_o;
	wl_list_for_each_safe(output, tmp_o, &ctx->output_list, link) {
		wlr_remove_output(output);
	}

	struct xdpw_toplevel *toplevel, *toplevel_tmp;
	wl_list_for_each_safe(toplevel, toplevel_tmp, &ctx->toplevels, link) {
		foreign_toplevel_destroy(toplevel);
	}

	if (ctx->screencopy_manager) {
		zwlr_screencopy_manager_v1_destroy(ctx->screencopy_manager);
	}
	if (ctx->ext_image_copy_capture_manager) {
		ext_image_copy_capture_manager_v1_destroy(ctx->ext_image_copy_capture_manager);
	}
	if (ctx->ext_output_image_capture_source_manager) {
		ext_output_image_capture_source_manager_v1_destroy(ctx->ext_output_image_capture_source_manager);
	}
	if (ctx->ext_foreign_toplevel_image_capture_source_manager) {
		ext_foreign_toplevel_image_capture_source_manager_v1_destroy(ctx->ext_foreign_toplevel_image_capture_source_manager);
	}
	if (ctx->workspace_capture_source_manager) {
		tessel_workspace_capture_source_manager_v1_destroy(ctx->workspace_capture_source_manager);
	}
	if (ctx->shm) {
		wl_shm_destroy(ctx->shm);
	}
	if (ctx->gbm) {
		int fd = gbm_device_get_fd(ctx->gbm);
		gbm_device_destroy(ctx->gbm);
		close(fd);
	}
	if (ctx->linux_dmabuf_feedback) {
		zwp_linux_dmabuf_feedback_v1_destroy(ctx->linux_dmabuf_feedback);
	}
	if (ctx->linux_dmabuf) {
		zwp_linux_dmabuf_v1_destroy(ctx->linux_dmabuf);
	}
	if (ctx->ext_foreign_toplevel_list) {
		ext_foreign_toplevel_list_v1_destroy(ctx->ext_foreign_toplevel_list);
	}
	if (ctx->xdg_output_manager) {
		zxdg_output_manager_v1_destroy(ctx->xdg_output_manager);
	}
	if (ctx->color_manager) {
		wp_color_manager_v1_destroy(ctx->color_manager);
	}
	if (ctx->registry) {
		wl_registry_destroy(ctx->registry);
	}
}
