# xdg-desktop-portal-tessel

The Tessel desktop's xdg-desktop-portal backend (ScreenCast, Screenshot, RemoteDesktop, Background). It is
[xdg-desktop-portal-wlr](https://github.com/emersion/xdg-desktop-portal-wlr) 0.8.4 (MIT, `LICENSE`)
plus Tessel's changes.

## History in this repository

1. "Import labwc 0.20.2, wlroots 0.20.2 and xdg-desktop-portal-wlr 0.8.4": the unchanged release.
2. "Apply the Nobara patches…": the five patches of Nobara's xdg-desktop-portal-wlr 0.8.4-5
   (output colorimetry, RemoteDesktop, the chooser's session context, 8-bit shm frames for 10-bit
   outputs, the pause race).
3. The rename, and everything after it.

## What is renamed

| xdg-desktop-portal-wlr | xdg-desktop-portal-tessel |
|---|---|
| `/usr/libexec/xdg-desktop-portal-wlr`, `xdg-desktop-portal-wlr.service` | `…-tessel` |
| bus name `org.freedesktop.impl.portal.desktop.wlr` | `org.freedesktop.impl.portal.desktop.tessel` |
| `wlr.portal` (`UseIn=wlroots;sway;…`) | `tessel.portal` (`UseIn=Tessel`) |
| `wlroots-portals.conf` | `tessel-portals.conf`, chosen when `XDG_CURRENT_DESKTOP` starts with `Tessel` |
| `xdg-desktop-portal-wlr/<desktop>` or `/config` in `~/.config` and `/etc/xdg` | `xdg-desktop-portal-tessel/…` |

Not renamed: the chooser's environment (`XDPW_CHOOSER_SESSION`, `XDPW_CHOOSER_REMOTE_DESKTOP`,
`XDPW_PERSIST_MODE`), which `tessel-capture-picker` reads, and the C identifiers.

Applications never name a backend: they call `org.freedesktop.portal.Desktop`, and
xdg-desktop-portal picks this one from `tessel-portals.conf`.
`tessel-portals.conf` also sends the dialog interfaces and Settings (light/dark style,
accent colour, fonts) to xdg-desktop-portal-gtk only, so a KDE or GNOME backend installed
beside Tessel is never asked (issue #62: a slow Settings answer at login, and their colour
scheme instead of Tessel's).
xdg-desktop-portal reads `~/.config/xdg-desktop-portal` before the system directories,
so a `portals.conf` another desktop left there (KDE's says `default=kde`) beat
`tessel-portals.conf`, and screen capture failed (issue #61). When such a file is there,
`tessel-session-launch` links `/usr/share/xdg-desktop-portal/tessel-portals.conf` in
beside it at login: in one directory the desktop's own file is read first, and only
Tessel sessions read it. A `tessel-portals.conf` the user made there is left alone.

## Background

`src/background/` implements `org.freedesktop.impl.portal.Background`. xdg-desktop-portal
offers `org.freedesktop.portal.Background` only when a backend has that interface and another
(xdg-desktop-portal-gtk here) has Access, which asks the permission question. Without it,
Flatpak applications cannot ask to run in the background or to start at login (issue #97:
Pika Backup's scheduled backups).

- `GetAppState` reports the applications that have a window, from `ext-foreign-toplevel-list-v1`,
  as "running"; which window is active is not told, and makes no difference to
  xdg-desktop-portal. It kills an application without a window when the user denied it the
  background, so a running Flatpak application also counts when its window carries another
  name: its desktop entry's `StartupWMClass` or the last element of its ID.
- `RunningApplicationsChanged` is emitted when an application gets its first window or loses its last.
- `NotifyBackground` answers "allow this instance" at once: no notification, nothing is killed
  and nothing is stored. `flatpak permission-set background background <app ID> no` (or `ask`)
  still works.
- `EnableAutostart` is for older versions of xdg-desktop-portal; 1.22 writes
  `~/.config/autostart/<app ID>.desktop` itself. The application ID is checked before it
  becomes a file name, and the command line is quoted as the Desktop Entry Specification says.
