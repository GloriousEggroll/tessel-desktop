#ifndef SHORTCUT_STORE_H
#define SHORTCUT_STORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// ~/.config/tessel/global-shortcuts, see contracts/global-shortcuts.md. Only
// tessel-global-shortcuts and Global Settings write it.

#define XDPW_SHORTCUT_STORE_NAME "global-shortcuts"

struct xdpw_stored_shortcut {
	char *app_id;
	char *id;
	char *trigger; // empty: turned off by the user
	bool pass; // the focused window also gets the key
	char *suggested;
	char *description;
};

struct xdpw_shortcut_store {
	struct xdpw_stored_shortcut *shortcuts;
	size_t len;
};

// Returns false when out of memory. Lines that are not valid are skipped.
bool xdpw_shortcut_store_parse(struct xdpw_shortcut_store *store, const char *text);
// A missing file is an empty store. Returns 0 or -errno.
int xdpw_shortcut_store_load(struct xdpw_shortcut_store *store, const char *path);
void xdpw_shortcut_store_finish(struct xdpw_shortcut_store *store);
const struct xdpw_stored_shortcut *xdpw_shortcut_store_find(
	const struct xdpw_shortcut_store *store, const char *app_id, const char *id);

// The directory of the store, or NULL
char *xdpw_shortcut_store_dir(void);

// A field of the store or of the prompt's input: \ TAB LF CR escaped
char *xdpw_shortcut_escape(const char *text);

// Modifiers as in tessel-global-shortcuts-v1
enum xdpw_trigger_modifier {
	XDPW_TRIGGER_SHIFT = 1,
	XDPW_TRIGGER_CTRL = 2,
	XDPW_TRIGGER_ALT = 4,
	XDPW_TRIGGER_LOGO = 8,
};

// "CTRL+ALT+v" of the XDG shortcuts specification
bool xdpw_trigger_parse(const char *trigger, uint32_t *keysym, uint32_t *modifiers);
// "Ctrl+Alt+V", for the application to show. NULL when the trigger is not valid.
char *xdpw_trigger_describe(const char *trigger);

#endif
