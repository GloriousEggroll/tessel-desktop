#ifndef SCREENSHOT_H
#define SCREENSHOT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* The picker program when neither XDPW_SCREENSHOT_PICKER nor [screenshot] picker_cmd names one. */
#define XDPW_DEFAULT_PICKER "tessel-capture-picker"

/* How a helper process ended. */
struct xdpw_child_end {
	bool exited;     /* WIFEXITED, else killed by a signal */
	int code;        /* WEXITSTATUS when exited */
	bool closed;     /* the request was closed (Request.Close) before it ended */
};

/* "R G B" (0..255 integers) from the picker → sRGB 0..1. False for anything else. */
bool xdpw_parse_rgb_line(const char *text, double rgb[3]);

/* The portal response of a PickColor: 0 with rgb filled, 1 cancelled, 2 error. */
uint32_t xdpw_pick_color_response(struct xdpw_child_end end, const char *output, double rgb[3]);

/* The portal response of a Screenshot helper (grim or the area selection). */
uint32_t xdpw_screenshot_response(struct xdpw_child_end end);

/* The picker program: env (XDPW_SCREENSHOT_PICKER), else config, else the default. */
const char *xdpw_picker_program(const char *env, const char *config);

/* "file://" + percent-encoded path into out (size n). False when it does not fit. */
bool xdpw_file_uri(const char *path, char *out, size_t n);

#endif
