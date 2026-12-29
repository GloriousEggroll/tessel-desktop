/* Checks the "Entire workspace" layout box (src/screencast/workspace.c): the bounding box of the
 * outputs' logical rectangles, with gaps, negative positions and outputs without a size yet. */
#include <stdio.h>
#include <string.h>

#include "screencast_common.h"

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

static bool box_is(const struct xdpw_workspace_rect *box, int x, int y, int w, int h) {
	return box->x == x && box->y == y && box->width == w && box->height == h;
}

static void bounds(void) {
	struct xdpw_workspace_rect box = {0};
	CHECK(!xdpw_workspace_bounds(NULL, 0, &box), "no outputs");

	// three 1440p monitors side by side
	struct xdpw_workspace_rect row[] = {
		{0, 0, 2560, 1440}, {2560, 0, 2560, 1440}, {5120, 0, 2560, 1440},
	};
	CHECK(xdpw_workspace_bounds(row, 3, &box) && box_is(&box, 0, 0, 7680, 1440),
		"row %d,%d %dx%d", box.x, box.y, box.width, box.height);

	// a 4K panel at scale 2 (1920x1080 logical) left of a 1440p one, lower down,
	// and a portrait monitor above: the box has gaps, which the image fills black
	struct xdpw_workspace_rect mixed[] = {
		{0, 360, 1920, 1080}, {1920, 0, 2560, 1440}, {4480, -500, 1440, 2560},
	};
	CHECK(xdpw_workspace_bounds(mixed, 3, &box) && box_is(&box, 0, -500, 5920, 2560),
		"mixed %d,%d %dx%d", box.x, box.y, box.width, box.height);

	// order does not matter, and outputs without a logical size yet are left out
	struct xdpw_workspace_rect unsized[] = {
		{100, 100, 0, 0}, {-1280, 0, 1280, 1024}, {0, 0, 1920, 1080}, {50, 50, 10, -1},
	};
	CHECK(xdpw_workspace_bounds(unsized, 4, &box) && box_is(&box, -1280, 0, 3200, 1080),
		"unsized %d,%d %dx%d", box.x, box.y, box.width, box.height);
	struct xdpw_workspace_rect none[] = {{0, 0, 0, 0}};
	box = (struct xdpw_workspace_rect){7, 7, 7, 7};
	CHECK(!xdpw_workspace_bounds(none, 1, &box) && box_is(&box, 7, 7, 7, 7), "only unsized outputs");

	// overlapping (mirrored) outputs
	struct xdpw_workspace_rect mirrored[] = {{0, 0, 1920, 1080}, {0, 0, 1920, 1080}};
	CHECK(xdpw_workspace_bounds(mirrored, 2, &box) && box_is(&box, 0, 0, 1920, 1080), "mirrored");
}

static void label(void) {
	// the chooser record tessel-capture-picker recognises (components/capture-picker/src/sources.rs)
	CHECK(strcmp(XDPW_WORKSPACE_LABEL, "Workspace: All displays") == 0, "label %s", XDPW_WORKSPACE_LABEL);
	CHECK(strncmp(XDPW_WORKSPACE_LABEL, "Monitor: ", 9) != 0, "must not look like a monitor record");
}

int main(void) {
	bounds();
	label();
	printf("%d checks, %d failures\n", checks, failures);
	return failures ? 1 : 0;
}
