//! Tessel Keyboard service entry point (osk_manager.py): `--background`, `--toggle`,
//! `--show`, `--hide`, `--settings`, `--quit`; a second launch forwards its
//! arguments to the running instance (GApplication `org.tessel.OnScreenKeyboard`).
use gtk::prelude::*;
use tessel_core::single_instance::{resident_start, Start};
use tessel_gtk::gtk;
use tessel_keyboard::manager::{parse_arguments, Action, APPLICATION_ID};
use gtk::gio;

fn main() -> glib::ExitCode {
    tessel_core::i18n::initialize();
    // tessel-keyboard.service is the one resident instance: a dock click while
    // it is down starts the unit and forwards (tessel_core::single_instance).
    // `--quit` and invalid arguments keep the old path.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let resident = match parse_arguments(&args) {
        None | Some(Action::Quit) => Start::Register,
        Some(action) => resident_start(APPLICATION_ID, "tessel-keyboard.service", action == Action::Background),
    };
    if let Start::Failed(message) = &resident {
        eprintln!("{message}");
        return glib::ExitCode::FAILURE;
    }
    let manager = tessel_keyboard::manager::Manager::new(Default::default());
    if resident.launcher() {
        manager.app.set_flags(manager.app.flags() | gio::ApplicationFlags::IS_LAUNCHER);
    }
    let code = manager.app.run();
    drop(manager);
    code
}
