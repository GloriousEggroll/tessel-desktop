# xdg-desktop-portal-tessel

The Tessel desktop's xdg-desktop-portal backend (ScreenCast, Screenshot, RemoteDesktop, Background, GlobalShortcuts). It is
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

## Screenshot

`src/screenshot/` implements `org.freedesktop.impl.portal.Screenshot` with Tessel's own picker
instead of xdg-desktop-portal-wlr's `slurp` pipelines. `slurp` was never a dependency, so every
`PickColor` (GIMP 3's "pick screen colour") and every interactive `Screenshot` failed with
"slurp: command not found", and the frontend reported "Operation not permitted".

- `PickColor` runs `tessel-capture-picker --pick-color`. The picker grabs every output with
  `grim -o` first (at the output's own physical size, also at fractional scales), then covers each
  output with a layer-shell overlay showing that frozen image, with a magnifier, the hex value and
  a swatch. Click or Enter picks the physical pixel under the pointer (arrow keys move one physical
  pixel), Escape or right click cancels, and it gives up after 120 seconds. It prints `R G B`
  (0–255); the answer is `color` `(ddd)`, sRGB 0–1.
- Interactive `Screenshot` runs `tessel-capture-picker --select-area --png FILE`: the same frozen
  overlay, drag a rectangle or click a screen for all of it. The picker writes the selected part of
  the frozen image itself, so the file shows exactly what the user saw. A plain `Screenshot` runs
  `grim -- FILE`.
- Helpers are started with `posix_spawnp` (no shell) and watched through a pidfd on the PipeWire
  loop the main loop already polls, so the portal keeps answering ScreenCast, RemoteDesktop and
  Background calls while the user picks. The method call is answered when the helper ends.
- Answers: 0 with the result; 1 when the user cancels (picker exit 1) or the request is closed;
  2 for every error (picker missing, grim failed, no image). A cancel is never a D-Bus error.
  `org.freedesktop.impl.portal.Request.Close` kills the running helper (SIGTERM) and answers 1.
- The picker is `tessel-capture-picker` from `PATH`; `[screenshot] picker_cmd` in the portal's
  configuration names another program, and the environment variable `XDPW_SCREENSHOT_PICKER`
  (for tests) overrides both.
- Screenshot files: `$XDG_RUNTIME_DIR/xdg-desktop-portal-tessel/Screenshot-XXXXXX.png`, made with
  `mkstemps` (0600) in a 0700 folder, never the shared, predictable `/tmp/out.png`. The answer is
  its `file://` URI. xdg-desktop-portal 1.22 passes the URI unchanged to host applications (same
  user, so they can read it) and registers the file with the document portal for sandboxed ones
  (`XDP_DOCUMENT_FLAG_DELETABLE`), which exports it into the Flatpak at `/run/user/…/doc/…`. GNOME's
  backend saves into ~/Pictures instead; a private runtime folder keeps screenshots an application
  asked for out of the user's pictures. The files live until logout (the runtime folder is a tmpfs)
  or until the application deletes them.
- `tests/screenshot_test.c` checks the answers for each way a helper can end, the `R G B` parsing,
  the picker program choice and the URI encoding.

## Entire workspace (issue #119)

ScreenCast can share all displays as one stream, "Entire workspace" in the picker. tessel-wc draws
it (`tessel-workspace-capture-v1`, `protocols/`, a copy of `components/wc/protocols/`; keep the two
the same; see tessel-wc's TESSEL.md); the portal captures it with ext-image-copy-capture like an
output, so dmabuf and shm buffers, damage, the frame rate limit and the cursor modes work as for a
monitor.

- The chooser gets the record `Workspace: All displays` after the `Monitor:` records when the
  compositor has the protocol and there is more than one output (with one, it would be that output).
  `tessel-capture-picker` shows it on the Screens page as "Entire workspace", with the screens it
  joins as subtitle. Other dmenu choosers show the record as it is.
- The stream is a monitor stream (`source_type` 1). Its `position` and `size` are the layout box
  in logical coordinates (from xdg-output); the video is that box at the largest output scale, with
  black where no output is. Its maximum frame rate is the fastest output's.
- When the layout changes during the stream, the stream follows it (new size, renegotiated by
  PipeWire). Keeping the first size would squeeze or crop the new layout and move everything the
  viewers see; screen-sharing applications already handle a monitor that changes its mode the same
  way. The stream ends only when the session does, not when an output goes away.
- Restore: with persistence (`persist_mode`, and `XDPW_PERSIST_MODE` as for monitors) the
  restore data is `{"output_name": "", "workspace": true}`; restoring it shares the workspace as it
  is then, without the chooser. Versions without this ignore `workspace`, find no output named "",
  and ask again. RemoteDesktop keeps the same restore data.
- RemoteDesktop: absolute pointer positions on a workspace stream are positions in the layout box,
  sent to a virtual pointer that covers the whole layout.
- Also fixed here: `Start` read the persist mode from a stale session pointer after the session
  lookup, so the restore data for monitors was sent or left out at random.
- `tests/workspace_test.c` (meson test `workspace`) checks the layout box. `tests/workspace/run.sh`
  checks everything end to end in a private headless tessel-wc with three outputs at different
  positions, scales and a rotation, a private D-Bus and a private PipeWire: the chooser records,
  the `Start` reply, the stream size and its pixels (each output in its place and upright, the gaps
  black), frames that keep coming, the stream following an output that is switched off, restoring
  without the chooser, a RemoteDesktop pointer position and the embedded cursor drawn there, and no
  workspace record with one output left. It needs the built `tessel-wc` and portal:
  `tests/workspace/run.sh <tessel-wc> <xdg-desktop-portal-tessel> <scratch dir>`.

## Global shortcuts

`src/global_shortcuts/` implements `org.freedesktop.impl.portal.GlobalShortcuts` version 2: keys an
application gets while another window has the focus, such as push to talk in a game.
`contracts/global-shortcuts.md` describes the three parts and the file they share.

- tessel-wc watches the keys (`tessel-global-shortcuts-v1`, a copy of
  `components/wc/protocols/tessel-global-shortcuts-v1.xml`; keep the two the same) and reports press
  and release, which become `Activated` and `Deactivated`. Without that protocol `CreateSession`
  answers 2.
- `BindShortcuts` answers from `~/.config/tessel/global-shortcuts` when the user decided about every
  shortcut before. Otherwise, or when the application suggests another key than last time, it runs
  `tessel-global-shortcuts --approve APP_ID` (package tessel-settings), which asks and writes the
  file. This backend never writes it. The answer contains only the shortcuts that have a key.
- The file is watched: a change in Global Settings applies at once, with `ShortcutsChanged`. A
  shortcut whose key is held then gets its `Deactivated` first.
- The frontend does not tell applications when this program ends, so held keys get their `Deactivated`
  on SIGTERM and SIGINT too. After a crash, or a restart, an application needs a new session.
- `ConfigureShortcuts` opens Global Settings > Keyboard Shortcuts.
- An application without an ID is refused, as xdg-desktop-portal does: the answer is kept per
  application. A program that is not a Flatpak calls `org.freedesktop.host.portal.Registry.Register`
  with the name of its desktop entry first.
- `XDPW_SHORTCUTS_PROMPT` and `XDPW_SHORTCUTS_SETTINGS` name other programs, for tests.
- `tests/shortcut_store_test.c` checks the file format, the triggers and their descriptions.
