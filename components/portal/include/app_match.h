#ifndef APP_MATCH_H
#define APP_MATCH_H

#include <stdbool.h>

// The value of key in [group] of a key file (desktop entry, .flatpak-info), or
// NULL. The value is returned as it is written, without unescaping.
char *xdpw_key_file_get(const char *path, const char *group, const char *key);

// StartupWMClass of the application's desktop entry, or NULL
char *xdpw_app_startup_wm_class(const char *app_id);

// Whether a window with this app_id (the WM_CLASS of an X11 window) belongs to
// the Flatpak application app_id. wm_class may be NULL.
bool xdpw_app_owns_window(const char *app_id, const char *wm_class, const char *window_app_id);

#endif
