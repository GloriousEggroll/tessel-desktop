#include <assert.h>
#include <lcms2.h>
#include <stdlib.h>
#include <string.h>
#include <wlr/util/log.h>
#include <wlr/render/color.h>
#include "render/color.h"
#include "util/matrix.h"

struct wlr_color_transform_lcms2 {
	struct wlr_color_transform base;

	cmsContext ctx;
	cmsHTRANSFORM lcms;
	void *icc_data;
	size_t icc_size;
};

static const cmsCIExyY srgb_whitepoint = { 0.3127, 0.3290, 1 };

static const cmsCIExyYTRIPLE srgb_primaries = {
	.Red = { 0.64, 0.33, 1 },
	.Green = { 0.3, 0.6, 1 },
	.Blue = { 0.15, 0.06, 1},
};

static void handle_lcms_error(cmsContext ctx, cmsUInt32Number code, const char *text) {
	wlr_log(WLR_ERROR, "[lcms] %s", text);
}

/* Keep matrix/TRC profiles analytic through gamut conversion. A 3D LUT
 * otherwise interpolates across the destination gamut boundary, creating
 * large near-black errors even for an identity sRGB conversion. */
static struct wlr_color_transform *matrix_shaper_transform(cmsHPROFILE source,
		cmsHPROFILE destination) {
	if (!cmsIsMatrixShaper(destination) || cmsIsTag(destination, cmsSigBToA0Tag)
			|| cmsIsTag(destination, cmsSigBToA1Tag) || cmsIsTag(destination, cmsSigBToA2Tag)) {
		return NULL;
	}
	cmsTagSignature tags[] = {cmsSigRedColorantTag, cmsSigGreenColorantTag, cmsSigBlueColorantTag};
	cmsTagSignature trcs[] = {cmsSigRedTRCTag, cmsSigGreenTRCTag, cmsSigBlueTRCTag};
	float src[9], dst[9], inverse[9], matrix[9];
	uint16_t samples[3][4096];
	for (size_t c = 0; c < 3; c++) {
		cmsCIEXYZ *a = cmsReadTag(source, tags[c]);
		cmsCIEXYZ *b = cmsReadTag(destination, tags[c]);
		cmsToneCurve *curve = cmsReadTag(destination, trcs[c]);
		if (!a || !b || !curve || !cmsIsToneCurveMonotonic(curve)) {
			return NULL;
		}
		src[c] = a->X; src[3+c] = a->Y; src[6+c] = a->Z;
		dst[c] = b->X; dst[3+c] = b->Y; dst[6+c] = b->Z;
		cmsToneCurve *reverse = cmsReverseToneCurveEx(4096, curve);
		if (!reverse) {
			return NULL;
		}
		for (size_t i = 0; i < 4096; i++) {
			samples[c][i] = cmsEvalToneCurve16(reverse, (i * 65535u) / 4095);
		}
		cmsFreeToneCurve(reverse);
	}
	float determinant = dst[0]*(dst[4]*dst[8]-dst[5]*dst[7])
		- dst[1]*(dst[3]*dst[8]-dst[5]*dst[6]) + dst[2]*(dst[3]*dst[7]-dst[4]*dst[6]);
	if (!isfinite(determinant) || fabsf(determinant) < 1e-8) {
		return NULL;
	}
	matrix_invert(inverse, dst);
	wlr_matrix_multiply(matrix, inverse, src);
	struct wlr_color_transform *steps[] = {
		wlr_color_transform_init_matrix(matrix),
		wlr_color_transform_init_lut_3x1d(4096, samples[0], samples[1], samples[2]),
	};
	struct wlr_color_transform *result = NULL;
	if (steps[0] && steps[1]) {
		result = wlr_color_transform_init_pipeline(steps, 2);
	}
	wlr_color_transform_unref(steps[0]);
	wlr_color_transform_unref(steps[1]);
	return result;
}

static struct wlr_color_transform *init_icc(
		const void *data, size_t size, bool input) {
	struct wlr_color_transform_lcms2 *tx = NULL;
	if (!data || size > UINT32_MAX || size < 128) {
		return NULL;
	}

	cmsContext ctx = cmsCreateContext(NULL, NULL);
	if (ctx == NULL) {
		wlr_log(WLR_ERROR, "cmsCreateContext failed");
		return NULL;
	}

	cmsSetLogErrorHandlerTHR(ctx, handle_lcms_error);

	cmsHPROFILE icc_profile = cmsOpenProfileFromMemTHR(ctx, data, size);
	if (icc_profile == NULL) {
		wlr_log(WLR_ERROR, "cmsOpenProfileFromMemTHR failed");
		goto error_ctx;
	}

	double version = cmsGetProfileVersion(icc_profile);
	if (size > UINT32_MAX || (version < 2.0 || version >= 5.0)
			|| (version >= 3.0 && version < 4.0)
			|| cmsGetColorSpace(icc_profile) != cmsSigRgbData
			|| (cmsGetPCS(icc_profile) != cmsSigXYZData && cmsGetPCS(icc_profile) != cmsSigLabData)
			|| (cmsGetDeviceClass(icc_profile) != cmsSigDisplayClass
				&& !(input && cmsGetDeviceClass(icc_profile) == cmsSigColorSpaceClass))) {
		wlr_log(WLR_ERROR, "ICC profile must have the Display device class");
		goto error_icc_profile;
	}

	cmsToneCurve *linear_tone_curve = cmsBuildGamma(ctx, 1);
	if (linear_tone_curve == NULL) {
		wlr_log(WLR_ERROR, "cmsBuildGamma failed");
		goto error_icc_profile;
	}

	cmsToneCurve *linear_tf[] = {
		linear_tone_curve,
		linear_tone_curve,
		linear_tone_curve,
	};
	cmsHPROFILE srgb_profile = cmsCreateRGBProfileTHR(ctx, &srgb_whitepoint,
		&srgb_primaries, linear_tf);
	cmsFreeToneCurve(linear_tone_curve);
	if (srgb_profile == NULL) {
		wlr_log(WLR_ERROR, "cmsCreateRGBProfileTHR failed");
		goto error_icc_profile;
	}

	struct wlr_color_transform *matrix_shaper = input ? NULL : matrix_shaper_transform(srgb_profile, icc_profile);
	if (matrix_shaper) {
		cmsCloseProfile(srgb_profile);
		cmsCloseProfile(icc_profile);
		cmsDeleteContext(ctx);
		return matrix_shaper;
	}

	cmsHTRANSFORM lcms_tr = cmsCreateTransformTHR(ctx,
		input ? icc_profile : srgb_profile, TYPE_RGB_FLT,
		input ? srgb_profile : icc_profile, TYPE_RGB_FLT,
		INTENT_RELATIVE_COLORIMETRIC, 0);
	cmsCloseProfile(srgb_profile);
	cmsCloseProfile(icc_profile);
	if (lcms_tr == NULL) {
		wlr_log(WLR_ERROR, "cmsCreateTransformTHR failed");
		goto error_ctx;
	}

	tx = calloc(1, sizeof(*tx));
	if (!tx) {
		cmsDeleteTransform(lcms_tr);
		goto error_ctx;
	}
	wlr_color_transform_init(&tx->base, COLOR_TRANSFORM_LCMS2);

	if (input) {
		tx->icc_data = malloc(size);
		if (!tx->icc_data) {
			cmsDeleteTransform(lcms_tr);
			free(tx);
			goto error_ctx;
		}
		memcpy(tx->icc_data, data, size);
		tx->icc_size = size;
		tx->base.input = true;
	}
	tx->ctx = ctx;
	tx->lcms = lcms_tr;

	return &tx->base;

error_icc_profile:
	cmsCloseProfile(icc_profile);
error_ctx:
	cmsDeleteContext(ctx);
	return NULL;
}

struct wlr_color_transform *wlr_color_transform_init_linear_to_icc(const void *data, size_t size) {
	return init_icc(data, size, false);
}

struct wlr_color_transform *wlr_color_transform_init_icc_to_linear(const void *data, size_t size) {
	return init_icc(data, size, true);
}

const void *wlr_color_transform_get_icc(struct wlr_color_transform *tr, size_t *size) {
	if (!tr || tr->type != COLOR_TRANSFORM_LCMS2 || !tr->input) {
		return NULL;
	}
	struct wlr_color_transform_lcms2 *icc = color_transform_lcms2_from_base(tr);
	*size = icc->icc_size;
	return icc->icc_data;
}

void color_transform_lcms2_finish(struct wlr_color_transform_lcms2 *tr) {
	free(tr->icc_data);
	cmsDeleteTransform(tr->lcms);
	cmsDeleteContext(tr->ctx);
}

struct wlr_color_transform_lcms2 *color_transform_lcms2_from_base(
		struct wlr_color_transform *tr) {
	assert(tr->type == COLOR_TRANSFORM_LCMS2);
	struct wlr_color_transform_lcms2 *lcms2 = wl_container_of(tr, lcms2, base);
	return lcms2;
}

void color_transform_lcms2_eval(struct wlr_color_transform_lcms2 *tr,
		float out[static 3], const float in[static 3]) {
	cmsDoTransform(tr->lcms, in, out, 1);
}
