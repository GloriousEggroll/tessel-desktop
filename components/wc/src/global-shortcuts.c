// SPDX-License-Identifier: GPL-2.0-only
#include "global-shortcuts.h"
#include <stdlib.h>
#include <wayland-server-core.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/util/log.h>
#include <xkbcommon/xkbcommon.h>
#include "common/macros.h"
#include "common/mem.h"
#include "focus-stealing.h"
#include "labwc.h"
#include "tessel-global-shortcuts-v1-protocol.h"

#define TRIGGER_MODIFIERS (WLR_MODIFIER_SHIFT | WLR_MODIFIER_CTRL \
	| WLR_MODIFIER_ALT | WLR_MODIFIER_LOGO)

struct global_shortcut {
	struct wl_resource *resource;
	xkb_keysym_t keysym; /* lower case */
	uint32_t modifiers;
	bool pass_through;
	bool pressed;
	uint32_t keycode; /* evdev, of the key held while pressed */
	struct wl_list link; /* shortcuts */
};

static struct wl_list shortcuts;
static struct wl_global *global;

static bool
is_modifier_keysym(xkb_keysym_t sym)
{
	return (sym >= XKB_KEY_Shift_L && sym <= XKB_KEY_Hyper_R)
		|| (sym >= XKB_KEY_ISO_Lock && sym <= XKB_KEY_ISO_Level5_Lock)
		|| sym == XKB_KEY_Mode_switch || sym == XKB_KEY_Num_Lock;
}

static bool
is_keypad_keysym(xkb_keysym_t sym)
{
	return sym >= XKB_KEY_KP_Space && sym <= XKB_KEY_KP_Equal;
}

static bool
contains(const xkb_keysym_t *syms, int nr_syms, xkb_keysym_t sym)
{
	for (int i = 0; i < nr_syms; i++) {
		if (xkb_keysym_to_lower(syms[i]) == sym) {
			return true;
		}
	}
	return false;
}

static bool
layout_key_gives(struct xkb_keymap *keymap, xkb_keycode_t key,
		xkb_layout_index_t layout, xkb_keysym_t sym)
{
	/* Num Lock decides between the two keysyms of a keypad key */
	xkb_level_index_t levels = is_keypad_keysym(sym)
		? xkb_keymap_num_levels_for_key(keymap, key, layout) : 1;
	for (xkb_level_index_t level = 0; level < levels; level++) {
		const xkb_keysym_t *syms;
		int nr_syms = xkb_keymap_key_get_syms_by_level(keymap, key,
			layout, level, &syms);
		if (contains(syms, nr_syms, sym)) {
			return true;
		}
	}
	return false;
}

struct layout_search {
	xkb_layout_index_t layout;
	xkb_keysym_t sym;
	bool found;
};

static void
layout_search_iter(struct xkb_keymap *keymap, xkb_keycode_t key, void *data)
{
	struct layout_search *search = data;
	search->found = search->found
		|| layout_key_gives(keymap, key, search->layout, search->sym);
}

static bool
key_gives(struct wlr_keyboard *keyboard, xkb_keycode_t key, xkb_keysym_t sym)
{
	const xkb_keysym_t *syms;
	int nr_syms = xkb_state_key_get_syms(keyboard->xkb_state, key, &syms);
	if (contains(syms, nr_syms, sym)) {
		return true;
	}

	struct xkb_keymap *keymap = keyboard->keymap;
	xkb_layout_index_t current =
		xkb_state_key_get_layout(keyboard->xkb_state, key);
	if (current == XKB_LAYOUT_INVALID) {
		return false;
	}
	if (layout_key_gives(keymap, key, current, sym)) {
		return true;
	}

	/*
	 * "v" with a Cyrillic layout active is the v key of the Latin one. Not
	 * when the active layout has the keysym on another key (y and z of "us"
	 * and "de"): that would make two keys trigger the shortcut.
	 */
	xkb_layout_index_t layouts = xkb_keymap_num_layouts_for_key(keymap, key);
	for (xkb_layout_index_t layout = 0; layout < layouts; layout++) {
		if (layout == current
				|| !layout_key_gives(keymap, key, layout, sym)) {
			continue;
		}
		struct layout_search search = {.layout = current, .sym = sym};
		xkb_keymap_key_for_each(keymap, layout_search_iter, &search);
		return !search.found;
	}
	return false;
}

bool
global_shortcuts_press(struct wlr_keyboard *keyboard, uint32_t evdev_keycode,
		uint32_t time_msec, bool inhibited)
{
	if (!global || wl_list_empty(&shortcuts) || !keyboard->keymap) {
		return false;
	}

	/* The modifiers held before this key: the event comes before theirs */
	uint32_t modifiers =
		wlr_keyboard_get_modifiers(keyboard) & TRIGGER_MODIFIERS;

	/* 0: no match, 1: further modifiers are held, 2: exactly the trigger */
	int best = 0;
	for (int pass = 0; pass < 2; pass++) {
		bool consumed = false;
		struct global_shortcut *shortcut;
		wl_list_for_each(shortcut, &shortcuts, link) {
			int match = 0;
			if (modifiers == shortcut->modifiers) {
				match = 2;
			} else if (shortcut->pass_through && (modifiers
					& shortcut->modifiers) == shortcut->modifiers) {
				match = 1;
			}
			if (!match || (inhibited && !shortcut->pass_through)
					|| !key_gives(keyboard, evdev_keycode + 8,
						shortcut->keysym)) {
				continue;
			}
			if (pass == 0) {
				best = MAX(best, match);
			} else if (match == best) {
				consumed |= !shortcut->pass_through;
				if (shortcut->pressed) {
					/* Held on another keyboard already */
					continue;
				}
				shortcut->pressed = true;
				shortcut->keycode = evdev_keycode;
				tessel_global_shortcut_v1_send_pressed(
					shortcut->resource, time_msec);
			}
		}
		if (pass == 1 && consumed) {
			/* As a key binding that starts a program: it may raise a window */
			focus_stealing_note_launch();
			return true;
		} else if (!best) {
			return false;
		}
	}
	return false;
}

void
global_shortcuts_release(uint32_t evdev_keycode, uint32_t time_msec)
{
	if (!global) {
		return;
	}
	struct global_shortcut *shortcut;
	wl_list_for_each(shortcut, &shortcuts, link) {
		if (shortcut->pressed && shortcut->keycode == evdev_keycode) {
			shortcut->pressed = false;
			tessel_global_shortcut_v1_send_released(
				shortcut->resource, time_msec);
		}
	}
}

static void
handle_destroy(struct wl_client *client, struct wl_resource *resource)
{
	wl_resource_destroy(resource);
}

static const struct tessel_global_shortcut_v1_interface shortcut_impl = {
	.destroy = handle_destroy,
};

static void
shortcut_resource_destroy(struct wl_resource *resource)
{
	struct global_shortcut *shortcut = wl_resource_get_user_data(resource);
	wl_list_remove(&shortcut->link);
	free(shortcut);
}

static void
manager_add_shortcut(struct wl_client *client, struct wl_resource *resource,
		uint32_t id, uint32_t keysym, uint32_t modifiers, uint32_t mode)
{
	static const struct {
		uint32_t protocol;
		uint32_t wlr;
	} map[] = {
		{ TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODIFIER_SHIFT, WLR_MODIFIER_SHIFT },
		{ TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODIFIER_CTRL, WLR_MODIFIER_CTRL },
		{ TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODIFIER_ALT, WLR_MODIFIER_ALT },
		{ TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODIFIER_LOGO, WLR_MODIFIER_LOGO },
	};
	uint32_t wlr_modifiers = 0;
	for (size_t i = 0; i < ARRAY_SIZE(map); i++) {
		if (modifiers & map[i].protocol) {
			wlr_modifiers |= map[i].wlr;
			modifiers &= ~map[i].protocol;
		}
	}
	if (keysym == XKB_KEY_NoSymbol || keysym > XKB_KEYSYM_MAX || modifiers
			|| mode > TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODE_PASS_THROUGH) {
		wl_resource_post_error(resource,
			TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_ERROR_INVALID_TRIGGER,
			"invalid keysym, modifiers or mode");
		return;
	}

	struct wl_resource *shortcut_resource = wl_resource_create(client,
		&tessel_global_shortcut_v1_interface,
		wl_resource_get_version(resource), id);
	if (!shortcut_resource) {
		wl_client_post_no_memory(client);
		return;
	}
	struct global_shortcut *shortcut = znew(*shortcut);
	shortcut->resource = shortcut_resource;
	shortcut->keysym = xkb_keysym_to_lower(keysym);
	shortcut->modifiers = wlr_modifiers;
	/* A modifier kept from the focused client would break its shortcuts */
	shortcut->pass_through = is_modifier_keysym(keysym)
		|| mode == TESSEL_GLOBAL_SHORTCUTS_MANAGER_V1_MODE_PASS_THROUGH;
	wl_list_insert(shortcuts.prev, &shortcut->link);
	wl_resource_set_implementation(shortcut_resource, &shortcut_impl,
		shortcut, shortcut_resource_destroy);
}

static const struct tessel_global_shortcuts_manager_v1_interface manager_impl = {
	.destroy = handle_destroy,
	.add_shortcut = manager_add_shortcut,
};

static void
manager_bind(struct wl_client *client, void *data, uint32_t version, uint32_t id)
{
	struct wl_resource *resource = wl_resource_create(client,
		&tessel_global_shortcuts_manager_v1_interface, version, id);
	if (!resource) {
		wl_client_post_no_memory(client);
		return;
	}
	wl_resource_set_implementation(resource, &manager_impl, NULL, NULL);
}

void
global_shortcuts_init(void)
{
	wl_list_init(&shortcuts);
	global = wl_global_create(server.wl_display,
		&tessel_global_shortcuts_manager_v1_interface, 1, NULL, manager_bind);
	if (!global) {
		wlr_log(WLR_ERROR, "unable to create the global shortcuts manager");
	}
}

void
global_shortcuts_finish(void)
{
	if (global) {
		wl_global_destroy(global);
		global = NULL;
	}
}
