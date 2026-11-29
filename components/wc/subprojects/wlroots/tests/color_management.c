#include <assert.h>
#include <drm_fourcc.h>
#include <lcms2.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wlr/backend/headless.h>
#include <wlr/render/allocator.h>
#include <wlr/render/drm_format_set.h>
#include <wlr/types/wlr_buffer.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/util/log.h>
#include "render/allocator/shm.h"
#include "render/color.h"

#define WIDTH 64
#define HEIGHT 8

static cmsHPROFILE make_profile(bool p3) {
	cmsHPROFILE srgb = cmsCreate_sRGBProfile();
	if (!p3) {
		return srgb;
	}
	cmsCIExyY white = {0.3127, 0.3290, 1};
	cmsCIExyYTRIPLE primaries = {
		.Red = {0.680, 0.320, 1}, .Green = {0.265, 0.690, 1}, .Blue = {0.150, 0.060, 1},
	};
	cmsToneCurve *curves[3] = {
		cmsReadTag(srgb, cmsSigRedTRCTag), cmsReadTag(srgb, cmsSigGreenTRCTag),
		cmsReadTag(srgb, cmsSigBlueTRCTag),
	};
	cmsHPROFILE profile = cmsCreateRGBProfile(&white, &primaries, curves);
	cmsCloseProfile(srgb);
	assert(profile);
	return profile;
}

static struct wlr_color_transform *icc_transform(cmsHPROFILE profile, bool input) {
	cmsUInt32Number size = 0;
	assert(cmsSaveProfileToMem(profile, NULL, &size));
	void *data = malloc(size);
	assert(cmsSaveProfileToMem(profile, data, &size));
	struct wlr_color_transform *transform = input ? wlr_color_transform_init_icc_to_linear(data, size)
		: wlr_color_transform_init_linear_to_icc(data, size);
	free(data);
	assert(transform);
	return transform;
}

static unsigned char pixel_value(int x, int y, int c) {
	if (y == 0) {
		return (x * 255) / (WIDTH - 1); // Neutral ramp including dark values.
	}
	if (x < 8) {
		return x & (1 << c) ? 255 : 0; // Cube corners, saturated wide-gamut colors.
	}
	return (x * (37 + c * 20) + y * (11 + c * 26)) % 256;
}

static double encode_pq(double nits) {
	double p = pow(nits / 10000, 2610.0 / 16384);
	return pow((3424.0 / 4096 + 2413.0 / 128 * p) / (1 + 2392.0 / 128 * p), 2523.0 / 32);
}

int main(int argc, char **argv) {
	setbuf(stdout, NULL);
	wlr_log_init(WLR_ERROR, NULL);
	if (argc == 2 && strncmp(argv[1], "--", 2)) {
		cmsHPROFILE profile = make_profile(true);
		assert(cmsSaveProfileToFile(profile, argv[1]));
		cmsCloseProfile(profile);
		return 0;
	}
	assert(!wlr_color_transform_init_linear_to_icc("bad", 3));
	uint16_t ramp[] = {0, 65535};
	assert(!wlr_color_transform_init_lut_3x1d(0, ramp, ramp, ramp));
	struct wlr_color_transform *lut = wlr_color_transform_init_lut_3x1d(2, ramp, ramp, ramp);
	float outside[] = {-1, 2, 0.5}, clamped[3];
	wlr_color_transform_eval(lut, clamped, outside);
	assert(clamped[0] == 0 && clamped[1] == 1 && clamped[2] == 0.5);
	struct wlr_color_transform *nested = wlr_color_transform_init_pipeline(&lut, 1);
	struct wlr_color_transform *steps[] = {nested, lut}, *composed = NULL;
	assert(color_transform_compose(&composed, steps, 2));
	wlr_color_transform_eval(composed, clamped, outside);
	assert(clamped[0] == 0 && clamped[1] == 1 && clamped[2] == 0.5);
	wlr_color_transform_unref(composed);
	wlr_color_transform_unref(nested);
	wlr_color_transform_unref(lut);

	if (argc == 2 && !strcmp(argv[1], "--cpu")) {
		cmsHPROFILE profile = make_profile(false);
		struct wlr_color_transform *input = icc_transform(profile, true);
		struct wlr_color_transform *output = icc_transform(profile, false);
		for (int i = 0; i < 256; i++) {
			float encoded[3] = {i / 255.f, i / 255.f, i / 255.f}, linear[3], roundtrip[3];
			float x = encoded[0];
			float expected = x <= 0.04045f ? x / 12.92f : powf((x + 0.055f) / 1.055f, 2.4f);
			wlr_color_transform_eval(input, linear, encoded);
			wlr_color_transform_eval(output, roundtrip, linear);
			for (int c = 0; c < 3; c++) {
				assert(fabsf(linear[c] - expected) < 0.0001f);
				assert(fabsf(roundtrip[c] - encoded[c]) < 0.001f);
			}
		}
		wlr_color_transform_unref(input);
		wlr_color_transform_unref(output);
		cmsCloseProfile(profile);
		puts("PASS: CPU ICC conversion, round trips and calibration bounds");
		return 0;
	}

	bool ten_bit = argc == 2 && !strcmp(argv[1], "--10bit");
	int channel_max = ten_bit ? 1023 : 255;
	struct wl_display *display = wl_display_create();
	struct wlr_backend *backend = wlr_headless_backend_create(wl_display_get_event_loop(display));
	struct wlr_renderer *renderer = wlr_renderer_autocreate(backend);
	assert(renderer && renderer->features.output_color_transform);
	struct wlr_allocator *allocator = wlr_allocator_autocreate(backend, renderer);
	struct wlr_allocator *shm = wlr_shm_allocator_create();
	assert(allocator && shm);
	struct wlr_scene *scene = wlr_scene_create();
	struct wlr_output *outputs[2];
	struct wlr_scene_output *scene_outputs[2];
	cmsHPROFILE profiles[2] = {make_profile(false), make_profile(true)};
	struct wlr_color_transform *transforms[2] = {icc_transform(profiles[0], false), icc_transform(profiles[1], false)};
	uint16_t curves[3][4096];
	for (int c = 0; c < 3; c++) {
		for (int i = 0; i < 4096; i++) {
			curves[c][i] = lroundf(powf(i / 4095.f, 1.1f + c * 0.2f) * (0.9f - c * 0.05f) * 65535);
		}
	}
	struct wlr_color_transform *calibration = wlr_color_transform_init_lut_3x1d(4096, curves[0], curves[1], curves[2]);
	struct wlr_color_transform *calibrated[2];
	for (int i = 0; i < 2; i++) {
		struct wlr_color_transform *steps[] = {transforms[i], calibration};
		calibrated[i] = wlr_color_transform_init_pipeline(steps, 2);
		assert(calibrated[i]);
	}
	wlr_color_transform_unref(calibration);
	for (size_t i = 0; i < 2; i++) {
		outputs[i] = wlr_headless_add_output(backend, WIDTH, HEIGHT);
		assert(wlr_output_init_render(outputs[i], allocator, renderer));
		scene_outputs[i] = wlr_scene_output_create(scene, outputs[i]);
		struct wlr_output_state initial;
		wlr_output_state_init(&initial);
		wlr_output_state_set_enabled(&initial, true);
		if (ten_bit) { wlr_output_state_set_render_format(&initial, DRM_FORMAT_XRGB2101010); }
		assert(wlr_output_commit_state(outputs[i], &initial));
		wlr_output_state_finish(&initial);
	}
	assert(wlr_backend_start(backend));
	uint64_t modifier = DRM_FORMAT_MOD_LINEAR;
	struct wlr_drm_format format = {.format = DRM_FORMAT_ARGB8888, .len = 1, .modifiers = &modifier};
	struct wlr_buffer *buffer = wlr_allocator_create_buffer(shm, WIDTH, HEIGHT, &format);
	void *data;
	uint32_t fourcc;
	size_t stride;
	assert(wlr_buffer_begin_data_ptr_access(buffer, WLR_BUFFER_DATA_PTR_ACCESS_WRITE, &data, &fourcc, &stride));
	for (int y = 0; y < HEIGHT; y++) {
		uint32_t *row = (uint32_t *)((char *)data + y * stride);
		for (int x = 0; x < WIDTH; x++) {
			row[x] = 0xff000000 | (pixel_value(x, y, 0) << 16) | (pixel_value(x, y, 1) << 8) | pixel_value(x, y, 2);
		}
	}
	wlr_buffer_end_data_ptr_access(buffer);
	struct wlr_scene_buffer *node = wlr_scene_buffer_create(&scene->tree, buffer);
	wlr_scene_buffer_set_transfer_function(node, WLR_COLOR_TRANSFER_FUNCTION_SRGB);

	int max_error = 0;
	for (size_t source = 0; source < 8; source++) {
		struct wlr_color_transform *input = source % 4 >= 2 ? icc_transform(profiles[source % 2], true) : NULL;
		wlr_scene_buffer_set_input_color_transform(node, input);
		wlr_color_transform_unref(input);
		wlr_scene_buffer_set_primaries(node, source % 2 ? WLR_COLOR_NAMED_PRIMARIES_DISPLAY_P3 : WLR_COLOR_NAMED_PRIMARIES_SRGB);
		for (size_t target = 0; target < 2; target++) {
			cmsHTRANSFORM reference = cmsCreateTransform(profiles[source % 2], TYPE_RGB_8,
				profiles[target], TYPE_RGB_FLT, INTENT_RELATIVE_COLORIMETRIC, cmsFLAGS_NOOPTIMIZE);
			assert(reference);
			struct wlr_output_state state;
			wlr_output_state_init(&state);
			assert(wlr_scene_output_build_state(scene_outputs[target], &state,
				&(struct wlr_scene_output_state_options){.color_transform = source >= 4 ? calibrated[target] : transforms[target], .disable_gamma_lut = true}));
			struct wlr_texture *texture = wlr_texture_from_buffer(renderer, state.buffer);
			assert(texture);
			uint32_t pixels[WIDTH * HEIGHT];
			assert(wlr_texture_read_pixels(texture, &(struct wlr_texture_read_pixels_options){
				.data = pixels, .format = ten_bit ? DRM_FORMAT_XRGB2101010 : DRM_FORMAT_ARGB8888, .stride = WIDTH * 4,
			}));
			wlr_texture_destroy(texture);
			int pair_error = 0;
			for (int y = 0; y < HEIGHT; y++) {
				for (int x = 0; x < WIDTH; x++) {
					unsigned char in[3];
					float expected[3];
					for (int c = 0; c < 3; c++) {
						in[c] = pixel_value(x, y, c);
					}
					cmsDoTransform(reference, in, expected, 1);
					for (int c = 0; c < 3; c++) {
						int shift = (2 - c) * (ten_bit ? 10 : 8);
						int actual = (pixels[y * WIDTH + x] >> shift) & channel_max;
						float value = fminf(1, fmaxf(0, expected[c]));
						if (source >= 4) { value = powf(value, 1.1f + c * 0.2f) * (0.9f - c * 0.05f); }
						int reference_value = lroundf(value * channel_max);
						int error = abs(actual - reference_value);
						if (error > pair_error) {
							pair_error = error;
						}
					}
				}
			}
			printf("%s -> %s%s: max channel error %d/%d\n", source % 4 >= 2 ? (source % 2 ? "ICC P3" : "ICC sRGB") : (source % 2 ? "P3" : "sRGB"), target ? "P3" : "sRGB", source >= 4 ? " + calibration" : "", pair_error, channel_max);
			if (pair_error > max_error) {
				max_error = pair_error;
			}
			assert(wlr_output_commit_state(outputs[target], &state));
			wlr_output_state_finish(&state);
			cmsDeleteTransform(reference);
		}
	}
	assert(max_error <= 3);
	if (ten_bit) {
		// Exercise the real scene renderer with synthetic HDR output descriptions.
		// Virtual output capabilities are changed only in this test process.
		struct wlr_drm_format hdr_format = {.format = DRM_FORMAT_XRGB2101010, .len = 1, .modifiers = &modifier};
		struct wlr_buffer *hdr_buffer = wlr_allocator_create_buffer(shm, WIDTH, HEIGHT, &hdr_format);
		assert(hdr_buffer);
		wlr_scene_buffer_set_input_color_transform(node, NULL);
		float identity_cube[24], correction_cube[24];
        for (int i = 0; i < 8; i++) for (int c = 0; c < 3; c++) {
            identity_cube[i*3+c] = !!(i & (1 << c));
            correction_cube[i*3+c] = identity_cube[i*3+c] * (0.9 - c*.1) + .01*c;
        }
        struct wlr_color_transform *hdr_corrections[] = {NULL,
            wlr_color_transform_init_lut_3d(2, identity_cube),
            wlr_color_transform_init_lut_3d(2, correction_cube)};
        assert(hdr_corrections[1] && hdr_corrections[2]);
        for (int correction = 0; correction < 3; correction++)
        for (int source = 0; source < 4; source++) {
            bool source_hdr = source == 1;
			assert(wlr_buffer_begin_data_ptr_access(hdr_buffer, WLR_BUFFER_DATA_PTR_ACCESS_WRITE, &data, &fourcc, &stride));
			for (int y = 0; y < HEIGHT; y++) {
				uint32_t *row = (uint32_t *)((char *)data + y * stride);
				for (int x = 0; x < WIDTH; x++) {
					int v = source_hdr ? lround(encode_pq(x * 10000.0 / (WIDTH - 1)) * 1023) : source >= 2 ? lround(x * 1023.0 / (WIDTH - 1)) : 1023;
					row[x] = (v << 20) | (v << 10) | v;
				}
			}
			wlr_buffer_end_data_ptr_access(hdr_buffer);
			wlr_scene_buffer_set_buffer(node, hdr_buffer);
			wlr_scene_buffer_set_transfer_function(node, source_hdr ? WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ : source == 3 ? WLR_COLOR_TRANSFER_FUNCTION_BT1886 : WLR_COLOR_TRANSFER_FUNCTION_SRGB);
			wlr_scene_buffer_set_primaries(node, source_hdr ? WLR_COLOR_NAMED_PRIMARIES_BT2020 : WLR_COLOR_NAMED_PRIMARIES_SRGB);
			const float whites[] = {100, 120, 400};
			for (int w = 0; w < 3; w++) {
				struct wlr_output_image_description description = {
					.primaries = WLR_COLOR_NAMED_PRIMARIES_BT2020,
					.transfer_function = WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ,
					.reference_luminance = whites[w],
				};
				outputs[0]->image_description = &description;
				outputs[0]->supported_primaries = WLR_COLOR_NAMED_PRIMARIES_BT2020;
				outputs[0]->supported_transfer_functions = WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ;
				wlr_damage_ring_add_whole(&scene_outputs[0]->damage_ring);
				struct wlr_output_state state;
				wlr_output_state_init(&state);
				assert(wlr_output_state_set_image_description(&state, &description));
				assert(wlr_scene_output_build_state(scene_outputs[0], &state,
					&(struct wlr_scene_output_state_options){.disable_gamma_lut = true, .swapchain = outputs[0]->swapchain, .color_transform = hdr_corrections[correction]}));
				struct wlr_texture *texture = wlr_texture_from_buffer(renderer, state.buffer);
				uint32_t pixels[WIDTH * HEIGHT];
				assert(texture && wlr_texture_read_pixels(texture, &(struct wlr_texture_read_pixels_options){
					.data = pixels, .format = DRM_FORMAT_XRGB2101010, .stride = WIDTH * 4}));
				wlr_texture_destroy(texture);
				int error = 0;
				for (int x = 0; x < WIDTH; x++) {
					double encoded = lround(x * 1023.0 / (WIDTH - 1)) / 1023.0;
                    // Protocol BT.1886 defaults use 0.01/100 cd/m² black/white,
                    // with normalized emitted light mapped into the blend space.
                    double black_root = pow(.0001, 1.0 / 2.4);
                    double linear = source == 3 ? (pow(black_root + encoded * (1 - black_root), 2.4) - .0001) / .9999
                        : encoded <= .04045 ? encoded / 12.92 : pow((encoded + .055) / 1.055, 2.4);
                    int expected = lround(encode_pq(source_hdr ? x * 10000.0 / (WIDTH - 1) : whites[w] * (source >= 2 ? linear : 1)) * 1023);
					for (int c = 0; c < 3; c++) {
						int actual = (pixels[x] >> (c * 10)) & 1023;
                        int channel_expected = correction == 2 ? lround((expected/1023.0 * (0.9-(2-c)*.1) + .01*(2-c))*1023) : expected;
						if (abs(actual - channel_expected) > error) error = abs(actual - channel_expected);
					}
				}
				printf("HDR correction %d white %.0f nits, %s: max error %d/1023\n", correction, whites[w], (const char *[]){"SDR white", "absolute PQ ramp", "sRGB ramp", "BT.1886 ramp"}[source], error);
				assert(error <= 1);
				outputs[0]->image_description = NULL;
				state.committed &= ~WLR_OUTPUT_STATE_IMAGE_DESCRIPTION;
				assert(wlr_output_commit_state(outputs[0], &state));
				wlr_output_state_finish(&state);
			}
		}
		for (int i = 0; i < 3; i++) wlr_color_transform_unref(hdr_corrections[i]);
		wlr_buffer_drop(hdr_buffer);
	}
	wlr_scene_node_destroy(&scene->tree.node);
	wlr_buffer_drop(buffer);
	wlr_backend_destroy(backend);
	wlr_allocator_destroy(shm);
	wlr_allocator_destroy(allocator);
	wlr_renderer_destroy(renderer);
	wl_display_destroy(display);
	for (size_t i = 0; i < 2; i++) {
		wlr_color_transform_unref(calibrated[i]);
		wlr_color_transform_unref(transforms[i]);
		cmsCloseProfile(profiles[i]);
	}
	puts("PASS: ICC validation, calibration bounds, ramps and wide gamut across two outputs");
}
