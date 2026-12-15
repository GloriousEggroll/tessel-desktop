// SPDX-License-Identifier: GPL-2.0-only
#define _POSIX_C_SOURCE 200809L
#include "config/session.h"
#include <assert.h>
#include <dirent.h>
#include <errno.h>
#include <glib.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <wlr/backend/multi.h>
#include <wlr/config.h>
#include <wlr/util/log.h>
#include "common/buf.h"
#include "common/dir.h"
#include "common/fd-util.h"
#include "common/file-helpers.h"
#include "common/parse-bool.h"
#include "common/spawn.h"
#include "common/string-helpers.h"
#include "config/rcxml.h"
#include "labwc.h"

#if WLR_HAS_DRM_BACKEND
	#include <wlr/backend/drm.h>
#else
	#define wlr_backend_is_drm(backend) (false)
#endif

static const char * const env_vars[] = {
	"WAYLAND_DISPLAY",
	"XDG_CURRENT_DESKTOP",
	"XCURSOR_SIZE",
	"XCURSOR_THEME",
	"XDG_SESSION_TYPE",
	"TESSEL_WC_PID",
	"TESSEL_WC_VER",
	NULL
};

#define LAB_ENV_VAR_MAX_SIZE 1024
static void
process_line(char *line)
{
	if (string_null_or_empty(line) || line[0] == '#') {
		return;
	}
	char *key = NULL;
	char *p = strchr(line, '=');
	if (!p) {
		return;
	}
	*p = '\0';
	key = string_strip(line);
	if (string_null_or_empty(key)) {
		return;
	}

	struct buf value = BUF_INIT;
	buf_add(&value, string_strip(++p));

	/*
	 * Users should not assign environment variables recursively (for
	 * example FOO=$FOO:bar) in the environment file because they would just
	 * keep growing on reconfigure. We could of course try to remember the
	 * original values, but it adds complexity for which we currently cannot
	 * see a use-case that could not easily be handled by some shell scripts
	 * separate from the environment file.
	 *
	 * Consequently we just check the size of the environment variables to
	 * defensively handle that growth issue in the case of inadvertent
	 * recursion.
	 */
	if (value.len > LAB_ENV_VAR_MAX_SIZE) {
		wlr_log(WLR_ERROR, "ignoring environment variable assignment as "
			"its size is greater than %d bytes which indicates recursion "
			"(%s=%s)", LAB_ENV_VAR_MAX_SIZE, key, value.data);
		goto err;
	}

	buf_expand_shell_variables(&value);
	buf_expand_tilde(&value);
	setenv(key, value.data, 1);

err:
	buf_reset(&value);
}

#undef LAB_ENV_VAR_MAX_SIZE

/* return true on successful read */
static bool
read_environment_file(const char *filename)
{
	char *line = NULL;
	size_t len = 0;
	FILE *stream = fopen(filename, "r");
	if (!stream) {
		return false;
	}
	wlr_log(WLR_INFO, "read environment file %s", filename);
	while (getline(&line, &len, stream) != -1) {
		char *p = strrchr(line, '\n');
		if (p) {
			*p = '\0';
		}
		process_line(line);
	}
	free(line);
	fclose(stream);
	return true;
}

static char *
strdup_env_path_validate(const char *prefix, struct dirent *dirent)
{
	assert(prefix);

	char *full_path = strdup_printf("%s/%s", prefix, dirent->d_name);
	if (!full_path) {
		return NULL;
	}

	/* Valid environment files must be regular files */
	struct stat statbuf;
	if (stat(full_path, &statbuf) == 0 && S_ISREG(statbuf.st_mode)) {
		return full_path;
	}

	free(full_path);
	return NULL;
}

static int
env_file_filter(const struct dirent *dirent)
{
	/* Valid environment files always end in '.env' */
	return str_endswith(dirent->d_name, ".env");
}

static bool
read_environment_dir(const char *path_prefix)
{
	bool success = false;
	char *path = strdup_printf("%s.d", path_prefix);

	struct dirent **dirlist = NULL;

	errno = 0;
	int num_entries = scandir(path, &dirlist, env_file_filter, alphasort);

	if (num_entries < 0) {
		if (errno != ENOENT) {
			const char *err_msg = strerror(errno);
			wlr_log(WLR_INFO,
				"failed to read environment directory: %s",
				err_msg ? err_msg : "reason unknown");
		}

		goto env_dir_cleanup;
	}

	for (int i = 0; i < num_entries; i++) {
		char *env_file_path = strdup_env_path_validate(path, dirlist[i]);
		free(dirlist[i]);

		if (!env_file_path) {
			continue;
		}

		if (read_environment_file(env_file_path)) {
			success = true;
		}

		free(env_file_path);
	}

	free(dirlist);

env_dir_cleanup:
	free(path);
	return success;
}

static void
backend_check_drm(struct wlr_backend *backend, void *is_drm)
{
	if (wlr_backend_is_drm(backend)) {
		*(bool *)is_drm = true;
	}
}

static bool
should_update_activation(void)
{
	static const char *act_env = "TESSEL_WC_UPDATE_ACTIVATION_ENV";
	char *env = getenv(act_env);
	if (env) {
		/* Respect any valid preference from the environment */
		int enabled = parse_bool(env, -1);

		if (enabled == -1) {
			wlr_log(WLR_ERROR, "ignoring non-Boolean variable %s", act_env);
		} else {
			wlr_log(WLR_DEBUG, "%s is %s",
				act_env, enabled ? "true" : "false");
			return enabled;
		}
	}

	/* With no valid preference, update when a DRM backend is in use */
	bool have_drm = false;
	wlr_multi_for_each_backend(server.backend, backend_check_drm, &have_drm);
	return have_drm;
}

/*
 * Logout waits this long for the shutdown scripts, and then this long for the
 * commands which clear the activation environment, before the display closes.
 */
#define SHUTDOWN_SCRIPT_TIMEOUT_MS 5000
#define SHUTDOWN_ENV_TIMEOUT_MS 2000

static int64_t
now_ms(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

/*
 * Start a program in a session of its own, as spawn_async_no_shell() does, but
 * as a direct child so that its end can be waited for. Returns -1 on failure.
 */
static pid_t
spawn_child(char *const argv[])
{
	pid_t pid = fork();
	if (pid < 0) {
		wlr_log_errno(WLR_ERROR, "unable to fork()");
	} else if (pid == 0) {
		restore_nofile_limit();
		sigset_t set;
		sigemptyset(&set);
		sigprocmask(SIG_SETMASK, &set, NULL);
		signal(SIGPIPE, SIG_DFL);
		setsid();
		execvp(argv[0], argv);
		_exit(127);
	}
	return pid;
}

/*
 * Whether a child has not ended yet. An ended one has either been reaped by
 * the SIGCHLD handler in src/server.c already (ECHILD) or is left to it.
 */
static bool
child_is_running(pid_t pid)
{
	siginfo_t info = { 0 };
	int ret;
	do {
		ret = waitid(P_PID, pid, &info, WEXITED | WNOHANG | WNOWAIT);
	} while (ret < 0 && errno == EINTR);
	return ret == 0 && info.si_pid == 0;
}

/*
 * Keep serving clients until the child ends or the deadline passes. SIGCHLD is
 * a source of the event loop, so the end of the child interrupts the dispatch.
 * Returns false if the child is still running.
 */
static bool
dispatch_until_child_exits(pid_t pid, int64_t deadline)
{
	while (child_is_running(pid)) {
		int64_t remaining = deadline - now_ms();
		if (remaining <= 0) {
			return false;
		}
		wl_display_flush_clients(server.wl_display);
		if (wl_event_loop_dispatch(server.wl_event_loop, (int)remaining) < 0
				&& errno != EINTR) {
			/* Do not spin if the event loop is unusable */
			struct timespec pause = { .tv_nsec = 10 * 1000 * 1000 };
			nanosleep(&pause, NULL);
		}
	}
	return true;
}

/* Run a command on exit, when a stuck one must not keep the session open */
static void
run_until_deadline(const char *command, int64_t deadline)
{
	if (now_ms() >= deadline) {
		wlr_log(WLR_ERROR, "no time left on exit for: %s", command);
		return;
	}
	gchar **argv = NULL;
	if (!g_shell_parse_argv(command, NULL, &argv, NULL)) {
		return;
	}
	pid_t pid = spawn_child(argv);
	if (pid > 0 && !dispatch_until_child_exits(pid, deadline)) {
		/* If it went on later, it could undo the next session's update */
		wlr_log(WLR_ERROR, "stuck on exit, killed: %s", command);
		kill(pid, SIGKILL);
	}
	g_strfreev(argv);
}

/* A deadline of 0 waits for as long as it takes (on startup) */
static void
execute_update(const char *env_keys, const char *env_unset_keys, bool initialize,
		int64_t deadline)
{
	char *cmd =
		strdup_printf("dbus-update-activation-environment %s",
			initialize ? env_keys : env_unset_keys);
	if (deadline) {
		run_until_deadline(cmd, deadline);
	} else {
		spawn_sync_no_shell(cmd);
	}
	free(cmd);

	cmd = strdup_printf("systemctl --user %s %s",
		initialize ? "import-environment" : "unset-environment", env_keys);
	if (deadline) {
		run_until_deadline(cmd, deadline);
	} else {
		spawn_sync_no_shell(cmd);
	}
	free(cmd);
}

static void
update_activation_env(bool initialize)
{
	if (!should_update_activation()) {
		return;
	}

	if (!getenv("DBUS_SESSION_BUS_ADDRESS")) {
		/* Prevent accidentally auto-launching a dbus session */
		wlr_log(WLR_INFO, "Not updating dbus execution environment: "
			"DBUS_SESSION_BUS_ADDRESS not set");
		return;
	}

	wlr_log(WLR_INFO, "Updating dbus execution environment");

	char *env_keys = str_join(env_vars, "%s", " ");
	char *env_unset_keys = initialize ? NULL : str_join(env_vars, "%s=", " ");
	int64_t deadline = initialize ? 0 : now_ms() + SHUTDOWN_ENV_TIMEOUT_MS;

	execute_update(env_keys, env_unset_keys, initialize, deadline);

	free(env_keys);
	free(env_unset_keys);

#if HAVE_XWAYLAND
	if (server.xwayland) {
		// DISPLAY is only set if xwayland was initialized successfully,
		// so we only update the env in that case
		if (!initialize || getenv("XAUTHORITY")) {
			execute_update("DISPLAY XAUTHORITY",
				"DISPLAY= XAUTHORITY=", initialize, deadline);
		} else {
			execute_update("DISPLAY", "DISPLAY=", initialize, deadline);
		}
	}
#endif
}

void
session_environment_init(void)
{
	/*
	 * Set default for XDG_CURRENT_DESKTOP so xdg-desktop-portal-wlr is happy.
	 * May be overridden either by already having a value set or by the user
	 * supplied environment file.
	 */
	setenv("XDG_CURRENT_DESKTOP", "Tessel:wlroots", 0);

	/*
	 * Set default for _JAVA_AWT_WM_NONREPARENTING so that Java applications
	 * such as JetBrains/Intellij Idea do render blank windows and menus
	 * with incorrect offset. See https://github.com/swaywm/sway/issues/595
	 * May be overridden either by already having a value set or by the user
	 * supplied environment file.
	 */
	setenv("_JAVA_AWT_WM_NONREPARENTING", "1", 0);

	struct wl_list paths;
	paths_config_create(&paths, "environment");

	bool should_merge_config = rc.merge_config;
	struct wl_list *(*iter)(struct wl_list *list);
	iter = should_merge_config ? paths_get_prev : paths_get_next;

	for (struct wl_list *elm = iter(&paths); elm != &paths; elm = iter(elm)) {
		struct path *path = wl_container_of(elm, path, link);

		/* Process an environment file itself */
		bool success = read_environment_file(path->string);

		/* Process a corresponding environment.d directory */
		success |= read_environment_dir(path->string);

		if (success && !should_merge_config) {
			break;
		}
	}
	paths_destroy(&paths);
}

/*
 * Run the session script(s) of that name. With children, they are direct
 * children whose pids are added to that array of pid_t; otherwise they are
 * detached.
 */
static void
run_session_scripts(const char *script, GArray *children)
{
	struct wl_list paths;
	paths_config_create(&paths, script);

	bool should_merge_config = rc.merge_config;
	struct wl_list *(*iter)(struct wl_list *list);
	iter = should_merge_config ? paths_get_prev : paths_get_next;

	for (struct wl_list *elm = iter(&paths); elm != &paths; elm = iter(elm)) {
		struct path *path = wl_container_of(elm, path, link);
		if (!file_exists(path->string)) {
			continue;
		}
		wlr_log(WLR_INFO, "run session script %s", path->string);
		if (children) {
			char *argv[] = { "sh", path->string, NULL };
			pid_t pid = spawn_child(argv);
			if (pid > 0) {
				g_array_append_val(children, pid);
			}
		} else {
			char *cmd = strdup_printf("sh %s", path->string);
			spawn_async_no_shell(cmd);
			free(cmd);
		}

		if (!should_merge_config) {
			break;
		}
	}
	paths_destroy(&paths);
}

void
session_run_script(const char *script)
{
	run_session_scripts(script, NULL);
}

void
session_autostart_init(void)
{
	/* Update dbus and systemd user environment, each may fail gracefully */
	update_activation_env(/* initialize */ true);
	session_run_script("autostart");
}

void
session_shutdown(void)
{
	/*
	 * The shutdown script stops the session's services, which are clients
	 * of this compositor. Serve them until it is done: if the display
	 * closed first, they would fail with a broken pipe instead of
	 * stopping. A script that takes too long goes on by itself.
	 */
	GArray *children = g_array_new(FALSE, FALSE, sizeof(pid_t));
	int64_t start = now_ms();
	run_session_scripts("shutdown", children);
	for (guint i = 0; i < children->len; i++) {
		pid_t pid = g_array_index(children, pid_t, i);
		if (!dispatch_until_child_exits(pid, start + SHUTDOWN_SCRIPT_TIMEOUT_MS)) {
			wlr_log(WLR_ERROR, "shutdown script (pid %ld) still running "
				"after %d ms, exiting without it", (long)pid,
				SHUTDOWN_SCRIPT_TIMEOUT_MS);
		}
	}
	if (children->len) {
		wlr_log(WLR_INFO, "waited %ld ms for the shutdown script",
			(long)(now_ms() - start));
	}
	g_array_free(children, TRUE);

	/* Clear the dbus and systemd user environment, each may fail gracefully */
	update_activation_env(/* initialize */ false);
}
