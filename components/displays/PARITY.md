# tessel-displays — parity with contracts/tessel-displays.md

Crate `components/displays`, binary `tessel-displays` (= `~/.local/share/tessel-displays/tessel-displays`,
GApplication `org.tessel.Displays`). Tests: `cargo test -p tessel-displays` (100 unit tests),
`tests/run_headless.sh` (22 GTK checks in a private nested 2-output headless tessel-wc),
`tests/measure_headless.sh` (Rust vs Python, private tessel-wc + `tests/fake_daemon.py` socket).

Legend: ✅ implemented + tested · ☑ implemented, not directly tested · ⚠ deviation · ❌ gap

## §1 Entry points
| Item | | Test |
|---|---|---|
| App id `org.tessel.Displays`, activate → `GET` then a new window each time; argv handled by GApplication only | ✅ | measure_headless (window maps, only `OP: GET` sent) |
| Installer `install_color.py`, launcher, .desktop | ❌ (installer step, not in crate) | — |

## §2 IPC
| Item | | Test |
|---|---|---|
| Socket lookup (`tessel-displays.sock`, `.$XDG_VTNR.sock`, `/tmp`), `OP: <OP>\n<payload>`, read to EOF in 8192 chunks, 16 MiB cap, 5 s timeout, missing socket → message + `""` | ✅ | `ipc_round_trip_with_private_fake_daemon` |
| Payload = `yaml.safe_dump({"CFG": cfg}, sort_keys=False).rstrip()` byte-identical for plain/quoted scalars, floats, `null`, indentless lists | ✅ | `compat::yaml::tests`, cross-checked against PyYAML |
| `get_config_data` (needs `STATE` mapping, else `{}`) | ✅ | ipc test |
| Save: CFG_DEL (transforms→STANDARD, re-enabled, auto-scaled SCALE, VRR_OFF/VRR_ALWAYS/VRR_AUTO desc+name, cleared callback) → CFG_SET → CFG_WRITE → XWayland primary now + 500 ms → Adaptive-Sync-only refresh (VRR_MODE) → layout reload 250 ms; VRR_OFF/VRR_ALWAYS/VRR_AUTO only for changed monitors; FLIPPED-STANDARD→FLIPPED; ARRANGE/ALIGN/ORDER from shapes; CFG key order | ✅ | `vrr_changes_in_two_stale_editors…`, `automatic_scaling…`, `transforms_disabled_callback_and_mode_plan` (unit + full-window UI versions), `apply_runs_primary_command…` |
| Callback/notify switch (`notify-send …` default, CFG_SET / CFG_DEL) | ☑ | (widgets hidden as in Python) |
| Brightness D-Bus client (`org.tessel.BrightnessManager`, refresh_on_connect, busy accounting, 180 ms debounce keyed by display id) | ✅ | 11 BrightnessControls UI checks (fake client) |
| Layer-shell identify overlay (OVERLAY, exclusive −1, TOP+LEFT, keyboard NONE, monitor by `desc in description`, empty input region) | ✅ | `output_corner_ignores_reserved_top_and_left_and_stays_above_fullscreen` (grim), `window_contract` |

## §3 Files
| Item | | Test |
|---|---|---|
| tessel-wc `environment` block (add after blank line, replace, remove, mode kept / new 0600, `(ok, err, changed)`) | ✅ | `environment_block_add_update_remove`, `environment_parse_…` (bytes match Python) |
| tessel-wc `xinitrc` block (all 6 Python cases incl. adopting standalone `xrandr --output X --primary`, 0700, literal connector, failed replace) | ✅ | `xinitrc_*` (6) |
| rc.xml path from `$TESSEL_WC_PID` cmdline; HDR block read/write (`html.escape`, sorted, before root close) | ✅ | `hdr_overrides_read_and_write_only_managed_block` (bytes match Python) |
| `color_config`: parse/read, ICC validation (O_NONBLOCK, size, header, lcms2 via dlopen), status keyfile (uid, pid alive, version, TESSEL_WC_PID, `-m`), write_colors (lock, backup, merge, escape, append last, self-closing root), rollback | ✅ | `color_*` (9, all 8 Python cases + self-closing root) |

## §4 UI
Window (title, ≤980×780 default, headerbar, `.page-title/.subtitle`, Apply `.primary` insensitive until a change, scroll, frame 300 px), MonitorLayout (sizes ×0.08, ROW/COLUMN placement, snap 20/30, recenter, flash 150 ms, drag, click→tab, add/remove on enable), MonitorWidget (all rows, rotation radio buttons, flip, scale 1–2.5 step 0.125 with `g×` marks, auto scale, Adaptive Sync drop-down from VRR_MODE / VRR_CAPABLE, HDR sensitivity), ColorControls, BrightnessControls, CSS verbatim (`display_style.CSS`, overlay and layout CSS), companion palette: ✅ `ui_headless` (22 checks) and measure_headless screenshot **byte-identical** to the Python window.

## Deviations ⚠
1. YAML: multi-line strings (only a CALLBACK_CMD carrying the primary block) are emitted double-quoted instead of PyYAML's folded single quotes — same value after parsing. Replies are parsed with yaml-rust2 (YAML 1.2: `yes`/`no` stay strings).
2. Python crashes (ValueError) when no monitor is enabled/known (e.g. daemon not running) and shows no window; Rust shows the window with an empty arrangement.
3. The brightness client is built in (copy of tessel-brightness's client), so "Brightness service client is not installed." cannot occur.
4. `Calibrate HDR…` runs `/usr/bin/python3 <exe>/../../tessel-hdr-calibration/hdr_calibration.py` (override `TESSEL_DISPLAYS_HDR_CALIBRATION`).
5. XML/Unicode error message texts come from roxmltree/Rust, not ElementTree/Python.
6. A daemon I/O error during Apply aborts the rest of Apply with a printed error (Python raised a traceback at the same point).

## Gaps ❌
- **Global Settings embeds the Python module** (`TesselDisplaysApp(embedded=True)`, `CONFIG_DATA`, widget tree): the Python files must stay installed until GS is ported. `embedded` exists in the Rust API but nothing consumes it.
- `install_color.py` / `install_waybar.py` steps are not part of this crate.

## Beyond the Python tool

- Apply is a trial: settings go live but are not saved, and a question counts down from 10 seconds. Only Keep Changes saves (`CFG_WRITE`). Revert, Escape, closing the question or the window, or no answer put back the daemon settings and tessel-wc's `rc.xml`, `environment` and `xinitrc`. A failed Apply reverts without asking. Tests: `ui_headless`, `tests/run_trial_headless.sh` (real daemon).
- Brightness, contrast and dimming apply as the slider moves and are not part of the trial.
- `CFG_DEL` with `ORDER` clears the saved order, so a revert can return to having none.
- The layout preview arranges a turned display (90 or 270 degrees) by its turned size when it is turned, when its mode changes, and when Apply saves the arrangement. The Python tool used the unturned size there, so the saved `ALIGN` was wrong and the shapes overlapped or snapped to the middle. After Apply the preview is rebuilt from the daemon's new state, not from each tab's copy from when the window opened. Tests: `a_turned_display_keeps_its_turned_size_and_alignment`, `a_turned_display_stays_turned_in_the_preview_after_apply`.

Intentional difference from way-displays: arrangements of more than one row or column (issue #44), such as three screens side by side and a fourth above the middle one. ARRANGE, ALIGN and ORDER can only describe a single row or column, so Apply flattened these into one row. When the preview has screens both side by side and above one another, Apply now also saves `POSITION: {<description>: {X: …, Y: …}}`, in pixels of each screen's turned mode, gaps closed. The daemon arranges every shown screen that has a POSITION by it: each keeps the side of the neighbour it was saved against and how it lined up with it (start, end, middle, or the same share of its length), at its current scale, without overlaps and with gaps closed (a screen that is off or unplugged leaves no hole); screens without one follow in a row on the right. A single row or column is still saved as ARRANGE, ALIGN and ORDER only, and an Apply that makes one removes a saved POSITION (`CFG_DEL` with POSITION clears it; Revert puts it back). Files without POSITION load and place screens exactly as before; the daemon writes POSITION only when it has one. way-displays ignores the key. Tests: `daemon::layout::tests` (`saved_positions_place_screens_in_two_dimensions`, `settle_keeps_sides_and_lining_up_without_overlaps`, `only_rows_and_columns_together_are_two_dimensional`), `a_monitor_above_the_middle_of_three_stays_there`, `moving_back_into_a_row_removes_the_saved_positions_and_revert_restores_them`, `row_and_column_files_load_and_save_as_before`, and `tests/run_layout_headless.sh` (real daemon and window, four outputs in a private nested tessel-wc: an old ROW file, a T applied and reverted, kept and saved, restored by a new daemon, shown in the window, and back into one row).

Intentional difference from way-displays: saved settings follow a monitor to another connector (issue #9). An entry saved as `"<make> <model> <serial> (<connector>)"` also matches the same monitor on another connector, unless an entry matches it the way-displays way, the monitor has no make or model, or an identical monitor is connected too (rules in contracts/tessel-displays.md §2). The Displays window shows these settings and, on Apply, moves them to the current connector. way-displays ignores such entries until everything is set again. Tests: `daemon::layout::tests` (`the_issue_file_*`, `identical_monitors_never_follow_a_connector`, …), `saved_settings_follow_a_monitor_that_comes_back_on_another_connector`, `saving_moves_only_that_monitors_entries_to_its_connector`, `adaptive_sync_set_back_to_automatic_leaves_no_entry_for_the_monitor`.

Intentional difference from way-displays: the saved settings never leave the user without a screen (issue #89). When `DISABLED` entries, the lid rule and manual choices together would turn off every screen, one stays on: the laptop panel first, or another screen first while the lid is reported closed. `cfg.yaml` is not changed, and the saved layout applies again once another screen is connected. The login screen uses the same rule. `tests/run_last_screen_headless.sh` runs it with the real daemon. tessel-wc has its own safety net for when the daemon is not running.

Intentional difference from way-displays: automatic scale aims for 135 dpi under 20 inches and 110 dpi above when `AUTO_SCALE_DPI` is 96, and stops at 2.5 without `AUTO_SCALE_MAX`. way-displays divided by 96, which made laptop panels far too large (2.75 on a 13 inch 2880×1920).

Intentional difference from the Python tool: when the compositor reports a renderer without output colour transforms (`icc_supported=false`: GLES2 or software rendering), the HDR switch cannot be turned on and its tooltip and the colour status line say that HDR needs the Vulkan renderer (issue #14). The Python tool let it be switched on and tessel-wc silently kept the screen in SDR. `ui_headless`: `hdr_cannot_be_turned_on_without_the_vulkan_renderer`.

Addition to way-displays: mirroring (issue #85). "Mirror another display" on each monitor's tab saves `MIRROR: {<description>: <description of the other>}`; the daemon asks tessel-wc for it over the control socket (`mirror-output`), before the layout. The row is hidden with one monitor or an older tessel-wc. The mirror leaves the arrangement, its source's shape says "Also on …", and Primary, scaling, Adaptive Sync and HDR are greyed out for it. Apply, the countdown and Revert cover it like any other change. way-displays ignores the key. Tests: `daemon::tests` (mirrors…, without_mirrors…, a_refused_mirror…), `daemon::layout::tests` (mirror_entries…, only_what_differs…), `choosing_a_mirror_saves_it_and_keeps_the_arrangement`, `a_mirrored_screen_leaves_the_arrangement_and_is_saved_and_reverted` (window) and `tests/run_mirror_headless.sh` (real daemon and compositor).
