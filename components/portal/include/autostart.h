#ifndef AUTOSTART_H
#define AUTOSTART_H

#include <stdbool.h>
#include <stddef.h>

// Whether app_id is an application ID as xdg-desktop-portal accepts it: at
// least two non-empty elements of [A-Za-z0-9_] separated by periods, with "-"
// allowed in the last one. Such an ID is safe as a file name.
bool xdpw_app_id_is_valid(const char *app_id);

// The value of a desktop entry's Exec key that runs argv (NULL-terminated), or
// NULL with errno = EINVAL when argv cannot be an Exec line
char *xdpw_autostart_exec(char *const *argv);

// Writes or removes $XDG_CONFIG_HOME/autostart/<app_id>.desktop. Returns 0 or
// a negative errno; -EINVAL for an app ID or a command line that is not valid.
int xdpw_autostart_enable(const char *app_id, char *const *argv, bool dbus_activatable);
int xdpw_autostart_disable(const char *app_id);

#endif
