# tessel-printers — library API (for the UI and the dock)

Crate `tessel-printers`, lib `tessel_printers`, bins `tessel-printers` (the
GTK4 manager window and tray popup, see "UI" below) and
`tessel-printers-status` (dock status stream).
Dependencies: tessel-core, tessel-gtk, glib, gio, gtk4, serde_json, libc;
links `libcups` (2.4). The GTK UI lives in the lib (`ui`, `app`) so Global
Settings can embed it; `tessel-printers-status` does not link the lib: it
compiles the backend modules itself (`#[path]` modules, `test = false`, its own
`-lcups` from build.rs), so the resident status stream never loads GTK
(VmRSS 14.0 MB instead of 26.7 MB, debug build, offline).

## Threading

Every `PrintBackend` method **blocks** (socket I/O to cupsd). Call them from a
worker thread (`std::thread::spawn` / `gio::spawn_blocking`) and hand results
back to the GTK main loop; never call them on the main thread.
`CupsBackend` is `Send + Sync`; share it as `Arc<dyn PrintBackend>`. Each call
opens its own connection and installs libcups' password callback only for the
calling thread and only for that call, so concurrent calls from several
threads are fine.

Slow calls: `devices()` (CUPS-Get-Devices runs every CUPS backend; up to
~8 s, `cups::DEVICE_TIMEOUT`), `drivers("")` (thousands of PPDs on a full
system; ~0.15 s for 30 in the test chroot), `add_printer` with
`DriverChoice::Everywhere` (cupsd queries the printer). Everything else is a
single IPP round trip on the local socket.

## Backend (`tessel_printers::backend`, re-exported at the crate root)

```rust
pub trait PrintBackend: Send + Sync {
    fn server_available(&self) -> bool;
    fn printers(&self) -> Result<Vec<Printer>, PrintError>;
    fn jobs(&self, which: WhichJobs, only_mine: bool) -> Result<Vec<Job>, PrintError>;
    fn cancel_job(&self, id: i32) -> Result<(), PrintError>;
    fn hold_job(&self, id: i32) -> Result<(), PrintError>;
    fn release_job(&self, id: i32) -> Result<(), PrintError>;
    fn restart_job(&self, id: i32) -> Result<(), PrintError>;   // reprint a retained finished job
    fn move_job(&self, id: i32, printer: &str) -> Result<(), PrintError>;
    fn cancel_all_jobs(&self, printer: &str) -> Result<(), PrintError>;
    fn pause_printer(&self, name: &str) -> Result<(), PrintError>;
    fn resume_printer(&self, name: &str) -> Result<(), PrintError>;
    fn set_accepting(&self, name: &str, accepting: bool) -> Result<(), PrintError>;
    fn set_default(&self, name: &str) -> Result<(), PrintError>;       // server default
    fn set_shared(&self, name: &str, shared: bool) -> Result<(), PrintError>;
    fn set_details(&self, name: &str, description: &str, location: &str) -> Result<(), PrintError>;
    fn delete_printer(&self, name: &str) -> Result<(), PrintError>;
    fn add_printer(&self, request: &AddPrinter) -> Result<(), PrintError>;
    fn devices(&self) -> Result<Vec<Device>, PrintError>;              // sorted + de-duplicated
    fn drivers(&self, make_model_filter: &str) -> Result<Vec<Driver>, PrintError>;
    fn options(&self, name: &str) -> Result<PrinterOptions, PrintError>;
    fn set_default_options(&self, name: &str, options: &[(String, String)]) -> Result<(), PrintError>;
    fn print_test_page(&self, name: &str) -> Result<i32, PrintError>; // job id
}
```

Types (all `Clone + Debug + PartialEq`; `to_json()` on Printer/Job/Device/Driver
instead of serde derives, because serde's `derive` feature is not in the
vendored lock):

- `Printer { name, description /*printer-info*/, location, make_model, device_uri,
  state: PrinterState{Idle,Printing,Stopped}, state_message, reasons: Vec<String> /*no "none"*/,
  accepting, is_default, shared, temporary, queued_jobs: u32, supplies: Vec<Supply> }`
  + `Printer::named(name)`, `display_name()` (info, else queue name).
- `Supply { name, kind, level_percent: Option<u8> /*unknown → None*/, color: Option<String> }`.
- `Job { id, printer /*queue*/, title, user, state: JobState, state_reasons, size_kb,
  pages_completed: Option<u32>, created: i64, completed: Option<i64> }`;
  `JobState {Pending, Held, Processing, Stopped, Canceled, Aborted, Completed}` with
  `is_active()`, `label()`, `keyword()`.
- `WhichJobs {Active, Completed, All}`.
- `AddPrinter { name, device_uri, driver: DriverChoice, description, location, shared }`,
  `DriverChoice { Everywhere, Ppd(String), Raw }`. `validate_add()` runs first (also in
  `FakeBackend`): queue-name rules, non-empty URI, Everywhere only for ipp/ipps/dnssd URIs.
- `Device { uri, class, info, make_model, device_id, location }` + `driverless()`,
  `scheme()`, `label()`, `rank()`, `id_field(&["MDL"])`; `sort_and_dedup_devices()`
  (network IPP first; same URI or same make/model+serial / same DNS-SD name dropped).
- `Driver { ppd_name, make, make_model, language, device_id }`;
  `best_driver(&Device, &[Driver]) -> Option<usize>` (IEEE-1284 MDL match >
  exact normalized make/model > prefix > same series; `None` when nothing fits —
  then offer `DriverChoice::Everywhere` for `device.driverless()` devices).
  `drivers(filter)`: empty = all; otherwise the server is asked for the
  filter's first word as `ppd-make` (`Hewlett-Packard` → `HP`) and the result
  is ranked by similarity to the whole filter.
- Queue names: `valid_queue_name(&str)` (cupsd rules: < 128 bytes, no control/space/DEL,
  `/ \ ? ' " # @`), `suggest_queue_name(make_model_or_info)`,
  `unique_queue_name(text, &existing)` (adds `_2`, `_3`, case-insensitive).
- `PrintError { NotAuthorized, Cancelled, ServerUnavailable, NotFound, NotPossible(String),
  Invalid(String), Other(String) }`; `Display` is translated and user-presentable
  (`Other` / `NotPossible` include the server text `cupsLastErrorString()`).
- `login_name()` — the user job events compare against.

### Options (`tessel_printers::options`)

`PrinterOptions { media, sides, color_mode, quality }`, each
`OptionChoice { supported: Vec<String>, default: Option<String> }`. Quality is
exposed as keywords `draft|normal|high` (IPP enums 3/4/5). Option names for
`set_default_options`: `media`, `sides`, `print-color-mode`, `print-quality`
(others are sent as keywords; `copies`/`number-up` as integers). Labels:
`media_label("iso_a4_210x297mm") == "A4"`, `sides_label`, `color_mode_label`,
`quality_label`, `option_value_label(option, value)`, `option_label(option)`.
Raw queues report no `*-supported` values (the UI should hide the section);
PPD/driverless queues do.

### CupsBackend (`tessel_printers::CupsBackend`)

- `CupsBackend::new()` — the user's server (`cupsServer()`: client.conf, `CUPS_SERVER`,
  normally `/run/cups/cups.sock`).
- `CupsBackend::with_server("/path/sock" | "host[:port]")` — explicit server (tests).
- `server() -> (host_or_socket, port)`.
- Authentication: on the local socket, members of CUPS' `SystemGroup` (wheel/sys on
  Fedora) pass admin operations by peer credentials without any prompt. Otherwise libcups
  asks the installed authenticator:
  `set_authenticator(Some(Arc::new(|req: &AuthRequest| -> Option<Credentials>)))`
  or `.with_authenticator(..)`. `AuthRequest { prompt, resource, username_hint, attempt }`,
  `Credentials { username, password }`. It runs **on the worker thread** doing the call
  and may block (e.g. wait on a channel for a dialog shown on the main thread). `None`
  → `Err(Cancelled)`. No authenticator → `Err(NotAuthorized)`. At most
  `MAX_AUTH_ATTEMPTS` (3) prompts per operation, then `Err(Cancelled)`.

### FakeBackend (`tessel_printers::testing`, always compiled)

```rust
let fake = Arc::new(FakeBackend::with_user("alice"));   // or ::new() = login name
fake.add_printer_named("Office");                       // or insert_printer(Printer)
let id = fake.add_job("Office", "report.pdf", "alice", JobState::Pending);
fake.update_printer("Office", |p| p.reasons = vec!["media-empty-error".into()]);
fake.finish_job(id, JobState::Completed, &[]);
fake.fail("pause_printer", PrintError::NotAuthorized);  // until clear_failures()
fake.fail_once("devices", PrintError::ServerUnavailable);
fake.set_available(false);                               // every call → ServerUnavailable
fake.set_devices(..); fake.set_drivers(..); fake.set_options("Office", opts);
assert_eq!(fake.calls(), vec!["pause_printer Office"]); // call log; clear_calls()
fake.state()                                              // MutexGuard<FakeState> for anything else
```
Semantics follow CUPS: cancel/finish move jobs out of `Active` (cancel of a
finished job → `NotPossible`), hold only pending, release only held, restart
only finished jobs, move/cancel-all need an existing queue, pause = `Stopped` +
`paused` reason, one default, add = add-or-modify, delete drops the queue's
jobs, test page needs an accepting queue. `RecordingNotifier` (in `notify`)
records notifications.

## Monitor (`tessel_printers::monitor`)

```rust
let mut monitor = Monitor::new(backend.clone());   // with_user(backend, "alice") in tests
let (snapshot, events) = monitor.poll();            // blocking; first poll → no events
```
`Snapshot { available, printers, active_jobs /*all users*/, finished_jobs }`
(`finished_jobs` = jobs that left the active list since the previous poll, with
their final state — an addition to the original plan so `diff` stays pure).
`diff(old, new)` / `diff_for_user(old, new, user)` → `Vec<Event>`:
`JobFinished{job}`, `JobFailed{job, reason}` (aborted; cancelled jobs give no
event), `PrinterNeedsAttention{printer, reason}` (once per onset; a different
problem keyword is a new onset), `PrinterBackToNormal{printer}`. Only `user`'s
jobs make job events; nothing is reported while either snapshot is
unavailable, and the monitor keeps the last good snapshot across a cupsd
restart, so old problems are not re-announced.
`attention(&Printer) -> Option<Attention{key, text}>`: an error-ish reason
(`*-error`, or media-empty/media-jam/toner-empty/cover-open/offline/…
without suffix; `*-warning`/`*-report` never) or the queue being stopped
(`Paused` when the reason is `paused`). `reason_text(reason) -> Option<String>`
(suffix stripped, `None` for uninteresting ones such as
`cups-waiting-for-job-completed`).

## Settings (`tessel_printers::settings`)

`~/.config/tessel/printers/settings.json` (`settings_path()`):
`{"tray_icon": "auto"|"always"|"never", "notify_finished": true, "notify_problems": true}`.
`Settings { tray_icon: TrayIcon, notify_finished, notify_problems }`,
`load()` / `load_from(path)` (defaults per missing/invalid key, defaults for
unreadable/oversized/non-object files), `save(&s)` / `save_to(path, &s)` (0600
file, 0700 dir, atomic, unknown keys kept), `stamp(path)` (mtime+len).
There is no packaged system default file; defaults are in code.
The status stream re-reads the file on every poll, so the UI just saves.

## Notifications (`tessel_printers::notify`)

`trait Notifier { fn notify(&self, summary, body) }`, `DbusNotifier`
(org.freedesktop.Notifications on the session bus, app name `Printers`, icon
`printer`, urgency normal, category `device`), `RecordingNotifier`,
`notification_for(&Event, &Settings) -> Option<(summary, body)>`
(back-to-normal is never announced). Only the status stream sends them; the
UI should not, or users get duplicates.

## Status stream: `tessel-printers-status`

CLI: `tessel-printers-status [--watch | --once]`; `--watch` (default, what the
dock runs with no arguments) keeps running; `--once` prints one line and
exits; `-h/--help` prints usage (exit 0); anything else → usage + error on
stderr, exit 2. Exits 0 when stdout closes (SIGPIPE ignored → EPIPE); SIGTERM /
SIGINT terminate it. It never exits because cupsd is down or restarts.
Polls every 5 s, every 2 s while jobs are active. Prints a line (flushed) only
when it differs from the previous one. Python `json.dumps` formatting
(`", "`/`": "`, non-ASCII escaped), keys in this order:

```json
{"text": "", "tooltip": "Printing 2 documents\nOffice: Out of paper", "class": ["printing", "attention"], "visible": true, "jobs": 2, "printers": 3}
```
- `text`: always `""` (the dock shows its own printer icon).
- `tooltip`: translated; lines joined by `\n`: `Printing 1 document` /
  `Printing {count} documents` (active jobs of all users), one
  `{printer}: {reason}` per printer needing attention (printer = info or queue
  name), `Printers` when idle, `Printers: the printing service is not running`
  when cupsd is unreachable.
- `class`: subset of `["printing", "attention"]` in that order, or `["offline"]`; `[]` when idle.
- `visible`: `tray_icon` `always` → true, `never` → false, `auto` → active jobs or
  attention (false while offline).
- `jobs`: number of active jobs (all users). `printers`: number of queues (0 offline).

Notifications (when `notify_finished` / `notify_problems` are on): job finished,
job failed, printer needs attention — for the current user's jobs only.
The loop is `status::StatusLoop` (`step()` / `run(emit, sleep)`) for tests.

## UI (`tessel_printers::ui`, `tessel_printers::app`)

Everything blocking runs on worker threads (`ui::store::spawn` = `gio::spawn_blocking`
+ a main-loop future); results reach the widgets on the GTK main loop and are
dropped once the view is closed.

```rust
// The real print system: CupsBackend::new() with the password dialog installed.
let backend: Arc<dyn PrintBackend> = tessel_printers::ui::cups_backend();
// Standalone window (not shown; present manager.window):
let manager = Manager::new(Options { backend, settings_path, application: Some(app) });
// Embedded (Global Settings): the same widget tree without a window; dialogs
// are transient for `host`. Put `manager.root` in the page.
let manager = Manager::new_embedded(Options::new(backend), &host_window);
manager.refresh();        // reload settings + poll now (page activated)
manager.close_dialogs();  // Add Printer / confirmation (page deactivated)
manager.store.set_active(false); // stop polling (also automatic on unmap)
manager.close();          // for good: no polls, late results ignored
manager.select("Office"); // select a queue (once it exists)
```

- `ui::store::Store`: `Monitor` polled on a worker while active (2 s with active
  jobs, 5 s otherwise; `set_active` follows the root widget's map/unmap),
  `call(refresh, work, done)` for operations, `set_want_completed` for the
  Completed queue view, `polls()` / `polling()` / `busy()` for tests.
- `ui::manager::Manager`: printers list (state line, Default badge, job count,
  supply bars), details (Make Default, Pause/Resume, Print Test Page, Remove
  with confirmation, Accepting jobs, Share on the network, Description/Location
  + Apply, default option drop-downs from `options()`, model / masked
  connection / queue name), print queue (All printers / one printer, Active /
  Completed, Hold/Release, Move To, Cancel, Print Again, Cancel All), the
  settings block (tray icon, two notification switches, saved at once to
  `settings_path`) and an inline message line (`PrintError` Display text).
  Every widget the tests drive is a pub field.
- `ui::add::AddDialog`: discovery (`devices()` on a worker, generic entries
  without an address hidden), "Enter an address…" (`ui::manual_uri_error`:
  ipp, ipps, socket, lpd, smb, http, https), name prefilled with
  `unique_queue_name`, checked live (`valid_queue_name` / `validate_add` text,
  "already exists"), driver: Driverless (recommended) for `driverless()`
  devices, else a searchable driver list (`drivers(make_model)`, all drivers if
  that is empty or on "Show All", `best_driver` preselected) or No driver
  (raw). Add → `add_printer`, the new queue is selected.
- `ui::auth::dialog_authenticator() -> Authenticator`: shows `auth::show_dialog`
  on the main loop (via `MainContext::invoke`) and blocks the calling worker on
  a channel; Cancel / Escape / closing → `None`. Called on the main thread it
  returns `None` (would deadlock). The password entry is cleared after
  answering and never logged. `auth::open_dialogs()` for tests.
- `ui::popup::PrintersPopup::new(app, backend, edge, offset, open_settings)`:
  layer-shell popup through `tessel_gtk::popup::PopupController` (group
  `service_apps`): active jobs with Cancel, printers with Pause/Resume,
  "Printer settings…".
- `ui::mask_uri`, `printer_state_text`, `job_detail_text`, `device_kind_text`, …:
  pure text helpers (unit tested).
- `app::PrintersApp::new(id, Hooks { backend, settings_path, event_log })`:
  unique `org.tessel.Printers` (`HANDLES_COMMAND_LINE`); `handle(&Args)`,
  `show_manager()`, `toggle_popup(edge, offset)`. A dismissed popup is
  destroyed (polling stops); the process exits with its last window.

### CLI: `tessel-printers`

`tessel-printers [-h] [--settings] [--popup] [--popup-edge {top,bottom,left,right}] [--popup-offset N]`
(`--opt=value` too; `args::parse`). No arguments or `--settings`: open or present
the manager window. `--popup`: toggle the tray popup at that edge/offset (a launch
from another edge moves it). Errors: usage + message on stderr, exit 2 (checked
before registering, so no second instance starts); `-h` prints help, exit 0.
Later launches are forwarded to the running instance.

Test hook (`demo`): only when `TESSEL_PRINTERS_FAKE=1` **and**
`TESSEL_PRINTERS_UI_ISOLATED_TEST=1` are set and `XDG_RUNTIME_DIR` is not
`/run/user/1000`, the binary uses `demo::demo_backend()` (a populated
FakeBackend) instead of CUPS and appends shown views to `$TESSEL_PRINTERS_TEST_LOG`.
