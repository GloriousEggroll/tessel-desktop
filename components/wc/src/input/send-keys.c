// SPDX-License-Identifier: GPL-2.0-only
/*
 * Tessel: the SendKeys action (issue #117). See include/input/send-keys.h
 * and TESSEL.md "Extra mouse buttons".
 */
#define _POSIX_C_SOURCE 200809L
#include "input/send-keys.h"
#include <glib.h>
#include <string.h>
#include <time.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/types/wlr_keyboard_group.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/util/log.h>
#include <xkbcommon/xkbcommon.h>
#include "action.h"
#include "config/keybind.h"
#include "config/rcxml.h"
#include "labwc.h"
#include "session-lock.h"

#define MAX_KEYS 8

struct combo {
	uint32_t modifiers;
	xkb_keysym_t keysyms[MAX_KEYS];
	size_t len;
};

/* As keybind_create() reads <keybind key="">, without adding a binding */
static bool
parse(const char *keys, struct combo *combo)
{
	*combo = (struct combo){0};
	if (!keys || !*keys) {
		return false;
	}
	bool ok = true;
	gchar **names = g_strsplit(keys, "-", -1);
	for (size_t i = 0; names[i] && ok; i++) {
		const char *name = names[i];
		if (!name[0]) {
			/* "W--" is W and the key "-" */
			if (names[i + 1] && !names[i + 1][0]) {
				continue;
			}
			name = "-";
		}
		uint32_t modifier = parse_modifier(name);
		if (modifier) {
			combo->modifiers |= modifier;
			continue;
		}
		xkb_keysym_t sym = xkb_keysym_from_name(name, XKB_KEYSYM_CASE_INSENSITIVE);
		if (sym == XKB_KEY_NoSymbol && g_utf8_strlen(name, -1) == 1) {
			gunichar codepoint = g_utf8_get_char_validated(name, -1);
			if (codepoint != (gunichar)-1) {
				sym = xkb_utf32_to_keysym(codepoint);
			}
		}
		sym = xkb_keysym_to_lower(sym);
		if (sym == XKB_KEY_NoSymbol || combo->len == MAX_KEYS) {
			ok = false;
			break;
		}
		combo->keysyms[combo->len++] = sym;
	}
	g_strfreev(names);
	return ok && combo->len > 0;
}

bool
send_keys_valid(const char *keys)
{
	struct combo combo;
	return parse(keys, &combo);
}

static struct keybind *
compositor_binding(struct combo *combo)
{
	bool locked = server.session_lock_manager->locked;
	struct keybind *keybind;
	wl_list_for_each(keybind, &rc.keybinds, link) {
		if (keybind->modifiers != combo->modifiers
				|| keybind->keysyms_len != combo->len
				|| wl_list_empty(&keybind->actions)
				|| (locked && !keybind->allow_when_locked)) {
			continue;
		}
		bool same = true;
		for (size_t i = 0; i < combo->len; i++) {
			same &= keybind->keysyms[i] == combo->keysyms[i];
		}
		if (same) {
			return keybind;
		}
	}
	return NULL;
}

struct key_search {
	xkb_keysym_t sym;
	xkb_layout_index_t layout;
	xkb_keycode_t keycode;
	xkb_level_index_t level;
};

static void
find_key(struct xkb_keymap *keymap, xkb_keycode_t key, void *data)
{
	struct key_search *search = data;
	xkb_level_index_t levels =
		xkb_keymap_num_levels_for_key(keymap, key, search->layout);
	for (xkb_level_index_t level = 0; level < levels; level++) {
		if (search->keycode && level >= search->level) {
			return;
		}
		const xkb_keysym_t *syms;
		int count = xkb_keymap_key_get_syms_by_level(keymap, key,
			search->layout, level, &syms);
		for (int i = 0; i < count; i++) {
			if (xkb_keysym_to_lower(syms[i]) == search->sym) {
				search->keycode = key;
				search->level = level;
				return;
			}
		}
	}
}

static uint32_t
mod_mask(struct xkb_keymap *keymap, const char *name)
{
	xkb_mod_index_t index = xkb_keymap_mod_get_index(keymap, name);
	return index == XKB_MOD_INVALID ? 0 : 1u << index;
}

static uint32_t
xkb_mask(struct xkb_keymap *keymap, uint32_t modifiers)
{
	static const struct {
		uint32_t modifier;
		const char *name;
	} names[] = {
		{ WLR_MODIFIER_SHIFT, XKB_MOD_NAME_SHIFT },
		{ WLR_MODIFIER_CTRL, XKB_MOD_NAME_CTRL },
		{ WLR_MODIFIER_ALT, XKB_MOD_NAME_ALT },
		{ WLR_MODIFIER_LOGO, XKB_MOD_NAME_LOGO },
		{ WLR_MODIFIER_MOD3, "Mod3" },
		{ WLR_MODIFIER_MOD5, "Mod5" },
	};
	uint32_t mask = 0;
	for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
		if (modifiers & names[i].modifier) {
			mask |= mod_mask(keymap, names[i].name);
		}
	}
	return mask;
}

/* Press and release the keys for the focused surface */
static bool
send_to_client(struct combo *combo)
{
	struct wlr_seat *wlr_seat = server.seat.wlr_seat;
	if (!wlr_seat->keyboard_state.focused_surface
			|| server.session_lock_manager->locked) {
		return false;
	}
	struct wlr_keyboard *keyboard = wlr_seat_get_keyboard(wlr_seat);
	if (!keyboard || !keyboard->keymap) {
		keyboard = &server.seat.keyboard_group->keyboard;
		wlr_seat_set_keyboard(wlr_seat, keyboard);
	}
	struct xkb_keymap *keymap = keyboard->keymap;
	if (!keymap) {
		return false;
	}
	xkb_layout_index_t current = keyboard->modifiers.group;
	xkb_layout_index_t layouts = xkb_keymap_num_layouts(keymap);

	/* Each key in the current layout, else in another one */
	xkb_keycode_t keycodes[MAX_KEYS];
	uint32_t modifiers = combo->modifiers;
	xkb_layout_index_t group = current;
	for (size_t i = 0; i < combo->len; i++) {
		struct key_search search = { .sym = combo->keysyms[i] };
		for (xkb_layout_index_t n = 0; n <= layouts && !search.keycode; n++) {
			search.layout = n == 0 ? current : n - 1;
			if (n > 0 && search.layout == current) {
				continue;
			}
			xkb_keymap_key_for_each(keymap, find_key, &search);
		}
		if (!search.keycode) {
			char name[64];
			xkb_keysym_get_name(combo->keysyms[i], name, sizeof(name));
			wlr_log(WLR_ERROR, "SendKeys: no key for %s", name);
			return false;
		}
		keycodes[i] = search.keycode;
		group = search.layout;
		/* Levels 2 and 3 are Shift, and AltGr (Mod5) */
		if (search.level & 1) {
			modifiers |= WLR_MODIFIER_SHIFT;
		}
		if (search.level & 2) {
			modifiers |= WLR_MODIFIER_MOD5;
		}
	}

	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	uint32_t time_msec = now.tv_sec * 1000 + now.tv_nsec / 1000000;
	struct wlr_keyboard_modifiers held = keyboard->modifiers;
	struct wlr_keyboard_modifiers sent = {
		.depressed = xkb_mask(keymap, modifiers),
		.locked = held.locked,
		.group = group,
	};
	wlr_seat_keyboard_notify_modifiers(wlr_seat, &sent);
	for (size_t i = 0; i < combo->len; i++) {
		wlr_seat_keyboard_notify_key(wlr_seat, time_msec, keycodes[i] - 8,
			WL_KEYBOARD_KEY_STATE_PRESSED);
	}
	for (size_t i = combo->len; i > 0; i--) {
		wlr_seat_keyboard_notify_key(wlr_seat, time_msec, keycodes[i - 1] - 8,
			WL_KEYBOARD_KEY_STATE_RELEASED);
	}
	wlr_seat_keyboard_notify_modifiers(wlr_seat, &held);
	return true;
}

bool
send_keys(const char *keys)
{
	/* A binding that sends its own keys runs once */
	static int depth;
	struct combo combo;
	if (!parse(keys, &combo)) {
		wlr_log(WLR_ERROR, "SendKeys: invalid keys '%s'", keys ? keys : "");
		return false;
	}
	struct keybind *keybind = depth ? NULL : compositor_binding(&combo);
	if (keybind) {
		depth++;
		actions_run(NULL, &keybind->actions, NULL);
		depth--;
		return true;
	}
	return send_to_client(&combo);
}
