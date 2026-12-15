// SPDX-License-Identifier: GPL-2.0-only
/* Based on Sway (https://github.com/swaywm/sway) */

#include "input/ime.h"
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <wlr/types/wlr_input_method_v2.h>
#include <wlr/types/wlr_layer_shell_v1.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_text_input_v3.h>
#include <wlr/types/wlr_virtual_keyboard_v1.h>
#include <wlr/types/wlr_xdg_shell.h>
#include <xkbcommon/xkbcommon-compose.h>
#include <xkbcommon/xkbcommon.h>
#include "common/macros.h"
#include "common/mem.h"
#include "common/scene-helpers.h"
#include "common/string-helpers.h"
#include "input/keyboard.h"
#include "labwc.h"
#include "node.h"
#include "output.h"

#define SAME_CLIENT(wlr_obj1, wlr_obj2) \
	(wl_resource_get_client((wlr_obj1)->resource) \
	== wl_resource_get_client((wlr_obj2)->resource))

/* content_purpose in text-input-unstable-v3 */
#define TEXT_INPUT_PURPOSE_PASSWORD 8
#define TEXT_INPUT_PURPOSE_PIN 9

static bool
is_keyboard_emulated_by_input_method(struct wlr_keyboard *keyboard,
		struct wlr_input_method_v2 *input_method)
{
	if (!keyboard || !input_method) {
		return false;
	}

	struct wlr_virtual_keyboard_v1 *virtual_keyboard =
		wlr_input_device_get_virtual_keyboard(&keyboard->base);

	return virtual_keyboard && SAME_CLIENT(virtual_keyboard, input_method);
}

bool
input_method_emulates_keyboard(struct keyboard *keyboard)
{
	return is_keyboard_emulated_by_input_method(keyboard->wlr_keyboard,
		keyboard->base.seat->input_method_relay->input_method);
}

/*
 * Get keyboard grab of the seat from keyboard if we should forward events
 * to it.
 */
static struct wlr_input_method_keyboard_grab_v2 *
get_keyboard_grab(struct keyboard *keyboard)
{
	struct wlr_input_method_v2 *input_method =
		keyboard->base.seat->input_method_relay->input_method;
	if (!input_method || !input_method->keyboard_grab) {
		return NULL;
	}

	/*
	 * Input-methods often use virtual keyboard to send raw key signals
	 * instead of sending encoded text via set_preedit_string and
	 * commit_string. We should not forward those key events back to the
	 * input-method so key events don't loop between the compositor and
	 * the input-method.
	 */
	if (is_keyboard_emulated_by_input_method(
			keyboard->wlr_keyboard, input_method)) {
		return NULL;
	}

	return input_method->keyboard_grab;
}

bool
input_method_keyboard_grab_forward_modifiers(struct keyboard *keyboard)
{
	struct wlr_input_method_keyboard_grab_v2 *keyboard_grab =
		get_keyboard_grab(keyboard);

	if (keyboard_grab) {
		wlr_input_method_keyboard_grab_v2_set_keyboard(keyboard_grab,
			keyboard->wlr_keyboard);
		wlr_input_method_keyboard_grab_v2_send_modifiers(keyboard_grab,
			&keyboard->wlr_keyboard->modifiers);
		return true;
	} else {
		return false;
	}
}

bool
input_method_keyboard_grab_forward_key(struct keyboard *keyboard,
		struct wlr_keyboard_key_event *event)
{
	struct wlr_input_method_keyboard_grab_v2 *keyboard_grab =
		get_keyboard_grab(keyboard);
	if (keyboard_grab) {
		wlr_input_method_keyboard_grab_v2_set_keyboard(keyboard_grab,
			keyboard->wlr_keyboard);
		wlr_input_method_keyboard_grab_v2_send_key(keyboard_grab,
			event->time_msec, event->keycode, event->state);
		return true;
	} else {
		return false;
	}
}

/* The text-input of the focused surface which its client has enabled */
static struct text_input *
get_enabled_text_input(struct input_method_relay *relay)
{
	struct text_input *text_input;
	wl_list_for_each(text_input, &relay->text_inputs, link) {
		if (text_input->input->focused_surface
				&& text_input->input->current_enabled) {
			return text_input;
		}
	}
	return NULL;
}

/*
 * update_text_inputs_focused_surface() should be called beforehand to set
 * right text-inputs to choose from.
 */
static struct text_input *
get_active_text_input(struct input_method_relay *relay)
{
	return relay->input_method ? get_enabled_text_input(relay) : NULL;
}

static struct xkb_compose_state *
create_compose_state(void)
{
	/* The variables which set the character type, as in setlocale(3) */
	static const char * const names[] = { "LC_ALL", "LC_CTYPE", "LANG" };
	const char *locale = NULL;
	for (size_t i = 0; i < ARRAY_SIZE(names) && string_null_or_empty(locale); i++) {
		locale = getenv(names[i]);
	}
	if (string_null_or_empty(locale)) {
		locale = "C";
	}

	struct xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
	if (!context) {
		return NULL;
	}
	/* The user's own ~/.XCompose comes before the locale's table */
	struct xkb_compose_table *table = xkb_compose_table_new_from_locale(
		context, locale, XKB_COMPOSE_COMPILE_NO_FLAGS);
	struct xkb_compose_state *state = NULL;
	if (table) {
		state = xkb_compose_state_new(table, XKB_COMPOSE_STATE_NO_FLAGS);
	} else {
		wlr_log(WLR_ERROR, "No compose table for locale %s", locale);
	}
	xkb_compose_table_unref(table);
	xkb_context_unref(context);
	return state;
}

static void
compose_reset(struct input_method_relay *relay)
{
	if (relay->compose.state) {
		xkb_compose_state_reset(relay->compose.state);
	}
	relay->compose.text_input = NULL;
	relay->compose.text[0] = '\0';
	relay->compose.dead = false;
}

/* Ends the sequence. A NULL text only removes what is shown of it. */
static void
compose_finish(struct input_method_relay *relay, const char *text)
{
	struct wlr_text_input_v3 *input = relay->compose.text_input->input;

	if (!string_null_or_empty(text)) {
		wlr_text_input_v3_send_commit_string(input, text);
	}
	/* "done" without a preedit string clears the previous one */
	wlr_text_input_v3_send_done(input);
	compose_reset(relay);
}

/* The character which stands for a dead key while the next one is awaited */
static uint32_t
dead_key_to_utf32(xkb_keysym_t sym)
{
	static const struct {
		xkb_keysym_t sym;
		uint32_t codepoint;
	} dead_keys[] = {
		{ XKB_KEY_dead_grave, 0x60 },
		{ XKB_KEY_dead_acute, 0xb4 },
		{ XKB_KEY_dead_circumflex, 0x5e },
		{ XKB_KEY_dead_tilde, 0x7e },
		{ XKB_KEY_dead_macron, 0xaf },
		{ XKB_KEY_dead_breve, 0x2d8 },
		{ XKB_KEY_dead_abovedot, 0x2d9 },
		{ XKB_KEY_dead_diaeresis, 0xa8 },
		{ XKB_KEY_dead_abovering, 0x2da },
		{ XKB_KEY_dead_doubleacute, 0x2dd },
		{ XKB_KEY_dead_caron, 0x2c7 },
		{ XKB_KEY_dead_cedilla, 0xb8 },
		{ XKB_KEY_dead_ogonek, 0x2db },
		{ XKB_KEY_dead_iota, 0x37a },
		{ XKB_KEY_dead_stroke, 0x2f },
		{ XKB_KEY_dead_belowdot, 0x2e },
		{ XKB_KEY_dead_hook, 0x2c0 },
		{ XKB_KEY_dead_horn, 0x31b },
		{ XKB_KEY_dead_greek, 0xb5 },
		{ XKB_KEY_dead_currency, 0xa4 },
	};
	for (size_t i = 0; i < ARRAY_SIZE(dead_keys); i++) {
		if (dead_keys[i].sym == sym) {
			return dead_keys[i].codepoint;
		}
	}
	return 0;
}

static bool
is_dead_key(xkb_keysym_t sym)
{
	return sym >= XKB_KEY_dead_grave && sym <= XKB_KEY_dead_greek;
}

static void
compose_show(struct input_method_relay *relay, xkb_keysym_t sym)
{
	char utf8[8] = { 0 };
	uint32_t codepoint = dead_key_to_utf32(sym);
	xkb_keysym_to_utf8(codepoint ? xkb_utf32_to_keysym(codepoint) : sym,
		utf8, sizeof(utf8));

	size_t len = strlen(relay->compose.text);
	if (len + strlen(utf8) < sizeof(relay->compose.text)) {
		strcpy(relay->compose.text + len, utf8);
		len += strlen(utf8);
	}

	struct wlr_text_input_v3 *input = relay->compose.text_input->input;
	uint32_t purpose = input->current.content_type.purpose;
	if (purpose != TEXT_INPUT_PURPOSE_PASSWORD
			&& purpose != TEXT_INPUT_PURPOSE_PIN) {
		wlr_text_input_v3_send_preedit_string(input,
			relay->compose.text, len, len);
	}
	wlr_text_input_v3_send_done(input);
}

bool
input_method_compose_key(struct keyboard *keyboard,
		struct wlr_keyboard_key_event *event)
{
	struct input_method_relay *relay = keyboard->base.seat->input_method_relay;
	struct wlr_keyboard *wlr_keyboard = keyboard->wlr_keyboard;

	if (!relay->compose.state
			|| event->state != WL_KEYBOARD_KEY_STATE_PRESSED) {
		return false;
	}

	/*
	 * An input-method which grabs the keyboard composes by itself, and the
	 * keys it sends back are final. One without a grab (an on-screen
	 * keyboard) does not see the keys.
	 */
	struct text_input *text_input = get_enabled_text_input(relay);
	if (!text_input || (relay->input_method
			&& (relay->input_method->keyboard_grab
				|| is_keyboard_emulated_by_input_method(
					wlr_keyboard, relay->input_method)))) {
		compose_reset(relay);
		return false;
	}
	if (relay->compose.text_input != text_input) {
		compose_reset(relay);
	}

	if (wlr_keyboard_get_modifiers(wlr_keyboard)
			& (WLR_MODIFIER_CTRL | WLR_MODIFIER_ALT | WLR_MODIFIER_LOGO)) {
		return false;
	}

	xkb_keysym_t sym = xkb_state_key_get_one_sym(
		wlr_keyboard->xkb_state, event->keycode + 8);
	bool composing = relay->compose.text_input;

	if (composing && (sym == XKB_KEY_BackSpace || sym == XKB_KEY_Escape)) {
		compose_finish(relay, NULL);
		return true;
	}

	if (xkb_compose_state_feed(relay->compose.state, sym)
			== XKB_COMPOSE_FEED_IGNORED) {
		/* Modifiers */
		return false;
	}

	char utf8[sizeof(relay->compose.text)];
	switch (xkb_compose_state_get_status(relay->compose.state)) {
	case XKB_COMPOSE_COMPOSING:
		if (!composing) {
			relay->compose.text_input = text_input;
			relay->compose.dead = is_dead_key(sym);
		}
		compose_show(relay, sym);
		return true;
	case XKB_COMPOSE_COMPOSED:
		if (!composing) {
			/* One key is no sequence */
			compose_reset(relay);
			return false;
		}
		xkb_compose_state_get_utf8(relay->compose.state, utf8, sizeof(utf8));
		compose_finish(relay, utf8);
		return true;
	case XKB_COMPOSE_CANCELLED:
		if (!relay->compose.dead) {
			/* An unknown sequence of the Compose key types nothing */
			compose_finish(relay, NULL);
			return true;
		}
		/* An accent with a letter that takes none: type both */
		memcpy(utf8, relay->compose.text, sizeof(utf8));
		compose_finish(relay, utf8);
		return false;
	case XKB_COMPOSE_NOTHING:
		break;
	}
	return false;
}

/*
 * Updates active text-input and activates/deactivates the input-method if the
 * value is changed.
 */
static void
update_active_text_input(struct input_method_relay *relay)
{
	struct text_input *active_text_input = get_active_text_input(relay);

	if (relay->input_method && relay->active_text_input
			!= active_text_input) {
		if (active_text_input) {
			wlr_input_method_v2_send_activate(relay->input_method);
		} else {
			wlr_input_method_v2_send_deactivate(relay->input_method);
		}
		wlr_input_method_v2_send_done(relay->input_method);
	}

	relay->active_text_input = active_text_input;
}

/*
 * Updates focused surface of text-inputs and sends enter/leave events to
 * the text-inputs whose focused surface is changed.
 * Text-inputs whose client is the same as the relay's focused surface also
 * have that focused surface. Clients can then send enable request on a
 * text-input which has the focused surface to make the text-input active and
 * start communicating with input-method or, without one, with the compositor's
 * own compose sequences.
 */
static void
update_text_inputs_focused_surface(struct input_method_relay *relay)
{
	struct text_input *text_input;
	wl_list_for_each(text_input, &relay->text_inputs, link) {
		struct wlr_text_input_v3 *input = text_input->input;

		struct wlr_surface *new_focused_surface;
		if ((relay->input_method || relay->compose.state)
				&& relay->focused_surface
				&& SAME_CLIENT(input, relay->focused_surface)) {
			new_focused_surface = relay->focused_surface;
		} else {
			new_focused_surface = NULL;
		}

		if (input->focused_surface == new_focused_surface) {
			continue;
		}
		if (input->focused_surface) {
			wlr_text_input_v3_send_leave(input);
		}
		if (new_focused_surface) {
			wlr_text_input_v3_send_enter(input, new_focused_surface);
		}
	}
}

static void
update_popup_position(struct input_method_popup *popup)
{
	struct input_method_relay *relay = popup->relay;
	struct text_input *text_input = relay->active_text_input;

	if (!text_input || !relay->focused_surface
			|| !popup->popup_surface->surface->mapped) {
		return;
	}

	struct wlr_box cursor_rect;
	struct wlr_xdg_surface *xdg_surface =
		wlr_xdg_surface_try_from_wlr_surface(relay->focused_surface);
	struct wlr_layer_surface_v1 *layer_surface =
		wlr_layer_surface_v1_try_from_wlr_surface(relay->focused_surface);

	if ((text_input->input->current.features
			& WLR_TEXT_INPUT_V3_FEATURE_CURSOR_RECTANGLE)
			&& (xdg_surface || layer_surface)) {
		cursor_rect = text_input->input->current.cursor_rectangle;

		/*
		 * wlr_surface->data is:
		 * - for XDG surfaces: view->content_tree
		 * - for layer surfaces: lab_layer_surface->scene_layer_surface->tree
		 * - for layer popups: lab_layer_popup->scene_tree
		 */
		struct wlr_scene_tree *tree = relay->focused_surface->data;
		int lx, ly;
		wlr_scene_node_coords(&tree->node, &lx, &ly);
		cursor_rect.x += lx;
		cursor_rect.y += ly;

		if (xdg_surface) {
			/* Take into account invisible xdg-shell CSD borders */
			cursor_rect.x -= xdg_surface->geometry.x;
			cursor_rect.y -= xdg_surface->geometry.y;
		}
	} else {
		cursor_rect = (struct wlr_box){0};
	}

	struct output *output =
		output_nearest_to(cursor_rect.x, cursor_rect.y);
	if (!output_is_usable(output)) {
		wlr_log(WLR_ERROR,
			"Cannot position IME popup (unusable output)");
		return;
	}
	struct wlr_box output_box;
	wlr_output_layout_get_box(
		server.output_layout, output->wlr_output, &output_box);

	/* Use xdg-positioner utilities to position popup */
	struct wlr_xdg_positioner_rules rules = {
		.anchor_rect = cursor_rect,
		.anchor = XDG_POSITIONER_ANCHOR_BOTTOM_LEFT,
		.gravity = XDG_POSITIONER_GRAVITY_BOTTOM_RIGHT,
		.constraint_adjustment =
			XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_FLIP_Y
			| XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_X,
		.size = {
			.width = popup->popup_surface->surface->current.width,
			.height = popup->popup_surface->surface->current.height,
		},
	};

	struct wlr_box popup_box;
	wlr_xdg_positioner_rules_get_geometry(&rules, &popup_box);
	wlr_xdg_positioner_rules_unconstrain_box(&rules, &output_box, &popup_box);

	wlr_scene_node_set_position(
		&popup->tree->node, popup_box.x, popup_box.y);
	/* Make sure IME popups are always on top, above layer-shell surfaces */
	wlr_scene_node_raise_to_top(&relay->popup_tree->node);

	wlr_input_popup_surface_v2_send_text_input_rectangle(
		popup->popup_surface, &(struct wlr_box){
			.x = cursor_rect.x - popup_box.x,
			.y = cursor_rect.y - popup_box.y,
			.width = cursor_rect.width,
			.height = cursor_rect.height,
		});
}

static void
update_popups_position(struct input_method_relay *relay)
{
	struct input_method_popup *popup;
	wl_list_for_each(popup, &relay->popups, link) {
		update_popup_position(popup);
	}
}

static void
handle_input_method_commit(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay =
		wl_container_of(listener, relay, input_method_commit);
	struct wlr_input_method_v2 *input_method = relay->input_method;

	struct text_input *text_input = relay->active_text_input;
	if (!text_input) {
		return;
	}

	if (input_method->current.preedit.text) {
		wlr_text_input_v3_send_preedit_string(
			text_input->input,
			input_method->current.preedit.text,
			input_method->current.preedit.cursor_begin,
			input_method->current.preedit.cursor_end);
	}
	if (input_method->current.commit_text) {
		wlr_text_input_v3_send_commit_string(
			text_input->input,
			input_method->current.commit_text);
	}
	if (input_method->current.delete.before_length
			|| input_method->current.delete.after_length) {
		wlr_text_input_v3_send_delete_surrounding_text(
			text_input->input,
			input_method->current.delete.before_length,
			input_method->current.delete.after_length);
	}
	wlr_text_input_v3_send_done(text_input->input);
}

static void
handle_keyboard_grab_destroy(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay =
		wl_container_of(listener, relay, keyboard_grab_destroy);
	struct wlr_input_method_keyboard_grab_v2 *keyboard_grab =
		relay->input_method->keyboard_grab;
	assert(keyboard_grab);

	wl_list_remove(&relay->keyboard_grab_destroy.link);

	if (keyboard_grab->keyboard) {
		/* Send modifier state to original client */
		wlr_seat_keyboard_notify_modifiers(
			keyboard_grab->input_method->seat,
			&keyboard_grab->keyboard->modifiers);
	}
}

static void
handle_input_method_grab_keyboard(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay = wl_container_of(listener, relay,
		input_method_grab_keyboard);
	struct wlr_input_method_keyboard_grab_v2 *keyboard_grab = data;

	struct wlr_keyboard *active_keyboard =
		wlr_seat_get_keyboard(relay->seat->wlr_seat);

	if (!is_keyboard_emulated_by_input_method(
			active_keyboard, relay->input_method)) {
		/* Send modifier state to grab */
		wlr_input_method_keyboard_grab_v2_set_keyboard(
			keyboard_grab, active_keyboard);
	}

	relay->keyboard_grab_destroy.notify = handle_keyboard_grab_destroy;
	wl_signal_add(&keyboard_grab->events.destroy,
		&relay->keyboard_grab_destroy);
}

static void
handle_input_method_destroy(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay =
		wl_container_of(listener, relay, input_method_destroy);
	wl_list_remove(&relay->input_method_commit.link);
	wl_list_remove(&relay->input_method_grab_keyboard.link);
	wl_list_remove(&relay->input_method_new_popup_surface.link);
	wl_list_remove(&relay->input_method_destroy.link);
	relay->input_method = NULL;

	update_text_inputs_focused_surface(relay);
	update_active_text_input(relay);
}

static void
handle_popup_surface_destroy(struct wl_listener *listener, void *data)
{
	struct input_method_popup *popup =
		wl_container_of(listener, popup, destroy);
	wlr_scene_node_destroy(&popup->tree->node);
	wl_list_remove(&popup->destroy.link);
	wl_list_remove(&popup->commit.link);
	wl_list_remove(&popup->link);
	free(popup);
}

static void
handle_popup_surface_commit(struct wl_listener *listener, void *data)
{
	struct input_method_popup *popup =
		wl_container_of(listener, popup, commit);
	update_popup_position(popup);
}

static void
handle_input_method_new_popup_surface(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay = wl_container_of(listener, relay,
		input_method_new_popup_surface);

	struct input_method_popup *popup = znew(*popup);
	popup->popup_surface = data;
	popup->relay = relay;

	popup->destroy.notify = handle_popup_surface_destroy;
	wl_signal_add(&popup->popup_surface->events.destroy, &popup->destroy);

	popup->commit.notify = handle_popup_surface_commit;
	wl_signal_add(&popup->popup_surface->surface->events.commit,
		&popup->commit);

	popup->tree = wlr_scene_subsurface_tree_create(
		relay->popup_tree, popup->popup_surface->surface);
	die_if_null(popup->tree);

	node_descriptor_create(&popup->tree->node, LAB_NODE_IME_POPUP,
		/*view*/ NULL, /*data*/ NULL);

	wl_list_insert(&relay->popups, &popup->link);

	update_popup_position(popup);
}

/* Conveys state from active text-input to input-method */
static void
send_state_to_input_method(struct input_method_relay *relay)
{
	assert(relay->active_text_input && relay->input_method);

	struct wlr_input_method_v2 *input_method = relay->input_method;
	struct wlr_text_input_v3 *input = relay->active_text_input->input;

	/* TODO: only send each of those if they were modified */
	if (input->active_features
			& WLR_TEXT_INPUT_V3_FEATURE_SURROUNDING_TEXT) {
		wlr_input_method_v2_send_surrounding_text(input_method,
			input->current.surrounding.text,
			input->current.surrounding.cursor,
			input->current.surrounding.anchor);
	}
	wlr_input_method_v2_send_text_change_cause(input_method,
		input->current.text_change_cause);
	if (input->active_features & WLR_TEXT_INPUT_V3_FEATURE_CONTENT_TYPE) {
		wlr_input_method_v2_send_content_type(input_method,
			input->current.content_type.hint,
			input->current.content_type.purpose);
	}
	wlr_input_method_v2_send_done(input_method);
}

static void
handle_new_input_method(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay =
		wl_container_of(listener, relay, new_input_method);
	struct wlr_input_method_v2 *input_method = data;
	if (relay->seat->wlr_seat != input_method->seat) {
		return;
	}

	if (relay->input_method) {
		wlr_log(WLR_INFO,
			"Attempted to connect second input method to a seat");
		wlr_input_method_v2_send_unavailable(input_method);
		return;
	}

	relay->input_method = input_method;

	relay->input_method_commit.notify = handle_input_method_commit;
	wl_signal_add(&relay->input_method->events.commit,
		&relay->input_method_commit);

	relay->input_method_grab_keyboard.notify =
		handle_input_method_grab_keyboard;
	wl_signal_add(&relay->input_method->events.grab_keyboard,
		&relay->input_method_grab_keyboard);

	relay->input_method_destroy.notify = handle_input_method_destroy;
	wl_signal_add(&relay->input_method->events.destroy,
		&relay->input_method_destroy);

	relay->input_method_new_popup_surface.notify =
		handle_input_method_new_popup_surface;
	wl_signal_add(&relay->input_method->events.new_popup_surface,
		&relay->input_method_new_popup_surface);

	if (relay->compose.text_input) {
		compose_finish(relay, NULL);
	}
	update_text_inputs_focused_surface(relay);
	update_active_text_input(relay);
	if (relay->active_text_input) {
		/* It was enabled before there was an input-method */
		send_state_to_input_method(relay);
	}
}

static void
handle_text_input_enable(struct wl_listener *listener, void *data)
{
	struct text_input *text_input =
		wl_container_of(listener, text_input, enable);
	struct input_method_relay *relay = text_input->relay;

	update_active_text_input(relay);
	if (relay->active_text_input == text_input) {
		update_popups_position(relay);
		send_state_to_input_method(relay);
	}
}

static void
handle_text_input_disable(struct wl_listener *listener, void *data)
{
	struct text_input *text_input =
		wl_container_of(listener, text_input, disable);
	/*
	 * When the focus is moved between surfaces from different clients and
	 * then the old client sends "disable" event, the relay ignores it and
	 * doesn't deactivate the input-method.
	 */
	if (text_input->relay->compose.text_input == text_input) {
		compose_reset(text_input->relay);
	}
	update_active_text_input(text_input->relay);
}

static void
handle_text_input_commit(struct wl_listener *listener, void *data)
{
	struct text_input *text_input =
		wl_container_of(listener, text_input, commit);
	struct input_method_relay *relay = text_input->relay;

	if (relay->active_text_input == text_input) {
		update_popups_position(relay);
		send_state_to_input_method(relay);
	}
}

static void
handle_text_input_destroy(struct wl_listener *listener, void *data)
{
	struct text_input *text_input =
		wl_container_of(listener, text_input, destroy);
	wl_list_remove(&text_input->enable.link);
	wl_list_remove(&text_input->disable.link);
	wl_list_remove(&text_input->commit.link);
	wl_list_remove(&text_input->destroy.link);
	wl_list_remove(&text_input->link);
	if (text_input->relay->compose.text_input == text_input) {
		compose_reset(text_input->relay);
	}
	update_active_text_input(text_input->relay);
	free(text_input);
}

static void
handle_new_text_input(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay =
		wl_container_of(listener, relay, new_text_input);
	struct wlr_text_input_v3 *wlr_text_input = data;
	if (relay->seat->wlr_seat != wlr_text_input->seat) {
		return;
	}

	struct text_input *text_input = znew(*text_input);
	text_input->input = wlr_text_input;
	text_input->relay = relay;
	wl_list_insert(&relay->text_inputs, &text_input->link);

	text_input->enable.notify = handle_text_input_enable;
	wl_signal_add(&text_input->input->events.enable, &text_input->enable);

	text_input->disable.notify = handle_text_input_disable;
	wl_signal_add(&text_input->input->events.disable, &text_input->disable);

	text_input->commit.notify = handle_text_input_commit;
	wl_signal_add(&text_input->input->events.commit, &text_input->commit);

	text_input->destroy.notify = handle_text_input_destroy;
	wl_signal_add(&text_input->input->events.destroy, &text_input->destroy);

	update_text_inputs_focused_surface(relay);
}

/*
 * Usually this function is not called because the client destroys the surface
 * role (like xdg_toplevel) first and input_method_relay_set_focus() is called
 * before wl_surface is destroyed.
 */
static void
handle_focused_surface_destroy(struct wl_listener *listener, void *data)
{
	struct input_method_relay *relay =
		wl_container_of(listener, relay, focused_surface_destroy);
	assert(relay->focused_surface == data);

	input_method_relay_set_focus(relay, NULL);
}

struct input_method_relay *
input_method_relay_create(struct seat *seat)
{
	struct input_method_relay *relay = znew(*relay);
	relay->seat = seat;
	wl_list_init(&relay->text_inputs);
	wl_list_init(&relay->popups);
	relay->popup_tree = lab_wlr_scene_tree_create(&server.scene->tree);
	relay->compose.state = create_compose_state();

	relay->new_text_input.notify = handle_new_text_input;
	wl_signal_add(&server.text_input_manager->events.new_text_input,
		&relay->new_text_input);

	relay->new_input_method.notify = handle_new_input_method;
	wl_signal_add(&server.input_method_manager->events.new_input_method,
		&relay->new_input_method);

	relay->focused_surface_destroy.notify = handle_focused_surface_destroy;

	return relay;
}

void
input_method_relay_finish(struct input_method_relay *relay)
{
	wl_list_remove(&relay->new_text_input.link);
	wl_list_remove(&relay->new_input_method.link);
	xkb_compose_state_unref(relay->compose.state);
	free(relay);
}

void
input_method_relay_set_focus(struct input_method_relay *relay,
		struct wlr_surface *surface)
{
	if (relay->focused_surface == surface) {
		wlr_log(WLR_INFO, "The surface is already focused");
		return;
	}

	if (relay->focused_surface) {
		wl_list_remove(&relay->focused_surface_destroy.link);
	}
	relay->focused_surface = surface;
	compose_reset(relay);
	if (surface) {
		wl_signal_add(&surface->events.destroy,
			&relay->focused_surface_destroy);
	}

	update_text_inputs_focused_surface(relay);
	update_active_text_input(relay);
}
