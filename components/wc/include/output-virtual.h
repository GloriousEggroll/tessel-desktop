/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef LABWC_OUTPUT_VIRTUAL_H
#define LABWC_OUTPUT_VIRTUAL_H

#include <stdbool.h>

struct server;
struct wlr_output;

void output_virtual_add(const char *output_name,
		struct wlr_output **store_wlr_output);
void output_virtual_remove(const char *output_name);
void output_virtual_update_fallback(void);

/* Whether this is the output TESSEL_WC_FALLBACK_OUTPUT stands in with */
bool output_virtual_is_fallback(const struct wlr_output *wlr_output);

#endif
