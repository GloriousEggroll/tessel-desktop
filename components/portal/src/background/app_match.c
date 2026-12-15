#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

#include "app_match.h"
#include "autostart.h"
#include "string_util.h"

char *xdpw_key_file_get(const char *path, const char *group, const char *key) {
	FILE *file = fopen(path, "re");
	if (file == NULL) {
		return NULL;
	}
	char *line = NULL, *value = NULL;
	size_t size = 0;
	size_t group_len = strlen(group), key_len = strlen(key);
	bool in_group = false;
	while (value == NULL && getline(&line, &size, file) >= 0) {
		line[strcspn(line, "\r\n")] = '\0';
		if (line[0] == '[') {
			in_group = strncmp(line + 1, group, group_len) == 0 && line[1 + group_len] == ']';
		} else if (in_group && strncmp(line, key, key_len) == 0) {
			char *s = line + key_len;
			s += strspn(s, " \t");
			if (*s == '=') {
				s++;
				value = strdup(s + strspn(s, " \t"));
			}
		}
	}
	free(line);
	fclose(file);
	return value;
}

static char *wm_class_in(const char *data_dir, size_t length, const char *app_id) {
	char *path = format_str("%.*s/applications/%s.desktop", (int)length, data_dir, app_id);
	if (path == NULL) {
		return NULL;
	}
	char *value = xdpw_key_file_get(path, "Desktop Entry", "StartupWMClass");
	free(path);
	return value;
}

char *xdpw_app_startup_wm_class(const char *app_id) {
	if (!xdpw_app_id_is_valid(app_id)) {
		return NULL;
	}
	char *value = NULL;
	const char *data_home = getenv("XDG_DATA_HOME");
	const char *home = getenv("HOME");
	if (data_home != NULL && data_home[0] == '/') {
		value = wm_class_in(data_home, strlen(data_home), app_id);
	} else if (home != NULL && home[0] == '/') {
		char *dir = format_str("%s/.local/share", home);
		if (dir != NULL) {
			value = wm_class_in(dir, strlen(dir), app_id);
			free(dir);
		}
	}
	const char *dirs = getenv("XDG_DATA_DIRS");
	if (dirs == NULL || dirs[0] == '\0') {
		dirs = "/usr/local/share:/usr/share";
	}
	while (value == NULL && *dirs != '\0') {
		size_t length = strcspn(dirs, ":");
		if (dirs[0] == '/') {
			value = wm_class_in(dirs, length, app_id);
		}
		dirs += length;
		dirs += *dirs == ':';
	}
	return value;
}

bool xdpw_app_owns_window(const char *app_id, const char *wm_class, const char *window_app_id) {
	if (window_app_id[0] == '\0') {
		return false;
	}
	if (strcasecmp(window_app_id, app_id) == 0) {
		return true;
	}
	if (wm_class != NULL && strcasecmp(window_app_id, wm_class) == 0) {
		return true;
	}
	// org.example.App.Viewer, a second window type of org.example.App
	size_t length = strlen(app_id);
	if (strncmp(window_app_id, app_id, length) == 0 && window_app_id[length] == '.') {
		return true;
	}
	// X11 and Electron windows are often named after the program: "discord"
	// for com.discordapp.Discord
	const char *last = strrchr(app_id, '.');
	return last != NULL && strcasecmp(window_app_id, last + 1) == 0;
}
