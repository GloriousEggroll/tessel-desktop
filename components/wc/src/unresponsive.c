// SPDX-License-Identifier: GPL-2.0-only
#define _POSIX_C_SOURCE 200809L
#include "unresponsive.h"
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <wayland-server-core.h>
#include <wlr/types/wlr_layer_shell_v1.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_xdg_shell.h>
#include <wlr/util/log.h>
#include "common/mem.h"
#include "labwc.h"
#include "layers.h"
#include "node.h"
#include "input/cursor.h"
#include "output.h"

/* xdg_wm_base.ping is the interface's first event */
#define XDG_WM_BASE_PING_OPCODE 0
/* How often a program that did not answer is checked again */
#define RECHECK_MSEC 500

struct watched_client {
	struct wl_client *client;
	struct wl_listener destroy;
	struct wl_event_source *timer;
	/* The ping in flight, 0 when none */
	uint32_t serial;
	bool hung;
	struct wl_list link; /* watched */
};

static struct wl_list watched;

static struct wlr_xdg_client *
xdg_client_of(struct wl_client *client)
{
	struct wlr_xdg_client *xdg_client;
	wl_list_for_each(xdg_client, &server.xdg_shell->clients, link) {
		if (xdg_client->client == client) {
			return xdg_client;
		}
	}
	return NULL;
}

static void
describe(struct wl_client *client, char *text, size_t size)
{
	pid_t pid = 0;
	wl_client_get_credentials(client, &pid, NULL, NULL);
	char path[64], name[64] = "";
	snprintf(path, sizeof(path), "/proc/%d/comm", (int)pid);
	FILE *comm = fopen(path, "r");
	if (comm) {
		if (fgets(name, sizeof(name), comm)) {
			name[strcspn(name, "\n")] = '\0';
		}
		fclose(comm);
	}
	snprintf(text, size, "%s (pid %d)", name[0] ? name : "a client", (int)pid);
}

/*
 * Hide or show again the client's surfaces in the top and overlay layers
 * that reserve no space. Panels stay: hiding them would only move windows.
 */
static void
set_layers_shown(struct wl_client *client, bool shown)
{
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		for (int i = ZWLR_LAYER_SHELL_V1_LAYER_TOP;
				i <= ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY; i++) {
			if (!output->layer_tree[i]) {
				continue;
			}
			struct wlr_scene_node *node;
			wl_list_for_each(node, &output->layer_tree[i]->children, link) {
				struct node_descriptor *desc = node->data;
				if (!desc || desc->type != LAB_NODE_LAYER_SURFACE) {
					continue;
				}
				struct lab_layer_surface *layer = desc->data;
				struct wlr_layer_surface_v1 *layer_surface =
					layer->layer_surface;
				if (wl_resource_get_client(layer_surface->resource) != client) {
					continue;
				}
				if (!shown) {
					if (layer_surface->current.exclusive_zone > 0
							|| !layer_surface->surface->mapped) {
						continue;
					}
					layer->hidden_unresponsive = true;
					wlr_scene_node_set_enabled(node, false);
				} else if (layer->hidden_unresponsive) {
					layer->hidden_unresponsive = false;
					wlr_scene_node_set_enabled(node,
						layer_surface->surface->mapped);
				}
			}
		}
	}
	struct seat *seat = &server.seat;
	if (!shown) {
		/* Its open menu (xdg_popup with a grab) would keep all input */
		struct wlr_xdg_popup_grab *grab;
		wl_list_for_each(grab, &server.xdg_shell->popup_grabs, link) {
			if (grab->client == client && grab->seat == seat->wlr_seat
					&& seat->wlr_seat->pointer_state.grab
						== &grab->pointer_grab) {
				wlr_seat_pointer_end_grab(seat->wlr_seat);
				break;
			}
		}
		if (seat->focused_layer && wl_resource_get_client(
				seat->focused_layer->resource) == client) {
			seat_set_focus_layer(seat, NULL);
		}
	}
	cursor_update_focus();
}

static void
forget(struct watched_client *watch)
{
	wl_list_remove(&watch->destroy.link);
	wl_list_remove(&watch->link);
	wl_event_source_remove(watch->timer);
	free(watch);
}

static int
handle_timer(void *data)
{
	struct watched_client *watch = data;
	struct wlr_xdg_client *xdg_client = xdg_client_of(watch->client);
	/* Only the pong clears the serial: wlroots' own ping timer is not armed */
	bool answered = !xdg_client || xdg_client->ping_serial != watch->serial;
	char who[96];
	if (answered) {
		if (watch->hung) {
			describe(watch->client, who, sizeof(who));
			wlr_log(WLR_ERROR, "%s answers again: its popups are shown again", who);
			set_layers_shown(watch->client, true);
		}
		forget(watch);
		return 0;
	}
	if (!watch->hung) {
		watch->hung = true;
		describe(watch->client, who, sizeof(who));
		wlr_log(WLR_ERROR, "%s did not answer for %d ms: hiding its popups "
			"and taking the keyboard from them", who, UNRESPONSIVE_TIMEOUT_MSEC);
		set_layers_shown(watch->client, false);
	}
	/* The ping stays in flight: a program that resumes answers it */
	wl_event_source_timer_update(watch->timer, RECHECK_MSEC);
	return 0;
}

static void
handle_client_destroy(struct wl_listener *listener, void *data)
{
	struct watched_client *watch = wl_container_of(listener, watch, destroy);
	forget(watch);
}

void
unresponsive_note_input(struct wlr_layer_surface_v1 *layer_surface)
{
	if (!layer_surface || !layer_surface->resource) {
		return;
	}
	struct wl_client *client = wl_resource_get_client(layer_surface->resource);
	struct wlr_xdg_client *xdg_client = xdg_client_of(client);
	if (!xdg_client) {
		/* Cannot be pinged */
		return;
	}
	struct watched_client *watch = NULL, *iter;
	wl_list_for_each(iter, &watched, link) {
		if (iter->client == client) {
			watch = iter;
			break;
		}
	}
	if (watch && (watch->hung || xdg_client->ping_serial == watch->serial)) {
		/* Its ping is still in flight */
		return;
	}
	if (!watch) {
		if (xdg_client->ping_serial) {
			/* wlroots is pinging it already */
			return;
		}
		watch = znew(*watch);
		watch->client = client;
		watch->timer = wl_event_loop_add_timer(server.wl_event_loop,
			handle_timer, watch);
		if (!watch->timer) {
			free(watch);
			return;
		}
		watch->destroy.notify = handle_client_destroy;
		wl_client_add_destroy_listener(client, &watch->destroy);
		wl_list_insert(&watched, &watch->link);
	}
	/* The last ping was answered: this input starts the clock again */
	watch->serial = wl_display_next_serial(server.wl_display);
	xdg_client->ping_serial = watch->serial;
	wl_resource_post_event(xdg_client->resource, XDG_WM_BASE_PING_OPCODE,
		watch->serial);
	wl_event_source_timer_update(watch->timer, UNRESPONSIVE_TIMEOUT_MSEC);
}

void
unresponsive_init(void)
{
	wl_list_init(&watched);
}

void
unresponsive_finish(void)
{
	struct watched_client *watch, *tmp;
	wl_list_for_each_safe(watch, tmp, &watched, link) {
		forget(watch);
	}
}
