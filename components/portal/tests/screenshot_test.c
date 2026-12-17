/* Checks the Screenshot portal's answers (src/screenshot/screenshot_util.c): the picker's
 * "R G B" line, the responses for each way a helper can end, the picker program and the URI. */
#include <math.h>
#include <stdio.h>
#include <string.h>

#include "screenshot.h"
#include "xdpw_response.h"

static int failures, checks;

#define CHECK(cond, ...) do { \
	checks++; \
	if (!(cond)) { \
		failures++; \
		fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__); \
		fprintf(stderr, __VA_ARGS__); \
		fprintf(stderr, "\n"); \
	} \
} while (0)

static bool close_to(double a, double b) {
	return fabs(a - b) < 1e-9;
}

static void rgb_lines(void) {
	double rgb[3] = {-1, -1, -1};
	CHECK(xdpw_parse_rgb_line("208 32 64\n", rgb), "plain line");
	CHECK(close_to(rgb[0], 208 / 255.0) && close_to(rgb[1], 32 / 255.0) && close_to(rgb[2], 64 / 255.0),
		"values %f %f %f", rgb[0], rgb[1], rgb[2]);
	CHECK(xdpw_parse_rgb_line("0 0 0", rgb) && rgb[0] == 0.0 && rgb[2] == 0.0, "black without newline");
	CHECK(xdpw_parse_rgb_line("255 255 255\r\n", rgb) && rgb[0] == 1.0 && rgb[1] == 1.0, "white");
	const char *bad[] = {"", "\n", "1 2", "1 2 3 4", "256 0 0", "-1 0 0", "1,2,3", "a b c", "1 2 3x", "12 3", "1  2 x",
		"+1 2 3", "1 2 3\n4", NULL};
	for (int i = 0; bad[i] != NULL; i++) {
		CHECK(!xdpw_parse_rgb_line(bad[i], rgb), "accepted \"%s\"", bad[i]);
	}
	CHECK(!xdpw_parse_rgb_line(NULL, rgb), "NULL");
}

static void responses(void) {
	double rgb[3] = {0};
	struct xdpw_child_end picked = {.exited = true, .code = 0};
	struct xdpw_child_end cancelled = {.exited = true, .code = 1};
	struct xdpw_child_end failed = {.exited = true, .code = 2};
	struct xdpw_child_end missing = {.exited = true, .code = 127};
	struct xdpw_child_end killed = {.exited = false};
	struct xdpw_child_end closed = {.exited = false, .closed = true};
	struct xdpw_child_end closed_after_pick = {.exited = true, .code = 0, .closed = true};

	CHECK(xdpw_pick_color_response(picked, "1 2 3\n", rgb) == XDPW_RESPONSE_SUCCESS, "picked");
	CHECK(close_to(rgb[2], 3 / 255.0), "picked colour");
	CHECK(xdpw_pick_color_response(picked, "", rgb) == XDPW_RESPONSE_OTHER, "exit 0 without colour is an error");
	CHECK(xdpw_pick_color_response(picked, "garbage", rgb) == XDPW_RESPONSE_OTHER, "exit 0 with garbage");
	CHECK(xdpw_pick_color_response(cancelled, "", rgb) == XDPW_RESPONSE_CANCELLED, "Escape cancels");
	CHECK(xdpw_pick_color_response(failed, "", rgb) == XDPW_RESPONSE_OTHER, "picker error");
	CHECK(xdpw_pick_color_response(missing, "", rgb) == XDPW_RESPONSE_OTHER, "picker missing");
	CHECK(xdpw_pick_color_response(killed, "", rgb) == XDPW_RESPONSE_OTHER, "picker crashed");
	CHECK(xdpw_pick_color_response(closed, "", rgb) == XDPW_RESPONSE_CANCELLED, "Request.Close cancels");
	CHECK(xdpw_pick_color_response(closed_after_pick, "1 2 3", rgb) == XDPW_RESPONSE_CANCELLED,
		"a closed request never answers a colour");

	CHECK(xdpw_screenshot_response(picked) == XDPW_RESPONSE_SUCCESS, "screenshot taken");
	CHECK(xdpw_screenshot_response(cancelled) == XDPW_RESPONSE_CANCELLED, "selection cancelled");
	CHECK(xdpw_screenshot_response(failed) == XDPW_RESPONSE_OTHER, "grim failed");
	CHECK(xdpw_screenshot_response(killed) == XDPW_RESPONSE_OTHER, "killed");
	CHECK(xdpw_screenshot_response(closed) == XDPW_RESPONSE_CANCELLED, "closed");
}

static void programs(void) {
	CHECK(strcmp(xdpw_picker_program(NULL, NULL), "tessel-capture-picker") == 0, "default");
	CHECK(strcmp(xdpw_picker_program("", ""), "tessel-capture-picker") == 0, "empty values");
	CHECK(strcmp(xdpw_picker_program(NULL, "/opt/picker"), "/opt/picker") == 0, "config");
	CHECK(strcmp(xdpw_picker_program("/tmp/test-picker", "/opt/picker"), "/tmp/test-picker") == 0, "environment first");
}

static void uris(void) {
	char uri[256];
	CHECK(xdpw_file_uri("/run/user/1000/xdg-desktop-portal-tessel/Screenshot-a1B2_c.png", uri, sizeof(uri)), "plain");
	CHECK(strcmp(uri, "file:///run/user/1000/xdg-desktop-portal-tessel/Screenshot-a1B2_c.png") == 0, "%s", uri);
	CHECK(xdpw_file_uri("/a b/%/é#?", uri, sizeof(uri)), "escaped");
	CHECK(strcmp(uri, "file:///a%20b/%25/%C3%A9%23%3F") == 0, "%s", uri);
	CHECK(!xdpw_file_uri("relative.png", uri, sizeof(uri)), "relative path");
	CHECK(!xdpw_file_uri(NULL, uri, sizeof(uri)), "NULL");
	CHECK(!xdpw_file_uri("/abcdef", uri, 10), "too small");
	CHECK(xdpw_file_uri("/abc", uri, 12) && strcmp(uri, "file:///abc") == 0, "exact fit");
}

int main(void) {
	rgb_lines();
	responses();
	programs();
	uris();
	printf("%d checks, %d failed\n", checks, failures);
	return failures == 0 ? 0 : 1;
}
