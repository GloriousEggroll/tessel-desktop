# tessel-tiling (Tessel Tiling) — external contract

Source: `~/tessel-bluetooth/tessel-tiling` (Python 1,027 LOC + `native/tiling.c` 811 LOC C).
The **layout engine lives inside tessel-wc** (patch `tessel-wc-color/packaging/0007-add-opt-in-native-tiling.patch`,
`0009-bound-tiles-and-park-windows.patch`, `0011-query-capture-window-output.patch`, `0012-…`;
current source `tessel-wc-color/tessel-wc/src/tiling.c`). `tessel-tiling/native/tiling.c` is an older
copy **without** `capture-output` (diff vs tessel-wc-color: +`foreign.h`, +lines 736/779-795).
The Rust port replaces only the Python client/CLI/UI; the C compositor code is **not** ported
(it stays in the tessel-wc RPM). The datagram protocol below is the frozen boundary.

## 1. Entry points

| Item | Value | Ref |
|---|---|---|
| Launcher | `~/.local/bin/tessel-tiling` = `#!/bin/sh\nexec /usr/bin/python3 ~/.config/waybar/scripts/tessel-tiling/tiling_manager.py "$@"` (0755) | install.py:39 |
| Install dir | `~/.config/waybar/scripts/tessel-tiling/` (bindings, tiling_*.py + shared popup_placement, gtk4_utils, tray_popup, suite_i18n, language_data, suite_catalogs, background_blur(.so), companion_theme, tessel-settings/workspace_config.py) | install.py:23-37 |
| Dock files also shipped | `~/.local/share/tessel-dock/{dock_config,panel_actions,panel_ui,status_backend,media_status,lock_media,lock_media_icons,media_controls,group_layout,dock_ui,dock_style}.py` | install.py:17 |
| .desktop | `~/.local/share/applications/org.tessel.Tiling.desktop`: `Name=Window Tiling`, `Comment=Window tiling shortcuts`, `Exec=<launcher> --settings`, `Icon=view-grid-symbolic`, `Categories=Settings;DesktopSettings;` | install.py:40-42 |
| tessel-wc autostart | line `"$HOME/.local/bin/tessel-tiling" --restore >/dev/null 2>&1 &` preceded by comment `# Restore optional window tiling only in the tessel-wc session.` appended once to `~/.config/tessel-wc/autostart` (live: lines 78-79) | install.py:16,43-47 |
| systemd | **none** (deliberately; no XDG autostart either) | README |
| GApplication id | `org.tessel.Tiling` (popup only, single instance; 2nd activate → `controller.activate()`) | tiling_ui.py:92-102 |
| Status stream | `tiling_status.py` = `main()` with argv forced to `--watch` (spawned by tessel-dock) | tiling_status.py:1-6 |
| Installer | `install.py [--apply]`; dry-run prints paths; `--apply` backs up to `~/.local/state/tessel/backups/tessel-tiling-<UTCstamp>/` + `new-files.json`, restarts `tessel-dock.service` if active, waits for `tessel-dock --check` JSON `ready` (15 s), rolls back on failure | install.py:62-108 |

### CLI (`tiling_manager.py`, mutually exclusive) — tiling_manager.py:12-55
| Flag | Behaviour | Exit |
|---|---|---|
| `--status` | print `json.dumps(status())` one line | 0 |
| `--watch` | every 1 s: `status()`; `OutlineSync.sync()` (errors ignored); print JSON line **only when changed** (flush); ends on SIGINT/BrokenPipe | 0 |
| `--enable` / `--disable` / `--toggle` | `status()`; if not ready → stderr `error`, exit 1; else `TilingConfig().set_enabled(...)` | 0/1 |
| `--restore` | only if `config.json` `enabled is True` → `set_enabled(True, remember=False)`; never consults ready first | 0/1 (errors to stderr) |
| `--settings`, `--popup`, none | GTK popup (`tiling_ui.run(edge, offset)`) | app rc |
| `--popup-edge {top,bottom,left,right}` (default bottom), `--popup-offset INT` (default 76, clamped ≥0) | popup placement | |

Status must import no GTK (watch is long-running inside tessel-dock).

## 2. IPC — compositor control socket (consumed)

- Path: `$XDG_RUNTIME_DIR/tessel-tiling-$WAYLAND_DISPLAY.sock (tessel-wc's name; older tessel-wc: waytile-)` (fallback runtime `/run/user/<uid>`), `AF_UNIX SOCK_DGRAM`. tiling_client.py:28-44; tiling.c init 781.
- Client rules: reject if `WAYLAND_DISPLAY` empty or contains `/`, or command > 255 bytes; `stat` target must be owned by uid and `S_ISSOCK`; bind reply socket at `mkdtemp(prefix='wt-', dir=runtime)/reply`; timeout 1.5 s; `recv(65536)`; reply must have `version==1 && ready is True`; non-empty `error` → `RuntimeError(error)`. 
- Server: `SO_PASSCRED`, drops requests without matching `SCM_CREDENTIALS` uid, truncated (`MSG_TRUNC`) or >255 bytes; socket chmod 0600; stale same-uid socket unlinked only on `ECONNREFUSED`; reply dropped if ≥60000 bytes.
- Requests (exact strings): `status`, `windows`, `enable`, `disable`, `outline on`, `outline off`, `outline-color <output> <r> <g> <b>` (0-255, ≤64 outputs, name ≤127), `action <tiling command>`, `capture-output <foreign-toplevel identifier>` (tessel-wc-color only), `modifiers` (Tessel addition: the held keyboard modifiers as `"modifiers":{"shift","ctrl","alt","logo"}`, `null` in every other reply; `"modifiers_supported":true`; refused while locked). While session locked, everything except `status`/`windows`(/capture-output) returns `error:"The session is locked."`; unknown → `"Unknown tiling request."`.
- Reply JSON: `{"version":1,"ready":true,"compositor_pid":N,"enabled":B,"parking_supported":true,"tile_bounds_supported":true,"outline_supported":true,"outline_enabled":B,"error":"…","windows":[…],"capture_output_supported":true,"capture_output":{x,y,width,height}|null}`. `windows` entries (only for `windows`): `id,active,tiled,visible,output(id_bit),x,y,width,height,fullscreen,minimized,outlined,parked,current{x,y,width,height},workarea{x,y,width,height}`.
- Each `windows` entry also has `wants_attention` (bool): the window asked for the focus and `<focusStealingPrevention>`
  refused it; false again once focused. Absent from older tessel-wc.
- Each `windows` entry also has `pid` (integer): the process of the window's client — `wl_client_get_credentials` of a
  Wayland window's client, the X11 window's `_NET_WM_PID` (wlr_xwayland_surface pid) for XWayland windows, never the
  Xwayland server's pid; `0` when unknown (an X11 window without `_NET_WM_PID`). And `xwayland` (bool): true for
  XWayland (X11) windows. Both absent from older tessel-wc (treat as pid 0 / unknown). The socket is 0600 and only
  answers the same uid (`SCM_CREDENTIALS`), so the pids and titles are visible to the user's own processes only.
  Consumer: GPU Screen Recorder UI (gsr-ui, Nobara patch, `CompositorIpc::TESSEL`) names replay folders after the
  `active` window's title/pid. It binds an autobound abstract reply address instead of a mkdtemp path: the server
  replies to any bound sender address of the same uid.
- From tessel-wc 0.20.2-1 every reply also has `"positions_supported":true`, and each `windows` entry adds `app_id` (what
  `<windowRule identifier>` matches: app_id, or WM_CLASS for XWayland; ≤128 bytes, "" unknown), `title` (≤96 bytes, cut on
  a UTF-8 boundary; emptied rather than dropping the reply near the 60000-byte limit), `type_normal` (matches
  `<windowRule type="normal">`), `output_name` (connector, "" none), `maximized` (both axes) and `place{x,y,width,height}`
  (relative to its output's top-left; the restore geometry for maximized/fullscreen/tiled windows when known on that
  output), exactly what the `PlaceOnOutput` action takes. Missing or false `positions_supported` = older tessel-wc. Consumer:
  Global Settings → Desktop Behavior → Window positions (`gs_desktop::window_positions`).
- Window requests (tessel-wc, components/wc/TESSEL.md): `move-window <id>` (`"move_supported":true`), `send-window <id> <workspace>`
  (`"send_window_supported":true`, entries carry `workspace`) and `send-window-output <id> <output>`
  (`"send_output_supported":true`, next to `send_window_supported` in every reply): `<id>` is the entry's `id` (creation_id),
  `<output>` a connector name as in `output_name` (matched case-insensitively, like `MoveToOutput output=`). Moves the window
  there and focuses it, keeping its state: fullscreen stays fullscreen and fills the new output, maximized stays maximized,
  edge/region snapped snaps there, tiled (tiling on) goes into that output's tiling, floating keeps its relative position scaled
  into the new usable area and fully inside it (made smaller if needed); the restore geometry moves along; minimized windows are
  restored. Its own output: `error:""`, nothing changes. Errors: `No such window.`, `No such output.` (unknown, disabled or
  unusable), `The session is locked.`. The `MoveToOutput` action uses the same code (`view_send_to_output()`).
- Mirroring (tessel-wc, components/wc/TESSEL.md): `mirror-output <output> <source>|off` (`"mirror_supported":true`) shows the
  picture of `<source>` on `<output>`, both connector names; it is also accepted while the session is locked. Every reply lists
  what was asked for as `"mirrors":[{"output":…,"source":…,"active":…}]`; `active` is false while the source is missing or off.
  The display daemon (tessel-displays) sends it, from `MIRROR` in cfg.yaml.
- `icon <size> <app id>` (tessel-wc, components/wc/TESSEL.md "Window icons"; `<size>` 16-256 px, `<app id>` the rest of the line,
  exact and case-sensitive as in the `windows` entries): every reply has `"icon_supported":true` and `"icon"`, `null` except
  for this request. The active window of that app id if it has an icon, else the topmost one that has: `{"name":…,"window":<id>,
  "width":W,"height":H,"key":"<16 hex digits>","png":"<base64>"}` — `name` the xdg_toplevel_icon_v1 icon name ("" none, ≤200
  bytes), `png` the window's own image (X11 `_NET_WM_ICON`, xdg_toplevel_icon_v1 buffers): the smallest at least `<size>` wide
  else the largest, scaled down to fit `<size>` (never enlarged; halved again while its base64 would pass 45000 bytes), "" and
  sizes 0 when only a name is set; `key` an FNV-1a hash of the PNG (same icon, same key). `null` when no window of that app id has
  an icon. Errors: `Invalid icon request.` (size missing, not a number or outside 16-256, no app id), `The session is locked.`.
  Consumer: tessel-dock (`core::window_icons`, `wl::compositor_ctl::icon_result`) for apps without a desktop entry or Steam
  icon, whatever the app id (Wine's `battle.net.exe`).
- Other consumers: `tessel-shell/capture_output.py:22-41` (`request('capture-output '+id)` → match Gdk monitor geometry → connector; falls back to `tessel-dock-toplevel --snapshot`). `tessel-shell/install_capture_picker.py:34` ships `tiling_client.py`. So the Rust crate must expose the client as a library (tessel-core) too.

### status() dict (tiling_client.py:57-68) — the tessel-dock status-stream schema
Success: reply + `text:"▦"`, `class:"active"|"inactive"`, `tooltip: tr('Window Tiling: On'|'Window Tiling: Off') + "\n" + tr('Click to toggle · Right-click for shortcuts')`, `sign_out_required:false`.
Failure: `{ready:false, enabled:false, text:"▦", class:"unavailable", error:str, tooltip: tr('Window Tiling')+"\n"+error, sign_out_required: error == tr(SIGN_OUT_REQUIRED)}`.
Error strings (translated): `Tiling requires a tessel-wc Wayland session.` / `Sign out and back in to load the tessel-wc tiling update.` (socket missing) / `The tiling control socket is not owned by this user.` / `The compositor did not respond to the tiling request.` / `This compositor tiling interface is not supported.`

## 3. rc.xml keybinding overlay (tiling_config.py, bindings.py)

- Config path: `workspace_config.session_config()` (tessel-settings) with `TESSEL_WC_PID` temporarily set to reply `compositor_pid` → (path, fallback); fallback read if path missing; default `<labwc_config/>` expanded to `<labwc_config>\n</labwc_config>\n`. tiling_config.py:55-68,181-187.
- Managed blocks inside `<keyboard>` and `<mouse>`: `<!-- Tessel Tiling keyboard begin -->` … `<!-- Tessel Tiling keyboard end -->` (same for `mouse`), inserted before the section's closing tag, block text = begin+"\n"+content+"\n    "+end. Missing or self-closing section → replaced by `<!-- Tessel Tiling <s> section <base64 of original text> --><s><default/>BLOCK</s><!-- Tessel Tiling <s> section end -->`; on disable, unwrapped to the exact original unless the user added children (then body kept). tiling_config.py:24-76.
- Rejects: `<!DOCTYPE`/`<!ENTITY`; root ≠ `labwc_config`; unbalanced/duplicate markers (`The tiling keybinding block was edited; repair its markers first.`); multiple `<keyboard>`/`<mouse>` sections. Comments masked when searching sections.
- Keyboard content: one row per BINDINGS entry `<keybind key="K"><action name="Tiling" command="CMD"/></keybind>` (4-space indent) + `W-k` → Execute `shlex.join([launcher,'--settings'])` and `W-C-l` → Execute `~/.local/bin/tessel-shell-lock` (HTML-escaped). bindings.py:66-72.
- BINDINGS table (key, label, description[i18n], command) bindings.py:10-63: monitor next/previous, width-save/restore, `W-w park`, `W-z restore-parked`, `W-A-w`/`W-q close`, `W-j split`, `W-t float`, `W-p pseudo`, `W-f fullscreen`, `W-A-f maximize`, `W-C-f tiled-fullscreen`, `W-o pop`, `W-A-l layout`, scratch-show/send (`W-s`,`W-A-s`,`W-grave`,`W-S-grave`), workspace right/left/previous, group/ungroup/group-next/prev, per arrow `focus|swap|group-move|workspace-monitor l/r/u/d`, `W-<n>` workspace n, `W-S-<n>` send, `W-S-A-<n>` send-silent (n=1..10, key 0 for 10), `W-A-1..5 group-index`, resize x/y ±100/±25(A)/±300(C) with keys minus/equal. Keys must be unique; never `W-l`, never `C-A-Delete`, never `close-all`.
- Mouse content: `<context name="Frame">` with W-Left Press(Focus,Raise)/Drag(Move), W-Right Press/Drag(Resize), scroll W-Up/W-Down → `workspace left/right`, W-A-Up/Down → `group-prev/next`. bindings.py:75-85.
- `EXTRA_SHORTCUTS` (display only) bindings.py:87-94.
- Keys chosen in Global Settings (issue #53, Rust): `config.json` `"keys": {shipped key: chosen key}` (`bindings::key_map`,
  invalid entries skipped); every block write (`--enable`, `--toggle`, sign-in `--restore`) uses them
  (`keyboard_xml_with`, `edit_bindings_with`), so they survive turning tiling off and on, updates and reinstalls.
  `TilingConfig::set_keys` writes the map under the change lock (an empty map removes the entry); the popup lists
  the chosen keys (`bindings::labels_with`). `bindings::keyboard_rows(launcher)` is the block in order for Settings.
- tessel-settings `shortcuts_model.py:126-144` imports `bindings.BINDINGS` to list/describe tiling shortcuts and detect conflicts → Rust must keep a machine-readable export (or tessel-settings keeps reading the Python file until ported).

### Transaction `set_enabled(enabled, remember=True)` (tiling_config.py:122-222)
1. `flock(~/.local/state/tessel-tiling/change.lock)`. 2. `status` → path. 3. backup `~/.local/state/tessel-tiling/rc-<UTC %Y%m%dT%H%M%S%fZ>.xml` (0600). 4. if file changed since read → `The tessel-wc configuration changed. Try again.` 5. atomic write (keep mode; new 0600). 6. `tessel-wc --reconfigure` (env `TESSEL_WC_PID=compositor_pid`, timeout 5, check). 7. send `enable`/`disable`; reply `enabled` must match else `The compositor did not confirm the tiling change.` 8. if remember: merge `{"enabled": B}` into config.json. 9. OutlineSync (errors swallowed). On any exception: restore rc.xml only if still our bytes (unlink if it didn't exist), reconfigure, send previous enable state, re-raise.

### Gapless `set_gapless(B)` (tiling_config.py:143-180, tiling_gaps.py:20-90)
- No-op if preference already equals B (no reload). gap = 0 if on else `gapped_spacing` (default 10). `with_gap` replaces `<core gap=".."/>` attribute and all `<gap>` children with a single trailing `<gap>N</gap>` in the one `<core>` (creates `<core>` if absent, expands self-closing root), byte-preserving everything else; returns previous effective gap (last `<gap>` child wins over attribute). Rejects DOCTYPE, >2 MiB, non-`labwc_config` root, multiple `<core>`, non-int gap, gap outside 0..2^31-1, bool/float/str gap.
- Backup `gap-<stamp>.xml`; on enable store `gapped_spacing=previous`; write rc.xml, reload, then write prefs; on reload/pref failure restore rc.xml (+ reload).

## 4. Files

| Path | Format | Writers / readers |
|---|---|---|
| `$XDG_CONFIG_HOME/tessel-tiling/config.json` (0600) | `{"enabled":bool,"focus_outline":bool(default true),"gapless":bool,"gapped_spacing":int,"keys":{shipped:chosen},...}` unknown keys preserved | tiling_config; tessel-settings `layout_page.py:117-164`, `layout_presets.py:124-127` (TilingConfig.load_preferences/set_gapless); `dock_pages.py:257-282` embeds `TilingControls` |
| `$XDG_STATE_HOME/tessel-tiling/change.lock` | flock | all mutators |
| `$XDG_STATE_HOME/tessel-tiling/{rc,gap}-<stamp>.xml` | backups | |
| `$XDG_CACHE_HOME/tessel-dock/palette.json` | read: `monitors[].{name, accent:[r,g,b]}` (≤64, name `[A-Za-z0-9_.-]{1,120}`, ints 0-255) | written by tessel-dock palette_state |
| rc.xml (session config) | see §3 | tessel-wc, tessel-settings |

### OutlineSync (tiling_outline.py:24-43)
Skip unless `outline_supported`. enabled = prefs `focus_outline` is not False. Snapshot `(compositor_pid, enabled, colors)`; if equal to previous **and** `outline_enabled==enabled` → no calls. Else send `outline on|off` if differs, then `outline-color NAME R G B` for every valid monitor. Files >1 MiB or invalid → `{}`.
`set_outline(B)`: lock, `status`, if supported send `outline on|off`, write prefs `focus_outline`; on write failure revert native outline to previous `outline_enabled`; returns `outline_supported`.

## 5. UI surfaces

- Popup window (tiling_ui.py:15-88): `Gtk.ApplicationWindow` title `Window Tiling`, CSS class `tiling-shortcuts`, size `set_popup_width()`×620, child `.popup-surface`; uses shared `tray_popup.PopupController(edge, offset)` (layer-shell placement shared with all applets), `popup_header('view-grid-symbolic', 'Window Tiling', ' ')`, `companion_theme.attach`. CSS classes: `.shortcut-row`, `.key`, `.detail`. Subtitle: `On · New windows tile automatically.` / `Off · Windows move and resize normally.` (hidden if not ready). Hint text, `Gtk.SearchEntry` (`Search shortcuts`), rows filtered by all casefolded words in `shortcut + tr(description)`; scrolled list min 120 / max 480 px. Refresh every 2 s while visible; on unrealize remove timer & CSS provider.
- `TilingControls` (tiling_settings.py:176-287), shared with Global Settings: rows `Window tiling`, `Gapless`, `Focused window outline` (switches; `AsyncSwitch` worker-thread apply, insensitive while busy, revert on error), notices, `.error` label, `Sign out now` button (AlertDialog `Log Out` / `Log out of this session? Save your work before continuing.`, buttons Cancel/Log Out, runs `tessel-wc --exit` only if `/proc/$TESSEL_WC_PID/comm == tessel-wc`), `Keyboard shortcuts…` button spawning `tessel-tiling --settings`. CSS classes `settings-muted detail gs-row-subtitle`, `error`. Notice strings: `Takes effect after you sign out and back in.`, `Sign out and back in to load the window parking update.`, `Saved. Sign out and back in to load the compositor outline update.`
- Tessel Dock hosting: dock item id `tiling` (`dock_config.py:41`, label "Window Tiling", Always-visible group, sits after Bluetooth), glyph `▦` (`status_backend.py:25`, `panel_ui.py:28`), icons `view-grid-symbolic`/`view-app-grid-symbolic` (`panel_ui.py:48`), status stream `tessel-tiling/tiling_status.py` (`status_backend.py:32`, JSON lines `text/class/tooltip`), left-click → `tiling_manager.py --toggle`, right-click → `--settings --popup-edge E --popup-offset N` (`panel_actions.py:41-42`).

## 6. External commands
`tessel-wc --reconfigure` (env TESSEL_WC_PID), `tessel-wc --exit`, `systemctl --user is-active/restart tessel-dock.service` + `~/.local/bin/tessel-dock --check` (installer only), `tessel-tiling --settings`.

## 7. Parity test cases
From `tests/test_config.py`, `test_gaps.py`, `test_outline.py` (pure logic; port 1:1):
1. BINDINGS never contain `W-l`, `C-A-Delete`, `close-all`; `W-A-l`→`layout`; keys unique; block contains `.local/bin/tessel-shell-lock`.
2. enable→disable is byte-identical to original; enable is idempotent.
3. Missing / self-closing `<keyboard/>`/`<mouse/>` restore exactly (base64 wrapper); user binding added inside created section survives disable, markers removed.
4. Compositor `enable` failure → rc.xml byte-restored, no prefs file, compositor left disabled.
5. `wanted()` tracks set_enabled; disable restores bytes.
6. with_gap keeps prefix/suffix bytes, other `<core>` children and comments, for both `<gap>` child and `gap=` attribute; round-trips previous gap.
7. Missing/self-closing core/root, commented-out core → previous 0.
8. Invalid XML/values raise and generate nothing (`<other/>`, 2×core, DOCTYPE, `gap="broken"`, gap -1/True/1.5/'0').
9. Gapless persistence keeps other prefs, stores `gapped_spacing`, repeat call = no reload, new controller restores 17.
10. Reload failure or prefs write failure → rc.xml restored, no prefs.
11. OutlineSync: per-monitor colors, names with newline rejected, idle sync silent, palette change resends, `focus_outline:false` → `outline off`, `{}` state → no calls, new compositor_pid → resend.
12. set_outline preserves other keys; unsupported → only `status` call; write failure → `outline off` then `outline on`.
13. `test_native.py` (headless tessel-wc, compositor behaviour; keep as integration suite for the C side, not the Rust port): oversized clients cropped, min sizes, gapless reflow, mixed scale, XWayland min/fullscreen output, park/restore LIFO, scratchpad/groups/scrolling, outline never on fullscreen, toggle churn, real config overlay + keys, popup uses shared theme.
14. Tessel Dock: `test_panel_actions.py` command lines for `tiling` (toggle vs settings+edge/offset).

## 8. Risks
- Popup + Global Settings share `TilingControls` widget in-process; GS embedding requires either a Rust GS or keeping the Python module installed.
- `--watch` diff semantics (print only on change, first line always) and 1 s cadence; tessel-dock parses these lines.
- Byte-exact XML editing (no DOM re-serialization of the whole file) — needs a span-preserving parser (quick-xml with byte offsets), not a DOM writer.
- Wayland protocols: none on the client side (control via private socket). Popup needs layer-shell via shared `tray_popup` (gtk4-layer-shell).
