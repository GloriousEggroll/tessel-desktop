// The "Entire workspace" ScreenCast source (Tessel, issue #119): one stream of
// the whole output layout. tessel-wc draws it (tessel-workspace-capture-v1);
// this is what the portal itself needs to know about it.

#include <stddef.h>
#include <stdbool.h>

#include "screencast_common.h"

bool xdpw_workspace_bounds(const struct xdpw_workspace_rect *rects, size_t count,
		struct xdpw_workspace_rect *box) {
	bool any = false;
	int x1 = 0, y1 = 0, x2 = 0, y2 = 0;
	for (size_t i = 0; i < count; i++) {
		const struct xdpw_workspace_rect *r = &rects[i];
		if (r->width <= 0 || r->height <= 0) {
			continue;
		}
		if (!any) {
			x1 = r->x;
			y1 = r->y;
			x2 = r->x + r->width;
			y2 = r->y + r->height;
			any = true;
			continue;
		}
		if (r->x < x1) {
			x1 = r->x;
		}
		if (r->y < y1) {
			y1 = r->y;
		}
		if (r->x + r->width > x2) {
			x2 = r->x + r->width;
		}
		if (r->y + r->height > y2) {
			y2 = r->y + r->height;
		}
	}
	if (any) {
		*box = (struct xdpw_workspace_rect){ x1, y1, x2 - x1, y2 - y1 };
	}
	return any;
}
