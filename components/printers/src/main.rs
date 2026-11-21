//! `tessel-printers [--settings | --popup [--popup-edge E] [--popup-offset N]]`:
//! the printer manager window or the tray popup of the unique
//! `org.tessel.Printers` application (see `app` and `args`).

use std::rc::Rc;
use tessel_printers::app::{Hooks, PrintersApp, APPLICATION_ID};
use tessel_printers::{args, demo};

fn main() -> glib::ExitCode {
    tessel_core::i18n::initialize();
    let argv: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    // Validate before registering; the primary re-parses forwarded arguments.
    match args::parse(argv.get(1..).unwrap_or(&[])) {
        Ok(parsed) if parsed.help => {
            print!("{}", args::HELP);
            return glib::ExitCode::SUCCESS;
        }
        Ok(_) => {}
        Err(error) => {
            eprint!("{}", args::USAGE);
            eprintln!("{error}");
            return glib::ExitCode::from(2);
        }
    }
    let mut hooks = Hooks::default();
    if demo::test_mode_from_env() {
        // Isolated GUI tests only (private compositor and bus): never CUPS.
        let fake = demo::demo_backend();
        hooks.backend = Rc::new(move || fake.clone() as std::sync::Arc<dyn tessel_printers::PrintBackend>);
        hooks.event_log = std::env::var_os(demo::EVENT_LOG_ENV).map(Into::into);
    }
    PrintersApp::new(APPLICATION_ID, hooks).run(&argv)
}
