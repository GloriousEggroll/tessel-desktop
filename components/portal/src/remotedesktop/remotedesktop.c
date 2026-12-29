#define _GNU_SOURCE
#include "remotedesktop.h"

#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/mman.h>
#include <xkbcommon/xkbcommon.h>

#include "screencast.h"
#include "xdpw.h"
#include "logger.h"
#include "virtual-keyboard-unstable-v1-client-protocol.h"
#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"

#define VIRTUAL_POINTER_VERSION 2
#define VIRTUAL_KEYBOARD_VERSION 1
#define SEAT_VERSION 5

// match mutter, which scales continuous scroll deltas by its axis step distance
#define AXIS_CONTINUOUS_STEP 10.0
// libinput reports 15 degrees per wheel detent
#define AXIS_DISCRETE_STEP 15.0
// sub-pixel precision for absolute pointer motion
#define ABSOLUTE_MOTION_SCALE 256

static const char object_path[] = "/org/freedesktop/portal/desktop";
static const char interface_name[] = "org.freedesktop.impl.portal.RemoteDesktop";

static uint32_t timestamp_ms(void) {
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint32_t)(ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
}

static struct xdpw_session *find_session(struct xdpw_state *state, const char *session_handle) {
	struct xdpw_session *sess;
	wl_list_for_each(sess, &state->xdpw_sessions, link) {
		if (strcmp(sess->session_handle, session_handle) == 0) {
			return sess;
		}
	}
	return NULL;
}

static void array_add_u32(struct wl_array *array, uint32_t value) {
	uint32_t *entry;
	wl_array_for_each(entry, array) {
		if (*entry == value) {
			return;
		}
	}
	entry = wl_array_add(array, sizeof(*entry));
	if (entry) {
		*entry = value;
	}
}

static void array_remove_u32(struct wl_array *array, uint32_t value) {
	uint32_t *entry;
	wl_array_for_each(entry, array) {
		if (*entry == value) {
			uint32_t *last = (uint32_t *)((char *)array->data + array->size) - 1;
			*entry = *last;
			array->size -= sizeof(*entry);
			return;
		}
	}
}

/*
 * seat keymap
 */

static bool set_keymap_string(struct xdpw_remotedesktop_context *ctx, const char *string) {
	struct xkb_keymap *keymap = xkb_keymap_new_from_string(ctx->xkb_context, string,
		XKB_KEYMAP_FORMAT_TEXT_V1, XKB_KEYMAP_COMPILE_NO_FLAGS);
	if (!keymap) {
		logprint(ERROR, "remotedesktop: failed to compile keymap");
		return false;
	}
	char *keymap_string = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
	if (!keymap_string) {
		logprint(ERROR, "remotedesktop: failed to serialize keymap");
		xkb_keymap_unref(keymap);
		return false;
	}

	xkb_keymap_unref(ctx->keymap);
	free(ctx->keymap_string);
	ctx->keymap = keymap;
	ctx->keymap_string = keymap_string;
	ctx->keymap_size = strlen(keymap_string) + 1;
	return true;
}

static bool ensure_keymap(struct xdpw_remotedesktop_context *ctx) {
	if (ctx->keymap) {
		return true;
	}

	logprint(INFO, "remotedesktop: no seat keymap received, using the default keymap");
	struct xkb_keymap *keymap = xkb_keymap_new_from_names(ctx->xkb_context, NULL,
		XKB_KEYMAP_COMPILE_NO_FLAGS);
	if (!keymap) {
		logprint(ERROR, "remotedesktop: failed to compile the default keymap");
		return false;
	}
	char *keymap_string = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
	xkb_keymap_unref(keymap);
	if (!keymap_string) {
		return false;
	}
	bool ret = set_keymap_string(ctx, keymap_string);
	free(keymap_string);
	return ret;
}

static void keyboard_handle_keymap(void *data, struct wl_keyboard *keyboard,
		uint32_t format, int32_t fd, uint32_t size) {
	struct xdpw_remotedesktop_context *ctx = data;

	if (format != WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1) {
		logprint(WARN, "remotedesktop: unsupported seat keymap format %u", format);
		close(fd);
		return;
	}

	char *map = mmap(NULL, size, PROT_READ, MAP_PRIVATE, fd, 0);
	close(fd);
	if (map == MAP_FAILED) {
		logprint(ERROR, "remotedesktop: failed to map seat keymap: %s", strerror(errno));
		return;
	}
	char *string = strndup(map, size);
	munmap(map, size);
	if (!string) {
		return;
	}

	if (set_keymap_string(ctx, string)) {
		logprint(DEBUG, "remotedesktop: received seat keymap");
	}
	free(string);
}

static void keyboard_handle_enter(void *data, struct wl_keyboard *keyboard,
		uint32_t serial, struct wl_surface *surface, struct wl_array *keys) {
}

static void keyboard_handle_leave(void *data, struct wl_keyboard *keyboard,
		uint32_t serial, struct wl_surface *surface) {
}

static void keyboard_handle_key(void *data, struct wl_keyboard *keyboard,
		uint32_t serial, uint32_t time, uint32_t key, uint32_t state) {
}

static void keyboard_handle_modifiers(void *data, struct wl_keyboard *keyboard,
		uint32_t serial, uint32_t mods_depressed, uint32_t mods_latched,
		uint32_t mods_locked, uint32_t group) {
}

static void keyboard_handle_repeat_info(void *data, struct wl_keyboard *keyboard,
		int32_t rate, int32_t delay) {
}

static const struct wl_keyboard_listener keyboard_listener = {
	.keymap = keyboard_handle_keymap,
	.enter = keyboard_handle_enter,
	.leave = keyboard_handle_leave,
	.key = keyboard_handle_key,
	.modifiers = keyboard_handle_modifiers,
	.repeat_info = keyboard_handle_repeat_info,
};

static void seat_handle_capabilities(void *data, struct wl_seat *seat, uint32_t caps) {
	struct xdpw_remotedesktop_context *ctx = data;

	bool has_keyboard = caps & WL_SEAT_CAPABILITY_KEYBOARD;
	if (has_keyboard && !ctx->keyboard) {
		ctx->keyboard = wl_seat_get_keyboard(seat);
		wl_keyboard_add_listener(ctx->keyboard, &keyboard_listener, ctx);
	} else if (!has_keyboard && ctx->keyboard) {
		if (wl_keyboard_get_version(ctx->keyboard) >= WL_KEYBOARD_RELEASE_SINCE_VERSION) {
			wl_keyboard_release(ctx->keyboard);
		} else {
			wl_keyboard_destroy(ctx->keyboard);
		}
		ctx->keyboard = NULL;
	}
}

static void seat_handle_name(void *data, struct wl_seat *seat, const char *name) {
}

static const struct wl_seat_listener seat_listener = {
	.capabilities = seat_handle_capabilities,
	.name = seat_handle_name,
};

static void registry_handle_add(void *data, struct wl_registry *reg,
		uint32_t id, const char *interface, uint32_t ver) {
	struct xdpw_remotedesktop_context *ctx = data;

	if (strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name) == 0) {
		uint32_t version = ver < VIRTUAL_POINTER_VERSION ? ver : VIRTUAL_POINTER_VERSION;
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, version);
		ctx->virtual_pointer_manager = wl_registry_bind(reg, id,
			&zwlr_virtual_pointer_manager_v1_interface, version);
	} else if (strcmp(interface, zwp_virtual_keyboard_manager_v1_interface.name) == 0) {
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)",
			interface, VIRTUAL_KEYBOARD_VERSION);
		ctx->virtual_keyboard_manager = wl_registry_bind(reg, id,
			&zwp_virtual_keyboard_manager_v1_interface, VIRTUAL_KEYBOARD_VERSION);
	} else if (strcmp(interface, wl_seat_interface.name) == 0 && !ctx->seat) {
		uint32_t version = ver < SEAT_VERSION ? ver : SEAT_VERSION;
		logprint(DEBUG, "wlroots: |-- registered to interface %s (Version %u)", interface, version);
		ctx->seat = wl_registry_bind(reg, id, &wl_seat_interface, version);
		wl_seat_add_listener(ctx->seat, &seat_listener, ctx);
	}
}

static void registry_handle_remove(void *data, struct wl_registry *reg, uint32_t id) {
}

static const struct wl_registry_listener registry_listener = {
	.global = registry_handle_add,
	.global_remove = registry_handle_remove,
};

/*
 * virtual devices
 */

static void keyboard_send_modifiers(struct xdpw_remotedesktop_session_data *rd) {
	zwp_virtual_keyboard_v1_modifiers(rd->virtual_keyboard,
		xkb_state_serialize_mods(rd->xkb_state, XKB_STATE_MODS_DEPRESSED),
		xkb_state_serialize_mods(rd->xkb_state, XKB_STATE_MODS_LATCHED),
		xkb_state_serialize_mods(rd->xkb_state, XKB_STATE_MODS_LOCKED),
		xkb_state_serialize_layout(rd->xkb_state, XKB_STATE_LAYOUT_EFFECTIVE));
}

static bool keyboard_send_key(struct xdpw_remotedesktop_session_data *rd,
		uint32_t keycode, bool pressed) {
	zwp_virtual_keyboard_v1_key(rd->virtual_keyboard, timestamp_ms(), keycode,
		pressed ? WL_KEYBOARD_KEY_STATE_PRESSED : WL_KEYBOARD_KEY_STATE_RELEASED);
	if (pressed) {
		array_add_u32(&rd->pressed_keys, keycode);
	} else {
		array_remove_u32(&rd->pressed_keys, keycode);
	}
	// xkb keycodes are offset by 8 from evdev keycodes
	return xkb_state_update_key(rd->xkb_state, keycode + 8,
		pressed ? XKB_KEY_DOWN : XKB_KEY_UP) != 0;
}

static bool keymap_find_keysym(struct xkb_keymap *keymap, xkb_layout_index_t layout,
		xkb_keysym_t keysym, xkb_keycode_t *out_keycode, xkb_mod_mask_t *out_mask) {
	bool found = false;
	xkb_keycode_t min = xkb_keymap_min_keycode(keymap);
	xkb_keycode_t max = xkb_keymap_max_keycode(keymap);

	for (xkb_keycode_t keycode = min; keycode <= max; keycode++) {
		xkb_level_index_t levels = xkb_keymap_num_levels_for_key(keymap, keycode, layout);
		for (xkb_level_index_t level = 0; level < levels; level++) {
			const xkb_keysym_t *syms;
			int nsyms = xkb_keymap_key_get_syms_by_level(keymap, keycode, layout, level, &syms);
			if (nsyms != 1 || syms[0] != keysym) {
				continue;
			}

			xkb_mod_mask_t masks[16];
			size_t nmasks = xkb_keymap_key_get_mods_for_level(keymap, keycode, layout,
				level, masks, sizeof(masks) / sizeof(masks[0]));
			if (nmasks == 0) {
				continue;
			}
			// prefer a key that produces the keysym without any modifiers
			for (size_t i = 0; i < nmasks; i++) {
				if (masks[i] == 0) {
					*out_keycode = keycode;
					*out_mask = 0;
					return true;
				}
			}
			if (!found) {
				*out_keycode = keycode;
				*out_mask = masks[0];
				found = true;
			}
		}
	}
	return found;
}

static void keyboard_notify_keysym(struct xdpw_remotedesktop_session_data *rd,
		int32_t keysym, bool pressed) {
	struct xdpw_remotedesktop_keysym_press *press;

	if (!pressed) {
		wl_array_for_each(press, &rd->keysym_presses) {
			if (press->keysym == keysym) {
				uint32_t keycode = press->keycode;
				struct xdpw_remotedesktop_keysym_press *last =
					(struct xdpw_remotedesktop_keysym_press *)
					((char *)rd->keysym_presses.data + rd->keysym_presses.size) - 1;
				*press = *last;
				rd->keysym_presses.size -= sizeof(*press);

				keyboard_send_key(rd, keycode, false);
				// restore the real modifier state after a forced level
				keyboard_send_modifiers(rd);
				return;
			}
		}
		logprint(DEBUG, "remotedesktop: release of unpressed keysym 0x%x ignored", keysym);
		return;
	}

	xkb_layout_index_t layout =
		xkb_state_serialize_layout(rd->xkb_state, XKB_STATE_LAYOUT_EFFECTIVE);
	xkb_keycode_t xkb_keycode;
	xkb_mod_mask_t mask;
	if (!keymap_find_keysym(rd->keymap, layout, keysym, &xkb_keycode, &mask)) {
		logprint(WARN, "remotedesktop: keysym 0x%x is not in the keymap", keysym);
		return;
	}
	uint32_t keycode = xkb_keycode - 8;

	press = wl_array_add(&rd->keysym_presses, sizeof(*press));
	if (!press) {
		return;
	}
	press->keysym = keysym;
	press->keycode = keycode;

	if (mask != 0) {
		// select the shift level that produces the keysym, ignoring locks
		zwp_virtual_keyboard_v1_modifiers(rd->virtual_keyboard, mask, 0, 0, layout);
		keyboard_send_key(rd, keycode, true);
	} else if (keyboard_send_key(rd, keycode, true)) {
		keyboard_send_modifiers(rd);
	}
}

static void pointer_release_buttons(struct xdpw_remotedesktop_session_data *rd) {
	uint32_t *button;
	wl_array_for_each(button, &rd->pressed_buttons) {
		zwlr_virtual_pointer_v1_button(rd->virtual_pointer, timestamp_ms(), *button,
			WL_POINTER_BUTTON_STATE_RELEASED);
		zwlr_virtual_pointer_v1_frame(rd->virtual_pointer);
	}
	rd->pressed_buttons.size = 0;
}

static void keyboard_release_keys(struct xdpw_remotedesktop_session_data *rd) {
	while (rd->pressed_keys.size > 0) {
		uint32_t keycode = ((uint32_t *)rd->pressed_keys.data)[0];
		keyboard_send_key(rd, keycode, false);
	}
	rd->keysym_presses.size = 0;
	keyboard_send_modifiers(rd);
}

static struct wl_output *session_output(struct xdpw_session *sess) {
	struct xdpw_screencast_instance *cast = sess->screencast_data.screencast_instance;
	if (cast && cast->target && cast->target->output) {
		return cast->target->output->output;
	}
	return NULL;
}

static bool create_virtual_devices(struct xdpw_state *state, struct xdpw_session *sess) {
	struct xdpw_remotedesktop_context *ctx = &state->remotedesktop;
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;

	if ((rd->devices & POINTER) && !rd->virtual_pointer) {
		struct wl_output *output = session_output(sess);
		if (output && zwlr_virtual_pointer_manager_v1_get_version(ctx->virtual_pointer_manager) >=
				ZWLR_VIRTUAL_POINTER_MANAGER_V1_CREATE_VIRTUAL_POINTER_WITH_OUTPUT_SINCE_VERSION) {
			rd->virtual_pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer_with_output(
				ctx->virtual_pointer_manager, ctx->seat, output);
		} else {
			rd->virtual_pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
				ctx->virtual_pointer_manager, ctx->seat);
		}
		if (!rd->virtual_pointer) {
			logprint(ERROR, "remotedesktop: failed to create virtual pointer");
			return false;
		}
	}

	if ((rd->devices & KEYBOARD) && !rd->virtual_keyboard) {
		if (!ctx->seat) {
			logprint(ERROR, "remotedesktop: no seat available for the virtual keyboard");
			return false;
		}
		if (!ensure_keymap(ctx)) {
			return false;
		}

		int fd = memfd_create("xdpw-keymap", MFD_CLOEXEC);
		if (fd < 0) {
			logprint(ERROR, "remotedesktop: memfd_create failed: %s", strerror(errno));
			return false;
		}
		size_t written = 0;
		while (written < ctx->keymap_size) {
			ssize_t n = write(fd, ctx->keymap_string + written, ctx->keymap_size - written);
			if (n < 0) {
				if (errno == EINTR) {
					continue;
				}
				logprint(ERROR, "remotedesktop: failed to write keymap: %s", strerror(errno));
				close(fd);
				return false;
			}
			written += n;
		}

		rd->virtual_keyboard = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(
			ctx->virtual_keyboard_manager, ctx->seat);
		zwp_virtual_keyboard_v1_keymap(rd->virtual_keyboard,
			WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, ctx->keymap_size);
		close(fd);

		rd->keymap = xkb_keymap_ref(ctx->keymap);
		rd->xkb_state = xkb_state_new(rd->keymap);
		if (!rd->xkb_state) {
			logprint(ERROR, "remotedesktop: failed to create keyboard state");
			return false;
		}
	}

	wl_display_flush(state->wl_display);
	return true;
}

void xdpw_remotedesktop_session_init(struct xdpw_session *sess) {
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;
	wl_array_init(&rd->pressed_keys);
	wl_array_init(&rd->pressed_buttons);
	wl_array_init(&rd->keysym_presses);
}

void xdpw_remotedesktop_session_finish(struct xdpw_session *sess) {
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;

	if (rd->virtual_keyboard) {
		if (rd->xkb_state) {
			keyboard_release_keys(rd);
		}
		zwp_virtual_keyboard_v1_destroy(rd->virtual_keyboard);
		rd->virtual_keyboard = NULL;
	}
	if (rd->virtual_pointer) {
		pointer_release_buttons(rd);
		zwlr_virtual_pointer_v1_destroy(rd->virtual_pointer);
		rd->virtual_pointer = NULL;
	}
	xkb_state_unref(rd->xkb_state);
	rd->xkb_state = NULL;
	xkb_keymap_unref(rd->keymap);
	rd->keymap = NULL;
	free(rd->restore_output_name);
	rd->restore_output_name = NULL;
	rd->restore_workspace = false;
	wl_array_release(&rd->pressed_keys);
	wl_array_release(&rd->pressed_buttons);
	wl_array_release(&rd->keysym_presses);
}

/*
 * dbus
 */

static int reply_response(sd_bus_message *msg, uint32_t response) {
	sd_bus_message *reply = NULL;
	int ret = sd_bus_message_new_method_return(msg, &reply);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_append(reply, "ua{sv}", response, 0);
	if (ret < 0) {
		sd_bus_message_unref(reply);
		return ret;
	}
	ret = sd_bus_send(NULL, reply, NULL);
	sd_bus_message_unref(reply);
	return ret;
}

static int skip_options(sd_bus_message *msg) {
	return sd_bus_message_skip(msg, "a{sv}");
}

static int method_remotedesktop_create_session(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	int ret = 0;

	logprint(INFO, "dbus: remote desktop create session method invoked");

	char *request_handle, *session_handle, *app_id;
	ret = sd_bus_message_read(msg, "oos", &request_handle, &session_handle, &app_id);
	if (ret < 0) {
		return ret;
	}
	ret = skip_options(msg);
	if (ret < 0) {
		return ret;
	}

	logprint(INFO, "dbus: request_handle: %s", request_handle);
	logprint(INFO, "dbus: session_handle: %s", session_handle);
	logprint(INFO, "dbus: app_id: %s", app_id);

	struct xdpw_request *req =
		xdpw_request_create(sd_bus_message_get_bus(msg), request_handle);
	if (req == NULL) {
		return -ENOMEM;
	}

	struct xdpw_session *sess =
		xdpw_session_create(state, sd_bus_message_get_bus(msg), strdup(session_handle));
	if (sess == NULL) {
		xdpw_request_destroy(req);
		return -ENOMEM;
	}
	sess->remotedesktop_data.is_remotedesktop = true;
	sess->remotedesktop_data.devices = state->remotedesktop_device_types;

	ret = reply_response(msg, PORTAL_RESPONSE_SUCCESS);
	xdpw_request_destroy(req);
	return ret < 0 ? ret : 0;
}

static int read_restore_data(sd_bus_message *msg, struct xdpw_remotedesktop_session_data *rd) {
	int ret;
	char *vendor;
	uint32_t version;

	ret = sd_bus_message_enter_container(msg, 'v', "(suv)");
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_enter_container(msg, 'r', "suv");
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "su", &vendor, &version);
	if (ret < 0) {
		return ret;
	}

	if (strcmp(vendor, "wlroots") != 0 || version != XDP_REMOTE_DATA_VER) {
		logprint(INFO, "dbus: skipping restore_data %s version %u", vendor, version);
		ret = sd_bus_message_skip(msg, "v");
		if (ret < 0) {
			return ret;
		}
	} else {
		ret = sd_bus_message_enter_container(msg, 'v', "a{sv}");
		if (ret < 0) {
			return ret;
		}
		ret = sd_bus_message_enter_container(msg, 'a', "{sv}");
		if (ret < 0) {
			return ret;
		}
		while ((ret = sd_bus_message_enter_container(msg, 'e', "sv")) > 0) {
			char *key;
			ret = sd_bus_message_read(msg, "s", &key);
			if (ret < 0) {
				return ret;
			}
			if (strcmp(key, "output_name") == 0) {
				char *output_name;
				ret = sd_bus_message_read(msg, "v", "s", &output_name);
				if (ret < 0) {
					return ret;
				}
				free(rd->restore_output_name);
				rd->restore_output_name = strdup(output_name);
				logprint(INFO, "dbus: option restore_data.output_name: %s", output_name);
			} else if (strcmp(key, "workspace") == 0) {
				int workspace = 0;
				ret = sd_bus_message_read(msg, "v", "b", &workspace);
				if (ret < 0) {
					return ret;
				}
				rd->restore_workspace = workspace;
				logprint(INFO, "dbus: option restore_data.workspace: %d", workspace);
			} else {
				ret = sd_bus_message_skip(msg, "v");
				if (ret < 0) {
					return ret;
				}
			}
			ret = sd_bus_message_exit_container(msg);
			if (ret < 0) {
				return ret;
			}
		}
		if (ret < 0) {
			return ret;
		}
		ret = sd_bus_message_exit_container(msg); // array
		if (ret < 0) {
			return ret;
		}
		ret = sd_bus_message_exit_container(msg); // variant
		if (ret < 0) {
			return ret;
		}
	}

	ret = sd_bus_message_exit_container(msg); // struct
	if (ret < 0) {
		return ret;
	}
	return sd_bus_message_exit_container(msg); // variant
}

static int method_remotedesktop_select_devices(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	int ret = 0;

	logprint(INFO, "dbus: remote desktop select devices method invoked");

	char *request_handle, *session_handle, *app_id;
	ret = sd_bus_message_read(msg, "oos", &request_handle, &session_handle, &app_id);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = find_session(state, session_handle);
	if (!sess || !sess->remotedesktop_data.is_remotedesktop) {
		logprint(WARN, "dbus: select devices: no matching session %s found", session_handle);
		ret = skip_options(msg);
		if (ret < 0) {
			return ret;
		}
		return reply_response(msg, PORTAL_RESPONSE_CANCELLED);
	}
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;

	ret = sd_bus_message_enter_container(msg, 'a', "{sv}");
	if (ret < 0) {
		return ret;
	}
	while ((ret = sd_bus_message_enter_container(msg, 'e', "sv")) > 0) {
		char *key;
		ret = sd_bus_message_read(msg, "s", &key);
		if (ret < 0) {
			return ret;
		}

		if (strcmp(key, "types") == 0) {
			uint32_t types;
			ret = sd_bus_message_read(msg, "v", "u", &types);
			if (ret < 0) {
				return ret;
			}
			rd->devices = types & state->remotedesktop_device_types;
			logprint(INFO, "dbus: option types: %x (using %x)", types, rd->devices);
		} else if (strcmp(key, "persist_mode") == 0) {
			ret = sd_bus_message_read(msg, "v", "u", &rd->persist_mode);
			if (ret < 0) {
				return ret;
			}
			logprint(INFO, "dbus: option persist_mode: %u", rd->persist_mode);
		} else if (strcmp(key, "restore_data") == 0) {
			ret = read_restore_data(msg, rd);
			if (ret < 0) {
				return ret;
			}
		} else {
			logprint(WARN, "dbus: unknown option %s", key);
			ret = sd_bus_message_skip(msg, "v");
			if (ret < 0) {
				return ret;
			}
		}

		ret = sd_bus_message_exit_container(msg);
		if (ret < 0) {
			return ret;
		}
	}
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_exit_container(msg);
	if (ret < 0) {
		return ret;
	}

	return reply_response(msg, PORTAL_RESPONSE_SUCCESS);
}

static int method_remotedesktop_start(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	int ret = 0;

	logprint(INFO, "dbus: remote desktop start method invoked");

	char *request_handle, *session_handle, *app_id, *parent_window;
	ret = sd_bus_message_read(msg, "ooss", &request_handle, &session_handle, &app_id, &parent_window);
	if (ret < 0) {
		return ret;
	}
	ret = skip_options(msg);
	if (ret < 0) {
		return ret;
	}

	logprint(INFO, "dbus: request_handle: %s", request_handle);
	logprint(INFO, "dbus: session_handle: %s", session_handle);
	logprint(INFO, "dbus: app_id: %s", app_id);

	struct xdpw_session *sess = find_session(state, session_handle);
	if (!sess || !sess->remotedesktop_data.is_remotedesktop) {
		logprint(WARN, "dbus: start: no matching session %s found", session_handle);
		return reply_response(msg, PORTAL_RESPONSE_CANCELLED);
	}
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;

	struct xdpw_screencast_instance *cast = sess->screencast_data.screencast_instance;
	if (cast) {
		ret = xdpw_screencast_start_instance(state, cast);
		if (ret < 0) {
			return ret;
		}
	}

	if (!create_virtual_devices(state, sess)) {
		return reply_response(msg, PORTAL_RESPONSE_CANCELLED);
	}
	rd->started = true;

	logprint(INFO, "remotedesktop: started session with devices %x", rd->devices);

	sd_bus_message *reply = NULL;
	ret = sd_bus_message_new_method_return(msg, &reply);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_append(reply, "u", PORTAL_RESPONSE_SUCCESS);
	if (ret < 0) {
		goto out;
	}
	ret = sd_bus_message_open_container(reply, 'a', "{sv}");
	if (ret < 0) {
		goto out;
	}
	ret = sd_bus_message_append(reply, "{sv}", "devices", "u", rd->devices);
	if (ret < 0) {
		goto out;
	}

	uint32_t persist_mode = PERSIST_NONE;
	if (cast) {
		ret = xdpw_screencast_append_streams(reply, cast);
		if (ret < 0) {
			goto out;
		}
		// persistence follows the screencast policy, which only keeps
		// restored or explicitly allowed (XDPW_PERSIST_MODE) selections
		persist_mode = sess->screencast_data.persist_mode;
	}
	ret = sd_bus_message_append(reply, "{sv}", "persist_mode", "u", persist_mode);
	if (ret < 0) {
		goto out;
	}
	if (persist_mode != PERSIST_NONE && cast->target->workspace) {
		ret = sd_bus_message_append(reply, "{sv}",
			"restore_data", "(suv)",
			"wlroots", XDP_REMOTE_DATA_VER,
			"a{sv}", 2, "output_name", "s", "", "workspace", "b", 1);
		if (ret < 0) {
			goto out;
		}
	} else if (persist_mode != PERSIST_NONE && cast->target->output) {
		ret = sd_bus_message_append(reply, "{sv}",
			"restore_data", "(suv)",
			"wlroots", XDP_REMOTE_DATA_VER,
			"a{sv}", 1, "output_name", "s", cast->target->output->name);
		if (ret < 0) {
			goto out;
		}
	}

	ret = sd_bus_message_close_container(reply);
	if (ret < 0) {
		goto out;
	}
	ret = sd_bus_send(NULL, reply, NULL);

out:
	sd_bus_message_unref(reply);
	return ret < 0 ? ret : 0;
}

static int read_notify_options(sd_bus_message *msg, bool *finish) {
	int ret = sd_bus_message_enter_container(msg, 'a', "{sv}");
	if (ret < 0) {
		return ret;
	}
	while ((ret = sd_bus_message_enter_container(msg, 'e', "sv")) > 0) {
		char *key;
		ret = sd_bus_message_read(msg, "s", &key);
		if (ret < 0) {
			return ret;
		}
		if (finish && strcmp(key, "finish") == 0) {
			int value;
			ret = sd_bus_message_read(msg, "v", "b", &value);
			if (ret < 0) {
				return ret;
			}
			*finish = value;
		} else {
			ret = sd_bus_message_skip(msg, "v");
			if (ret < 0) {
				return ret;
			}
		}
		ret = sd_bus_message_exit_container(msg);
		if (ret < 0) {
			return ret;
		}
	}
	if (ret < 0) {
		return ret;
	}
	return sd_bus_message_exit_container(msg);
}

static struct xdpw_session *notify_session(struct xdpw_state *state, const char *session_handle,
		uint32_t device, sd_bus_error *ret_error) {
	struct xdpw_session *sess = find_session(state, session_handle);
	if (!sess || !sess->remotedesktop_data.is_remotedesktop || !sess->remotedesktop_data.started) {
		sd_bus_error_set_const(ret_error, SD_BUS_ERROR_FAILED, "Invalid session");
		return NULL;
	}
	if (!(sess->remotedesktop_data.devices & device) ||
			(device == POINTER && !sess->remotedesktop_data.virtual_pointer) ||
			(device == KEYBOARD && !sess->remotedesktop_data.virtual_keyboard)) {
		sd_bus_error_set_const(ret_error, SD_BUS_ERROR_FAILED, "Device not available");
		return NULL;
	}
	return sess;
}

static int notify_done(struct xdpw_state *state, sd_bus_message *msg) {
	wl_display_flush(state->wl_display);
	return sd_bus_reply_method_return(msg, "");
}

static int method_remotedesktop_notify_pointer_motion(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	double dx, dy;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, NULL);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "dd", &dx, &dy);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, POINTER, ret_error);
	if (!sess) {
		return -EINVAL;
	}
	struct zwlr_virtual_pointer_v1 *pointer = sess->remotedesktop_data.virtual_pointer;
	zwlr_virtual_pointer_v1_motion(pointer, timestamp_ms(),
		wl_fixed_from_double(dx), wl_fixed_from_double(dy));
	zwlr_virtual_pointer_v1_frame(pointer);

	return notify_done(state, msg);
}

static double clamp_coordinate(double value, int extent) {
	if (value < 0) {
		return 0;
	}
	if (value > extent - 1) {
		return extent - 1;
	}
	return value;
}

static int method_remotedesktop_notify_pointer_motion_absolute(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	uint32_t stream;
	double x, y;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, NULL);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "udd", &stream, &x, &y);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, POINTER, ret_error);
	if (!sess) {
		return -EINVAL;
	}

	struct xdpw_screencast_instance *cast = sess->screencast_data.screencast_instance;
	if (cast && cast->node_id == stream && cast->target->workspace) {
		// the stream is the whole layout, and so is a pointer without an output
		struct xdpw_workspace_rect box;
		if (!xdpw_workspace_box(cast->ctx, &box)) {
			sd_bus_error_set_const(ret_error, SD_BUS_ERROR_FAILED, "Output size unknown");
			return -EINVAL;
		}
		struct zwlr_virtual_pointer_v1 *pointer = sess->remotedesktop_data.virtual_pointer;
		x = clamp_coordinate(x, box.width);
		y = clamp_coordinate(y, box.height);
		zwlr_virtual_pointer_v1_motion_absolute(pointer, timestamp_ms(),
			(uint32_t)(x * ABSOLUTE_MOTION_SCALE), (uint32_t)(y * ABSOLUTE_MOTION_SCALE),
			(uint32_t)box.width * ABSOLUTE_MOTION_SCALE,
			(uint32_t)box.height * ABSOLUTE_MOTION_SCALE);
		zwlr_virtual_pointer_v1_frame(pointer);
		return notify_done(state, msg);
	}
	if (!cast || cast->node_id != stream || !cast->target->output) {
		sd_bus_error_set_const(ret_error, SD_BUS_ERROR_INVALID_ARGS, "Invalid stream");
		return -EINVAL;
	}
	struct xdpw_wlr_output *output = cast->target->output;
	if (output->width <= 0 || output->height <= 0) {
		sd_bus_error_set_const(ret_error, SD_BUS_ERROR_FAILED, "Output size unknown");
		return -EINVAL;
	}

	struct zwlr_virtual_pointer_v1 *pointer = sess->remotedesktop_data.virtual_pointer;
	x = clamp_coordinate(x, output->width);
	y = clamp_coordinate(y, output->height);
	int extent_width = output->width;
	int extent_height = output->height;

	if (zwlr_virtual_pointer_v1_get_version(pointer) <
			ZWLR_VIRTUAL_POINTER_MANAGER_V1_CREATE_VIRTUAL_POINTER_WITH_OUTPUT_SINCE_VERSION) {
		// the pointer is not mapped to the output, map into the whole layout
		int min_x = output->x, min_y = output->y;
		int max_x = output->x + output->width, max_y = output->y + output->height;
		struct xdpw_wlr_output *other;
		wl_list_for_each(other, &cast->ctx->output_list, link) {
			if (other->x < min_x) min_x = other->x;
			if (other->y < min_y) min_y = other->y;
			if (other->x + other->width > max_x) max_x = other->x + other->width;
			if (other->y + other->height > max_y) max_y = other->y + other->height;
		}
		x += output->x - min_x;
		y += output->y - min_y;
		extent_width = max_x - min_x;
		extent_height = max_y - min_y;
	}

	zwlr_virtual_pointer_v1_motion_absolute(pointer, timestamp_ms(),
		(uint32_t)(x * ABSOLUTE_MOTION_SCALE), (uint32_t)(y * ABSOLUTE_MOTION_SCALE),
		(uint32_t)extent_width * ABSOLUTE_MOTION_SCALE,
		(uint32_t)extent_height * ABSOLUTE_MOTION_SCALE);
	zwlr_virtual_pointer_v1_frame(pointer);

	return notify_done(state, msg);
}

static int method_remotedesktop_notify_pointer_button(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	int32_t button;
	uint32_t button_state;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, NULL);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "iu", &button, &button_state);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, POINTER, ret_error);
	if (!sess) {
		return -EINVAL;
	}
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;
	bool pressed = button_state != 0;
	zwlr_virtual_pointer_v1_button(rd->virtual_pointer, timestamp_ms(), button,
		pressed ? WL_POINTER_BUTTON_STATE_PRESSED : WL_POINTER_BUTTON_STATE_RELEASED);
	zwlr_virtual_pointer_v1_frame(rd->virtual_pointer);
	if (pressed) {
		array_add_u32(&rd->pressed_buttons, button);
	} else {
		array_remove_u32(&rd->pressed_buttons, button);
	}

	return notify_done(state, msg);
}

static int method_remotedesktop_notify_pointer_axis(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	double dx, dy;
	bool finish = false;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, &finish);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "dd", &dx, &dy);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, POINTER, ret_error);
	if (!sess) {
		return -EINVAL;
	}
	struct zwlr_virtual_pointer_v1 *pointer = sess->remotedesktop_data.virtual_pointer;
	uint32_t time = timestamp_ms();

	zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_CONTINUOUS);
	if (dx != 0) {
		zwlr_virtual_pointer_v1_axis(pointer, time, WL_POINTER_AXIS_HORIZONTAL_SCROLL,
			wl_fixed_from_double(dx * AXIS_CONTINUOUS_STEP));
	}
	if (dy != 0) {
		zwlr_virtual_pointer_v1_axis(pointer, time, WL_POINTER_AXIS_VERTICAL_SCROLL,
			wl_fixed_from_double(dy * AXIS_CONTINUOUS_STEP));
	}
	if (finish) {
		zwlr_virtual_pointer_v1_axis_stop(pointer, time, WL_POINTER_AXIS_HORIZONTAL_SCROLL);
		zwlr_virtual_pointer_v1_axis_stop(pointer, time, WL_POINTER_AXIS_VERTICAL_SCROLL);
	}
	zwlr_virtual_pointer_v1_frame(pointer);

	return notify_done(state, msg);
}

static int method_remotedesktop_notify_pointer_axis_discrete(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	uint32_t axis;
	int32_t steps;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, NULL);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "ui", &axis, &steps);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, POINTER, ret_error);
	if (!sess) {
		return -EINVAL;
	}
	if (axis > WL_POINTER_AXIS_HORIZONTAL_SCROLL) {
		sd_bus_error_set_const(ret_error, SD_BUS_ERROR_INVALID_ARGS, "Invalid axis");
		return -EINVAL;
	}
	struct zwlr_virtual_pointer_v1 *pointer = sess->remotedesktop_data.virtual_pointer;
	zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_WHEEL);
	zwlr_virtual_pointer_v1_axis_discrete(pointer, timestamp_ms(), axis,
		wl_fixed_from_double(steps * AXIS_DISCRETE_STEP), steps);
	zwlr_virtual_pointer_v1_frame(pointer);

	return notify_done(state, msg);
}

static int method_remotedesktop_notify_keyboard_keycode(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	int32_t keycode;
	uint32_t key_state;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, NULL);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "iu", &keycode, &key_state);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, KEYBOARD, ret_error);
	if (!sess) {
		return -EINVAL;
	}
	if (keycode < 0) {
		sd_bus_error_set_const(ret_error, SD_BUS_ERROR_INVALID_ARGS, "Invalid keycode");
		return -EINVAL;
	}
	struct xdpw_remotedesktop_session_data *rd = &sess->remotedesktop_data;
	if (keyboard_send_key(rd, keycode, key_state != 0)) {
		keyboard_send_modifiers(rd);
	}

	return notify_done(state, msg);
}

static int method_remotedesktop_notify_keyboard_keysym(sd_bus_message *msg, void *data,
		sd_bus_error *ret_error) {
	struct xdpw_state *state = data;
	char *session_handle;
	int32_t keysym;
	uint32_t key_state;

	int ret = sd_bus_message_read(msg, "o", &session_handle);
	if (ret < 0) {
		return ret;
	}
	ret = read_notify_options(msg, NULL);
	if (ret < 0) {
		return ret;
	}
	ret = sd_bus_message_read(msg, "iu", &keysym, &key_state);
	if (ret < 0) {
		return ret;
	}

	struct xdpw_session *sess = notify_session(state, session_handle, KEYBOARD, ret_error);
	if (!sess) {
		return -EINVAL;
	}
	keyboard_notify_keysym(&sess->remotedesktop_data, keysym, key_state != 0);

	return notify_done(state, msg);
}

static const sd_bus_vtable remotedesktop_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("CreateSession", "oosa{sv}", "ua{sv}",
		method_remotedesktop_create_session, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("SelectDevices", "oosa{sv}", "ua{sv}",
		method_remotedesktop_select_devices, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("Start", "oossa{sv}", "ua{sv}",
		method_remotedesktop_start, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyPointerMotion", "oa{sv}dd", "",
		method_remotedesktop_notify_pointer_motion, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyPointerMotionAbsolute", "oa{sv}udd", "",
		method_remotedesktop_notify_pointer_motion_absolute, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyPointerButton", "oa{sv}iu", "",
		method_remotedesktop_notify_pointer_button, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyPointerAxis", "oa{sv}dd", "",
		method_remotedesktop_notify_pointer_axis, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyPointerAxisDiscrete", "oa{sv}ui", "",
		method_remotedesktop_notify_pointer_axis_discrete, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyKeyboardKeycode", "oa{sv}iu", "",
		method_remotedesktop_notify_keyboard_keycode, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("NotifyKeyboardKeysym", "oa{sv}iu", "",
		method_remotedesktop_notify_keyboard_keysym, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_PROPERTY("AvailableDeviceTypes", "u", NULL,
		offsetof(struct xdpw_state, remotedesktop_device_types),
		SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_PROPERTY("version", "u", NULL,
		offsetof(struct xdpw_state, remotedesktop_version),
		SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_VTABLE_END
};

int xdpw_remotedesktop_init(struct xdpw_state *state) {
	struct xdpw_remotedesktop_context *ctx = &state->remotedesktop;
	sd_bus_slot *slot = NULL;

	*ctx = (struct xdpw_remotedesktop_context) { 0 };
	ctx->state = state;

	ctx->xkb_context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
	if (!ctx->xkb_context) {
		logprint(ERROR, "remotedesktop: failed to create xkb context");
		return -1;
	}

	ctx->registry = wl_display_get_registry(state->wl_display);
	wl_registry_add_listener(ctx->registry, &registry_listener, ctx);
	// globals, then seat capabilities, then the keyboard keymap
	wl_display_roundtrip(state->wl_display);
	wl_display_roundtrip(state->wl_display);
	wl_display_roundtrip(state->wl_display);

	state->remotedesktop_device_types = 0;
	if (ctx->virtual_pointer_manager) {
		state->remotedesktop_device_types |= POINTER;
	}
	if (ctx->virtual_keyboard_manager && ctx->seat) {
		state->remotedesktop_device_types |= KEYBOARD;
	}
	if (state->remotedesktop_device_types == 0) {
		logprint(WARN, "remotedesktop: compositor supports neither %s nor %s, "
			"remote desktop is unavailable",
			zwlr_virtual_pointer_manager_v1_interface.name,
			zwp_virtual_keyboard_manager_v1_interface.name);
		return 0;
	}
	logprint(DEBUG, "remotedesktop: available device types %x",
		state->remotedesktop_device_types);

	return sd_bus_add_object_vtable(state->bus, &slot, object_path, interface_name,
		remotedesktop_vtable, state);
}
