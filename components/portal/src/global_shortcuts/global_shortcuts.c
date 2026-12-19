#define _GNU_SOURCE
/* org.freedesktop.impl.portal.GlobalShortcuts (TESSEL.md, "Global shortcuts").
 *
 * The compositor watches the keys (tessel-global-shortcuts-v1). Which key an
 * application got is decided by the user in tessel-global-shortcuts, which
 * writes the answer to ~/.config/tessel/global-shortcuts; this only reads it. */
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#include <pipewire/pipewire.h>

#include "global_shortcuts.h"
#include "logger.h"
#include "shortcut_store.h"
#include "string_util.h"
#include "tessel-global-shortcuts-v1-client-protocol.h"
#include "xdpw.h"

#ifndef SYS_pidfd_open
#define SYS_pidfd_open 434
#endif

#define VERSION 2
// An application asks for a few; this is against one that asks for no end
#define SHORTCUTS_MAX 200

extern char **environ;

static const char object_path[] = "/org/freedesktop/portal/desktop";
static const char interface_name[] = "org.freedesktop.impl.portal.GlobalShortcuts";
static const char request_interface_name[] = "org.freedesktop.impl.portal.Request";

struct shortcut {
	struct xdpw_shortcuts_session *session;
	struct wl_list link; // xdpw_shortcuts_session::shortcuts
	char *id;
	char *description;
	char *suggested;
	char *trigger; // empty: no key
	bool pass;
	struct tessel_global_shortcut_v1 *handle;
	bool pressed;
	uint32_t last_time;
};

struct prompt;

struct xdpw_shortcuts_session {
	struct xdpw_session *session;
	char *app_id;
	bool bound;
	struct wl_list shortcuts; // struct shortcut::link, in the application's order
	struct prompt *prompt; // the window that asks the user, while it is open
};

// A running program. Its end is reported on the loop the main loop polls.
struct prompt {
	struct xdpw_shortcuts_session *session; // NULL when the session is gone
	sd_bus_message *call; // NULL: nobody waits for the program
	sd_bus_slot *request_slot;
	pid_t pid;
	int pidfd;
	struct spa_source *source;
	bool closed;
};

static struct {
	struct xdpw_state *state;
	struct tessel_global_shortcuts_manager_v1 *manager;
	uint32_t version;
	int inotify_fd;
	struct spa_source *inotify_source;
} gs = { .version = VERSION, .inotify_fd = -1 };

// Shortcuts

static void emit_activation(struct shortcut *shortcut, const char *signal, uint32_t time) {
	shortcut->last_time = time;
	int ret = sd_bus_emit_signal(gs.state->bus, object_path, interface_name, signal, "osta{sv}",
		shortcut->session->session->session_handle, shortcut->id, (uint64_t)time, 0);
	if (ret < 0) {
		logprint(WARN, "dbus: global shortcuts: failed to emit %s: %s", signal, strerror(-ret));
	}
}

static void handle_pressed(void *data, struct tessel_global_shortcut_v1 *handle, uint32_t time) {
	struct shortcut *shortcut = data;
	shortcut->pressed = true;
	emit_activation(shortcut, "Activated", time);
}

static void handle_released(void *data, struct tessel_global_shortcut_v1 *handle, uint32_t time) {
	struct shortcut *shortcut = data;
	shortcut->pressed = false;
	emit_activation(shortcut, "Deactivated", time);
}

static const struct tessel_global_shortcut_v1_listener shortcut_listener = {
	.pressed = handle_pressed,
	.released = handle_released,
};

static void shortcut_unwatch(struct shortcut *shortcut) {
	if (shortcut->handle != NULL) {
		tessel_global_shortcut_v1_destroy(shortcut->handle);
		shortcut->handle = NULL;
	}
	if (shortcut->pressed) {
		// The compositor says nothing any more; push to talk must end
		shortcut->pressed = false;
		emit_activation(shortcut, "Deactivated", shortcut->last_time);
	}
}

static void shortcut_destroy(struct shortcut *shortcut) {
	if (shortcut->handle != NULL) {
		tessel_global_shortcut_v1_destroy(shortcut->handle);
	}
	wl_list_remove(&shortcut->link);
	free(shortcut->id);
	free(shortcut->description);
	free(shortcut->suggested);
	free(shortcut->trigger);
	free(shortcut);
}

// Takes the key from the store. Returns whether the key is another one now.
static bool shortcut_apply(struct shortcut *shortcut, const struct xdpw_shortcut_store *store) {
	const struct xdpw_stored_shortcut *stored =
		xdpw_shortcut_store_find(store, shortcut->session->app_id, shortcut->id);
	uint32_t keysym = 0, modifiers = 0;
	const char *trigger = stored != NULL ? stored->trigger : "";
	if (trigger[0] != '\0' && !xdpw_trigger_parse(trigger, &keysym, &modifiers)) {
		logprint(WARN, "global shortcuts: %s: not a key: %s", shortcut->session->app_id, trigger);
		trigger = "";
	}
	bool pass = stored != NULL && stored->pass;
	bool changed = strcmp(shortcut->trigger, trigger) != 0;
	if (!changed && pass == shortcut->pass && (shortcut->handle != NULL || trigger[0] == '\0')) {
		return false;
	}
	char *copy = strdup(trigger);
	if (copy == NULL) {
		return false;
	}
	shortcut_unwatch(shortcut);
	free(shortcut->trigger);
	shortcut->trigger = copy;
	shortcut->pass = pass;
	if (trigger[0] != '\0') {
		shortcut->handle = tessel_global_shortcuts_manager_v1_add_shortcut(gs.manager,
			keysym, modifiers, pass ? TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODE_PASS_THROUGH
				: TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODE_EXCLUSIVE);
		tessel_global_shortcut_v1_add_listener(shortcut->handle, &shortcut_listener, shortcut);
	}
	return changed;
}

static void session_clear_shortcuts(struct xdpw_shortcuts_session *session) {
	struct shortcut *shortcut, *tmp;
	wl_list_for_each_safe(shortcut, tmp, &session->shortcuts, link) {
		shortcut_destroy(shortcut);
	}
}

// The store

static int load_store(struct xdpw_shortcut_store *store) {
	*store = (struct xdpw_shortcut_store){0};
	char *dir = xdpw_shortcut_store_dir();
	char *path = dir != NULL ? format_str("%s/%s", dir, XDPW_SHORTCUT_STORE_NAME) : NULL;
	int ret = path != NULL ? xdpw_shortcut_store_load(store, path) : -ENOENT;
	if (ret < 0) {
		logprint(ERROR, "global shortcuts: cannot read %s: %s", path != NULL ? path : "the store", strerror(-ret));
	}
	free(path);
	free(dir);
	return ret;
}

static int append_shortcut(sd_bus_message *msg, const char *id, const char *description, const char *trigger) {
	char *trigger_description = xdpw_trigger_describe(trigger);
	if (trigger_description == NULL) {
		return 0;
	}
	int ret = sd_bus_message_append(msg, "(sa{sv})", id, 2,
		"description", "s", description,
		"trigger_description", "s", trigger_description);
	free(trigger_description);
	return ret;
}

// a(sa{sv}) of the shortcuts that have a key
static int append_session_shortcuts(sd_bus_message *msg, struct xdpw_shortcuts_session *session) {
	int ret = sd_bus_message_open_container(msg, 'a', "(sa{sv})");
	struct shortcut *shortcut;
	wl_list_for_each(shortcut, &session->shortcuts, link) {
		if (ret < 0) {
			return ret;
		}
		ret = append_shortcut(msg, shortcut->id, shortcut->description, shortcut->trigger);
	}
	return ret < 0 ? ret : sd_bus_message_close_container(msg);
}

static void emit_shortcuts_changed(struct xdpw_shortcuts_session *session) {
	sd_bus_message *signal = NULL;
	int ret = sd_bus_message_new_signal(gs.state->bus, &signal, object_path, interface_name, "ShortcutsChanged");
	if (ret >= 0) {
		ret = sd_bus_message_append(signal, "o", session->session->session_handle);
	}
	if (ret >= 0) {
		ret = append_session_shortcuts(signal, session);
	}
	if (ret >= 0) {
		ret = sd_bus_send(gs.state->bus, signal, NULL);
	}
	if (ret < 0) {
		logprint(WARN, "dbus: global shortcuts: failed to emit ShortcutsChanged: %s", strerror(-ret));
	}
	sd_bus_message_unref(signal);
}

static void apply_changed_store(void) {
	struct xdpw_shortcut_store store;
	if (load_store(&store) < 0) {
		return; // keep what is in use
	}
	struct xdpw_session *sess;
	wl_list_for_each(sess, &gs.state->xdpw_sessions, link) {
		struct xdpw_shortcuts_session *session = sess->global_shortcuts;
		if (session == NULL || !session->bound) {
			continue;
		}
		bool changed = false;
		struct shortcut *shortcut;
		wl_list_for_each(shortcut, &session->shortcuts, link) {
			changed |= shortcut_apply(shortcut, &store);
		}
		if (changed) {
			emit_shortcuts_changed(session);
		}
	}
	xdpw_shortcut_store_finish(&store);
}

static void handle_inotify(void *data, int fd, uint32_t mask) {
	char buffer[4096] __attribute__((aligned(__alignof__(struct inotify_event))));
	bool changed = false;
	ssize_t len;
	while ((len = read(fd, buffer, sizeof(buffer))) > 0) {
		const struct inotify_event *event;
		for (char *p = buffer; p < buffer + len; p += sizeof(*event) + event->len) {
			event = (const struct inotify_event *)p;
			changed |= (event->mask & IN_Q_OVERFLOW)
				|| (event->len > 0 && strcmp(event->name, XDPW_SHORTCUT_STORE_NAME) == 0);
		}
	}
	if (changed) {
		apply_changed_store();
	}
}

static int mkdir_parents(char *path) {
	for (char *p = path + 1; ; p++) {
		if (*p == '/' || *p == '\0') {
			char c = *p;
			*p = '\0';
			int ret = mkdir(path, 0700);
			int error = errno;
			*p = c;
			if (ret < 0 && error != EEXIST && c == '\0') {
				return -error;
			}
			if (c == '\0') {
				return 0;
			}
		}
	}
}

static int stop_pipe[2] = { -1, -1 };

static void handle_stop_signal(int signum) {
	int error = errno;
	unsigned char byte = signum;
	(void)!write(stop_pipe[1], &byte, 1);
	errno = error;
}

// The frontend does not tell applications that this program ended, so without
// this push to talk would keep the microphone open
static void handle_stop(void *data, int fd, uint32_t mask) {
	unsigned char signum;
	if (read(fd, &signum, 1) != 1) {
		return;
	}
	struct xdpw_session *sess;
	wl_list_for_each(sess, &gs.state->xdpw_sessions, link) {
		if (sess->global_shortcuts == NULL) {
			continue;
		}
		struct shortcut *shortcut;
		wl_list_for_each(shortcut, &sess->global_shortcuts->shortcuts, link) {
			shortcut_unwatch(shortcut);
		}
	}
	sd_bus_flush(gs.state->bus);
	signal(signum, SIG_DFL);
	raise(signum);
}

// Once an application has shortcuts; until then the signals end the program directly
static void watch_stop(void) {
	if (stop_pipe[0] >= 0) {
		return;
	}
	if (pipe2(stop_pipe, O_CLOEXEC | O_NONBLOCK) < 0) {
		logprint(WARN, "global shortcuts: no pipe: %s", strerror(errno));
		return;
	}
	if (pw_loop_add_io(gs.state->pw_loop, stop_pipe[0], SPA_IO_IN, false, handle_stop, NULL) == NULL) {
		logprint(WARN, "global shortcuts: cannot watch for the end of the program");
		return;
	}
	struct sigaction action = { .sa_handler = handle_stop_signal, .sa_flags = SA_RESTART };
	sigemptyset(&action.sa_mask);
	sigaction(SIGTERM, &action, NULL);
	sigaction(SIGINT, &action, NULL);
}

// Changes made in Global Settings apply at once. Started when the first
// application has shortcuts.
static void watch_store(void) {
	if (gs.inotify_fd >= 0) {
		return;
	}
	char *dir = xdpw_shortcut_store_dir();
	int ret = dir != NULL ? mkdir_parents(dir) : -ENOENT;
	if (ret == 0) {
		gs.inotify_fd = inotify_init1(IN_CLOEXEC | IN_NONBLOCK);
		if (gs.inotify_fd < 0 || inotify_add_watch(gs.inotify_fd, dir,
				IN_CLOSE_WRITE | IN_MOVED_TO | IN_MOVED_FROM | IN_DELETE | IN_ONLYDIR) < 0) {
			ret = -errno;
		}
	}
	if (ret == 0) {
		gs.inotify_source = pw_loop_add_io(gs.state->pw_loop, gs.inotify_fd, SPA_IO_IN, false, handle_inotify, NULL);
		ret = gs.inotify_source != NULL ? 0 : -ENOMEM;
	}
	if (ret < 0) {
		logprint(WARN, "global shortcuts: cannot watch for changes: %s", strerror(-ret));
		if (gs.inotify_fd >= 0) {
			close(gs.inotify_fd);
			gs.inotify_fd = -1;
		}
	}
	free(dir);
}

// Sessions

static struct xdpw_shortcuts_session *find_session(const char *handle) {
	struct xdpw_session *sess;
	wl_list_for_each(sess, &gs.state->xdpw_sessions, link) {
		if (sess->global_shortcuts != NULL && strcmp(sess->session_handle, handle) == 0) {
			return sess->global_shortcuts;
		}
	}
	return NULL;
}

void xdpw_global_shortcuts_session_finish(struct xdpw_session *sess) {
	struct xdpw_shortcuts_session *session = sess->global_shortcuts;
	if (session == NULL) {
		return;
	}
	sess->global_shortcuts = NULL;
	if (session->prompt != NULL) {
		session->prompt->session = NULL;
		session->prompt->closed = true;
		kill(session->prompt->pid, SIGTERM);
	}
	session_clear_shortcuts(session);
	free(session->app_id);
	free(session);
}

static int reply_response(sd_bus_message *call, uint32_t response) {
	return sd_bus_reply_method_return(call, "ua{sv}", response, 0);
}

static int reply_session_shortcuts(sd_bus_message *call, struct xdpw_shortcuts_session *session) {
	sd_bus_message *reply = NULL;
	int ret = sd_bus_message_new_method_return(call, &reply);
	if (ret < 0 || (ret = sd_bus_message_append(reply, "u", PORTAL_RESPONSE_SUCCESS)) < 0
			|| (ret = sd_bus_message_open_container(reply, 'a', "{sv}")) < 0
			|| (ret = sd_bus_message_open_container(reply, 'e', "sv")) < 0
			|| (ret = sd_bus_message_append(reply, "s", "shortcuts")) < 0
			|| (ret = sd_bus_message_open_container(reply, 'v', "a(sa{sv})")) < 0
			|| (ret = append_session_shortcuts(reply, session)) < 0
			|| (ret = sd_bus_message_close_container(reply)) < 0
			|| (ret = sd_bus_message_close_container(reply)) < 0
			|| (ret = sd_bus_message_close_container(reply)) < 0) {
		goto out;
	}
	ret = sd_bus_send(NULL, reply, NULL);
out:
	sd_bus_message_unref(reply);
	return ret;
}

// Everything the application asked for has an answer in the store
static int finish_bind(struct xdpw_shortcuts_session *session, sd_bus_message *call,
		const struct xdpw_shortcut_store *store) {
	struct shortcut *shortcut;
	wl_list_for_each(shortcut, &session->shortcuts, link) {
		shortcut_apply(shortcut, store);
	}
	session->bound = true;
	watch_store();
	watch_stop();
	logprint(INFO, "global shortcuts: bound %d shortcuts of %s",
		wl_list_length(&session->shortcuts), session->app_id);
	return reply_session_shortcuts(call, session);
}

// Programs

static void prompt_free(struct prompt *prompt) {
	if (prompt->session != NULL) {
		prompt->session->prompt = NULL;
	}
	if (prompt->source != NULL) {
		pw_loop_destroy_source(gs.state->pw_loop, prompt->source);
	}
	if (prompt->pidfd >= 0) {
		close(prompt->pidfd);
	}
	sd_bus_slot_unref(prompt->request_slot);
	sd_bus_message_unref(prompt->call);
	free(prompt);
}

static void handle_prompt_end(void *data, int fd, uint32_t mask) {
	struct prompt *prompt = data;
	int status = 0;
	pid_t pid = waitpid(prompt->pid, &status, WNOHANG);
	if (pid == 0) {
		return;
	}
	if (prompt->call != NULL) {
		int code = pid == prompt->pid && WIFEXITED(status) ? WEXITSTATUS(status) : -1;
		struct xdpw_shortcuts_session *session = prompt->session;
		struct xdpw_shortcut_store store = {0};
		logprint(DEBUG, "global shortcuts: the prompt ended with %d", code);
		int ret;
		if (code == 0 && session != NULL && !prompt->closed && load_store(&store) == 0) {
			ret = finish_bind(session, prompt->call, &store);
		} else {
			if (session != NULL) {
				session_clear_shortcuts(session);
			}
			ret = reply_response(prompt->call, prompt->closed || code == 1
				? PORTAL_RESPONSE_CANCELLED : PORTAL_RESPONSE_ENDED);
		}
		xdpw_shortcut_store_finish(&store);
		if (ret < 0) {
			logprint(ERROR, "dbus: global shortcuts: failed to answer: %s", strerror(-ret));
		}
	}
	prompt_free(prompt);
}

static int method_request_close(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	struct prompt *prompt = data;
	if (!prompt->closed) {
		prompt->closed = true;
		kill(prompt->pid, SIGTERM); // not reaped yet, so still this process
	}
	return sd_bus_reply_method_return(msg, "");
}

static const sd_bus_vtable request_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("Close", "", "", method_request_close, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_VTABLE_END
};

// Starts argv with stdin_fd (-1: /dev/null) and watches for its end. NULL on failure.
static struct prompt *spawn(char *const argv[], char *const envp[], int stdin_fd) {
	struct prompt *prompt = calloc(1, sizeof(*prompt));
	if (prompt == NULL) {
		return NULL;
	}
	prompt->pidfd = -1;

	posix_spawn_file_actions_t actions;
	posix_spawnattr_t attr;
	posix_spawn_file_actions_init(&actions);
	if (stdin_fd >= 0) {
		posix_spawn_file_actions_adddup2(&actions, stdin_fd, STDIN_FILENO);
	} else {
		posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0);
	}
	posix_spawnattr_init(&attr);
	sigset_t all, none;
	sigfillset(&all);
	sigemptyset(&none);
	posix_spawnattr_setsigdefault(&attr, &all);
	posix_spawnattr_setsigmask(&attr, &none);
	posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK);
	int error = posix_spawnp(&prompt->pid, argv[0], &actions, &attr, argv, envp);
	posix_spawn_file_actions_destroy(&actions);
	posix_spawnattr_destroy(&attr);
	if (error != 0) {
		logprint(ERROR, "global shortcuts: cannot run %s: %s", argv[0], strerror(error));
		free(prompt);
		return NULL;
	}

	prompt->pidfd = syscall(SYS_pidfd_open, prompt->pid, 0);
	if (prompt->pidfd >= 0) {
		prompt->source = pw_loop_add_io(gs.state->pw_loop, prompt->pidfd, SPA_IO_IN, false, handle_prompt_end, prompt);
	}
	if (prompt->source == NULL) {
		logprint(ERROR, "global shortcuts: cannot watch %s", argv[0]);
		kill(prompt->pid, SIGKILL);
		waitpid(prompt->pid, NULL, 0);
		prompt_free(prompt);
		return NULL;
	}
	return prompt;
}

// What the application asks for, as the prompt reads it
static int write_request(struct xdpw_shortcuts_session *session) {
	int fd = memfd_create("global-shortcuts", MFD_CLOEXEC);
	FILE *file = fd >= 0 ? fdopen(dup(fd), "w") : NULL;
	if (file == NULL) {
		if (fd >= 0) {
			close(fd);
		}
		return -1;
	}
	bool ok = true;
	struct shortcut *shortcut;
	wl_list_for_each(shortcut, &session->shortcuts, link) {
		char *id = xdpw_shortcut_escape(shortcut->id);
		char *suggested = xdpw_shortcut_escape(shortcut->suggested);
		char *description = xdpw_shortcut_escape(shortcut->description);
		ok = ok && id != NULL && suggested != NULL && description != NULL
			&& fprintf(file, "%s\t%s\t%s\n", id, suggested, description) >= 0;
		free(id);
		free(suggested);
		free(description);
	}
	ok = fclose(file) == 0 && ok;
	if (!ok || lseek(fd, 0, SEEK_SET) < 0) {
		close(fd);
		return -1;
	}
	return fd;
}

static bool ask_user(struct xdpw_shortcuts_session *session, sd_bus_message *call, const char *handle) {
	int fd = write_request(session);
	if (fd < 0) {
		return false;
	}
	const char *program = getenv("XDPW_SHORTCUTS_PROMPT"); // for tests
	if (program == NULL || program[0] == '\0') {
		program = "tessel-global-shortcuts";
	}
	char *const argv[] = { (char *)program, "--approve", session->app_id, NULL };
	struct prompt *prompt = spawn(argv, environ, fd);
	close(fd);
	if (prompt == NULL) {
		return false;
	}
	prompt->call = sd_bus_message_ref(call);
	prompt->session = session;
	session->prompt = prompt;
	int ret = sd_bus_add_object_vtable(gs.state->bus, &prompt->request_slot, handle,
		request_interface_name, request_vtable, prompt);
	if (ret < 0) {
		// Only closing it early does not work then
		logprint(WARN, "dbus: failed to export the request %s: %s", handle, strerror(-ret));
	}
	return true;
}

// Methods

static int method_create_session(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	const char *request_handle, *session_handle, *app_id;
	int ret = sd_bus_message_read(msg, "oos", &request_handle, &session_handle, &app_id);
	if (ret < 0) {
		return ret;
	}
	// The answer of the user is kept for the application, so it must have an ID
	if (gs.manager == NULL || app_id[0] == '\0') {
		logprint(ERROR, "global shortcuts: %s", gs.manager == NULL
			? "the compositor does not support them" : "the application has no ID");
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}

	struct xdpw_shortcuts_session *session = calloc(1, sizeof(*session));
	char *app_id_copy = strdup(app_id);
	char *handle_copy = strdup(session_handle);
	struct xdpw_session *sess = NULL;
	if (session != NULL && app_id_copy != NULL && handle_copy != NULL) {
		sess = xdpw_session_create(gs.state, gs.state->bus, handle_copy);
	}
	if (sess == NULL) {
		free(session);
		free(app_id_copy);
		free(handle_copy);
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}
	session->session = sess;
	session->app_id = app_id_copy;
	wl_list_init(&session->shortcuts);
	sess->global_shortcuts = session;
	logprint(DEBUG, "global shortcuts: session %s of %s", session_handle, app_id);
	return reply_response(msg, PORTAL_RESPONSE_SUCCESS);
}

static int read_string_option(sd_bus_message *msg, const char **value) {
	const char *contents;
	int ret = sd_bus_message_peek_type(msg, NULL, &contents);
	if (ret < 0) {
		return ret;
	}
	return strcmp(contents, "s") == 0 ? sd_bus_message_read(msg, "v", "s", value)
		: sd_bus_message_skip(msg, "v");
}

// (sa{sv}), already entered
static int read_shortcut(sd_bus_message *msg, struct xdpw_shortcuts_session *session) {
	const char *id, *description = "", *suggested = "";
	int ret = sd_bus_message_read(msg, "s", &id);
	if (ret < 0 || (ret = sd_bus_message_enter_container(msg, 'a', "{sv}")) < 0) {
		return ret;
	}
	while ((ret = sd_bus_message_enter_container(msg, 'e', "sv")) > 0) {
		const char *key;
		if ((ret = sd_bus_message_read(msg, "s", &key)) < 0) {
			return ret;
		}
		if (strcmp(key, "description") == 0) {
			ret = read_string_option(msg, &description);
		} else if (strcmp(key, "preferred_trigger") == 0) {
			ret = read_string_option(msg, &suggested);
		} else {
			ret = sd_bus_message_skip(msg, "v");
		}
		if (ret < 0 || (ret = sd_bus_message_exit_container(msg)) < 0) {
			return ret;
		}
	}
	if (ret < 0 || (ret = sd_bus_message_exit_container(msg)) < 0) {
		return ret;
	}

	struct shortcut *known;
	wl_list_for_each(known, &session->shortcuts, link) {
		if (strcmp(known->id, id) == 0) {
			return 0;
		}
	}
	if (id[0] == '\0' || wl_list_length(&session->shortcuts) >= SHORTCUTS_MAX) {
		return -EINVAL;
	}
	struct shortcut *shortcut = calloc(1, sizeof(*shortcut));
	if (shortcut == NULL) {
		return -ENOMEM;
	}
	shortcut->session = session;
	wl_list_insert(session->shortcuts.prev, &shortcut->link);
	shortcut->id = strdup(id);
	shortcut->description = strdup(description);
	shortcut->suggested = strdup(suggested);
	shortcut->trigger = strdup("");
	if (shortcut->id == NULL || shortcut->description == NULL || shortcut->suggested == NULL
			|| shortcut->trigger == NULL) {
		shortcut_destroy(shortcut);
		return -ENOMEM;
	}
	return 0;
}

static int method_bind_shortcuts(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	const char *request_handle, *session_handle;
	int ret = sd_bus_message_read(msg, "oo", &request_handle, &session_handle);
	if (ret < 0) {
		return ret;
	}
	struct xdpw_shortcuts_session *session = find_session(session_handle);
	if (session == NULL || session->bound || session->prompt != NULL) {
		logprint(ERROR, "global shortcuts: no such session, or it has its shortcuts");
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}

	ret = sd_bus_message_enter_container(msg, 'a', "(sa{sv})");
	while (ret >= 0 && (ret = sd_bus_message_enter_container(msg, 'r', "sa{sv}")) > 0) {
		ret = read_shortcut(msg, session);
		if (ret >= 0) {
			ret = sd_bus_message_exit_container(msg);
		}
	}
	if (ret < 0) {
		logprint(ERROR, "global shortcuts: cannot read the shortcuts: %s", strerror(-ret));
		session_clear_shortcuts(session);
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}

	struct xdpw_shortcut_store store;
	if (load_store(&store) < 0) {
		session_clear_shortcuts(session);
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}
	bool ask = false;
	struct shortcut *shortcut;
	wl_list_for_each(shortcut, &session->shortcuts, link) {
		const struct xdpw_stored_shortcut *stored =
			xdpw_shortcut_store_find(&store, session->app_id, shortcut->id);
		ask |= stored == NULL || strcmp(stored->suggested, shortcut->suggested) != 0;
	}
	if (!ask) {
		ret = finish_bind(session, msg, &store);
	} else if (ask_user(session, msg, request_handle)) {
		ret = 1; // answered when the prompt ends
	} else {
		session_clear_shortcuts(session);
		ret = reply_response(msg, PORTAL_RESPONSE_ENDED);
	}
	xdpw_shortcut_store_finish(&store);
	return ret;
}

static int method_list_shortcuts(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	const char *request_handle, *session_handle;
	int ret = sd_bus_message_read(msg, "oo", &request_handle, &session_handle);
	if (ret < 0) {
		return ret;
	}
	struct xdpw_shortcuts_session *session = find_session(session_handle);
	if (session == NULL) {
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}
	if (session->bound) {
		return reply_session_shortcuts(msg, session);
	}

	// Those of earlier sessions
	struct xdpw_shortcut_store store;
	if (load_store(&store) < 0) {
		return reply_response(msg, PORTAL_RESPONSE_ENDED);
	}
	sd_bus_message *reply = NULL;
	if ((ret = sd_bus_message_new_method_return(msg, &reply)) < 0
			|| (ret = sd_bus_message_append(reply, "u", PORTAL_RESPONSE_SUCCESS)) < 0
			|| (ret = sd_bus_message_open_container(reply, 'a', "{sv}")) < 0
			|| (ret = sd_bus_message_open_container(reply, 'e', "sv")) < 0
			|| (ret = sd_bus_message_append(reply, "s", "shortcuts")) < 0
			|| (ret = sd_bus_message_open_container(reply, 'v', "a(sa{sv})")) < 0
			|| (ret = sd_bus_message_open_container(reply, 'a', "(sa{sv})")) < 0) {
		goto out;
	}
	for (size_t i = 0; i < store.len; i++) {
		const struct xdpw_stored_shortcut *stored = &store.shortcuts[i];
		if (strcmp(stored->app_id, session->app_id) == 0
				&& (ret = append_shortcut(reply, stored->id, stored->description, stored->trigger)) < 0) {
			goto out;
		}
	}
	for (int i = 0; i < 4; i++) {
		if ((ret = sd_bus_message_close_container(reply)) < 0) {
			goto out;
		}
	}
	ret = sd_bus_send(NULL, reply, NULL);
out:
	sd_bus_message_unref(reply);
	xdpw_shortcut_store_finish(&store);
	return ret;
}

static int method_configure_shortcuts(sd_bus_message *msg, void *data, sd_bus_error *ret_error) {
	const char *session_handle, *parent_window, *token = "";
	int ret = sd_bus_message_read(msg, "os", &session_handle, &parent_window);
	if (ret < 0 || (ret = sd_bus_message_enter_container(msg, 'a', "{sv}")) < 0) {
		return ret;
	}
	while ((ret = sd_bus_message_enter_container(msg, 'e', "sv")) > 0) {
		const char *key;
		if ((ret = sd_bus_message_read(msg, "s", &key)) < 0
				|| (ret = strcmp(key, "activation_token") == 0
					? read_string_option(msg, &token) : sd_bus_message_skip(msg, "v")) < 0
				|| (ret = sd_bus_message_exit_container(msg)) < 0) {
			return ret;
		}
	}
	if (ret < 0) {
		return ret;
	}
	if (find_session(session_handle) == NULL) {
		return sd_bus_error_set_const(ret_error, SD_BUS_ERROR_INVALID_ARGS, "No such session");
	}

	// In a service of its own: it must not end with the portal's
	char *token_env = format_str("--setenv=XDG_ACTIVATION_TOKEN=%s", token);
	const char *settings = getenv("XDPW_SHORTCUTS_SETTINGS"); // for tests
	char *const argv[] = { "systemd-run", "--user", "--collect", "--quiet", "--service-type=exec",
		"--slice=app.slice", "--expand-environment=no", token_env != NULL ? token_env : "--quiet",
		"--", "tessel-settings", "--section", "shortcuts", NULL };
	char *const test_argv[] = { (char *)settings, "--section", "shortcuts", NULL };
	struct prompt *prompt = spawn(settings != NULL ? test_argv : argv, environ, -1);
	free(token_env);
	if (prompt == NULL) {
		return sd_bus_error_set_const(ret_error, SD_BUS_ERROR_FAILED, "Cannot open the settings");
	}
	return sd_bus_reply_method_return(msg, "");
}

static const sd_bus_vtable global_shortcuts_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("CreateSession", "oosa{sv}", "ua{sv}", method_create_session, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("BindShortcuts", "ooa(sa{sv})sa{sv}", "ua{sv}", method_bind_shortcuts, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("ListShortcuts", "oo", "ua{sv}", method_list_shortcuts, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("ConfigureShortcuts", "osa{sv}", "", method_configure_shortcuts, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_SIGNAL("Activated", "osta{sv}", 0),
	SD_BUS_SIGNAL("Deactivated", "osta{sv}", 0),
	SD_BUS_SIGNAL("ShortcutsChanged", "oa(sa{sv})", 0),
	SD_BUS_PROPERTY("version", "u", NULL, 0, SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_VTABLE_END
};

static void registry_handle_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version) {
	if (strcmp(interface, tessel_global_shortcuts_manager_v1_interface.name) == 0) {
		gs.manager = wl_registry_bind(registry, name, &tessel_global_shortcuts_manager_v1_interface, 1);
	}
}

static void registry_handle_global_remove(void *data, struct wl_registry *registry, uint32_t name) {
	// The compositor offers it for as long as it runs
}

static const struct wl_registry_listener registry_listener = {
	.global = registry_handle_global,
	.global_remove = registry_handle_global_remove,
};

int xdpw_global_shortcuts_init(struct xdpw_state *state) {
	gs.state = state;
	struct wl_registry *registry = wl_display_get_registry(state->wl_display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	if (wl_display_roundtrip(state->wl_display) < 0) {
		return -EIO;
	}
	if (gs.manager == NULL) {
		logprint(WARN, "global shortcuts: the compositor does not support them");
	}
	sd_bus_slot *slot = NULL;
	return sd_bus_add_object_vtable(state->bus, &slot, object_path, interface_name,
		global_shortcuts_vtable, &gs.version);
}
