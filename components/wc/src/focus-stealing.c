// SPDX-License-Identifier: GPL-2.0-only
#define _POSIX_C_SOURCE 200809L
#include "focus-stealing.h"
#include <stdint.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_layer_shell_v1.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_subcompositor.h>
#include <wlr/types/wlr_xdg_activation_v1.h>
#include <wlr/types/wlr_xdg_shell.h>
#include "common/macros.h"
#include "config.h"
#include "config/rcxml.h"
#include "labwc.h"
#include "view.h"
#include "workspaces.h"
#if HAVE_XWAYLAND
#include <wlr/xwayland.h>
#endif

/* How long after an input a program may still act on it */
#define RECENT_MSEC 5000

/*
 * The programs the user pressed something in last. Processes rather than
 * Wayland clients: all X11 programs share Xwayland's client.
 */
static struct {
	pid_t pid;
	int64_t msec;
	char app_id[128];
} recent[8];

/*
 * When the user last used the desktop itself: a panel, launcher, desktop icon
 * or notification (layer-shell), or a key binding or menu that starts a
 * program. Any program may be the one that was asked for then, also one that
 * was already running and got no activation token.
 */
static int64_t shell_msec = -RECENT_MSEC;

static int64_t
now_msec(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static bool
is_recent(int64_t msec)
{
	return now_msec() - msec < RECENT_MSEC;
}

static pid_t
client_pid(struct wl_client *client)
{
	pid_t pid = -1;
	wl_client_get_credentials(client, &pid, NULL, NULL);
	return pid;
}

/* The surface a subsurface or popup belongs to */
static struct wlr_surface *
main_surface(struct wlr_surface *surface)
{
	while (true) {
		surface = wlr_surface_get_root_surface(surface);
		struct wlr_xdg_popup *popup =
			wlr_xdg_popup_try_from_wlr_surface(surface);
		if (!popup || !popup->parent) {
			return surface;
		}
		surface = popup->parent;
	}
}

void
focus_stealing_note_input(struct wlr_surface *surface)
{
	if (!surface || !surface->resource) {
		return;
	}
	surface = main_surface(surface);
	int64_t now = now_msec();
	if (wlr_layer_surface_v1_try_from_wlr_surface(surface)) {
		shell_msec = now;
	}

	pid_t pid = client_pid(wl_resource_get_client(surface->resource));
#if HAVE_XWAYLAND
	struct wlr_xwayland_surface *xsurface =
		wlr_xwayland_surface_try_from_wlr_surface(surface);
	if (xsurface) {
		pid = xsurface->pid;
	}
#endif
	struct view *view = view_from_wlr_surface(surface);
	const char *app_id = view && view->app_id ? view->app_id : "";

	/* The entry of this program, else the oldest one */
	size_t slot = 0;
	for (size_t i = 0; i < ARRAY_SIZE(recent); i++) {
		if (recent[i].msec && recent[i].pid == pid
				&& !strncasecmp(recent[i].app_id, app_id,
					sizeof(recent[i].app_id) - 1)) {
			slot = i;
			break;
		}
		if (recent[i].msec < recent[slot].msec) {
			slot = i;
		}
	}
	recent[slot].pid = pid;
	recent[slot].msec = now;
	strncpy(recent[slot].app_id, app_id, sizeof(recent[slot].app_id) - 1);
}

void
focus_stealing_note_launch(void)
{
	shell_msec = now_msec();
}

/* @pid: 0 or less when unknown. @app_id: may be NULL or empty */
static bool
used_recently(pid_t pid, const char *app_id)
{
	if (is_recent(shell_msec)) {
		return true;
	}
	for (size_t i = 0; i < ARRAY_SIZE(recent); i++) {
		if (!recent[i].msec || !is_recent(recent[i].msec)) {
			continue;
		}
		if (pid > 0 && recent[i].pid == pid) {
			return true;
		}
		if (app_id && *app_id && !strncasecmp(recent[i].app_id, app_id,
				sizeof(recent[i].app_id) - 1)) {
			return true;
		}
	}
	return false;
}

bool
focus_stealing_token_is_backed(struct wlr_xdg_activation_token_v1 *token)
{
	if (!token->seat) {
		return false;
	}
	/* wlroots checked that the client had the serial, but not which one it is */
	struct wlr_seat_client *client;
	wl_list_for_each(client, &token->seat->clients, link) {
		if (wlr_seat_client_validate_event_serial(client, token->serial)) {
			return used_recently(client_pid(client->client), NULL);
		}
	}
	return false;
}

static pid_t
view_pid(struct view *view)
{
	return view->impl->get_pid ? view->impl->get_pid(view) : -1;
}

bool
focus_stealing_allows(struct view *view, bool token_is_backed)
{
	if (!rc.focus_stealing_prevention || token_is_backed
			|| view == server.active_view) {
		return true;
	}
	pid_t pid = view_pid(view);
	if (used_recently(pid, view->app_id)) {
		return true;
	}
	struct view *active = server.active_view;
	if (active) {
		/* A program may move the focus between its own windows */
		pid_t active_pid = view_pid(active);
		if ((pid > 0 && pid == active_pid) || (view->app_id && *view->app_id
				&& active->app_id
				&& !strcasecmp(view->app_id, active->app_id))) {
			return true;
		}
	} else if (view->visible_on_all_workspaces
			|| view->workspace == server.workspaces.current) {
		/* There is no focus to steal */
		return true;
	}
	wlr_log(WLR_INFO, "Not focusing '%s': no recent input in it or in what "
		"activated it", view->app_id ? view->app_id : "");
	view->wants_attention = true;
	return false;
}

bool
focus_stealing_allows_unmanaged(pid_t pid)
{
	return !rc.focus_stealing_prevention || !server.active_view
		|| (pid > 0 && pid == view_pid(server.active_view))
		|| used_recently(pid, NULL);
}
