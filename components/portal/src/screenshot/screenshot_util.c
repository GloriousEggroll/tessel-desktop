/* The pure parts of the Screenshot portal (screenshot.c): answers from the helpers'
 * output and exit status, the picker program, the file URI. Tested by tests/screenshot_test.c. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "screenshot.h"
#include "xdpw_response.h"

bool xdpw_parse_rgb_line(const char *text, double rgb[3]) {
	if (text == NULL) {
		return false;
	}
	long values[3];
	const char *p = text;
	for (int i = 0; i < 3; i++) {
		while (*p == ' ' || *p == '\t') {
			p++;
		}
		if (*p < '0' || *p > '9') {
			return false;
		}
		char *end = NULL;
		values[i] = strtol(p, &end, 10);
		if (end == p || values[i] < 0 || values[i] > 255) {
			return false;
		}
		p = end;
		if (i < 2 && *p != ' ' && *p != '\t') {
			return false;
		}
	}
	while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n') {
		p++;
	}
	if (*p != '\0') {
		return false;
	}
	for (int i = 0; i < 3; i++) {
		rgb[i] = values[i] / 255.0;
	}
	return true;
}

uint32_t xdpw_pick_color_response(struct xdpw_child_end end, const char *output, double rgb[3]) {
	if (end.closed) {
		return XDPW_RESPONSE_CANCELLED;
	}
	if (!end.exited) {
		return XDPW_RESPONSE_OTHER;
	}
	if (end.code == 1) {
		return XDPW_RESPONSE_CANCELLED;
	}
	if (end.code == 0 && xdpw_parse_rgb_line(output, rgb)) {
		return XDPW_RESPONSE_SUCCESS;
	}
	return XDPW_RESPONSE_OTHER;
}

uint32_t xdpw_screenshot_response(struct xdpw_child_end end) {
	if (end.closed) {
		return XDPW_RESPONSE_CANCELLED;
	}
	if (!end.exited) {
		return XDPW_RESPONSE_OTHER;
	}
	if (end.code == 0) {
		return XDPW_RESPONSE_SUCCESS;
	}
	return end.code == 1 ? XDPW_RESPONSE_CANCELLED : XDPW_RESPONSE_OTHER;
}

const char *xdpw_picker_program(const char *env, const char *config) {
	if (env != NULL && env[0] != '\0') {
		return env;
	}
	if (config != NULL && config[0] != '\0') {
		return config;
	}
	return XDPW_DEFAULT_PICKER;
}

bool xdpw_file_uri(const char *path, char *out, size_t n) {
	static const char hex[] = "0123456789ABCDEF";
	size_t len = 0;
	const char *prefix = "file://";
	if (path == NULL || path[0] != '/') {
		return false;
	}
	for (const char *c = prefix; *c; c++) {
		if (len + 1 >= n) {
			return false;
		}
		out[len++] = *c;
	}
	for (const unsigned char *c = (const unsigned char *)path; *c; c++) {
		bool plain = (*c >= 'a' && *c <= 'z') || (*c >= 'A' && *c <= 'Z') || (*c >= '0' && *c <= '9') ||
			strchr("/-._~", *c) != NULL;
		if (plain) {
			if (len + 1 >= n) {
				return false;
			}
			out[len++] = (char)*c;
		} else {
			if (len + 3 >= n) {
				return false;
			}
			out[len++] = '%';
			out[len++] = hex[*c >> 4];
			out[len++] = hex[*c & 15];
		}
	}
	out[len] = '\0';
	return true;
}
