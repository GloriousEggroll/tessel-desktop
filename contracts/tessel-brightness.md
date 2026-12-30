# tessel-brightness — external contract

Source: `~/tessel-bluetooth/tessel-brightness/` (refs `file:line`, relative to that dir unless prefixed).
Role: single resident owner of monitor hardware brightness/contrast (DDC/CI + logind backlight),
per-monitor scaling (proxy to tessel-displays IPC), optional auto-dim (own swayidle child), keyboard
brightness OSD, and the dock's "Brightness & Contrast" popup (brightness, contrast and auto-dim; scaling is set in Global Settings > Displays, which its gear opens). Live RSS ≈ 47 MB (largest wave-1/2 service).

## 1. Entry points & processes

| Item | Value |
|---|---|
| Main executable | `~/.config/waybar/scripts/tessel-brightness/brightness_manager.py` (`brightness_manager.py:352-359`) |
| GApplication id / D-Bus name | `org.tessel.BrightnessManager` (`brightness_client.py:5`), `HANDLES_COMMAND_LINE`; prgname = same (`brightness_manager.py:48-52`) |
| `IS_LAUNCHER` flag | set when argv has `--check`, `--idle-dim`, `--idle-restore`, `--brightness-up`, `--brightness-down` (`:354-355`) ⇒ these **never become primary**: if no instance owns the name they fail (exit≠0) instead of starting hardware control (test_brightness_app.py:102-107) |
| Resident unit (Rust) | `tessel-brightness.service` (`--background`) is the one resident instance (`tessel_core::single_instance::resident_start`): `--popup`, `--settings` or no flag with the name unowned ⇒ `StartUnit` on the user bus, wait ≤10 s for the name, forward, exit (never primary; timeout/start error ⇒ stderr, exit 1). The unit's own `--background`, finding the name owned by a process outside the unit (`GetUnitByPID`), sends it SIGTERM (orderly shutdown), waits ≤30 s and takes over. No systemd on the session bus, or the unit not installed/masked ⇒ the first process is primary (Python behaviour) |
| Status stream | `brightness_status.py` — stdout JSON lines (waybar/tessel-dock indicator) |
| Client library | `brightness_client.py` — **imported by path** from other components (see §3.3) |
| Shared OSD | `adjustment_osd.py` (copy of `shared/adjustment_osd.py`) |

### CLI (`brightness_manager.py:30-42`) — one mutually-exclusive mode
| Flag | Behaviour (forwarded to primary via GApplication command-line) |
|---|---|
| *(none)* | primary: show popup at bottom/76 (`do_activate` → `show_popup`) |
| `--popup` | show/raise popup; `--popup-edge {top,bottom,left,right}` (default bottom), `--popup-offset N` (int ≥0, default 76; negative ⇒ argparse error "Popup offset must be nonnegative.") (`:131-132`). Re-invocation with a different (edge,offset) destroys & recreates popup; same position ⇒ `activate()` (`:262-271`). Always calls `backend.refresh()` first (only non-hotplug hardware re-read) (`:261`) |
| `--settings` | dismiss popup, open Global Settings at Displays: `systemd-run --user --collect --quiet --service-type=exec --slice=app.slice --expand-environment=no --unit=app-tessel-dock-<hex>.service --setenv=… -- tessel-settings --section displays`, with the launch context's environment and its startup token as `XDG_ACTIVATION_TOKEN`/`DESKTOP_STARTUP_ID` (the standalone `tessel-displays.desktop` is no longer installed). The popup's gear does the same. Does NOT open the old `BrightnessSettingsWindow`. Error ⇒ `error="Could not open display settings: {error}"` |
| `--background` | start/hold service, no window (systemd unit) |
| `--check` | print one JSON line `{"ready","busy","dimmed","settings","error","displays":[{connector,name,brightness,contrast,scale}],"scaling"}`; exit 0 iff ready (`:111-120`). Used by installer health checks |
| `--brightness-up` / `--brightness-down` | ±10 percentage points through `BrightnessKeys`; exit 0 if accepted (`:121-122,245-256`) |
| `--idle-dim TOKEN` | swayidle timeout callback; ignored unless token valid (`:123-124,216-224`) |
| `--idle-restore TOKEN` | swayidle resume callback; if valid ⇒ `_activity++`, `core.restore_all()` (`:125-128`) |
| `-h` | argparse; parse errors return exit code via `SystemExit.code` (`:107-110`) |

### systemd user unit `tessel-brightness.service` (written by `install_waybar.py:103-108`)
```
[Unit] Description=Shared monitor brightness and automatic dimming
After=graphical-session.target  PartOf=graphical-session.target
[Service] Type=simple  EnvironmentFile=-%h/.config/tessel-wc/environment
ExecStart=/usr/bin/python3 %h/.config/waybar/scripts/tessel-brightness/brightness_manager.py --background
Restart=on-failure  RestartSec=2  TimeoutStopSec=60
```
Drop-in `tessel-brightness.service.d/50-tessel-recovery.conf` (from `tessel-session-startup/configure_session.py`): StartLimitIntervalSec=60, StartLimitBurst=5, `OnFailure=tessel-failed@%n.service`, RestartSec=1, `EnvironmentFile=-%h/.config/tessel-wc/environment.d/90-local.env`. `desktop_suite_failed.py:25` labels it "Brightness". `TimeoutStopSec=60` matters: SIGTERM restores dimmed hardware before quitting.
- Autostart: `~/.config/tessel-wc/autostart` line `systemctl --user start tessel-brightness.service >/dev/null 2>&1 &` placed right after the tessel-power line (`install_waybar.py` prepare, ~`:181-188`; generated by `tessel-session-startup/configure_session.py:365`).
- Not WantedBy anything (tessel-wc session only).
- `shared/install_gtk4.py:22` lists it in UNITS (restarted on suite updates); `shared/install_adjustment_osd.py:94-199` stops/starts it and waits on `--check`.

### Install layout (`install_waybar.py`; `install_all.py:76` step "brightness", kind=waybar, `update=False`)
- `~/.config/waybar/scripts/tessel-brightness/`: `RUNTIME` (`install_waybar.py:35-59`): brightness_manager/backend/core/idle/client/ui/style/status/keys.py, display_scaling.py, tray_popup.py, README.md, gtk4_utils.py, companion_theme.py (from tessel-dock), adjustment_osd.py, suite_i18n.py, language_data.py, suite_catalogs.py, background_blur.py, libtessel-dock-background-blur.so, popup_placement.py.
- Also installs tessel-displays GUI: `~/.local/share/tessel-displays/{tessel-displays(0755),display_style.py,companion_theme.py,background_blur.py,libtessel-dock-background-blur.so,suite_i18n.py,language_data.py,suite_catalogs.py}`, wrapper `~/.local/bin/tessel-displays` (`#!/bin/sh exec /usr/bin/python3 <gui> "$@"`), and `~/.local/share/applications/tessel-displays.desktop` with rewritten `Exec="…/.local/bin/tessel-displays"` (`:111-137`).
- Waybar (legacy, only if files exist): inserts `"custom/brightness"` after `"custom/power"` in `config*` (4 layouts) with `exec: python3 …/brightness_status.py`, `return-type: json`, `restart-interval: 3`, `on-click: … --popup --popup-edge <edge> --popup-offset 76 </dev/null >/dev/null 2>&1 &`, `on-click-right: … --settings …` (`:77-100`); CSS `#custom-brightness{.auto,.dimmed,.unavailable}` (`:40-51`).
- Requires `swayidle ddcutil wlr-randr systemctl` on PATH at install time.
- Preview manifest: `${XDG_STATE_HOME:-~/.local/state}/tessel/previews/tessel-brightness.json`; legacy `.waybar-install.json` in source dir. Backups `~/.config/waybar/backups/brightness-<ts>`; rollback on failed start/health (20× `--check`). Sends SIGUSR2 to any `waybar` process after install. CLI: `[--apply]` only (no `--update`; `shared/install_gtk4.py:39-49` refreshes the code later).
- Updates: `shared/install_gtk4.py` copies `*.py` (excluding test_/install/fake_) + gtk4_utils, popup_placement, companion_theme, i18n helpers, adjustment_osd.py.

## 2. Keybindings / launchers that call it
| Caller | Command |
|---|---|
| tessel-wc rc.xml `XF86MonBrightnessUp/Down` (`tessel-session-startup/configure_session.py:63-64`) | `~/.local/bin/tessel-action brightness-up|down` → `exec /usr/bin/python3 $scripts/tessel-brightness/brightness_manager.py --brightness-up|--brightness-down`; falls back to `brightnessctl set 5%±` only if script missing (`tessel-session-startup/tessel-action:63-70`) |
| older rc.xml (`shared/install_keyboard_osd.py:34-35`) | direct `/usr/bin/python3 …/brightness_manager.py --brightness-up/down` |
| tessel-dock click (`tessel-dock/panel_actions.py:15,46-49`) | `systemd-run --user --quiet --collect --service-type=exec --slice=app.slice --expand-environment=no --setenv=… -- python3 …/brightness_manager.py --popup --popup-edge E --popup-offset N`; right-click ⇒ `… --settings` |
| tessel-dock indicator (`tessel-dock/status_backend.py:28,268-273`) | streams `/usr/bin/python3 -u …/brightness_status.py`; restarts after 3 s if it exits; status name "brightness", title tr("Displays") |
| swayidle child | see §5 |

## 3. IPC

### 3.1 D-Bus owned (session bus)
- Name `org.tessel.BrightnessManager` (via GApplication), object `/org/tessel/BrightnessManager`, interface `org.tessel.BrightnessManager.Controls` (`brightness_client.py:5-21`), registered on the GApplication connection (`brightness_manager.py:74-76`). Also the standard `org.gtk.Application` / `org.freedesktop.Application` objects of GApplication (used for command-line forwarding).

| Member | Signature | Semantics (`brightness_manager.py:147-181`) |
|---|---|---|
| `GetState()` | `→ s` | JSON of `state()` (`:135-145`). Allowed while closing |
| `Refresh()` | `→ b` | backend.refresh() (full re-probe) + scaling.refresh(); true |
| `SetValue(s connector, s feature, d value, s expected_id)` | `→ b` | feature ∈ {brightness, contrast}, value 0–100; counts as activity; cancels keyboard burst; `core.set_value` (restores dim first). Requests run one after another; a newer SetValue for the same connector+feature replaces one still waiting (only the newest wanted value is written, the replaced one completes as accepted), so a drag cannot build a backlog behind a slow DDC write. While a write runs the feature reports `busy: true` and still the old `value`; the read-back value is published when it finishes |
| `SetAutoDim(b)` | `→ b` | = SetSettings(current ∪ {auto_dim}) |
| `SetSettings(s json)` | `→ b` | JSON object with exactly keys auto_dim/dim_after/dim_percent; persists, restores dim, updates swayidle |
| `SetScale(s connector, d scale, s expected_id)` | `→ b` | expected_id = `scale_id`; scale 1.0–2.5 snapped to 0.125 |
| `SetAutoScale(b)` | `→ b` | tessel-displays AUTO_SCALE |
| signal `Changed(s json)` | | emitted from `_changed()` only when the JSON differs from last emission (`:183-199`); re-entrancy coalesced via idle |

Errors: `org.tessel.BrightnessManager.Controls.Error` with message (ValueError/TypeError/OSError). While closing every method but GetState fails with tr("Brightness controls are restarting. Try again shortly."). Unknown method ⇒ tr("Unknown brightness command.").

**State JSON** (GetState / Changed / basis of `--check`):
```json
{"ready": true, "busy": false, "dimmed": false, "error": "",
 "settings": {"auto_dim": false, "dim_after": 120, "dim_percent": 30},
 "scaling": {"ready": true, "busy": false, "error": "", "auto_scale": false},
 "displays": [{
   "connector": "DP-2", "name": "<wlr-randr description>", "id": "<sha256(EDID)>[:connector if duplicated]",
   "enabled": true, "method": "ddc|backlight|unsupported", "error": "", "geometry": [x,y,w,h]|null,
   "diagnostic": "<optional ddcutil stderr>",
   "brightness": {"supported": true|false|null, "value": 75.0, "raw": 75, "max": 100, "busy": false, "error": "", "diagnostic": "?"},
   "contrast":   {…same…},
   "scale_id": "<sha256(json[NAME,DESCRIPTION,MAKE,MODEL,SERIAL_NUMBER])>|''",
   "scale": {"supported": true, "value": 1.25, "busy": false, "override": true, "error": ""}}]}
```
- `ready` = idle controller exists and (hardware backend ready OR scaling ready) (`:136-137`).
- `supported:null` = not yet probed ("Loading display controls…" in UI). Displays only known to tessel-displays get `id="scale:"+scale_id`, `method:"unsupported"` (`display_scaling.py:112-135`).
- `id` for unmatched outputs: `"unidentified:"+connector` (`brightness_backend.py:315`).

### 3.2 D-Bus consumed
| Service | Call | Where |
|---|---|---|
| system `org.freedesktop.login1` | `Manager.GetSession(s $XDG_SESSION_ID or "auto") → o`, then `Session.SetBrightness(s "backlight", s <sysfs name>, u raw)` (sync, 5 s timeout, worker thread) | `brightness_backend.py:551-559` — the ONLY backlight writer (never writes sysfs) |
| `PowerBackend` (full mode, from `../tessel-power/power_backend.py`) as "guard" | `idle_inhibited(cb)` → logind `ListInhibitors`/session-active checks; UPower + PPD + logind subscriptions also come along (full PowerBackend) | `brightness_manager.py:80-90,216-237`; see contracts/tessel-power.md |
| session `org.tessel.BrightnessManager` | its own `BrightnessClient` (popup reads state via D-Bus even in-process) | `:94-95` |

### 3.3 `brightness_client.py` — shared client protocol (keep as a Python file until tessel-displays is ported)
- `BrightnessClient(on_changed, refresh_on_connect=False)`; `Gio.DBusProxy` with `DO_NOT_AUTO_START|DO_NOT_LOAD_PROPERTIES`; watches `g-name-owner`; on owner ⇒ `GetState` (+ `Refresh` if refresh_on_connect). Methods: `set_value(connector, feature, value, expected_id=None)` (defaults to state's `id`), `set_auto_dim(b)`, `set_scale(connector, value, expected_id=None)` (defaults to `scale_id`), `set_auto_scale(b)`, `set_settings(dict)`, `refresh()`, `close()`. Call timeout 15000 ms. Initial state `{"ready":False,"displays":[],"settings":{auto_dim:False,dim_after:120,dim_percent:30}}`. Client-side `busy` = server busy OR pending settings calls. Unowned ⇒ error "Brightness controls are unavailable." (untranslated). A `False` reply sets error to scaling error / state error / "The change could not be applied."
- **Consumers**: `tessel-displays/tessel-displays:741-758` loads it **by file path** (`../tessel-brightness/brightness_client.py` or `~/.config/waybar/scripts/tessel-brightness/brightness_client.py`) via importlib and constructs `BrightnessClient(cb, refresh_on_connect=True)` (TypeError fallback to 1-arg); Global Settings → Displays embeds tessel-displays window (`tessel-settings/desktop_pages.py:130-174,256,268`); `brightness_status.py`.

### 3.4 Unix sockets / signals / other
- tessel-displays IPC socket: `$XDG_RUNTIME_DIR/tessel-displays.sock`, else `tessel-displays.$XDG_VTNR.sock` if it exists (`display_scaling.py:26-32`). Protocol: send `OP: <GET|CFG_SET|CFG_DEL|CFG_WRITE>\n` + optional YAML `CFG: {...}`; read until EOF (5 s deadline, 16 MiB cap); YAML reply must have `DONE: true`, int `RC`; RC≠0 ⇒ error from `MESSAGES` (≤500 chars) (`:35-64`).
  - SetScale: GET, verify target, `CFG_SET {SCALE: {<DESCRIPTION>: value}}`, `CFG_WRITE`, GET (`:202-229`).
  - SetAutoScale(false): `CFG_SET {AUTO_SCALE: false}` then `CFG_DEL {SCALE: {desc: value or 1.0 for attached heads}}`, `CFG_WRITE`.
  - CFG_WRITE failure ⇒ "Scaling changed, but the display settings could not be saved: …".
  - Poll: GET every 5 s (`:159`) — the only background polling.
- SIGTERM/SIGINT (`GLib.unix_signal_add`): `_stop` ⇒ cancel keys/OSD, close idle listener, `core.restore_all(done=quit)` (`brightness_manager.py:96-97,314-324`).
- No lock files beyond GApplication name ownership.

## 4. Files

| Path | R/W | Format |
|---|---|---|
| `${XDG_CONFIG_HOME:-~/.config}/tessel-brightness/settings.json` | R at start, W on SetSettings (atomic tmp `.brightness-*` + fsync + dir fsync) (`brightness_core.py:36-60`) | `{"auto_dim": false, "dim_after": 120, "dim_percent": 30}` — exactly these keys; auto_dim bool, dim_after int 1–86400, dim_percent int 1–90 (`:11-23`); file >128 KiB rejected. Invalid ⇒ defaults kept + error "Could not load dimming settings: …" |
| `${XDG_STATE_HOME:-~/.local/state}/tessel-brightness/restore.json` | R at start, W before every dim write and after every restore | `{"<display id>": {"connector":"DP-2","raw":75,"target":23,"max":100}}`; validated `0≤target<raw≤max≤2^32-1`; invalid ⇒ `_journal_valid=False`, dimming disabled, no hardware writes (`:77-92`) |
| `/sys/class/drm/card*-<connector>/{status,edid,i2c-*,ddc}` | R | identity; EDID must start with `00 ff ff ff ff ff ff 00`, ≥128 B |
| `/sys/class/backlight/*/{device,type,max_brightness,brightness}` | R | ranked raw<platform<firmware (`brightness_backend.py:270-294`) |
| `${XDG_CACHE_HOME:-~/.cache}/tessel-dock/palette.json` | R (keys fallback) | `{"version":1,"monitors":[{"name":"DP-2","geometry":[x,y,w,h]}]}` ≤256 KiB (`brightness_keys.py:40-51`) — written by tessel-dock |
| `~/.config/tessel/language.json` | R | language preference (suite_i18n) |
| tessel-displays cfg (`~/.config/tessel-displays/cfg.yaml`) | indirect via CFG_WRITE | owned by tessel-displays daemon |

No Global Settings page writes these files directly; Global Settings → Displays uses the D-Bus API through tessel-displays. Settings search entries `displays/brightness`, `displays/dim` (`tessel-settings/settings_search.py:88,90`).

## 5. Auto-dim (`brightness_idle.py`)
- Disabled by default; no swayidle needed when off.
- When on: spawns (Popen, stdin/stdout devnull, close_fds) — note: sh-string commands:
  `swayidle -w -C /dev/null timeout <dim_after> '<py> <dir>/brightness_manager.py --idle-dim <TOKEN>' resume '<…> --idle-restore <TOKEN> </dev/null >/dev/null 2>&1 &' before-sleep '<same restore>' after-resume '<same restore>'` (`:75-95`). `<py>`=`sys.executable`, args `shlex.join`-quoted. Restore commands are detached (`&`) to avoid deadlock while swayidle runs resume on termination.
- TOKEN = `secrets.token_urlsafe(24)`, regenerated on every policy change; compared with `compare_digest`; stale tokens ignored (`:97-103`).
- Child polled every 1 s; unexpected exit ⇒ error "Automatic dimming stopped unexpectedly (exit status N)." + restore_all; no auto-restart (`:116-136`). Terminate → wait 1 s → kill; if stop unconfirmed, keep ownership and never spawn a second listener (`:138-158`).
- Unchanged (enabled,delay) ⇒ child kept (idle clock not reset) (`:55-59`).
- Dim flow (`brightness_manager.py:216-224`): valid token ⇒ `guard.idle_inhibited(cb)`; if not inhibited and activity counter unchanged ⇒ `core.dim()`. Every 5 s while dimmed, if inhibited ⇒ restore (`:226-237`).
- Core dim (`brightness_core.py:119-164`): for each enabled display with brightness supported: fresh `read_feature`; target = `max(1, round(max*dim_percent/100))`; skip if target ≥ raw (never brightens); journal durably **before** `set_raw(target, expected_raw=raw)`.
- Restore (`:166-217`): for each journal entry with matching id+connector: read; if `max` changed ⇒ pending error; if `raw != target` (someone changed it) ⇒ forget without writing; else `set_raw(raw, expected_raw=target)`. Failures ⇒ "Brightness restoration is pending: …", retry after 30 s. Disconnected monitors wait until they reappear.
- Independent from tessel-power's own `dim` idle action (power_dim.DimOverlay overlay, `tessel-power/power_manager.py:115-121,306-323`) — both may run.

## 6. Hardware backend (`brightness_backend.py`)
- One daemon worker thread `display-hardware`, serial queue; results via `GLib.idle_add`.
- Discovery: `wlr-randr --json` (timeout 4 s, env `LC_ALL=C`) + sysfs DRM matching by connector name (must be unique & `connected`) (`:296-345`). Internal = `^(eDP|LVDS|DSI)-` ⇒ backlight (if found), else DDC. DDC bus: the unique `i2c-N` child of the connector dir (DP AUX) preferred over `ddc` symlink; multiple ⇒ error (`:252-267`). `ddcutil` absent ⇒ "Hardware monitor controls require ddcutil."
- Duplicate EDID hashes ⇒ id suffixed `:connector` (`:339-344`).
- Logical geometry from current mode / scale, swapped for 90/270 transforms, `int(w/scale)` (`:64-78`).
- Probe: `ddcutil --noconfig --bus N getvcp 10 12 --terse` (timeout 6 s); parse only continuous `VCP xx C raw max` with 0<max≤65535 (`:44-55,362-375`). Backlight contrast unsupported: "Internal display contrast is not exposed by its backlight."
- Write: re-discover, validate identity (connector,id,path,method,bus,backlight,enabled) + EDID bytes + bus, read current, compare `expected_raw` (mismatch ⇒ "The monitor setting changed externally; no hardware value was written."), revalidate, then `ddcutil --noconfig --bus N setvcp <10|12> <raw> --noverify` or logind SetBrightness; read back up to 3× (sleep 0.15·n); mismatch ⇒ "The display reported X after requesting Y." (`:561-612`). Percent→raw: `floor(v*max/100+0.5)`.
- Probing policy: once at start; on GDK monitor `items-changed` / `notify::geometry` / `notify::scale-factor` ⇒ 750 ms settled non-full refresh (wlr-randr only; re-probe only connectors whose identity changed) (`:139-170,405-441`); full refresh on popup open / `Refresh`. DDC displays whose probe failed are remembered in `_no_ddc` and not re-probed until unplugged (avoids syslog flood).
- Failed discovery ⇒ all displays `enabled=false` with error (stale controls disabled) (`:448-458`).
- `close()` fails all pending callbacks once: "Display controls were closed before the request completed."

## 7. Keyboard brightness (`brightness_keys.py`, OSD = shared `adjustment_osd.py`)
- Lazily created on first `--brightness-*` (`brightness_manager.py:245-256`): `AdjustmentOSD(app)` (layer-shell, namespace `desktop-adjustment-osd`, keyboard mode NONE, 1500 ms), `BrightnessKeys(core, osd)`.
- Monitor: `osd.resolve_monitor(cb)` (OSD shows tr("Adjusting brightness…") meanwhile). Selection (`:20-59`): exact geometry match ⇒ that display (or None if unsupported); else unique x,y match (fractional rounding); else connector == `monitor.get_model()`; else palette.json geometry match; else single internal backlight; else single supported display; else None (ambiguous externals untouched).
- Burst: steps accumulate during resolution; then `core.restore_all(done=…)` (auto-dim restored before relative step), desired = current% + Σsteps clamped 0–100; one write in flight, only latest target sent next; equal ⇒ no write. Slider `SetValue` cancels the burst.
- OSD `show("brightness", value|None, monitor=, detail=)`; detail strings here are **English literals** (not tr'd): "Adjusting <name>", "This display is no longer connected.", "Brightness is unavailable for this display.", "Choose a display in Brightness settings.", "No display supports hardware brightness control.", "Display controls are not ready.", "The display could not be adjusted."/"restored."

## 8. UI surfaces
- **Popup** `BrightnessPopup` (`brightness_ui.py:519-596`): `Gtk.ApplicationWindow` title tr("Displays"), via `tray_popup.PopupController` (layer-shell OVERLAY, namespace `desktop-applet`, ON_DEMAND keyboard, click-away/Escape dismiss; see tessel-gtk contract). `set_popup_width`. CSS classes: window `brightnessmanager` (+`tray-popup` from controller), `popup-surface`; header via `popup_header("video-display-symbolic", tr("Displays"), tr("Brightness, contrast & scaling"))` + `header_button("emblem-system-symbolic", tr("Display settings"))` → `--settings` flow. Content: `DisplayControls(scaling=True)` in ScrolledWindow (max 440 px), `AutoScaleRow`, `AutoDimRow`, status label `.status`. Hiding cancels unsent slider values.
- Rows: per display `row-title` name, `.status` connector (tr("{display} · Off") if disabled); `FeatureRow` (brightness icon `display-brightness-symbolic`, contrast `weather-clear-night-symbolic`; 0–100 step 1; `.value` label width 5; first change sent after 100 ms (not pushed back by later changes), one write in flight, newest pending value sent once the last one is confirmed (read-back value matches after rounding, busy then idle, a new error, or 3 s without any sign / 15 s busy); the handle and label show the user's value until then and while the pointer is held (release is the gesture's unpaired release, as GtkScale claims the drag); waits while feature busy; hint `.status`) (`:75-215`); `ScalingRow` 1.0–2.5 step 0.125, value `f"{v*100:g}%"`, commits only after button release; keyboard changes debounced 200 ms (`:217-378`).
- `BrightnessSettingsWindow` (`:603-740`, 580×730, title tr("Brightness Settings"), DURATIONS `(30,60,120,180,300,600,900,1800,3600,7200,21600,43200,86400)` `:35`): still in code/tests but **not reachable** from the app (`--settings` launches tessel-displays). Port only if parity tests require.
- CSS (`brightness_style.py:24-95`): `@define-color brightness_accent/surface/muted/line/error`; classes `brightnessmanager`, `title`, `section-title`, `row-title`, `muted`, `subtitle`, `status`, `error`, `card`, `brightness-tile`, `profile-check`, `primary`, `icon-button`, `profile-row(.selected)`, `popup-surface`, `value`. Theme via `companion_theme.attach`. Provider added per display at APPLICATION priority, removed on unrealize.
- Indicator JSON (`brightness_status.py:13-30`): `{"text":"","tooltip":"Displays\n<conn>: Brightness: N% · Scale: S%\n…\nAuto-dim: On|Off\nClick for display controls · Right-click for display settings","class":"unavailable|dimmed|auto|manual"}`; printed only on change; exits on BrokenPipe. Never touches hardware.
- Error text passes through `tray_popup.friendly_status` with fallback tr("Some display settings are unavailable. See the log for details.").

## 9. External commands
`wlr-randr --json`; `ddcutil --noconfig --bus N getvcp 10 12 --terse` / `setvcp CODE RAW --noverify` (all `LC_ALL=C`, stdin devnull, timeout 6 s); `swayidle` (above); `wlrctl toplevel focus app_id:org.tessel.BrightnessManager title:<t>` (dead path, `_raise_settings`); desktop launch of `tessel-displays.desktop` (tessel-dock AppCatalog: systemd-run scope/app unit).

## 10. i18n
`suite_i18n.translate` over `shared/locale/<code>.json` (+ embedded `suite_catalogs.py`); `initialize()` at import (`brightness_manager.py:3-7`). Translated: UI labels/hints, argparse error, D-Bus "restarting"/"unknown command" errors, status tooltip. **Untranslated** (keep verbatim): backend/core/idle/scaling/client error strings and the keyboard OSD detail strings; UI wraps them with `friendly_status`.

## 11. Parity test cases (from tests)
test_brightness_backend.py: logical bounds for scaled/rotated modes (:23); no invented position (:30); layout refresh updates geometry without re-probe (:93); discovery read-only & AUX bus preferred (:149); percent uses actual max & readback before callback (:169); raw restore not rounded via percent (:181); fresh read publishes external value (:191); queued changes complete once each (:202); invalid value/identity ⇒ no write (:212); unplugged ⇒ no write (:227); EDID swap / bus replaced / range change after pre-read cancel write (:236,:246,:258); external change after journal read prevents stale restore (:268); failed write keeps last confirmed (:281); unconfirmed write publishes real value + fails (:292); identical EDIDs connector-scoped (:302); same connector on multiple GPUs ⇒ ambiguous disabled (:310); backlight preferred & logind only writer (:318,:440); poll doesn't repeat DDC probes; no background DDC polling; unsupported DDC remembered until reconnect (:345-390); hotplug ⇒ one settled refresh (:391); failed discovery disables stale controls (:413); close cancels queued exactly once (:425); only continuous VCP (:454); invalid EDID no identity (:459); subprocess timeout reported (:463).
test_brightness_core.py: defaults no writes; durable journal before dim, exact resume; never brighten darker; raw range restored exactly; resume cancels pending read / during dim write restores after; disable restores & persists; new process recovers dimmed hw; external OSD change preserved; hotplugged different monitor never restored; failure keeps journal + 30 s retry no loop; failed journal write blocks dim; manual change restores then sets, recovery can't undo; busy until all manual writes done; stop waits for earlier manual requests; guard rechecked after slow read; OSD change between read/write preserved; corrupt journal ⇒ no writes; invalid settings don't replace saved.
test_brightness_idle.py: defaults off/no swayidle; listener only dims/restores; unchanged policy keeps idle clock; disabled/closed revoke tokens; invalid prefs never launch; child failure revokes token, no restart loop; missing dep visible, recover by toggling; invalid token types/unicode rejected; hung child killed before replacement; no duplicate if child unstoppable; restore callback quoted, streams closed, detached.
test_brightness_keys.py: burst ⇒ one write then latest; direction change after limit; at limit no write; auto-dim restored before step; failure discards repeats shows actual; replaced monitor never adjusted; slider cancels keyboard target; repeats during resolution accumulate, one resolution; shutdown invalidates; unsupported never requested; geometry/position/internal-fallback/ambiguous/palette fallback selection (:142-163).
test_display_scaling.py: startup/poll GET only; scale change targets only that head, doesn't disable auto; auto-off clears attached overrides only; hotplug replacement rejected; offline/disabled/duplicate heads not scalable; failed save reported; service loss disables & recovers; scaling works without hw brightness; invalid values/ids never write; structured payload; daemon errors/truncation not success.
test_brightness_ui.py: refresh read-only; debounce/gesture; busy keeps latest pending; submitted survives unrelated refresh; replaced display can't get old command; dismiss/destroy/gear cancel pending; dismiss racing async show cancels; loading never shows fake 0; scaling read-only on open; scaling drag waits for real release; auto-dim immediate but timing waits for Apply; async save failure keeps edits.
test_brightness_app.py (headless): launcher-only flags never start an app; startup no writes, scaling GET only; `--background` re-entry harmless; one hardware+idle controller; `--settings` launches `tessel-displays.desktop` once, no window; `--brightness-up/down` ⇒ OSD "85%"/"75%", OSD keyboard mode NONE, no windows; SetValue while burst; idle dim/restore with tokens, stale token ignored, inhibition blocks dim; orderly shutdown restores exact brightness and empties journal.
test_install_waybar.py: runtime resolves shared OSD; helper changed after preview aborts; start failure rolls back; GUI helpers/launcher modes restored on failure.

## 12. Memory / startup
- Imports GTK4 + gtk4-layer-shell (tray_popup at popup time), **PyYAML**, threading, plus full `PowerBackend` (UPower/PPD/logind subscriptions) just for the inhibitor guard; two worker threads; a `BrightnessClient` proxy to itself. Popup/UI/OSD modules imported lazily.
- Startup cost dominated by wlr-randr + one ddcutil getvcp per DDC monitor (seconds per monitor; off main thread). Rust port: async subprocess or worker thread, guard = minimal logind `ListInhibitors` + `GetSession`/`Active` calls (no PPD), avoid self-proxy.
- `brightness_status.py` is a separate Python process per dock (≈15–20 MB); Rust should provide the same stream binary/CLI path or tessel-dock must switch to D-Bus directly.
