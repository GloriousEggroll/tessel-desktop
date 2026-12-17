#define _GNU_SOURCE
/* org.freedesktop.impl.portal.Screenshot (TESSEL.md, "Screenshot").
 *
 * PickColor and interactive Screenshot run tessel-capture-picker (--pick-color,
 * --select-area --png FILE), a plain Screenshot runs grim. Each helper is watched
 * through a pidfd on the PipeWire loop the main loop already polls, so the portal
 * keeps answering (ScreenCast, Background, …) while the user picks; the method call
 * is answered when the helper ends. Request.Close kills the helper and answers 1. */
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#include <pipewire/pipewire.h>

#include "xdpw.h"
#include "logger.h"
#include "screenshot.h"

#ifndef SYS_pidfd_open
#define SYS_pidfd_open 434
#endif

extern char **environ;

static const char object_path[] = "/org/freedesktop/portal/desktop";
static const char interface_name[] = "org.freedesktop.impl.portal.Screenshot";
static const char request_interface_name[] = "org.freedesktop.impl.portal.Request";
static const char output_folder[] = "xdg-desktop-portal-tessel";

enum screenshot_job_kind {
	JOB_PICK_COLOR,
	JOB_SCREENSHOT,
};

struct screenshot_job {
	struct xdpw_state *state;
	enum screenshot_job_kind kind;
	sd_bus_message *call;
	sd_bus_slot *request_slot;
	pid_t pid;
	int pidfd;
	int out_fd;
	struct spa_source *source;
	char output[256];
	size_t output_len;
	char *path; /* the screenshot file, NULL for PickColor */
	bool closed;
};

static void job_free(struct screenshot_job *job) {
	if (job->source != NULL) {
		pw_loop_destroy_source(job->state->pw_loop, job->source);
	}
	if (job->pidfd >= 0) {
		close(job->pidfd);
	}
	if (job->out_fd >= 0) {
		close(job->out_fd);
	}
	sd_bus_slot_unref(job->request_slot);
	sd_bus_message_unref(job->call);
	free(job->path);
	free(job);
}

/* A job that never started: its file goes, nothing is answered here. */
static void job_abandon(struct screenshot_job *job) {
	if (job->path != NULL) {
		unlink(job->path);
	}
	job_free(job);
}

static void job_read_output(struct screenshot_job *job) {
	while (job->output_len + 1 < sizeof(job->output)) {
		ssize_t n = read(job->out_fd, job->output + job->output_len, sizeof(job->output) - 1 - job->output_len);
		if (n > 0) {
			job->output_len += n;
		} else if (n < 0 && errno == EINTR) {
			continue;
		} else {
			break;
		}
	}
	job->output[job->output_len] = '\0';
}

static void job_reply(struct screenshot_job *job, struct xdpw_child_end end) {
	int ret;
	if (job->kind == JOB_PICK_COLOR) {
		double rgb[3] = {0};
		uint32_t response = xdpw_pick_color_response(end, job->output, rgb);
		logprint(DEBUG, "screenshot: picker ended (exited %d, code %d, closed %d), response %u",
			end.exited, end.code, end.closed, response);
		if (response == PORTAL_RESPONSE_SUCCESS) {
			ret = sd_bus_reply_method_return(job->call, "ua{sv}", response, 1, "color", "(ddd)", rgb[0], rgb[1], rgb[2]);
		} else {
			ret = sd_bus_reply_method_return(job->call, "ua{sv}", response, 0);
		}
	} else {
		uint32_t response = xdpw_screenshot_response(end);
		char uri[4096 * 3 + 8] = "";
		struct stat st;
		if (response == PORTAL_RESPONSE_SUCCESS &&
				(stat(job->path, &st) != 0 || st.st_size == 0 || !xdpw_file_uri(job->path, uri, sizeof(uri)))) {
			logprint(ERROR, "screenshot: no image was written to %s", job->path);
			response = PORTAL_RESPONSE_ENDED;
		}
		logprint(DEBUG, "screenshot: helper ended (exited %d, code %d, closed %d), response %u",
			end.exited, end.code, end.closed, response);
		if (response == PORTAL_RESPONSE_SUCCESS) {
			ret = sd_bus_reply_method_return(job->call, "ua{sv}", response, 1, "uri", "s", uri);
		} else {
			unlink(job->path);
			ret = sd_bus_reply_method_return(job->call, "ua{sv}", response, 0);
		}
	}
	if (ret < 0) {
		logprint(ERROR, "dbus: failed to answer the screenshot request: %s", strerror(-ret));
	}
}

static void handle_child_end(void *data, int fd, uint32_t mask) {
	struct screenshot_job *job = data;
	int status = 0;
	pid_t pid = waitpid(job->pid, &status, WNOHANG);
	if (pid == 0) {
		return; /* not yet: spurious wakeup */
	}
	struct xdpw_child_end end = {.closed = job->closed};
	if (pid == job->pid && WIFEXITED(status)) {
		end.exited = true;
		end.code = WEXITSTATUS(status);
	} else if (pid < 0) {
		logprint(ERROR, "screenshot: waitpid failed: %s", strerror(errno));
	}
	job_read_output(job);
	job_reply(job, end);
	job_free(job);
}

static int method_request_close(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	struct screenshot_job *job = data;
	logprint(INFO, "dbus: screenshot request closed");
	if (!job->closed) {
		job->closed = true;
		/* An unreaped child: the pid cannot have been reused. */
		kill(job->pid, SIGTERM);
	}
	return sd_bus_reply_method_return(msg, "");
}

static const sd_bus_vtable request_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("Close", "", "", method_request_close, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_VTABLE_END
};

/* Starts argv with stdout on a pipe; the job answers msg when it ends. 0 or -errno. */
static int start_job(struct xdpw_state *state, sd_bus_message *msg, const char *handle,
		enum screenshot_job_kind kind, char *path, char *const argv[]) {
	struct screenshot_job *job = calloc(1, sizeof(*job));
	if (job == NULL) {
		if (path != NULL) {
			unlink(path);
		}
		free(path);
		return -ENOMEM;
	}
	job->state = state;
	job->kind = kind;
	job->path = path;
	job->pidfd = -1;
	job->out_fd = -1;
	job->call = sd_bus_message_ref(msg);

	int ret = sd_bus_add_object_vtable(sd_bus_message_get_bus(msg), &job->request_slot, handle,
		request_interface_name, request_vtable, job);
	if (ret < 0) {
		logprint(ERROR, "dbus: failed to export the request %s: %s", handle, strerror(-ret));
		job_abandon(job);
		return ret;
	}

	int out[2];
	if (pipe2(out, O_CLOEXEC) < 0) {
		ret = -errno;
		job_abandon(job);
		return ret;
	}
	job->out_fd = out[0];
	fcntl(job->out_fd, F_SETFL, fcntl(job->out_fd, F_GETFL) | O_NONBLOCK);

	posix_spawn_file_actions_t actions;
	posix_spawnattr_t attr;
	posix_spawn_file_actions_init(&actions);
	posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0);
	posix_spawn_file_actions_adddup2(&actions, out[1], STDOUT_FILENO);
	posix_spawnattr_init(&attr);
	sigset_t all, none;
	sigfillset(&all);
	sigemptyset(&none);
	posix_spawnattr_setsigdefault(&attr, &all);
	posix_spawnattr_setsigmask(&attr, &none);
	posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK);
	int spawn_error = posix_spawnp(&job->pid, argv[0], &actions, &attr, argv, environ);
	posix_spawn_file_actions_destroy(&actions);
	posix_spawnattr_destroy(&attr);
	close(out[1]);
	if (spawn_error != 0) {
		logprint(ERROR, "screenshot: cannot run %s: %s", argv[0], strerror(spawn_error));
		job_abandon(job);
		return -spawn_error;
	}

	job->pidfd = syscall(SYS_pidfd_open, job->pid, 0);
	if (job->pidfd < 0) {
		ret = -errno;
		logprint(ERROR, "screenshot: pidfd_open failed: %s", strerror(errno));
		kill(job->pid, SIGKILL);
		waitpid(job->pid, NULL, 0);
		job_abandon(job);
		return ret;
	}
	job->source = pw_loop_add_io(state->pw_loop, job->pidfd, SPA_IO_IN, false, handle_child_end, job);
	if (job->source == NULL) {
		ret = errno ? -errno : -ENOMEM;
		kill(job->pid, SIGKILL);
		waitpid(job->pid, NULL, 0);
		job_abandon(job);
		return ret;
	}
	logprint(DEBUG, "screenshot: started %s (pid %d) for %s", argv[0], job->pid, handle);
	return 0;
}

static int reply_error_response(sd_bus_message *msg) {
	return sd_bus_reply_method_return(msg, "ua{sv}", PORTAL_RESPONSE_ENDED, 0);
}

/* A new private file for the screenshot: $XDG_RUNTIME_DIR/xdg-desktop-portal-tessel/
 * (0700) Screenshot-XXXXXX.png (0600). xdg-desktop-portal hands a sandboxed application
 * this file through the document portal, a host application gets the path. */
static char *new_screenshot_path(void) {
	const char *runtime = getenv("XDG_RUNTIME_DIR");
	if (runtime == NULL || runtime[0] != '/') {
		logprint(ERROR, "screenshot: XDG_RUNTIME_DIR is not set");
		return NULL;
	}
	char folder[4096];
	if (snprintf(folder, sizeof(folder), "%s/%s", runtime, output_folder) >= (int)sizeof(folder)) {
		return NULL;
	}
	if (mkdir(folder, 0700) < 0 && errno != EEXIST) {
		logprint(ERROR, "screenshot: cannot create %s: %s", folder, strerror(errno));
		return NULL;
	}
	struct stat st;
	if (lstat(folder, &st) < 0 || !S_ISDIR(st.st_mode) || st.st_uid != getuid()) {
		logprint(ERROR, "screenshot: %s is not a folder of this user", folder);
		return NULL;
	}
	if ((st.st_mode & 077) != 0) {
		chmod(folder, 0700);
	}
	char *path = NULL;
	if (asprintf(&path, "%s/Screenshot-XXXXXX.png", folder) < 0) {
		return NULL;
	}
	int fd = mkostemps(path, 4, O_CLOEXEC);
	if (fd < 0) {
		logprint(ERROR, "screenshot: cannot create a file in %s: %s", folder, strerror(errno));
		free(path);
		return NULL;
	}
	close(fd);
	return path;
}

static const char *picker_program(struct xdpw_state *state) {
	return xdpw_picker_program(getenv("XDPW_SCREENSHOT_PICKER"), state->config->screenshot_conf.picker_cmd);
}

static int method_screenshot(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	int ret = 0;

	bool interactive = false;

	char *handle, *app_id, *parent_window;
	ret = sd_bus_message_read(msg, "oss", &handle, &app_id, &parent_window);
	if (ret < 0) {
		return ret;
	}

	ret = sd_bus_message_enter_container(msg, 'a', "{sv}");
	if (ret < 0) {
		return ret;
	}
	char *key;
	int inner_ret = 0;
	while ((ret = sd_bus_message_enter_container(msg, 'e', "sv")) > 0) {
		inner_ret = sd_bus_message_read(msg, "s", &key);
		if (inner_ret < 0) {
			return inner_ret;
		}

		if (strcmp(key, "interactive") == 0) {
			int mode;
			sd_bus_message_read(msg, "v", "b", &mode);
			logprint(DEBUG, "dbus: option interactive: %d", mode);
			interactive = mode;
		} else if (strcmp(key, "modal") == 0) {
			int modal;
			sd_bus_message_read(msg, "v", "b", &modal);
			logprint(DEBUG, "dbus: option modal: %d", modal);
		} else {
			logprint(WARN, "dbus: unknown option %s", key);
			sd_bus_message_skip(msg, "v");
		}

		inner_ret = sd_bus_message_exit_container(msg);
		if (inner_ret < 0) {
			return inner_ret;
		}
	}
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_exit_container(msg);
	if (ret < 0) {
		return ret;
	}

	char *path = new_screenshot_path();
	if (path == NULL) {
		return reply_error_response(msg);
	}
	if (interactive) {
		char *const argv[] = {(char *)picker_program(state), "--select-area", "--png", path, NULL};
		ret = start_job(state, msg, handle, JOB_SCREENSHOT, path, argv);
	} else {
		char *const argv[] = {"grim", "--", path, NULL};
		ret = start_job(state, msg, handle, JOB_SCREENSHOT, path, argv);
	}
	if (ret < 0) {
		return reply_error_response(msg);
	}
	return 1;
}

static int method_pick_color(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *handle, *app_id, *parent_window;
	int ret = sd_bus_message_read(msg, "oss", &handle, &app_id, &parent_window);
	if (ret < 0) {
		return ret;
	}

	char *const argv[] = {(char *)picker_program(state), "--pick-color", NULL};
	if (start_job(state, msg, handle, JOB_PICK_COLOR, NULL, argv) < 0) {
		return reply_error_response(msg);
	}
	return 1;
}

static const sd_bus_vtable screenshot_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("Screenshot", "ossa{sv}", "ua{sv}", method_screenshot, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("PickColor", "ossa{sv}", "ua{sv}", method_pick_color, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_PROPERTY("version", "u", NULL,
		offsetof(struct xdpw_state, screenshot_version),
		SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_VTABLE_END
};

int xdpw_screenshot_init(struct xdpw_state *state) {
	sd_bus_slot *slot = NULL;
	return sd_bus_add_object_vtable(state->bus, &slot, object_path, interface_name,
		screenshot_vtable, state);
}
