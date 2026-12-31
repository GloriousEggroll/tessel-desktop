# tessel-login (Tessel Login) — parity

Contract: `contracts/tessel-login.md`. Python: `~/tessel-bluetooth/tessel-login`.
Binaries: `tessel-login` (login_ui.py), `tessel-login-helper` (login_settings_helper.py),
`tessel-session-transition` (session_transition.py). Library `tessel-login`: `protocol` (login_protocol.py),
`transition` (login_transition.py), `desktop_fade`, `ui`, `hardening`. Model additions
(`User`, `users()`, `Session::request()`) are in `crates/locking/src/login_model.rs`.

Tests: `cargo test -p tessel-login` (unit: 14 protocol + 14 helper incl. login_model copy; 4 helper_cli)
and `cargo test -p tessel-locking --lib login_model` (7); UI: `tests/run_headless.sh` (15 checks, private
2-output headless tessel-wc, private bus as session+system bus, fails on any service activation);
measurements: `tests/measure.sh`.

| Contract item | Status | Test |
|---|---|---|
| Frame bytes (`=I` native length, `json.dumps(ensure_ascii=False)`, separators, key order, escapes) | byte-identical to Python reference frames | protocol::frames_are_byte_identical_to_python_exchange; ui real_greetd_sign_in_* (password frame on the wire) |
| MAX_FRAME, size 0, truncated/EOF, non-JSON, non-object, bad `type` → fail closed | yes | protocol::malformed_backend_frames_fail_closed, malformed_reply_mid_conversation_fails_closed |
| Oversized request never sent | yes | protocol::oversized_request_is_never_sent |
| State machine, reset-before-create, info/error ack without `response`, 2FA, start only after success | yes | protocol::password_second_factor_and_info_before_session_start |
| auth_error / description / missing / null description texts | yes | protocol::wrong_password_cannot_start_session, backend_error_description_is_shown_without_session |
| Socket loss / missing socket → generic message | yes | protocol::backend_disconnect_cannot_start_session, missing_socket_reports_unavailable |
| Unexpected auth_message in reset/start; unsupported prompt → cancel | yes | protocol::unexpected_and_unsupported_messages_fail_closed |
| Generation counters, stale results, cancel race | yes | protocol::stale_authentication_success_after_cancel_is_ignored, cancel_race_never_creates_or_starts_a_session |
| start_session only from `ready` + current generation, once; launching not cancellable | yes | protocol::fade_completion_cannot_launch_without_current_authentication |
| Username ≤256 / response ≤4096 UTF-8 bytes, NUL | yes (inclusive limits) | protocol::invalid_credentials_are_rejected_before_transmission |
| Timeouts 5 s connect / 120 s IO | implemented (poll connect, SO_RCV/SNDTIMEO) | not timed in tests |
| Session.request quoting, tessel-wc `--startup` rule | yes | login_model::session_request_quotes_for_greetd_shell |
| users() (UID_MIN, shells, gecos, casefold sort) | yes (NSS via getpwent) | login_model::users_follow_python_rules |
| Root helper: euid/argv refusal, 32768 limit, symlink refusal, exact keys, Python `==` on `expected`, from_dict errors, session check, realpath(strict) error texts, suffix, S_IROTH/S_IXOTH | yes; error strings diffed against Python | helper tests (9) + helper_cli (production binary, unprivileged) |
| Helper output `json.dump(indent=2)`+`\n`, 0644, atomic, temp removed on failure | byte-identical | config_bytes_match_python_json_dump, writes_atomically_*, failed_replace_removes_the_temporary |
| Automatic sign-in verb (Tessel addition, §6.3): `[initial_session]` on/off, other lines kept, user/session/shape refusals, symlink/dir/missing file, TOML + shell quoting | yes | helper autologin_on_and_off_keeps_the_rest_of_the_file, autologin_refuses_other_users_sessions_and_requests, autologin_session_commands_cannot_inject; `cargo test -p tessel-locking --lib login_autologin` (6); Global Settings desktop_headless login_settings_turn_automatic_sign_in_on_and_off |
| Keyring unlock at automatic sign-in (Tessel addition, §6.4): `keyring_unlock` sealed with systemd-creds for the pkexec caller only, other users' sealed files removed, off removes all | yes | helper autologin_seals_the_keyring_unlock_for_the_signed_in_user_only (fake systemd-creds); `cargo test -p tessel-locking --lib login_keyring_unlock` (3); pam-tessel-keyring automatic_sign_in_hands_only_the_unsealed_secret_to_the_users_helper; tessel-keyring auto_unlock (4) + tests/auto_unlock_cli.rs; Global Settings desktop_headless login_settings_automatic_sign_in_unlocks_the_keyring |
| Helper links no GTK | yes (glib/gio/libc only) | helper_cli::helper_does_not_link_gtk |
| Fade (smoothstep, deadline+150 ms, cancel) | yes | ui success_fades_before_handoff_*, desktop_cover_* |
| session_transition (2 windows, keyboard NONE, zone -1, ≤2 s, quit once) | yes | ui desktop_cover_expires_and_does_not_take_keyboard_focus |
| Greeter UI: idle/wake, keys, pointer per monitor, idle timeout, a11y mirroring, orca launch, power confirmation, equal 44 px actions, chevron, OSK local typing, visual family | yes | ui (11 ported checks) |
| --preview (1 window, close button, inert submit, no power, no greetd, no reader) | yes | ui preview_is_windowed_and_inert; measure.sh screenshot = Python's |
| logind CanX/Suspend(false), never during launching | yes | ui fake_logind_controls_power_buttons |
| CLI: `--bogus` exit 2, no GREETD_SOCK exit 1, bad config exit 1 | yes | measure.sh |
| Core dumps off + PR_SET_DUMPABLE | yes | measure.sh (needs an LD_PRELOAD shim to read smaps — proof it is active) |

## Intentional differences / gaps
- Secrets: GtkPasswordEntryBuffer, one zeroized copy out of GTK, zeroized request frame (Python could not wipe).
- argparse prefix abbreviations (`--prev`) are not accepted.
- Startup failure (no layer shell / GREETD_SOCK) exits 1 with the message (Python printed a traceback from the vfunc).
- Helper JSON syntax-error wording is serde_json's; UTF-16/32 JSON input is rejected (Python auto-detects); non-printable chars in path reprs are not `\u`-escaped.
- `chmod` is `fchmod` on the open fd.
- Tests use a test-only `Options::application_id` per fixture (registered GtkApplications keep a startup ref).
- Real PAM / greetd / logind / polkit are never exercised (fakes only), by design.
- Security review fixes (parity restored, crates/locking login_model): `shlex_split` no longer treats `\$`, ``\` `` and `\<newline>` as escapes inside double quotes (Python posix shlex only escapes `\"`/`\\`; the old port silently changed session `Exec=` argv) — test `login_model::shlex_double_quote_escapes_match_python`; an `UID_MIN` too large for i64 now saturates like Python's unbounded `int()` (hides every account) instead of falling back to 1000 — test `login_model::oversized_uid_min_saturates_like_python`.
- Root helper links libglib/libgio/libgobject (via tessel-core) though it calls no GLib API; Python's helper loaded no GLib. Acceptable under pkexec's sanitized environment; noted for a future tessel-core split.

## Measurements (release, private headless tessel-wc, GSK cairo, 3 rounds, `--preview`)
| | Rust | Python |
|---|---|---|
| time to toplevel mapped | 186–298 ms | 263–330 ms |
| RSS (3 s after map) | ~93.7 MB | ~147.0 MB |
| PSS | ~57.1 MB | ~103 MB |
| binary size | tessel-login 2.5 MB, helper 0.58 MB, tessel-session-transition 0.41 MB | — |
