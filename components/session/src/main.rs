//! `tessel-session [--popup] [--menu] [--popup-edge E] [--popup-offset N]`
//! (session_manager.py `__main__`). Every invocation is forwarded to the
//! primary `org.tessel.Session` instance; arguments are validated here first.
//! `tessel-session --session-apps` is the session's app list instead ([`tessel_session::apps`]).

use gtk::prelude::*;
use tessel_session::app::{session_backend_factory, SessionApplication, APPLICATION_ID};
use tessel_session::args::{self, Outcome};

fn main() -> gtk::glib::ExitCode {
    tessel_core::i18n::initialize();
    let argv: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    // The session's app list (issue #50), started once per sign-in by the autostart:
    // no GTK, no primary instance.
    if argv.get(1..) == Some(&["--session-apps".to_owned()][..]) {
        return gtk::glib::ExitCode::from(tessel_session::apps::main() as u8);
    }
    let prog = args::prog(argv.first().map(String::as_str).unwrap_or("tessel-session"));
    match args::parse(argv.get(1..).unwrap_or(&[])) {
        Outcome::Run(_) => {}
        Outcome::Help => {
            print!("{}", args::help(&prog));
            return gtk::glib::ExitCode::SUCCESS;
        }
        Outcome::Error(message) => {
            eprint!("{}", args::error_text(&prog, &message));
            return gtk::glib::ExitCode::from(2);
        }
    }
    gtk::glib::set_prgname(Some(APPLICATION_ID));
    let app = SessionApplication::new(APPLICATION_ID, session_backend_factory());
    app.application().run_with_args(&argv)
}
