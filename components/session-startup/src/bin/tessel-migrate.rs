//! `tessel-migrate`: move a desktop-suite home to Tessel's layout once (autostart runs it).
//! `tessel-migrate --compositor`: copy the labwc configuration to tessel-wc's once,
//! before the compositor starts (tessel-session-launch runs it).

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--compositor") {
        std::process::exit(tessel_session_startup::compositor::main());
    }
    std::process::exit(tessel_session_startup::migrate::main());
}
