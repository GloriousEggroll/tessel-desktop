#include <dirent.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>

#include "app_match.h"
#include "autostart.h"
#include "background.h"
#include "logger.h"
#include "string_util.h"
#include "xdpw.h"

// org.freedesktop.impl.portal.Background. xdg-desktop-portal offers
// org.freedesktop.portal.Background to applications only when a backend has
// this interface. It asks the permission question through the Access backend,
// and version 1.22 writes the autostart entries itself: EnableAutostart is for
// older ones.

static const char object_path[] = "/org/freedesktop/portal/desktop";
static const char interface_name[] = "org.freedesktop.impl.portal.Background";

enum app_state {
	APP_STATE_BACKGROUND = 0, // no open window
	APP_STATE_RUNNING = 1, // at least one open window
	APP_STATE_ACTIVE = 2, // in the foreground
};

enum notify_result {
	NOTIFY_RESULT_FORBID = 0, // xdg-desktop-portal kills the application
	NOTIFY_RESULT_ALLOW = 1, // stored as a permanent permission
	NOTIFY_RESULT_IGNORE = 2, // this instance may go on; nothing is stored
};

enum autostart_flags {
	AUTOSTART_FLAG_DBUS_ACTIVATABLE = 1,
};

struct app_ids {
	char **ids;
	size_t len;
};

static int app_ids_add(struct app_ids *apps, const char *app_id) {
	for (size_t i = 0; i < apps->len; i++) {
		if (strcmp(apps->ids[i], app_id) == 0) {
			return 0;
		}
	}
	char **ids = realloc(apps->ids, (apps->len + 1) * sizeof(*ids));
	if (ids == NULL) {
		return -ENOMEM;
	}
	apps->ids = ids;
	ids[apps->len] = strdup(app_id);
	if (ids[apps->len] == NULL) {
		return -ENOMEM;
	}
	apps->len++;
	return 0;
}

static void app_ids_finish(struct app_ids *apps) {
	for (size_t i = 0; i < apps->len; i++) {
		free(apps->ids[i]);
	}
	free(apps->ids);
}

// The running Flatpak applications whose windows carry another name, such as
// the WM_CLASS of an X11 window. Without this they would count as running in
// the background, and xdg-desktop-portal kills those the user denied that.
static int add_flatpak_apps(struct app_ids *apps, struct wl_list *toplevels) {
	const char *runtime_dir = getenv("XDG_RUNTIME_DIR");
	if (runtime_dir == NULL || wl_list_empty(toplevels)) {
		return 0;
	}
	char *instances = format_str("%s/.flatpak", runtime_dir);
	if (instances == NULL) {
		return -ENOMEM;
	}
	int ret = 0;
	DIR *dir = opendir(instances);
	struct dirent *entry;
	while (ret == 0 && dir != NULL && (entry = readdir(dir)) != NULL) {
		if (entry->d_name[0] == '.') {
			continue;
		}
		char *info = format_str("%s/%s/info", instances, entry->d_name);
		if (info == NULL) {
			ret = -ENOMEM;
			break;
		}
		char *app_id = xdpw_key_file_get(info, "Application", "name");
		free(info);
		if (app_id == NULL || !xdpw_app_id_is_valid(app_id)) {
			free(app_id);
			continue;
		}
		char *wm_class = xdpw_app_startup_wm_class(app_id);
		struct xdpw_toplevel *toplevel;
		wl_list_for_each(toplevel, toplevels, link) {
			if (toplevel->app_id != NULL
					&& xdpw_app_owns_window(app_id, wm_class, toplevel->app_id)) {
				ret = app_ids_add(apps, app_id);
				break;
			}
		}
		free(wm_class);
		free(app_id);
	}
	if (dir != NULL) {
		closedir(dir);
	}
	free(instances);
	return ret;
}

static int method_get_app_state(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	struct wl_list *toplevels = &state->screencast.toplevels;
	struct app_ids apps = {0};
	sd_bus_message *reply = NULL;
	int ret = 0;

	struct xdpw_toplevel *toplevel;
	wl_list_for_each(toplevel, toplevels, link) {
		// Any client can set any string, also one D-Bus does not carry
		// (not UTF-8). xdg-desktop-portal looks up valid IDs only.
		if (toplevel->app_id != NULL && xdpw_app_id_is_valid(toplevel->app_id)) {
			ret = app_ids_add(&apps, toplevel->app_id);
			if (ret < 0) {
				goto out;
			}
		}
	}
	ret = add_flatpak_apps(&apps, toplevels);
	if (ret < 0) {
		goto out;
	}

	ret = sd_bus_message_new_method_return(msg, &reply);
	if (ret < 0) {
		goto out;
	}
	ret = sd_bus_message_open_container(reply, 'a', "{sv}");
	if (ret < 0) {
		goto out;
	}
	for (size_t i = 0; i < apps.len; i++) {
		// The list of windows does not tell which one is active; the
		// difference has no effect in xdg-desktop-portal
		ret = sd_bus_message_append(reply, "{sv}", apps.ids[i], "u", (uint32_t)APP_STATE_RUNNING);
		if (ret < 0) {
			goto out;
		}
	}
	ret = sd_bus_message_close_container(reply);
	if (ret < 0) {
		goto out;
	}
	logprint(DEBUG, "dbus: background: %zu applications with windows", apps.len);
	ret = sd_bus_send(NULL, reply, NULL);

out:
	sd_bus_message_unref(reply);
	app_ids_finish(&apps);
	return ret;
}

static int method_notify_background(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	const char *handle, *app_id, *name;
	int ret = sd_bus_message_read(msg, "oss", &handle, &app_id, &name);
	if (ret < 0) {
		return ret;
	}
	// Called once for each instance of an application without a stored
	// permission. Tessel does not ask: the instance goes on, and nothing is
	// stored, so "flatpak permission-set background" still decides. The answer
	// is immediate, so no Request object is needed.
	logprint(INFO, "dbus: background: %s runs in the background", app_id);
	return sd_bus_reply_method_return(msg, "ua{sv}", PORTAL_RESPONSE_SUCCESS, 1,
		"result", "u", (uint32_t)NOTIFY_RESULT_IGNORE);
}

static int method_enable_autostart(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	const char *app_id;
	int enable;
	char **commandline = NULL;
	uint32_t flags;

	int ret = sd_bus_message_read(msg, "sb", &app_id, &enable);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read_strv(msg, &commandline);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "u", &flags);
	if (ret < 0) {
		goto out;
	}

	if (enable) {
		ret = xdpw_autostart_enable(app_id, commandline, flags & AUTOSTART_FLAG_DBUS_ACTIVATABLE);
	} else {
		ret = xdpw_autostart_disable(app_id);
	}
	if (ret == -EINVAL) {
		logprint(ERROR, "dbus: background: refused autostart: invalid application ID or command line");
		ret = sd_bus_error_set_const(ret_error, SD_BUS_ERROR_INVALID_ARGS,
			"Invalid application ID or command line");
		goto out;
	} else if (ret < 0) {
		logprint(ERROR, "dbus: background: autostart of %s: %s", app_id, strerror(-ret));
		goto out;
	}
	logprint(INFO, "dbus: background: autostart of %s %s", app_id, enable ? "enabled" : "disabled");
	ret = sd_bus_reply_method_return(msg, "b", enable);

out:
	if (commandline != NULL) {
		for (size_t i = 0; commandline[i] != NULL; i++) {
			free(commandline[i]);
		}
		free(commandline);
	}
	return ret;
}

static const sd_bus_vtable background_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("GetAppState", "", "a{sv}", method_get_app_state, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyBackground", "oss", "ua{sv}", method_notify_background, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("EnableAutostart", "sbasu", "b", method_enable_autostart, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_SIGNAL("RunningApplicationsChanged", "", 0),
	SD_BUS_VTABLE_END
};

void xdpw_background_update(struct xdpw_state *state) {
	if (!state->screencast.toplevel_apps_changed) {
		return;
	}
	state->screencast.toplevel_apps_changed = false;
	int ret = sd_bus_emit_signal(state->bus, object_path, interface_name,
		"RunningApplicationsChanged", "");
	if (ret < 0) {
		logprint(WARN, "dbus: background: failed to emit a signal: %s", strerror(-ret));
	}
}

int xdpw_background_init(struct xdpw_state *state) {
	// Whoever calls GetAppState first gets the windows known by now
	state->screencast.toplevel_apps_changed = false;
	sd_bus_slot *slot = NULL;
	return sd_bus_add_object_vtable(state->bus, &slot, object_path, interface_name,
		background_vtable, state);
}
