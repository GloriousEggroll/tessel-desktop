# tessel-printers — status

New component (no Python original): CUPS printer and print-queue management.
This crate is the backend half (CUPS FFI, monitor, settings, dock status
stream); the GTK UI (`src/main.rs` is a placeholder) is built separately on
top of it. API and status contract: API.md. New user-visible strings: STRINGS.md.

Tests: `cargo test -p tessel-printers` = unit tests (`--lib`, 33), the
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
