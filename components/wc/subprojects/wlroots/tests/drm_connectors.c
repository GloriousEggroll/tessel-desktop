/*
 * Connector names of the DRM backend when the kernel replaces connectors
 * between two scans, as it does for a Thunderbolt or MST dock during suspend
 * (Tessel issue #88). No DRM device is used: the libdrm calls that a scan
 * makes are answered by the fake kernel below, whose definitions come before
 * libdrm's. Needs a static wlroots, for scan_drm_connectors().
 */
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wayland-server-core.h>
#include <wlr/backend/interface.h>
#include <wlr/interfaces/wlr_output.h>
#include "backend/drm/drm.h"

#define DP DRM_MODE_CONNECTOR_DisplayPort
#define EDP DRM_MODE_CONNECTOR_eDP

struct fake_connector {
	uint32_t id, type, type_id;
};

static struct fake_connector kernel[8];
static int kernel_len;

static void set_kernel(const struct fake_connector *connectors, int len) {
	memcpy(kernel, connectors, len * sizeof(kernel[0]));
	kernel_len = len;
}
#define KERNEL(...) do { \
	const struct fake_connector list[] = { __VA_ARGS__ }; \
	set_kernel(list, sizeof(list) / sizeof(list[0])); \
} while (0)

drmModeRes *drmModeGetResources(int fd) {
	drmModeRes *res = calloc(1, sizeof(*res));
	res->count_connectors = kernel_len;
	res->connectors = calloc(kernel_len + 1, sizeof(res->connectors[0]));
	for (int i = 0; i < kernel_len; i++) {
		res->connectors[i] = kernel[i].id;
	}
	return res;
}

drmModeConnector *drmModeGetConnector(int fd, uint32_t id) {
	for (int i = 0; i < kernel_len; i++) {
		if (kernel[i].id != id) {
			continue;
		}
		drmModeConnector *conn = calloc(1, sizeof(*conn));
		conn->connector_id = id;
		conn->connector_type = kernel[i].type;
		conn->connector_type_id = kernel[i].type_id;
		conn->connection = DRM_MODE_CONNECTED;
		conn->count_modes = 1;
		conn->modes = calloc(1, sizeof(conn->modes[0]));
		conn->modes[0] = (drmModeModeInfo){
			.clock = 148500, .hdisplay = 1920, .htotal = 2200,
			.vdisplay = 1080, .vtotal = 1125, .vrefresh = 60,
			.type = DRM_MODE_TYPE_PREFERRED,
		};
		return conn;
	}
	return NULL;
}

drmModeConnector *drmModeGetConnectorCurrent(int fd, uint32_t id) {
	return drmModeGetConnector(fd, id);
}

void drmModeFreeConnector(drmModeConnector *conn) {
	if (conn != NULL) {
		free(conn->modes);
		free(conn);
	}
}

uint32_t drmModeConnectorGetPossibleCrtcs(int fd, const drmModeConnector *conn) {
	return 0xF;
}

drmModeObjectProperties *drmModeObjectGetProperties(int fd, uint32_t id,
		uint32_t type) {
	return calloc(1, sizeof(drmModeObjectProperties));
}

static struct wlr_drm_backend drm;
static int announced;
static int failures;

static void handle_new_output(struct wl_listener *listener, void *data) {
	announced++;
}

static void check(bool ok, const char *what) {
	printf("%s: %s\n", ok ? "ok" : "FAIL", what);
	failures += !ok;
}

// Every connector of the kernel has exactly one output, with the same name
static bool names_match(void) {
	bool ok = wl_list_length(&drm.connectors) == kernel_len;
	struct wlr_drm_connector *conn;
	wl_list_for_each(conn, &drm.connectors, link) {
		printf("  connector %d: %s\n", (int)conn->id, conn->name);
		bool found = false;
		for (int i = 0; i < kernel_len; i++) {
			char name[32];
			snprintf(name, sizeof(name), "%s-%d",
				drmModeGetConnectorTypeName(kernel[i].type), (int)kernel[i].type_id);
			if (kernel[i].id == conn->id) {
				found = strcmp(conn->name, name) == 0 &&
					conn->status == DRM_MODE_CONNECTED &&
					strcmp(conn->output.name, name) == 0;
			}
		}
		ok = ok && found;
	}
	return ok;
}

// What the backend does when the session is paused (VT switch, suspend)
static void pause_session(void) {
	struct wlr_drm_connector *conn;
	wl_list_for_each(conn, &drm.connectors, link) {
		if (conn->status == DRM_MODE_CONNECTED) {
			wlr_output_destroy(&conn->output);
		}
	}
}

static void scan(uint32_t connector_id) {
	struct wlr_device_hotplug_event event = { .connector_id = connector_id };
	announced = 0;
	scan_drm_connectors(&drm, connector_id != 0 ? &event : NULL);
}

static const struct wlr_backend_impl backend_impl = {0};

int main(void) {
	struct wl_display *display = wl_display_create();
	struct wlr_session session = {
		.active = true,
		.event_loop = wl_display_get_event_loop(display),
	};
	wlr_backend_init(&drm.backend, &backend_impl);
	drm.session = &session;
	drm.name = "fake";
	drm.fd = -1;
	wl_list_init(&drm.connectors);
	wl_list_init(&drm.page_flips);
	struct wl_listener new_output = { .notify = handle_new_output };
	wl_signal_add(&drm.backend.events.new_output, &new_output);

	KERNEL({ 10, EDP, 1 }, { 20, DP, 5 }, { 21, DP, 6 });
	scan(0);
	check(announced == 3 && names_match(), "a panel and a dock with two monitors");

	scan(0);
	check(announced == 0 && names_match(), "nothing changed, nothing is replaced");
	scan(21);
	check(announced == 0 && names_match(), "nor by an event for one connector");

	// The new DP-5 got a new ID, the new DP-6 the old DP-5's
	pause_session();
	KERNEL({ 10, EDP, 1 }, { 20, DP, 6 }, { 22, DP, 5 });
	scan(0);
	check(announced == 3 && names_match(), "resumed, an ID was given to another connector");

	pause_session();
	KERNEL({ 10, EDP, 1 }, { 20, DP, 5 }, { 22, DP, 6 });
	scan(0);
	check(announced == 3 && names_match(), "resumed, two connectors swapped IDs");

	// While the outputs are in use, with an event that names only one of them
	KERNEL({ 10, EDP, 1 }, { 20, DP, 6 }, { 23, DP, 5 });
	scan(23);
	check(announced == 2 && names_match(), "an event for another connector");

	KERNEL({ 10, EDP, 1 });
	scan(0);
	check(announced == 0 && names_match(), "the dock is unplugged");

	wl_list_remove(&new_output.link);
	struct wlr_drm_connector *conn, *tmp;
	wl_list_for_each_safe(conn, tmp, &drm.connectors, link) {
		destroy_drm_connector(conn);
	}
	wl_display_destroy(display);
	return failures == 0 ? 0 : 1;
}
