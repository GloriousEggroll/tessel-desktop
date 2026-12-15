#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "autostart.h"
#include "string_util.h"

#define DESKTOP_SUFFIX ".desktop"
// The limits xdg-desktop-portal has for an application's command line are 100
// arguments and 256 characters for the first; it bounds nothing else.
#define EXEC_ARGS_MAX 110
#define EXEC_LENGTH_MAX 65536

static bool is_alnum(char c) {
	return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9');
}

bool xdpw_app_id_is_valid(const char *app_id) {
	if (strlen(app_id) > 255) {
		return false;
	}
	const char *last_dot = strrchr(app_id, '.');
	if (last_dot == NULL) {
		return false;
	}
	bool element_empty = true;
	for (const char *s = app_id; *s != '\0'; s++) {
		if (*s == '.') {
			if (element_empty) {
				return false;
			}
			element_empty = true;
			continue;
		}
		if (!is_alnum(*s) && *s != '_' && !(*s == '-' && s > last_dot)) {
			return false;
		}
		element_empty = false;
	}
	return !element_empty;
}

static bool needs_quotes(const char *arg) {
	if (*arg == '\0') {
		return true;
	}
	for (; *arg != '\0'; arg++) {
		if (!is_alnum(*arg) && strchr("_@%+=:,./-", *arg) == NULL) {
			return true;
		}
	}
	return false;
}

// Two layers (Desktop Entry Specification, "The Exec key"): inside double
// quotes a backslash goes before ", `, $ and \, and the result is a value of
// type string, where a backslash is written as two. % starts a field code, so
// it is doubled.
static void write_exec_arg(FILE *out, const char *arg) {
	bool quote = needs_quotes(arg);
	if (quote) {
		fputc('"', out);
	}
	for (; *arg != '\0'; arg++) {
		switch (*arg) {
		case '\\':
			fputs("\\\\\\\\", out);
			break;
		case '"':
		case '`':
		case '$':
			fprintf(out, "\\\\%c", *arg);
			break;
		case '%':
			fputs("%%", out);
			break;
		default:
			fputc(*arg, out);
			break;
		}
	}
	if (quote) {
		fputc('"', out);
	}
}

char *xdpw_autostart_exec(char *const *argv) {
	// The program: a name or path, not an option, and no "=" (the
	// specification forbids it; launchers take it for an assignment)
	if (argv == NULL || argv[0] == NULL || argv[0][0] == '\0' || argv[0][0] == '-'
			|| argv[0][0] == ' ' || strchr(argv[0], '=') != NULL) {
		errno = EINVAL;
		return NULL;
	}
	size_t length = 0;
	for (size_t i = 0; argv[i] != NULL; i++) {
		length += strlen(argv[i]);
		if (i >= EXEC_ARGS_MAX || length > EXEC_LENGTH_MAX) {
			errno = EINVAL;
			return NULL;
		}
		// A line break would start a new key; launchers disagree about the
		// escapes for the other control characters
		for (const char *s = argv[i]; *s != '\0'; s++) {
			if ((unsigned char)*s < 0x20 || *s == 0x7f) {
				errno = EINVAL;
				return NULL;
			}
		}
	}

	char *exec = NULL;
	size_t size = 0;
	FILE *out = open_memstream(&exec, &size);
	if (out == NULL) {
		return NULL;
	}
	for (size_t i = 0; argv[i] != NULL; i++) {
		if (i > 0) {
			fputc(' ', out);
		}
		write_exec_arg(out, argv[i]);
	}
	bool failed = ferror(out);
	if (fclose(out) != 0 || failed) {
		free(exec);
		errno = ENOMEM;
		return NULL;
	}
	return exec;
}

static char *autostart_dir(void) {
	const char *config = getenv("XDG_CONFIG_HOME");
	if (config != NULL && config[0] == '/') {
		return format_str("%s/autostart", config);
	}
	const char *home = getenv("HOME");
	if (home == NULL || home[0] != '/') {
		errno = ENOENT;
		return NULL;
	}
	return format_str("%s/.config/autostart", home);
}

static int make_dirs(char *path) {
	for (char *s = path + 1; ; s++) {
		if (*s != '/' && *s != '\0') {
			continue;
		}
		char end = *s;
		*s = '\0';
		int ret = mkdir(path, 0755) < 0 && errno != EEXIST ? -errno : 0;
		// An existing directory can also answer EROFS or EACCES
		struct stat st;
		if (ret < 0 && stat(path, &st) == 0 && S_ISDIR(st.st_mode)) {
			ret = 0;
		}
		*s = end;
		if (ret < 0 || end == '\0') {
			return ret;
		}
	}
}

// Both calls work on the entry itself: a symbolic link at path is replaced or
// removed, never followed.
static int replace_file(const char *dir, const char *path, const char *text) {
	char *tmp = format_str("%s/.tessel-autostart-XXXXXX", dir);
	if (tmp == NULL) {
		return -ENOMEM;
	}
	int ret = 0;
	int fd = mkstemp(tmp);
	if (fd < 0) {
		ret = -errno;
		free(tmp);
		return ret;
	}
	size_t length = strlen(text), done = 0;
	while (done < length) {
		ssize_t n = write(fd, text + done, length - done);
		if (n < 0 && errno == EINTR) {
			continue;
		}
		if (n < 0) {
			ret = -errno;
			break;
		}
		done += n;
	}
	if (ret == 0 && (fchmod(fd, 0644) < 0 || fsync(fd) < 0)) {
		ret = -errno;
	}
	if (close(fd) < 0 && ret == 0) {
		ret = -errno;
	}
	if (ret == 0 && rename(tmp, path) < 0) {
		ret = -errno;
	}
	if (ret < 0) {
		unlink(tmp);
	}
	free(tmp);
	return ret;
}

static int entry_path(const char *app_id, char **dir, char **path) {
	if (!xdpw_app_id_is_valid(app_id) || strlen(app_id) + strlen(DESKTOP_SUFFIX) > NAME_MAX) {
		return -EINVAL;
	}
	*dir = autostart_dir();
	if (*dir == NULL) {
		return -errno;
	}
	*path = format_str("%s/%s" DESKTOP_SUFFIX, *dir, app_id);
	if (*path == NULL) {
		free(*dir);
		return -ENOMEM;
	}
	return 0;
}

int xdpw_autostart_enable(const char *app_id, char *const *argv, bool dbus_activatable) {
	char *dir, *path;
	int ret = entry_path(app_id, &dir, &path);
	if (ret < 0) {
		return ret;
	}
	char *text = NULL;
	char *exec = xdpw_autostart_exec(argv);
	if (exec == NULL) {
		ret = -errno;
		goto out;
	}
	// The same keys as xdg-desktop-portal 1.22 writes
	text = format_str("[Desktop Entry]\n"
		"Type=Application\n"
		"Name=%s\n"
		"X-XDP-Autostart=%s\n"
		"Exec=%s\n"
		"%s", app_id, app_id, exec, dbus_activatable ? "DBusActivatable=true\n" : "");
	if (text == NULL) {
		ret = -ENOMEM;
		goto out;
	}
	ret = make_dirs(dir);
	if (ret == 0) {
		ret = replace_file(dir, path, text);
	}

out:
	free(text);
	free(exec);
	free(path);
	free(dir);
	return ret;
}

int xdpw_autostart_disable(const char *app_id) {
	char *dir, *path;
	int ret = entry_path(app_id, &dir, &path);
	if (ret < 0) {
		return ret;
	}
	if (unlink(path) < 0 && errno != ENOENT) {
		ret = -errno;
	}
	free(path);
	free(dir);
	return ret;
}
