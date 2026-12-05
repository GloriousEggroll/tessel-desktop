//! The `org.tessel.Disks` application: one window per running instance; a
//! second launch raises it.

use crate::udisks::LiveBackend;
use crate::ui::DisksWindow;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;
use tessel_disks_engine::caps::Tools;

pub const APP_ID: &str = "org.tessel.Disks";

pub fn run() -> glib::ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    if argv.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("Usage: tessel-disks\n\nPartition editor: create, delete, resize, move, copy and format partitions.");
        return glib::ExitCode::SUCCESS;
    }
    tessel_core::i18n::initialize();
    glib::set_prgname(Some(APP_ID));
    glib::set_application_name(&tessel_core::tr!("Disks"));
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::default());
    tessel_gtk::theme::attach_application(&app);
    let window: Rc<RefCell<Option<DisksWindow>>> = Rc::new(RefCell::new(None));
    app.connect_activate(move |app| {
        let current = window.borrow().clone();
        let current = match current {
            Some(existing) if !existing.closed.get() => existing,
            _ => {
                let created = DisksWindow::new(app, Rc::new(LiveBackend::default()), Tools::detect());
                created.refresh();
                window.replace(Some(created.clone()));
                created
            }
        };
        current.window.unminimize();
        current.window.present();
        let still = current.window.clone().upcast::<gtk::Window>();
        tessel_gtk::utils::raise_window(APP_ID, &still, |w| w.get_visible());
    });
    // Only the program name: GTK options are not offered.
    app.run_with_args(&argv[..1.min(argv.len())])
}
