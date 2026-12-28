/*
 * Also (Tessel issue #108): the HDR capabilities parse_edid() derives from an
 * EDID and the connector's Colorspace property, for a built-in panel whose
 * EDID has PQ but no Colorimetry Data Block.
 *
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
#include "backend/drm/util.h"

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

// The Colorspace property (id 77) and the enum values it lists
#define COLORSPACE_PROP 77
static const uint64_t *colorspace_values;
static int colorspace_values_len;

drmModePropertyRes *drmModeGetProperty(int fd, uint32_t id) {
	if (id != COLORSPACE_PROP) {
		return NULL;
	}
	drmModePropertyRes *prop = calloc(1, sizeof(*prop));
	prop->prop_id = id;
	prop->flags = DRM_MODE_PROP_ENUM;
	snprintf(prop->name, sizeof(prop->name), "Colorspace");
	prop->count_enums = colorspace_values_len;
	prop->enums = calloc(colorspace_values_len + 1, sizeof(prop->enums[0]));
	for (int i = 0; i < colorspace_values_len; i++) {
		prop->enums[i].value = colorspace_values[i];
		snprintf(prop->enums[i].name, sizeof(prop->enums[i].name), "v%d",
			(int)colorspace_values[i]);
	}
	return prop;
}

void drmModeFreeProperty(drmModePropertyRes *prop) {
	if (prop != NULL) {
		free(prop->enums);
		free(prop);
	}
}

/*
 * A 1920x1080 EDID 1.4 with a CTA-861 extension. pq: an HDR Static Metadata
 * Data Block with SDR and PQ, static metadata type 1, 1107 cd/m2 desired max
 * (code 143, as issue #108's panel). bt2020: a Colorimetry Data Block with
 * BT2020_RGB.
 */
static void make_edid(uint8_t edid[256], bool pq, bool bt2020) {
	static const uint8_t base[128] = {
		0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
		0x30, 0xe4, 0x34, 0x12, 0x00, 0x00, 0x00, 0x00, // LGD, product, serial
		0x01, 0x22, 0x01, 0x04, // week 1, 2024, EDID 1.4
		0xb5, 0x22, 0x13, 0x78, 0x02, // digital 10 bpc DP, 34x19 cm, gamma 2.2, features
		0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54, // chromaticity
		0x00, 0x00, 0x00, // no established timings
		0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
		0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
		// 1920x1080 60 Hz
		0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c,
		0x45, 0x00, 0x58, 0xc2, 0x10, 0x00, 0x00, 0x1e,
		0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, // dummy descriptors
		0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x01, 0x00, // one extension, checksum
	};
	memcpy(edid, base, 128);
	uint8_t *cta = edid + 128;
	memset(cta, 0, 128);
	cta[0] = 0x02;
	cta[1] = 0x03;
	int n = 4;
	if (pq) {
		const uint8_t block[] = { 0xe6, 0x06, 0x05, 0x01, 0x8f, 0x8f, 0x00 };
		memcpy(cta + n, block, sizeof(block));
		n += sizeof(block);
	}
	if (bt2020) {
		const uint8_t block[] = { 0xe3, 0x05, 0x80, 0x00 };
		memcpy(cta + n, block, sizeof(block));
		n += sizeof(block);
	}
	cta[2] = n; // no detailed timings: they would start here
	for (int b = 0; b < 2; b++) {
		uint8_t sum = 0;
		for (int i = 0; i < 127; i++) {
			sum += edid[b * 128 + i];
		}
		edid[b * 128 + 127] = (uint8_t)(256 - sum);
	}
}

static uint32_t hdr_caps(bool pq, bool bt2020, const uint64_t *values, int len,
		uint32_t *transfer_functions) {
	colorspace_values = values;
	colorspace_values_len = len;
	struct wlr_drm_backend backend = { .fd = -1 };
	struct wlr_drm_connector conn = {
		.backend = &backend,
		.name = "eDP-1",
		.props = { .colorspace = COLORSPACE_PROP, .hdr_output_metadata = 78 },
	};
	uint8_t edid[256];
	make_edid(edid, pq, bt2020);
	parse_edid(&conn, sizeof(edid), edid);
	free(conn.output.make);
	free(conn.output.model);
	free(conn.output.serial);
	*transfer_functions = conn.output.supported_transfer_functions;
	return conn.output.supported_primaries;
}

static void check(bool ok, const char *what);

static void test_hdr_edid(void) {
	// What the kernel lists for a DisplayPort or eDP connector
	static const uint64_t dp[] = { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14 };
	static const uint64_t no_bt2020_rgb[] = { 0, 1, 2 };
	uint32_t tf;

	uint32_t primaries = hdr_caps(true, false, dp, 15, &tf);
	check((primaries & WLR_COLOR_NAMED_PRIMARIES_BT2020) &&
		(tf & WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ),
		"a panel with PQ and no Colorimetry Data Block can do HDR10");
	primaries = hdr_caps(true, true, dp, 15, &tf);
	check((primaries & WLR_COLOR_NAMED_PRIMARIES_BT2020) &&
		(tf & WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ), "with both, as before");
	primaries = hdr_caps(false, true, dp, 15, &tf);
	check((primaries & WLR_COLOR_NAMED_PRIMARIES_BT2020) &&
		!(tf & WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ), "BT.2020 without PQ, as before");
	primaries = hdr_caps(false, false, dp, 15, &tf);
	check(!(primaries & WLR_COLOR_NAMED_PRIMARIES_BT2020) &&
		!(tf & WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ), "an SDR panel");
	primaries = hdr_caps(true, true, no_bt2020_rgb, 3, &tf);
	check(!(primaries & WLR_COLOR_NAMED_PRIMARIES_BT2020),
		"no BT.2020 when the Colorspace property cannot say BT2020_RGB");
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

	test_hdr_edid();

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
