# tessel-printers — status

New component (no Python original): CUPS printer and print-queue management.
Backend (CUPS FFI, monitor, settings, dock status stream) plus the GTK4 UI
(manager window, Global Settings page, Add Printer, password dialog, tray
popup). API, CLI and status contract: API.md. New user-visible strings:
STRINGS.md.

Tests: `cargo test -p tessel-printers` = unit tests (`--lib`, 41), the
`testing` doctest, and `tests/private_cupsd.rs` (harness = false): a private,
non-root cupsd started in the foreground with every directory in a fresh
temporary folder, `Listen <dir>/sock` only, Browsing off, `FileDevice Yes`,
queues on `file:/dev/null` that stay paused, and a private ServerBin whose only
backend is a fake discovery script. As root (build chroot) it re-runs itself as
`mockbuild`/`nobody` via runuser; it skips when /usr/sbin/cupsd is missing.
`CUPS_SERVER`, `CUPS_SERVERROOT`, `CUPS_STATEDIR` and `HOME` point into the
private folder before the first libcups call and the test asserts both
`CupsBackend::new()` and `with_server()` target the private socket.

| Item | Status | Test |
|---|---|---|
| libcups FFI by hand (`ffi.rs`), all unsafe in `ffi.rs` + `cups.rs`; one `http_t` per call; ippDelete/httpClose by RAII | done | every private_cupsd step |
| `server_available`, ServerUnavailable when cupsd is gone | done | private_cupsd (kill own cupsd by PID), `cups::tests::unavailable_socket_fails_closed` |
| printers (CUPS-Get-Printers + CUPS-Get-Default), all `Printer` fields, supplies from `marker-*` | done | `ipp::tests::printer_group_decodes_every_field`, private_cupsd (no marker data on file: queues) |
| add raw / PPD queue, delete, NotFound | done | private_cupsd |
| add IPP Everywhere queue (`ppd-name=everywhere`) | done, **not tested** (needs a real IPP printer); local validation tested | `backend::tests::add_request_validation` |
| set default (unique), pause/resume, accept/reject, details, shared | done | private_cupsd, fake tests |
| jobs (active/completed/all, mine), hold, release, move, cancel, cancel all (Purge-Jobs purge-jobs=false), restart retained job | done | private_cupsd (paused queues, nothing is processed) |
| test page (banner `testprint`, PDF fallback on document-format-not-supported) | done | private_cupsd: raw queue + sample DYMO PPD queue (paused) |
| options read (media/sides/color/quality supported + default), defaults write via `*-default` | done | private_cupsd (raw and PPD queue, read back), `options::tests` |
| devices (CUPS-Get-Devices) + sort/dedup | done | private_cupsd (fake backend only), `backend::tests::driverless_detection_and_sorting` |
| drivers (CUPS-Get-PPDs, `ppd-make` filter, ranking), `best_driver` | done | private_cupsd (30 PPDs in chroot), `backend::tests::best_driver_*` |
| peer-credential admin access on the local socket (no prompt) | done | private_cupsd (authenticator call count 0) |
| password callback, None → Cancelled, no authenticator → NotAuthorized | done | private_cupsd second cupsd with `PeerCred Off` |
| wrong password → retry, max 3 prompts; panicking authenticator → cancel | done; the limit is tested by calling the C callback directly, **not** against a server (that would need PAM in cupsd) | `cups::tests::password_callback_limits_attempts_and_cancels` |
| PrintError mapping + translated Display | done | `backend::tests::ipp_status_mapping_and_messages` |
| FakeBackend semantics + call log + scripted errors | done | `testing::tests::*`, doctest |
| monitor snapshot/diff/events, reason texts, attention onset rules | done | `monitor::tests::*` |
| settings JSON load/save | done | `settings::tests::*` |
| status JSON lines, tray_icon visibility, intervals, dedup, settings re-read, survives cupsd down | done | `status::tests::*`; private_cupsd runs the real binary (`--once` on/offline, `--watch` stays up while offline) |
| notifications via org.freedesktop.Notifications | done (`DbusNotifier`) | texts/switches with `RecordingNotifier`; the D-Bus sender itself is **not tested** (no real notifications sent) |

## UI

Tests: `ui::tests`, `args::tests`, `demo::tests` (in `--lib`), and
`tests/ui_headless.rs` (harness = false, 14 checks) through
`tests/run_headless.sh`: private nested headless tessel-wc, private D-Bus without
service directories (fails on any activation), private HOME/XDG dirs,
`CUPS_SERVER` pointing at a missing socket, every backend a `FakeBackend`
(`demo::demo_backend()` or wrappers that call the authenticator / block
discovery). Without `PRINTERS_UI_ISOLATED_TEST=1` the binary skips.
`SCREENSHOTS=<dir>` adds a light and a dark pass (suite palette + GTK
preference) saving grim screenshots.

| Item | Status | Test (ui_headless unless noted) |
|---|---|---|
| list: name, state line (Printing “title” / Ready / Paused / reason / Not accepting jobs), Default badge, job count, coloured supply bars with tooltips; default printer selected | done | printers_list_states_default_jobs_and_supplies, `ui::tests::printer_state_lines` |
| device URI passwords masked everywhere | done | printers_list_… (no label/tooltip contains it), `ui::tests::uri_passwords_are_masked` |
| Make Default, Pause/Resume, Accepting jobs, Share on the network, Print Test Page reach the backend and update the view | done | printer_actions_reach_the_backend_and_update_the_view |
| Remove with confirmation (Cancel leaves it) | done | remove_asks_for_confirmation |
| Description/Location applied only with Apply; polls keep what is typed | done | details_are_applied_explicitly |
| default options (paper size, two-sided, colour, quality) from `options()`, hidden for raw queues; refused change reverts + message | done | default_option_dropdowns_set_printer_defaults |
| queue: Hold/Release, Move To, Cancel, Completed view with Print Again, printer filter, Cancel All, "No print jobs." | done | queue_actions_views_and_cancel_all |
| Add Printer: discovery on a worker (UI responsive, spinner), sort/dedup + labels, driverless, driver list with best match + search + Show All, typed address (scheme check), live name errors, refused add stays open, success selects the queue, Cancel/Back leave nothing, late discovery results dropped | done | add_printer_driverless_driver_and_address |
| inline errors (PrintError Display text), dismissable | done | operation_errors_are_shown_inline |
| service not running: empty state, keeps polling, recovers by the timed poll | done | server_unavailable_state_and_recovery |
| password dialog: prefilled user, accept → credentials to the worker, Cancel / Escape → Cancelled, password never in a label, cleared afterwards | done (with a FakeBackend wrapper that calls the real `dialog_authenticator`) | password_dialog_answers_the_backend |
| settings block saved at once and read back | done | settings_block_persists_immediately |
| polling only while visible (2 s / 5 s), stops when hidden or closed | done | polling_follows_visibility |
| tray popup: jobs + Cancel, printers + Pause/Resume, toggle on second click, edge/offset, "No print jobs.", "Printer settings…" opens the manager in the same process and closes the popup | done | popup_lists_jobs_cancels_and_opens_the_manager |
| single instance, arguments forwarded, local argument errors (exit 2), `--help` | done | binary_is_single_instance_and_validates_arguments (real binary, fake mode), `args::tests` |
| fake mode needs both switches and a private runtime dir | done | `demo::tests::fake_mode_needs_both_switches_and_a_private_runtime_dir` |
| Global Settings page (embedded, polls only while shown, stops on cleanup) | done | gs-applets `printers_page_embeds_the_manager_and_stops_polling` |

UI gaps:
- The UI was never driven against a real cupsd (only FakeBackend); the CUPS
  calls themselves are covered by private_cupsd. The real libcups password
  callback → dialog path is not run end to end (the dialog is tested through a
  wrapper that calls the same authenticator).
- Popup placement against a running Tessel Dock (`GetPopupPlacement`) is not
  tested: the private bus has no dock, so the fallback placement is used.
- Closing Add Printer while `add_printer` is already running does not stop
  the server-side add; the result is ignored.
- Supply bars show level colours only for `#RRGGBB` marker colours; names are in
  the tooltip / accessible label, not printed.
- Screenshots were checked at 1280×720 only (manager 860×760 default size).

## Gaps / notes
- Temporary (auto-created driverless) queues: only what CUPS-Get-Printers
  returns; DNS-SD printers without a queue are not listed as printers (they
  appear in `devices()` through CUPS' dnssd backend).
- Polling: the status stream makes three IPP requests every 5 s (2 s while
  printing). With socket-activated cupsd (`cups.socket` only) this keeps
  cupsd running; on Fedora cups.service normally runs anyway.
- `drivers()` filters by `ppd-make` = the filter's first word; a make spelled
  differently from the PPDs' `Manufacturer` returns nothing.
- No `serde` derives (serde's `derive` feature is not in the vendored lock);
  `to_json()` helpers instead.
