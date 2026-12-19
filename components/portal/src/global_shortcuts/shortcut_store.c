#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <xkbcommon/xkbcommon.h>

#include "shortcut_store.h"
#include "string_util.h"

// Nobody has more shortcuts than fit in this
#define STORE_SIZE_MAX (1024 * 1024)

#define FIELDS 6

static char *unescape(const char *text, size_t len) {
	char *out = malloc(len + 1);
	if (out == NULL) {
		return NULL;
	}
	size_t n = 0;
	for (size_t i = 0; i < len; i++) {
		char c = text[i];
		if (c == '\\' && i + 1 < len) {
			c = text[++i];
			switch (c) {
			case 't': c = '\t'; break;
			case 'n': c = '\n'; break;
			case 'r': c = '\r'; break;
			}
		}
		out[n++] = c;
	}
	out[n] = '\0';
	return out;
}

char *xdpw_shortcut_escape(const char *text) {
	char *out = malloc(strlen(text) * 2 + 1);
	if (out == NULL) {
		return NULL;
	}
	char *p = out;
	for (; *text != '\0'; text++) {
		switch (*text) {
		case '\\': *p++ = '\\'; *p++ = '\\'; break;
		case '\t': *p++ = '\\'; *p++ = 't'; break;
		case '\n': *p++ = '\\'; *p++ = 'n'; break;
		case '\r': *p++ = '\\'; *p++ = 'r'; break;
		default: *p++ = *text;
		}
	}
	*p = '\0';
	return out;
}

static void stored_shortcut_finish(struct xdpw_stored_shortcut *shortcut) {
	free(shortcut->app_id);
	free(shortcut->id);
	free(shortcut->trigger);
	free(shortcut->suggested);
	free(shortcut->description);
}

void xdpw_shortcut_store_finish(struct xdpw_shortcut_store *store) {
	for (size_t i = 0; i < store->len; i++) {
		stored_shortcut_finish(&store->shortcuts[i]);
	}
	free(store->shortcuts);
	*store = (struct xdpw_shortcut_store){0};
}

static struct xdpw_stored_shortcut *find(const struct xdpw_shortcut_store *store,
		const char *app_id, const char *id) {
	for (size_t i = 0; i < store->len; i++) {
		struct xdpw_stored_shortcut *shortcut = &store->shortcuts[i];
		if (strcmp(shortcut->app_id, app_id) == 0 && strcmp(shortcut->id, id) == 0) {
			return shortcut;
		}
	}
	return NULL;
}

const struct xdpw_stored_shortcut *xdpw_shortcut_store_find(
		const struct xdpw_shortcut_store *store, const char *app_id, const char *id) {
	return find(store, app_id, id);
}

// Adds the shortcut of one line. False when out of memory.
static bool parse_line(struct xdpw_shortcut_store *store, const char *line, size_t len) {
	const char *fields[FIELDS];
	size_t lens[FIELDS];
	size_t count = 0;
	const char *end = line + len;
	for (const char *start = line;; ) {
		const char *tab = memchr(start, '\t', end - start);
		const char *stop = tab != NULL ? tab : end;
		if (count == FIELDS) {
			return true;
		}
		fields[count] = start;
		lens[count++] = stop - start;
		if (tab == NULL) {
			break;
		}
		start = tab + 1;
	}
	if (count != FIELDS || lens[0] == 0 || lens[1] == 0) {
		return true;
	}

	struct xdpw_stored_shortcut shortcut = {
		.app_id = unescape(fields[0], lens[0]),
		.id = unescape(fields[1], lens[1]),
		.trigger = unescape(fields[2], lens[2]),
		.pass = lens[3] == 1 && fields[3][0] == '1',
		.suggested = unescape(fields[4], lens[4]),
		.description = unescape(fields[5], lens[5]),
	};
	if (shortcut.app_id == NULL || shortcut.id == NULL || shortcut.trigger == NULL
			|| shortcut.suggested == NULL || shortcut.description == NULL) {
		stored_shortcut_finish(&shortcut);
		return false;
	}
	struct xdpw_stored_shortcut *known = find(store, shortcut.app_id, shortcut.id);
	if (known != NULL) {
		stored_shortcut_finish(known);
		*known = shortcut;
		return true;
	}
	struct xdpw_stored_shortcut *shortcuts =
		realloc(store->shortcuts, (store->len + 1) * sizeof(*shortcuts));
	if (shortcuts == NULL) {
		stored_shortcut_finish(&shortcut);
		return false;
	}
	store->shortcuts = shortcuts;
	shortcuts[store->len++] = shortcut;
	return true;
}

bool xdpw_shortcut_store_parse(struct xdpw_shortcut_store *store, const char *text) {
	*store = (struct xdpw_shortcut_store){0};
	while (*text != '\0') {
		size_t len = strcspn(text, "\n");
		if (len > 0 && text[0] != '#' && !parse_line(store, text, len)) {
			xdpw_shortcut_store_finish(store);
			return false;
		}
		text += len;
		text += *text == '\n';
	}
	return true;
}

int xdpw_shortcut_store_load(struct xdpw_shortcut_store *store, const char *path) {
	*store = (struct xdpw_shortcut_store){0};
	FILE *file = fopen(path, "re");
	if (file == NULL) {
		return errno == ENOENT ? 0 : -errno;
	}
	char *text = malloc(STORE_SIZE_MAX + 1);
	if (text == NULL) {
		fclose(file);
		return -ENOMEM;
	}
	size_t len = fread(text, 1, STORE_SIZE_MAX, file);
	int ret = ferror(file) ? -EIO : !feof(file) && fgetc(file) != EOF ? -EFBIG : 0;
	fclose(file);
	text[len] = '\0';
	if (ret == 0 && !xdpw_shortcut_store_parse(store, text)) {
		ret = -ENOMEM;
	}
	free(text);
	return ret;
}

char *xdpw_shortcut_store_dir(void) {
	const char *config_home = getenv("XDG_CONFIG_HOME");
	if (config_home != NULL && config_home[0] == '/') {
		return format_str("%s/tessel", config_home);
	}
	const char *home = getenv("HOME");
	return home != NULL && home[0] == '/' ? format_str("%s/.config/tessel", home) : NULL;
}

bool xdpw_trigger_parse(const char *trigger, uint32_t *keysym, uint32_t *modifiers) {
	static const struct {
		const char *name;
		uint32_t modifier;
	} names[] = {
		{ "SHIFT", XDPW_TRIGGER_SHIFT },
		{ "CTRL", XDPW_TRIGGER_CTRL },
		{ "ALT", XDPW_TRIGGER_ALT },
		{ "LOGO", XDPW_TRIGGER_LOGO },
		{ "NUM", 0 },
	};
	*modifiers = 0;
	const char *plus;
	while ((plus = strchr(trigger, '+')) != NULL) {
		size_t len = plus - trigger;
		size_t i = 0;
		while (i < sizeof(names) / sizeof(names[0])
				&& (strlen(names[i].name) != len || strncasecmp(names[i].name, trigger, len) != 0)) {
			i++;
		}
		if (i == sizeof(names) / sizeof(names[0])) {
			return false;
		}
		*modifiers |= names[i].modifier;
		trigger = plus + 1;
	}
	*keysym = xkb_keysym_from_name(trigger, XKB_KEYSYM_NO_FLAGS);
	if (*keysym == XKB_KEY_NoSymbol) {
		*keysym = xkb_keysym_from_name(trigger, XKB_KEYSYM_CASE_INSENSITIVE);
	}
	return *keysym != XKB_KEY_NoSymbol;
}

static char *describe_key(xkb_keysym_t keysym) {
	static const struct {
		xkb_keysym_t keysym;
		const char *name;
	} names[] = {
		{ XKB_KEY_Control_L, "Left Ctrl" },
		{ XKB_KEY_Control_R, "Right Ctrl" },
		{ XKB_KEY_Shift_L, "Left Shift" },
		{ XKB_KEY_Shift_R, "Right Shift" },
		{ XKB_KEY_Alt_L, "Left Alt" },
		{ XKB_KEY_Alt_R, "Right Alt" },
		{ XKB_KEY_ISO_Level3_Shift, "AltGr" },
		{ XKB_KEY_Super_L, "Left Super" },
		{ XKB_KEY_Super_R, "Right Super" },
		{ XKB_KEY_Return, "Enter" },
		{ XKB_KEY_Escape, "Esc" },
		{ XKB_KEY_space, "Space" },
		{ XKB_KEY_Prior, "Page Up" },
		{ XKB_KEY_Next, "Page Down" },
	};
	for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
		if (names[i].keysym == keysym) {
			return strdup(names[i].name);
		}
	}

	char name[64];
	if (xkb_keysym_get_name(keysym, name, sizeof(name)) <= 0) {
		return NULL;
	}
	if (strncmp(name, "KP_", 3) == 0) {
		uint32_t c = xkb_keysym_to_utf32(keysym);
		return c > ' ' && c < 127 ? format_str("Numpad %c", (char)c) : format_str("Numpad %s", name + 3);
	}
	char utf8[8];
	uint32_t c = xkb_keysym_to_utf32(keysym);
	if (c > ' ' && c != 127 && xkb_keysym_to_utf8(xkb_keysym_to_upper(keysym), utf8, sizeof(utf8)) > 1) {
		return strdup(utf8);
	}
	const char *start = strncmp(name, "XF86", 4) == 0 ? name + 4 : name;
	char *copy = strdup(start);
	for (char *p = copy; p != NULL && *p != '\0'; p++) {
		if (*p == '_') {
			*p = ' ';
		}
	}
	return copy;
}

char *xdpw_trigger_describe(const char *trigger) {
	uint32_t keysym, modifiers;
	if (!xdpw_trigger_parse(trigger, &keysym, &modifiers)) {
		return NULL;
	}
	char *key = describe_key(keysym);
	if (key == NULL) {
		return NULL;
	}
	char *description = format_str("%s%s%s%s%s",
		modifiers & XDPW_TRIGGER_CTRL ? "Ctrl+" : "",
		modifiers & XDPW_TRIGGER_ALT ? "Alt+" : "",
		modifiers & XDPW_TRIGGER_SHIFT ? "Shift+" : "",
		modifiers & XDPW_TRIGGER_LOGO ? "Super+" : "",
		key);
	free(key);
	return description;
}
