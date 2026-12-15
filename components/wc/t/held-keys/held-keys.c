// SPDX-License-Identifier: GPL-2.0-only
/*
 * Issue #78: a key held on one keyboard stays held for the client whatever
 * happens on other keyboards. One process is
 *  - a window with a text input, logging what its wl_keyboard gets,
 *  - an input method on a connection of its own that does as Fcitx 5: on
 *    activate it makes a virtual keyboard and grabs the keyboard, sends what
 *    the grab gets back through the virtual keyboard, and on deactivate
 *    releases the grab and destroys the virtual keyboard with the modifier
 *    keys still pressed on it,
 *  - two X clients whose XTEST keys are two keyboards of the seat's keyboard
 *    group, as two physical ones are.
 * Prints "ok: ..." / "FAIL: ..."; exits 1 on a failure. Run by run.sh.
 */
#define _GNU_SOURCE
#include <poll.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <linux/input-event-codes.h>
#include <wayland-client.h>
#include <X11/Xlib.h>
#include <X11/extensions/XTest.h>
#include "held-keys-input-method-client-protocol.h"
#include "held-keys-text-input-client-protocol.h"
#include "held-keys-virtual-keyboard-client-protocol.h"
#include "held-keys-xdg-shell-client-protocol.h"

#define CTRL 4u /* Control in wl_keyboard.modifiers */

static int failures;

static void
check(bool condition, const char *text)
{
	printf("%s: %s\n", condition ? "ok" : "FAIL", text);
	fflush(stdout);
	failures += !condition;
}

static void
die(const char *text)
{
	printf("FAIL: %s\n", text);
	exit(1);
}

struct globals {
	struct wl_compositor *compositor;
	struct wl_shm *shm;
	struct wl_seat *seat;
	struct xdg_wm_base *wm_base;
	struct zwp_text_input_manager_v3 *text_input;
	struct zwp_input_method_manager_v2 *input_method;
	struct zwp_virtual_keyboard_manager_v1 *virtual_keyboard;
};

static struct wl_display *win_display, *ime_display;
static struct globals win, ime;
static Display *kbd_a, *kbd_b;

/* --- the window --- */

struct entry {
	uint32_t key, state, mods; /* mods: in effect when the key came */
	bool is_key;
};

static struct entry entries[512]; /* since the last log_clear() */
static int nr_entries;
static uint32_t win_mods;
static bool win_focused, win_text_entered;
static int win_keymap_fd = -1;
static uint32_t win_keymap_size;
static struct wl_surface *surface;
static struct zwp_text_input_v3 *text_input;

static void
log_add(struct entry entry)
{
	if (entry.is_key) {
		printf("  window: key %u %u (mods %u)\n", entry.key, entry.state,
			entry.mods);
	} else {
		printf("  window: mods %u\n", entry.mods);
	}
	if (nr_entries < 512) {
		entries[nr_entries++] = entry;
	}
}

static void
log_clear(void)
{
	nr_entries = 0;
}

static int
count_key(uint32_t key, uint32_t state)
{
	int n = 0;
	for (int i = 0; i < nr_entries; i++) {
		n += entries[i].is_key && entries[i].key == key
			&& entries[i].state == state;
	}
	return n;
}

/* Whether the modifiers had all of mods at every event logged */
static bool
mods_always(uint32_t mods)
{
	for (int i = 0; i < nr_entries; i++) {
		if ((entries[i].mods & mods) != mods) {
			return false;
		}
	}
	return true;
}

static void
keyboard_keymap(void *data, struct wl_keyboard *k, uint32_t format, int32_t fd,
		uint32_t size)
{
	if (win_keymap_fd >= 0) {
		close(win_keymap_fd);
	}
	win_keymap_fd = fd;
	win_keymap_size = size;
}

static void
keyboard_enter(void *data, struct wl_keyboard *k, uint32_t serial,
		struct wl_surface *s, struct wl_array *keys)
{
	win_focused = true;
}

static void
keyboard_leave(void *data, struct wl_keyboard *k, uint32_t serial,
		struct wl_surface *s)
{
	win_focused = false;
}

static void
keyboard_key(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t time,
		uint32_t key, uint32_t state)
{
	log_add((struct entry){ key, state, win_mods, true });
}

static void
keyboard_modifiers(void *data, struct wl_keyboard *k, uint32_t serial,
		uint32_t depressed, uint32_t latched, uint32_t locked, uint32_t group)
{
	win_mods = depressed;
	log_add((struct entry){ .mods = depressed });
}

static void
keyboard_repeat_info(void *data, struct wl_keyboard *k, int32_t rate,
		int32_t delay) { }

static const struct wl_keyboard_listener keyboard_listener = {
	.keymap = keyboard_keymap,
	.enter = keyboard_enter,
	.leave = keyboard_leave,
	.key = keyboard_key,
	.modifiers = keyboard_modifiers,
	.repeat_info = keyboard_repeat_info,
};

static void
xdg_surface_configure(void *data, struct xdg_surface *xdg_surface, uint32_t serial)
{
	xdg_surface_ack_configure(xdg_surface, serial);
	const int size = 64 * 64 * 4;
	int fd = memfd_create("held-keys", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, size) < 0) {
		die("memfd");
	}
	struct wl_shm_pool *pool = wl_shm_create_pool(win.shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, 64, 64,
		64 * 4, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_commit(surface);
}

static const struct xdg_surface_listener xdg_surface_listener = {
	.configure = xdg_surface_configure,
};

static void
toplevel_configure(void *data, struct xdg_toplevel *t, int32_t w, int32_t h,
		struct wl_array *states) { }

static void
toplevel_close(void *data, struct xdg_toplevel *t) { }

static const struct xdg_toplevel_listener toplevel_listener = {
	.configure = toplevel_configure,
	.close = toplevel_close,
};

static void
wm_base_ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
	xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = {
	.ping = wm_base_ping,
};

static void
text_enter(void *data, struct zwp_text_input_v3 *t, struct wl_surface *s)
{
	win_text_entered = true;
}

static void
text_leave(void *data, struct zwp_text_input_v3 *t, struct wl_surface *s)
{
	win_text_entered = false;
}

static void
text_preedit(void *data, struct zwp_text_input_v3 *t, const char *text,
		int32_t begin, int32_t end) { }

static void
text_commit(void *data, struct zwp_text_input_v3 *t, const char *text) { }

static void
text_delete(void *data, struct zwp_text_input_v3 *t, uint32_t before,
		uint32_t after) { }

static void
text_done(void *data, struct zwp_text_input_v3 *t, uint32_t serial) { }

static const struct zwp_text_input_v3_listener text_input_listener = {
	.enter = text_enter,
	.leave = text_leave,
	.preedit_string = text_preedit,
	.commit_string = text_commit,
	.delete_surrounding_text = text_delete,
	.done = text_done,
};

/* --- the input method --- */

static struct zwp_input_method_v2 *input_method;
static struct zwp_input_method_keyboard_grab_v2 *grab;
static struct zwp_virtual_keyboard_v1 *ime_vk;
static bool ime_pending, ime_active, ime_vk_keymap;

static void
grab_keymap(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
		uint32_t format, int32_t fd, uint32_t size)
{
	zwp_virtual_keyboard_v1_keymap(ime_vk, format, fd, size);
	ime_vk_keymap = true;
	close(fd);
}

static void
grab_key(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
		uint32_t serial, uint32_t time, uint32_t key, uint32_t state)
{
	printf("  grab: key %u %u\n", key, state);
	zwp_virtual_keyboard_v1_key(ime_vk, time, key, state);
}

static void
grab_modifiers(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
		uint32_t serial, uint32_t depressed, uint32_t latched,
		uint32_t locked, uint32_t group)
{
	printf("  grab: mods %u\n", depressed);
	if (ime_vk_keymap) {
		zwp_virtual_keyboard_v1_modifiers(ime_vk, depressed, latched,
			locked, group);
	}
}

static void
grab_repeat_info(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
		int32_t rate, int32_t delay) { }

static const struct zwp_input_method_keyboard_grab_v2_listener grab_listener = {
	.keymap = grab_keymap,
	.key = grab_key,
	.modifiers = grab_modifiers,
	.repeat_info = grab_repeat_info,
};

static void
im_activate(void *data, struct zwp_input_method_v2 *im)
{
	ime_pending = true;
}

static void
im_deactivate(void *data, struct zwp_input_method_v2 *im)
{
	ime_pending = false;
}

static void
im_surrounding(void *data, struct zwp_input_method_v2 *im, const char *text,
		uint32_t cursor, uint32_t anchor) { }

static void
im_cause(void *data, struct zwp_input_method_v2 *im, uint32_t cause) { }

static void
im_content_type(void *data, struct zwp_input_method_v2 *im, uint32_t hint,
		uint32_t purpose) { }

static void
im_done(void *data, struct zwp_input_method_v2 *im)
{
	if (ime_pending == ime_active) {
		return;
	}
	ime_active = ime_pending;
	printf("  input method: %s\n", ime_active ? "activate" : "deactivate");
	if (ime_active) {
		ime_vk_keymap = false;
		ime_vk = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(
			ime.virtual_keyboard, ime.seat);
		grab = zwp_input_method_v2_grab_keyboard(im);
		zwp_input_method_keyboard_grab_v2_add_listener(grab,
			&grab_listener, NULL);
	} else {
		zwp_input_method_keyboard_grab_v2_release(grab);
		zwp_virtual_keyboard_v1_destroy(ime_vk);
		grab = NULL;
		ime_vk = NULL;
	}
}

static void
im_unavailable(void *data, struct zwp_input_method_v2 *im)
{
	die("another input method is running");
}

static const struct zwp_input_method_v2_listener input_method_listener = {
	.activate = im_activate,
	.deactivate = im_deactivate,
	.surrounding_text = im_surrounding,
	.text_change_cause = im_cause,
	.content_type = im_content_type,
	.done = im_done,
	.unavailable = im_unavailable,
};

/* --- plumbing --- */

static void
registry_global(void *data, struct wl_registry *registry, uint32_t name,
		const char *interface, uint32_t version)
{
	struct globals *g = data;
#define BIND(field, iface, v) \
	if (!strcmp(interface, iface.name)) { \
		g->field = wl_registry_bind(registry, name, &iface, v); \
	}
	BIND(compositor, wl_compositor_interface, 4)
	BIND(shm, wl_shm_interface, 1)
	BIND(seat, wl_seat_interface, 5)
	BIND(wm_base, xdg_wm_base_interface, 1)
	BIND(text_input, zwp_text_input_manager_v3_interface, 1)
	BIND(input_method, zwp_input_method_manager_v2_interface, 1)
	BIND(virtual_keyboard, zwp_virtual_keyboard_manager_v1_interface, 1)
#undef BIND
}

static void
registry_global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
}

static const struct wl_registry_listener registry_listener = {
	.global = registry_global,
	.global_remove = registry_global_remove,
};

static struct wl_display *
connect_display(struct globals *globals)
{
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		die("cannot connect to the Wayland display");
	}
	wl_registry_add_listener(wl_display_get_registry(display),
		&registry_listener, globals);
	wl_display_roundtrip(display);
	if (!globals->compositor || !globals->shm || !globals->seat
			|| !globals->wm_base || !globals->text_input
			|| !globals->input_method || !globals->virtual_keyboard) {
		die("missing globals");
	}
	return display;
}

/* Handle events of both connections until none came for 250 ms */
static void
settle(void)
{
	struct wl_display *displays[2] = { win_display, ime_display };
	for (int round = 0; round < 1000; round++) {
		struct pollfd fds[2];
		for (int i = 0; i < 2; i++) {
			wl_display_dispatch_pending(displays[i]);
			wl_display_flush(displays[i]);
			fds[i] = (struct pollfd){
				wl_display_get_fd(displays[i]), POLLIN, 0 };
		}
		if (poll(fds, 2, 250) <= 0) {
			return;
		}
		for (int i = 0; i < 2; i++) {
			if (fds[i].revents && wl_display_dispatch(displays[i]) < 0) {
				die("the compositor closed the connection");
			}
		}
	}
	die("events never stop");
}

static void
key(Display *keyboard, uint32_t code, bool pressed)
{
	XTestFakeKeyEvent(keyboard, code + 8, pressed, CurrentTime);
	XSync(keyboard, False);
	settle();
}

static void
tap(Display *keyboard, uint32_t code)
{
	key(keyboard, code, true);
	key(keyboard, code, false);
}

static void
set_text_input(bool enabled)
{
	if (enabled) {
		zwp_text_input_v3_enable(text_input);
	} else {
		zwp_text_input_v3_disable(text_input);
	}
	zwp_text_input_v3_commit(text_input);
	settle();
	if (ime_active != enabled) {
		die("the input method did not follow the text input");
	}
}

static void
phase(const char *name)
{
	settle();
	printf("== %s\n", name);
	log_clear();
}

/* A virtual keyboard that is not an input method's, as an on-screen one */
static struct zwp_virtual_keyboard_v1 *
osk_create(void)
{
	struct zwp_virtual_keyboard_v1 *osk =
		zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(
			win.virtual_keyboard, win.seat);
	zwp_virtual_keyboard_v1_keymap(osk, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1,
		win_keymap_fd, win_keymap_size);
	return osk;
}

int
main(void)
{
	/* The XTEST keyboards come with the first key: before wl_keyboard */
	kbd_a = XOpenDisplay(NULL);
	kbd_b = XOpenDisplay(NULL);
	if (!kbd_a || !kbd_b) {
		die("cannot open the X display");
	}
	Display *keyboards[] = { kbd_a, kbd_b };
	for (int i = 0; i < 2; i++) {
		XTestFakeKeyEvent(keyboards[i], KEY_LEFTSHIFT + 8, True, CurrentTime);
		XTestFakeKeyEvent(keyboards[i], KEY_LEFTSHIFT + 8, False, CurrentTime);
		XSync(keyboards[i], False);
	}
	usleep(500 * 1000);

	ime_display = connect_display(&ime);
	input_method = zwp_input_method_manager_v2_get_input_method(
		ime.input_method, ime.seat);
	zwp_input_method_v2_add_listener(input_method, &input_method_listener, NULL);
	wl_display_roundtrip(ime_display);

	win_display = connect_display(&win);
	xdg_wm_base_add_listener(win.wm_base, &wm_base_listener, NULL);
	wl_keyboard_add_listener(wl_seat_get_keyboard(win.seat),
		&keyboard_listener, NULL);
	text_input = zwp_text_input_manager_v3_get_text_input(win.text_input,
		win.seat);
	zwp_text_input_v3_add_listener(text_input, &text_input_listener, NULL);
	surface = wl_compositor_create_surface(win.compositor);
	struct xdg_surface *xdg_surface =
		xdg_wm_base_get_xdg_surface(win.wm_base, surface);
	xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
	struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg_surface);
	xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
	wl_surface_commit(surface);
	settle();
	if (!win_focused || !win_text_entered || win_keymap_fd < 0) {
		die("the window did not get the keyboard focus");
	}

	phase("Ctrl on one keyboard, Tab on another, no input method");
	key(kbd_a, KEY_LEFTCTRL, true);
	check(count_key(KEY_LEFTCTRL, 1) == 1 && win_mods == CTRL, "Ctrl pressed");
	log_clear();
	tap(kbd_b, KEY_TAB);
	check(count_key(KEY_TAB, 1) == 1 && count_key(KEY_TAB, 0) == 1,
		"Tab tapped");
	check(mods_always(CTRL) && !count_key(KEY_LEFTCTRL, 0), "Ctrl stayed held");
	log_clear();
	key(kbd_a, KEY_LEFTCTRL, false);
	check(count_key(KEY_LEFTCTRL, 0) == 1 && !win_mods, "Ctrl released");

	phase("the same through an input method's keyboard grab");
	set_text_input(true);
	key(kbd_a, KEY_LEFTCTRL, true);
	check(count_key(KEY_LEFTCTRL, 1) == 1 && win_mods == CTRL, "Ctrl pressed");
	log_clear();
	tap(kbd_b, KEY_TAB);
	check(count_key(KEY_TAB, 1) == 1 && count_key(KEY_TAB, 0) == 1,
		"Tab tapped");
	check(mods_always(CTRL) && !count_key(KEY_LEFTCTRL, 0), "Ctrl stayed held");

	phase("the input method is deactivated with Ctrl held");
	set_text_input(false);
	check(!count_key(KEY_LEFTCTRL, 0),
		"no Ctrl release from the destroyed virtual keyboard");
	check(mods_always(CTRL) && win_mods == CTRL, "Ctrl modifier stayed");
	log_clear();
	tap(kbd_b, KEY_TAB);
	check(count_key(KEY_TAB, 1) == 1 && mods_always(CTRL),
		"Tab still comes with Ctrl");
	log_clear();
	key(kbd_a, KEY_LEFTCTRL, false);
	check(count_key(KEY_LEFTCTRL, 0) == 1 && !win_mods, "Ctrl released once");

	phase("the input method is activated with Ctrl held");
	key(kbd_a, KEY_LEFTCTRL, true);
	log_clear();
	set_text_input(true);
	check(mods_always(CTRL) && win_mods == CTRL, "Ctrl modifier stayed");
	log_clear();
	tap(kbd_b, KEY_TAB);
	check(count_key(KEY_TAB, 1) == 1 && mods_always(CTRL)
		&& !count_key(KEY_LEFTCTRL, 0), "Tab comes with Ctrl");
	log_clear();
	key(kbd_a, KEY_LEFTCTRL, false);
	check(count_key(KEY_LEFTCTRL, 0) == 1 && !win_mods, "Ctrl released once");

	phase("a key only the input method's virtual keyboard holds");
	zwp_virtual_keyboard_v1_key(ime_vk, 0, KEY_B, 1);
	settle();
	check(count_key(KEY_B, 1) == 1, "pressed");
	set_text_input(false);
	check(count_key(KEY_B, 0) == 1, "released with the virtual keyboard");

	phase("Ctrl only a virtual keyboard holds");
	struct zwp_virtual_keyboard_v1 *osk = osk_create();
	zwp_virtual_keyboard_v1_key(osk, 0, KEY_LEFTCTRL, 1);
	zwp_virtual_keyboard_v1_modifiers(osk, CTRL, 0, 0, 0);
	settle();
	check(count_key(KEY_LEFTCTRL, 1) == 1 && win_mods == CTRL, "pressed");
	zwp_virtual_keyboard_v1_destroy(osk);
	settle();
	check(count_key(KEY_LEFTCTRL, 0) == 1,
		"key released with the virtual keyboard");
	check(!win_mods, "modifier released with the virtual keyboard");

	phase("Ctrl held on a virtual keyboard and a physical one");
	key(kbd_a, KEY_LEFTCTRL, true);
	osk = osk_create();
	zwp_virtual_keyboard_v1_key(osk, 0, KEY_LEFTCTRL, 1);
	zwp_virtual_keyboard_v1_modifiers(osk, CTRL, 0, 0, 0);
	settle();
	log_clear();
	zwp_virtual_keyboard_v1_destroy(osk);
	settle();
	check(!count_key(KEY_LEFTCTRL, 0) && win_mods == CTRL,
		"still held without the virtual keyboard");
	key(kbd_a, KEY_LEFTCTRL, false);
	check(count_key(KEY_LEFTCTRL, 0) == 1 && !win_mods, "Ctrl released once");

	phase("plain typing afterwards");
	tap(kbd_b, KEY_C);
	check(count_key(KEY_C, 1) == 1 && count_key(KEY_C, 0) == 1 && !win_mods,
		"a key without modifiers");

	/* Exit with keys held: the compositor must survive it (run.sh) */
	osk = osk_create();
	zwp_virtual_keyboard_v1_key(osk, 0, KEY_LEFTCTRL, 1);
	zwp_virtual_keyboard_v1_modifiers(osk, CTRL, 0, 0, 0);
	set_text_input(true);
	zwp_virtual_keyboard_v1_key(ime_vk, 0, KEY_B, 1);
	settle();

	XCloseDisplay(kbd_a);
	XCloseDisplay(kbd_b);
	printf("%d failed\n", failures);
	return failures ? 1 : 0;
}
