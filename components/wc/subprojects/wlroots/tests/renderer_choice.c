/*
 * Tessel issue #83: the check renderer_autocreate() makes before it keeps the
 * Vulkan renderer. A desktop with NVIDIA's driver on the boot GPU and monitors
 * on a second (AMD) GPU: those monitors get their buffers through the
 * multi-GPU copy, so the primary renderer must render a format and modifier
 * the second GPU's multi-GPU renderer can import. With none in common,
 * wlroots logged "Failed to pick primary buffer format" for each of them and
 * they stayed off.
 *
 * The format sets below stand for the drivers' (no GPU is used); the DRM
 * backends are built by hand, and the connectors come from a fake kernel
 * whose libdrm functions come before libdrm's. Needs a static wlroots.
 */
#include <assert.h>
#include <drm_fourcc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wlr/render/drm_format_set.h>
#include "backend/drm/drm.h"
#include "render/wlr_renderer.h"

// AMD's tiled modifiers and NVIDIA's block-linear ones (any value that
// isn't LINEAR or INVALID does here)
#define AMD_TILED_A 0x0200000000000001ull
#define AMD_TILED_B 0x0200000000000002ull
#define NV_BLOCK_A 0x0300000000606015ull
#define NV_BLOCK_B 0x0300000000606014ull

static void add(struct wlr_drm_format_set *set, uint32_t format,
		const uint64_t *mods, size_t len) {
	for (size_t i = 0; i < len; i++) {
		assert(wlr_drm_format_set_add(set, format, mods[i]));
	}
}

// The multi-GPU formats of the AMD GPU: what its renderer imports, without
// the implicit modifier (sanitize_mgpu_modifiers())
static void amd_mgpu_formats(struct wlr_drm_format_set *set) {
	const uint64_t mods[] = { DRM_FORMAT_MOD_LINEAR, AMD_TILED_A, AMD_TILED_B };
	add(set, DRM_FORMAT_XRGB8888, mods, 3);
	add(set, DRM_FORMAT_ARGB8888, mods, 3);
	add(set, DRM_FORMAT_XRGB2101010, mods, 3);
}

// NVIDIA's Vulkan render formats when the driver lists no LINEAR rendering
static void nvidia_vulkan_block_only(struct wlr_drm_format_set *set) {
	const uint64_t mods[] = { NV_BLOCK_A, NV_BLOCK_B };
	add(set, DRM_FORMAT_XRGB8888, mods, 2);
	add(set, DRM_FORMAT_ARGB8888, mods, 2);
	add(set, DRM_FORMAT_XRGB2101010, mods, 2);
}

static void test_formats(void) {
	struct wlr_drm_format_set amd = {0}, nv = {0}, nv_linear = {0},
		implicit_only = {0}, other_format = {0};
	amd_mgpu_formats(&amd);
	nvidia_vulkan_block_only(&nv);

	// No modifier in common: these monitors stay off with this renderer
	assert(!renderer_formats_reach_display(&nv, &amd));

	// A renderer that also renders LINEAR reaches them
	nvidia_vulkan_block_only(&nv_linear);
	const uint64_t linear[] = { DRM_FORMAT_MOD_LINEAR };
	add(&nv_linear, DRM_FORMAT_ARGB8888, linear, 1);
	assert(renderer_formats_reach_display(&nv_linear, &amd));

	// The implicit modifier means nothing across GPUs: the multi-GPU
	// formats don't have it, so a renderer with only that doesn't reach
	const uint64_t invalid[] = { DRM_FORMAT_MOD_INVALID };
	add(&implicit_only, DRM_FORMAT_XRGB8888, invalid, 1);
	assert(!renderer_formats_reach_display(&implicit_only, &amd));

	// LINEAR in a 10-bit format only: Tessel's 8-bit fallback has no buffer
	add(&other_format, DRM_FORMAT_XRGB2101010, linear, 1);
	assert(!renderer_formats_reach_display(&other_format, &amd));

	assert(!renderer_formats_reach_display(NULL, &amd));
	assert(!renderer_formats_reach_display(&nv, NULL));

	wlr_drm_format_set_finish(&amd);
	wlr_drm_format_set_finish(&nv);
	wlr_drm_format_set_finish(&nv_linear);
	wlr_drm_format_set_finish(&implicit_only);
	wlr_drm_format_set_finish(&other_format);
	printf("ok: render and display formats\n");
}

static void test_backend_formats(void) {
	struct wlr_drm_format_set nv = {0}, nv_linear = {0};
	nvidia_vulkan_block_only(&nv);
	nvidia_vulkan_block_only(&nv_linear);
	const uint64_t linear[] = { DRM_FORMAT_MOD_LINEAR };
	add(&nv_linear, DRM_FORMAT_XRGB8888, linear, 1);

	// With a multi-GPU renderer: its import formats decide
	struct wlr_drm_backend amd = {0};
	struct wlr_renderer mgpu = {0}; // only tested for NULL
	amd.mgpu_renderer.wlr_rend = &mgpu;
	amd_mgpu_formats(&amd.mgpu_formats);
	assert(!drm_backend_shows_render_formats(&amd, &nv));
	assert(drm_backend_shows_render_formats(&amd, &nv_linear));
	wlr_drm_format_set_finish(&amd.mgpu_formats);

	// Without one (it couldn't be created), the primary GPU's buffers go
	// to the primary planes as they are: any CRTC's primary plane will do
	struct wlr_drm_plane planes[2] = {0};
	struct wlr_drm_crtc crtcs[2] = {0};
	crtcs[0].primary = &planes[0];
	crtcs[1].primary = &planes[1];
	const uint64_t tiled[] = { AMD_TILED_A };
	add(&planes[0].formats, DRM_FORMAT_XRGB8888, tiled, 1);
	add(&planes[1].formats, DRM_FORMAT_XRGB8888, linear, 1);
	struct wlr_drm_backend no_mgpu = { .crtcs = crtcs, .num_crtcs = 1 };
	assert(!drm_backend_shows_render_formats(&no_mgpu, &nv_linear));
	no_mgpu.num_crtcs = 2;
	assert(drm_backend_shows_render_formats(&no_mgpu, &nv_linear));
	assert(!drm_backend_shows_render_formats(&no_mgpu, &nv));
	wlr_drm_format_set_finish(&planes[0].formats);
	wlr_drm_format_set_finish(&planes[1].formats);

	wlr_drm_format_set_finish(&nv);
	wlr_drm_format_set_finish(&nv_linear);
	printf("ok: secondary GPU formats\n");
}

// ---- fake kernel: connectors and whether a monitor is on them ----

static drmModeConnection kernel[4];
static int kernel_len;
static int full_probes;

drmModeRes *drmModeGetResources(int fd) {
	drmModeRes *res = calloc(1, sizeof(*res));
	res->count_connectors = kernel_len;
	res->connectors = calloc(kernel_len + 1, sizeof(res->connectors[0]));
	for (int i = 0; i < kernel_len; i++) {
		res->connectors[i] = 100 + i;
	}
	return res;
}

void drmModeFreeResources(drmModeRes *res) {
	if (res != NULL) {
		free(res->connectors);
		free(res);
	}
}

drmModeConnector *drmModeGetConnectorCurrent(int fd, uint32_t id) {
	int i = (int)id - 100;
	if (i < 0 || i >= kernel_len) {
		return NULL;
	}
	drmModeConnector *conn = calloc(1, sizeof(*conn));
	conn->connector_id = id;
	conn->connection = kernel[i];
	return conn;
}

// Would make the kernel probe (and wake) the monitors: must not be used
drmModeConnector *drmModeGetConnector(int fd, uint32_t id) {
	full_probes++;
	return drmModeGetConnectorCurrent(fd, id);
}

void drmModeFreeConnector(drmModeConnector *conn) {
	free(conn);
}

static void test_connected(void) {
	struct wlr_drm_backend drm = { .fd = -1 };

	kernel_len = 0;
	assert(!drm_backend_has_connected_monitor(&drm));

	// An iGPU with its outputs enabled in the firmware and nothing plugged
	// in: keeps the Vulkan renderer (and HDR) for the NVIDIA monitors
	kernel_len = 4;
	kernel[0] = DRM_MODE_DISCONNECTED;
	kernel[1] = DRM_MODE_UNKNOWNCONNECTION;
	kernel[2] = DRM_MODE_DISCONNECTED;
	kernel[3] = DRM_MODE_DISCONNECTED;
	assert(!drm_backend_has_connected_monitor(&drm));

	kernel[2] = DRM_MODE_CONNECTED;
	assert(drm_backend_has_connected_monitor(&drm));
	assert(full_probes == 0);
	printf("ok: connected monitors\n");
}

int main(void) {
	test_formats();
	test_backend_formats();
	test_connected();
	return 0;
}
