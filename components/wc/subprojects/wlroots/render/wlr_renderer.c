#include <assert.h>
#include <drm_fourcc.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <stdbool.h>
#include <stdlib.h>
#include <unistd.h>
#include <wlr/backend.h>
#include <wlr/render/interface.h>
#include <wlr/render/pixman.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/types/wlr_drm.h>
#include <wlr/types/wlr_linux_dmabuf_v1.h>
#include <wlr/types/wlr_shm.h>
#include <wlr/util/box.h>
#include <wlr/util/log.h>
#include <xf86drm.h>

#include <wlr/config.h>

#if WLR_HAS_GLES2_RENDERER
#include <wlr/render/egl.h>
#include <wlr/render/gles2.h>
#endif

#if WLR_HAS_VULKAN_RENDERER
#include <wlr/render/vulkan.h>
#endif // WLR_HAS_VULKAN_RENDERER

#include "render/drm_format_set.h"
#include "render/wlr_renderer.h"
#if WLR_HAS_DRM_BACKEND
#include <wlr/backend/drm.h>
#include <wlr/backend/multi.h>
#include "backend/drm/drm.h"
#endif
#include "util/env.h"

void wlr_renderer_init(struct wlr_renderer *renderer,
		const struct wlr_renderer_impl *impl, uint32_t render_buffer_caps) {
	assert(impl->begin_buffer_pass);
	assert(impl->get_texture_formats);
	assert(render_buffer_caps != 0);

	*renderer = (struct wlr_renderer){
		.impl = impl,
		.render_buffer_caps = render_buffer_caps,
	};

	wl_signal_init(&renderer->events.destroy);
	wl_signal_init(&renderer->events.lost);
}

void wlr_renderer_destroy(struct wlr_renderer *r) {
	if (!r) {
		return;
	}

	wl_signal_emit_mutable(&r->events.destroy, r);

	assert(wl_list_empty(&r->events.destroy.listener_list));
	assert(wl_list_empty(&r->events.lost.listener_list));

	if (r->impl && r->impl->destroy) {
		r->impl->destroy(r);
	} else {
		free(r);
	}
}

const struct wlr_drm_format_set *wlr_renderer_get_texture_formats(
		struct wlr_renderer *r, uint32_t buffer_caps) {
	return r->impl->get_texture_formats(r, buffer_caps);
}

const struct wlr_drm_format_set *wlr_renderer_get_render_formats(
		struct wlr_renderer *r) {
	if (!r->impl->get_render_formats) {
		return NULL;
	}
	return r->impl->get_render_formats(r);
}

bool wlr_renderer_init_wl_shm(struct wlr_renderer *r,
		struct wl_display *wl_display) {
	return wlr_shm_create_with_renderer(wl_display, 2, r) != NULL;
}

bool wlr_renderer_init_wl_display(struct wlr_renderer *r,
		struct wl_display *wl_display) {
	if (!wlr_renderer_init_wl_shm(r, wl_display)) {
		return false;
	}

	if (wlr_renderer_get_texture_formats(r, WLR_BUFFER_CAP_DMABUF) != NULL &&
			wlr_renderer_get_drm_fd(r) >= 0 &&
			wlr_linux_dmabuf_v1_create_with_renderer(wl_display, 4, r) == NULL) {
		return false;
	}

	return true;
}

static int open_drm_render_node(void) {
	uint32_t flags = 0;
	int devices_len = drmGetDevices2(flags, NULL, 0);
	if (devices_len < 0) {
		wlr_log(WLR_ERROR, "drmGetDevices2 failed: %s", strerror(-devices_len));
		return -1;
	}
	drmDevice **devices = calloc(devices_len, sizeof(*devices));
	if (devices == NULL) {
		wlr_log_errno(WLR_ERROR, "Allocation failed");
		return -1;
	}
	devices_len = drmGetDevices2(flags, devices, devices_len);
	if (devices_len < 0) {
		free(devices);
		wlr_log(WLR_ERROR, "drmGetDevices2 failed: %s", strerror(-devices_len));
		return -1;
	}

	int fd = -1;
	for (int i = 0; i < devices_len; i++) {
		drmDevice *dev = devices[i];
		if (dev->available_nodes & (1 << DRM_NODE_RENDER)) {
			const char *name = dev->nodes[DRM_NODE_RENDER];
			wlr_log(WLR_DEBUG, "Opening DRM render node '%s'", name);
			fd = open(name, O_RDWR | O_CLOEXEC);
			if (fd < 0) {
				wlr_log_errno(WLR_ERROR, "Failed to open '%s'", name);
				goto out;
			}
			break;
		}
	}
	if (fd < 0) {
		wlr_log(WLR_ERROR, "Failed to find any DRM render node");
	}

out:
	for (int i = 0; i < devices_len; i++) {
		drmFreeDevice(&devices[i]);
	}
	free(devices);

	return fd;
}

static bool open_preferred_drm_fd(struct wlr_backend *backend, int *drm_fd_ptr,
		bool *own_drm_fd) {
	if (*drm_fd_ptr >= 0) {
		return true;
	}

	if (env_parse_bool("WLR_RENDERER_FORCE_SOFTWARE")) {
		*drm_fd_ptr = -1;
		*own_drm_fd = false;
		return true;
	}

	// Allow the user to override the render node
	const char *render_name = getenv("WLR_RENDER_DRM_DEVICE");
	if (render_name != NULL) {
		wlr_log(WLR_INFO,
			"Opening DRM render node '%s' from WLR_RENDER_DRM_DEVICE",
			render_name);
		int drm_fd = open(render_name, O_RDWR | O_CLOEXEC);
		if (drm_fd < 0) {
			wlr_log_errno(WLR_ERROR, "Failed to open '%s'", render_name);
			return false;
		}
		if (drmGetNodeTypeFromFd(drm_fd) != DRM_NODE_RENDER) {
			wlr_log(WLR_ERROR, "'%s' is not a DRM render node", render_name);
			close(drm_fd);
			return false;
		}
		*drm_fd_ptr = drm_fd;
		*own_drm_fd = true;
		return true;
	}

	// Prefer the backend's DRM node, if any
	int backend_drm_fd = wlr_backend_get_drm_fd(backend);
	if (backend_drm_fd >= 0) {
		*drm_fd_ptr = backend_drm_fd;
		*own_drm_fd = false;
		return true;
	}

	// If the backend hasn't picked a DRM FD, but accepts DMA-BUFs, pick an
	// arbitrary render node
	if (backend->buffer_caps & WLR_BUFFER_CAP_DMABUF) {
		int drm_fd = open_drm_render_node();
		if (drm_fd < 0) {
			return false;
		}
		*drm_fd_ptr = drm_fd;
		*own_drm_fd = true;
		return true;
	}

	return false;
}

static void log_creation_failure(bool is_auto, const char *msg) {
	wlr_log(is_auto ? WLR_DEBUG : WLR_ERROR, "%s%s", msg, is_auto ? ". Skipping!" : "");
}

static bool has_render_node(struct wlr_backend *backend) {
	if (!backend) {
		return false;
	}

	int backend_drm_fd = wlr_backend_get_drm_fd(backend);
	if (backend_drm_fd < 0) {
		return false;
	}

	char *render_node = drmGetRenderDeviceNameFromFd(backend_drm_fd);
	bool has_render_node = render_node != NULL;
	free(render_node);

	return has_render_node;
}

static const uint32_t display_check_formats[] = {
	// The 8-bit formats a compositor picks for an output's primary buffers
	DRM_FORMAT_XRGB8888,
	DRM_FORMAT_XBGR8888,
	DRM_FORMAT_RGBX8888,
	DRM_FORMAT_BGRX8888,
	DRM_FORMAT_ARGB8888,
	DRM_FORMAT_ABGR8888,
	DRM_FORMAT_RGBA8888,
	DRM_FORMAT_BGRA8888,
};

bool renderer_formats_reach_display(const struct wlr_drm_format_set *render,
		const struct wlr_drm_format_set *display) {
	if (render == NULL || display == NULL) {
		return false;
	}
	for (size_t i = 0; i < sizeof(display_check_formats) / sizeof(display_check_formats[0]); i++) {
		const struct wlr_drm_format *r =
			wlr_drm_format_set_get(render, display_check_formats[i]);
		const struct wlr_drm_format *d =
			wlr_drm_format_set_get(display, display_check_formats[i]);
		if (r == NULL || d == NULL) {
			continue;
		}
		for (size_t j = 0; j < r->len; j++) {
			if (wlr_drm_format_has(d, r->modifiers[j])) {
				return true;
			}
		}
	}
	return false;
}

static struct wlr_renderer *create_gles2_renderer(int drm_fd) {
#if WLR_HAS_GLES2_RENDERER
	return wlr_gles2_renderer_create_with_drm_fd(drm_fd);
#else
	wlr_log(WLR_ERROR, "Cannot create GLES renderer: disabled at compile-time");
	return NULL;
#endif
}

static struct wlr_renderer *create_vulkan_renderer(int drm_fd) {
#if WLR_HAS_VULKAN_RENDERER
	return wlr_vk_renderer_create_with_drm_fd(drm_fd);
#else
	wlr_log(WLR_ERROR, "Cannot create Vulkan renderer: disabled at compile-time");
	return NULL;
#endif
}

#if WLR_HAS_DRM_BACKEND
static void describe_drm_fd(char *buf, size_t size, int fd) {
	char *node = drmGetDeviceNameFromFd2(fd);
	drmVersion *version = drmGetVersion(fd);
	snprintf(buf, size, "%s (%s)", node ? node : "?",
		version && version->name ? version->name : "?");
	drmFreeVersion(version);
	free(node);
}

static void describe_format(char *buf, size_t size, const char *what,
		const struct wlr_drm_format_set *set) {
	const struct wlr_drm_format *fmt = set ?
		wlr_drm_format_set_get(set, DRM_FORMAT_XRGB8888) : NULL;
	snprintf(buf, size, "%s: %zu XRGB8888 modifiers, LINEAR %s", what,
		fmt ? fmt->len : 0,
		fmt && wlr_drm_format_has(fmt, DRM_FORMAT_MOD_LINEAR) ? "yes" : "no");
}

struct display_check {
	const struct wlr_drm_format_set *render_formats;
	// The first secondary GPU with a monitor whose buffers it can't draw
	struct wlr_drm_backend *blocked;
};

static void check_secondary_gpu(struct wlr_backend *backend, void *data) {
	struct display_check *check = data;
	if (check->blocked != NULL || !wlr_backend_is_drm(backend) ||
			wlr_drm_backend_get_parent(backend) == NULL) {
		return;
	}
	struct wlr_drm_backend *drm = get_drm_backend_from_backend(backend);
	if (drm_backend_has_connected_monitor(drm) &&
			!drm_backend_shows_render_formats(drm, check->render_formats)) {
		check->blocked = drm;
	}
}
#endif

/**
 * Tessel (issue #83): the secondary GPU with a monitor connected now that
 * can't show what this renderer draws, NULL if there is none. Its outputs go
 * through the multi-GPU copy, which needs a modifier both GPUs know (in
 * practice LINEAR). NVIDIA's Vulkan driver may have none in common with the
 * other GPU's, so that "Failed to pick primary buffer format" kept those
 * monitors off.
 */
static struct wlr_drm_backend *renderer_blocked_gpu(struct wlr_backend *backend,
		struct wlr_renderer *renderer) {
#if WLR_HAS_DRM_BACKEND
	if (backend == NULL) {
		return NULL;
	}
	struct display_check check = {
		.render_formats = wlr_renderer_get_render_formats(renderer),
	};
	if (wlr_backend_is_multi(backend)) {
		wlr_multi_for_each_backend(backend, check_secondary_gpu, &check);
	} else {
		check_secondary_gpu(backend, &check);
	}
	return check.blocked;
#else
	return NULL;
#endif
}

static void log_blocked_gpu(struct wlr_backend *backend, int drm_fd,
		const char *first_name, struct wlr_renderer *first,
		const char *second_name, struct wlr_renderer *second, bool switched) {
#if WLR_HAS_DRM_BACKEND
	struct wlr_drm_backend *drm = renderer_blocked_gpu(backend, first);
	if (drm == NULL) {
		return;
	}
	// Once per process: a renderer re-created after a GPU reset says it again
	// at the info level
	static bool logged = false;
	enum wlr_log_importance level = logged ? WLR_INFO : WLR_ERROR;
	logged = true;

	char primary[128], secondary[128];
	describe_drm_fd(primary, sizeof(primary), drm_fd);
	describe_drm_fd(secondary, sizeof(secondary), drm->fd);
	const struct wlr_drm_format_set *display = NULL;
	if (drm->mgpu_renderer.wlr_rend != NULL) {
		display = &drm->mgpu_formats;
	} else if (drm->num_crtcs > 0 && drm->crtcs[0].primary != NULL) {
		display = &drm->crtcs[0].primary->formats;
	}
	char first_desc[96], second_desc[96], display_desc[96];
	describe_format(first_desc, sizeof(first_desc), first_name,
		wlr_renderer_get_render_formats(first));
	describe_format(second_desc, sizeof(second_desc), second_name,
		second ? wlr_renderer_get_render_formats(second) : NULL);
	describe_format(display_desc, sizeof(display_desc), "display GPU", display);
	if (switched) {
		bool to_gles2 = strcmp(second_name, "GLES2") == 0;
		wlr_log(level, "The %s renderer on %s cannot draw a buffer that the "
			"monitors on %s can show; using %s instead%s. "
			"WLR_RENDERER=%s keeps %s. [%s; %s; %s]",
			first_name, primary, secondary, second_name,
			to_gles2 ? ", without HDR and ICC profiles" : "",
			to_gles2 ? "vulkan" : "gles2", first_name,
			first_desc, second_desc, display_desc);
	} else {
		wlr_log(level, "Neither the %s nor the %s renderer on %s can draw a "
			"buffer that the monitors on %s can show: they stay off. Keeping %s. "
			"[%s; %s; %s]",
			first_name, second_name, primary,
			secondary, first_name,
			first_desc, second ? second_desc : "no GLES2/Vulkan renderer",
			display_desc);
	}
#endif
}

static struct wlr_renderer *renderer_autocreate(struct wlr_backend *backend, int drm_fd) {
	const char *renderer_options[] = {
		"auto",
		"gles2",
		"vulkan",
		"pixman",
		NULL
	};

	const char *renderer_name = renderer_options[env_parse_switch("WLR_RENDERER", renderer_options)];
	bool is_auto = strcmp(renderer_name, "auto") == 0;
	struct wlr_renderer *renderer = NULL;

	bool own_drm_fd = false;

	/*
	 * Automatic selection tries Vulkan before GLES2: HDR, ICC profiles and
	 * output color correction need output color transforms, which only the
	 * Vulkan renderer has. GLES2 is used when no Vulkan renderer can be
	 * created, or when the Vulkan renderer cannot draw for the monitors of a
	 * secondary GPU and GLES2 can (renderer_blocked_gpu()).
	 * WLR_RENDERER_PREFER_GLES2=1 keeps the upstream order, as does software
	 * rendering. An explicit WLR_RENDERER is used as it is.
	 */
	bool vulkan_first = is_auto && WLR_HAS_VULKAN_RENDERER
		&& !env_parse_bool("WLR_RENDERER_PREFER_GLES2")
		&& !env_parse_bool("WLR_RENDERER_FORCE_SOFTWARE");

	bool want_gles2 = (is_auto && WLR_HAS_GLES2_RENDERER) || strcmp(renderer_name, "gles2") == 0;
	bool want_vulkan = (is_auto && WLR_HAS_VULKAN_RENDERER) || strcmp(renderer_name, "vulkan") == 0;
	if (want_gles2 || want_vulkan) {
		const char *first_name = vulkan_first ? "Vulkan" : "GLES2";
		const char *second_name = vulkan_first ? "GLES2" : "Vulkan";
		bool want_first = vulkan_first ? want_vulkan : want_gles2;
		bool want_second = vulkan_first ? want_gles2 : want_vulkan;

		if (!open_preferred_drm_fd(backend, &drm_fd, &own_drm_fd)) {
			if (want_first) {
				log_creation_failure(is_auto, vulkan_first ?
					"Cannot create Vulkan renderer: no DRM FD available" :
					"Cannot create GLES2 renderer: no DRM FD available");
			}
			if (want_second) {
				log_creation_failure(is_auto, vulkan_first ?
					"Cannot create GLES2 renderer: no DRM FD available" :
					"Cannot create Vulkan renderer: no DRM FD available");
			}
		} else {
			struct wlr_renderer *(*create_first)(int) =
				vulkan_first ? create_vulkan_renderer : create_gles2_renderer;
			struct wlr_renderer *(*create_second)(int) =
				vulkan_first ? create_gles2_renderer : create_vulkan_renderer;

			if (want_first) {
				renderer = create_first(drm_fd);
				if (renderer == NULL) {
					log_creation_failure(is_auto, vulkan_first ?
						"Failed to create a Vulkan renderer" :
						"Failed to create a GLES2 renderer");
				}
			}

			if (renderer != NULL && is_auto && want_second &&
					renderer_blocked_gpu(backend, renderer) != NULL) {
				struct wlr_renderer *other = create_second(drm_fd);
				bool switched = other != NULL &&
					renderer_blocked_gpu(backend, other) == NULL;
				log_blocked_gpu(backend, drm_fd, first_name, renderer,
					second_name, other, switched);
				if (switched) {
					wlr_renderer_destroy(renderer);
					renderer = other;
				} else if (other != NULL) {
					wlr_renderer_destroy(other);
				}
				goto out;
			}

			if (renderer == NULL && want_second) {
				renderer = create_second(drm_fd);
				if (renderer == NULL) {
					log_creation_failure(is_auto, vulkan_first ?
						"Failed to create a GLES2 renderer" :
						"Failed to create a Vulkan renderer");
				} else if (vulkan_first) {
					wlr_log(WLR_INFO, "No Vulkan renderer could be created: "
						"using GLES2, without HDR and ICC profiles");
				}
			}
			if (renderer != NULL) {
				goto out;
			}
		}
	}

	if ((is_auto && !has_render_node(backend)) || strcmp(renderer_name, "pixman") == 0) {
		renderer = wlr_pixman_renderer_create();
		if (renderer) {
			goto out;
		} else {
			log_creation_failure(is_auto, "Failed to create a pixman renderer");
		}
	}

out:
	if (renderer == NULL) {
		wlr_log(WLR_ERROR, "Could not initialize renderer");
	}
	if (own_drm_fd && drm_fd >= 0) {
		close(drm_fd);
	}
	if (renderer != NULL && env_parse_bool("WLR_RENDER_NO_EXPLICIT_SYNC")) {
		renderer->features.timeline = false;
	}
	return renderer;
}

struct wlr_renderer *renderer_autocreate_with_drm_fd(int drm_fd) {
	assert(drm_fd >= 0);

	return renderer_autocreate(NULL, drm_fd);
}

struct wlr_renderer *wlr_renderer_autocreate(struct wlr_backend *backend) {
	return renderer_autocreate(backend, -1);
}

int wlr_renderer_get_drm_fd(struct wlr_renderer *r) {
	if (!r->impl->get_drm_fd) {
		return -1;
	}
	return r->impl->get_drm_fd(r);
}

struct wlr_render_pass *wlr_renderer_begin_buffer_pass(struct wlr_renderer *renderer,
		struct wlr_buffer *buffer, const struct wlr_buffer_pass_options *options) {
	struct wlr_buffer_pass_options default_options = {0};
	if (!options) {
		options = &default_options;
	}

	return renderer->impl->begin_buffer_pass(renderer, buffer, options);
}

struct wlr_render_timer *wlr_render_timer_create(struct wlr_renderer *renderer) {
	if (!renderer->impl->render_timer_create) {
		return NULL;
	}
	return renderer->impl->render_timer_create(renderer);
}

int wlr_render_timer_get_duration_ns(struct wlr_render_timer *timer) {
	if (!timer->impl->get_duration_ns) {
		return -1;
	}
	return timer->impl->get_duration_ns(timer);
}

void wlr_render_timer_destroy(struct wlr_render_timer *timer) {
	if (!timer->impl->destroy) {
		return;
	}
	timer->impl->destroy(timer);
}
