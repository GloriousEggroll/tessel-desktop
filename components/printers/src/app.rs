//! The unique `org.tessel.Printers` GtkApplication (`HANDLES_COMMAND_LINE`):
//! every launch forwards its argv to the primary, which opens (or presents)
//! the manager window or toggles the tray popup.

use crate::args::{self, Args};
use crate::backend::PrintBackend;
use crate::ui::{cups_backend, Manager, Options, PrintersPopup};
use gtk::prelude::*;
use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub const APPLICATION_ID: &str = "org.tessel.Printers";

pub type BackendFactory = Rc<dyn Fn() -> Arc<dyn PrintBackend>>;

/// Test seams.
pub struct Hooks {
    /// The print system (default: CUPS with the password dialog), made once per process.
    pub backend: BackendFactory,
    pub settings_path: PathBuf,
    /// Isolated GUI tests only: a file the primary appends `manager` / `popup`
    /// / `popup-hidden` to whenever it shows something.
    pub event_log: Option<PathBuf>,
}

impl Default for Hooks {
    fn default() -> Self {
        Self { backend: Rc::new(cups_backend), settings_path: crate::settings::settings_path(), event_log: None }
    }
}

pub struct Inner {
    pub app: gtk::Application,
    hooks: Hooks,
    backend: RefCell<Option<Arc<dyn PrintBackend>>>,
    pub manager: RefCell<Option<Rc<Manager>>>,
    pub popup: RefCell<Option<PrintersPopup>>,
}

#[derive(Clone)]
pub struct PrintersApp(pub Rc<Inner>);

impl PrintersApp {
    pub fn new(application_id: &str, hooks: Hooks) -> Self {
        glib::set_prgname(Some(application_id));
        let app = gtk::Application::new(Some(application_id), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
        let this = Self(Rc::new(Inner { app: app.clone(), hooks, backend: RefCell::new(None), manager: RefCell::new(None),
                                        popup: RefCell::new(None) }));
        app.connect_startup(|app| tessel_gtk::theme::attach_application(app));
        let weak = this.weak();
        app.connect_command_line(move |_, line| {
            let code = Self::with(&weak).map(|this| this.command_line(line)).unwrap_or(0);
            glib::ExitCode::from(code as u8)
        });
        let weak = this.weak();
        app.connect_activate(move |_| if let Some(this) = Self::with(&weak) { this.show_manager(); });
        let weak = this.weak();
        app.connect_shutdown(move |_| if let Some(this) = Self::with(&weak) { this.shutdown() });
        this
    }

    fn weak(&self) -> Weak<Inner> { Rc::downgrade(&self.0) }

    fn with(weak: &Weak<Inner>) -> Option<PrintersApp> { weak.upgrade().map(PrintersApp) }

    pub fn application(&self) -> &gtk::Application { &self.0.app }

    pub fn manager(&self) -> Option<Rc<Manager>> { self.0.manager.borrow().clone().filter(|m| !m.closed()) }

    pub fn popup(&self) -> Option<PrintersPopup> { self.0.popup.borrow().clone() }

    fn log(&self, event: &str) {
        if let Some(path) = &self.0.hooks.event_log {
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(file, "{event}");
            }
        }
    }

    fn backend(&self) -> Arc<dyn PrintBackend> {
        self.0.backend.borrow_mut().get_or_insert_with(|| (self.0.hooks.backend)()).clone()
    }

    fn command_line(&self, line: &gio::ApplicationCommandLine) -> i32 {
        let words: Vec<String> = line.arguments().iter().skip(1).map(|w| w.to_string_lossy().into_owned()).collect();
        match args::parse(&words) {
            Ok(parsed) if parsed.help => {
                line.print_literal(args::HELP);
                0
            }
            Ok(parsed) => {
                self.handle(&parsed);
                0
            }
            Err(error) => {
                line.printerr_literal(&format!("{}{error}\n", args::USAGE));
                2
            }
        }
    }

    /// What a launch with `args` does in the primary instance.
    pub fn handle(&self, args: &Args) {
        if args.popup {
            self.toggle_popup(&args.edge, args.offset);
        } else {
            self.show_manager();
        }
    }

    /// Open or present (and raise) the manager window.
    pub fn show_manager(&self) -> Rc<Manager> {
        if let Some(manager) = self.manager() {
            if let Some(window) = &manager.window {
                window.unminimize();
                window.present();
                let (id, window) = (APPLICATION_ID.to_owned(), window.clone());
                glib::idle_add_local_once(move || tessel_gtk::utils::raise_window(&id, &window, |w| w.is_visible()));
            }
            self.log("manager");
            return manager;
        }
        let manager = Manager::new(Options { backend: self.backend(), settings_path: self.0.hooks.settings_path.clone(),
                                             application: Some(self.0.app.clone()) });
        self.0.manager.replace(Some(manager.clone()));
        if let Some(window) = &manager.window {
            let weak = self.weak();
            window.connect_close_request(move |_| {
                if let Some(this) = Self::with(&weak) {
                    this.0.manager.replace(None);
                }
                glib::Propagation::Proceed
            });
            window.present();
        }
        self.log("manager");
        manager
    }

    /// Tray click: toggle the popup (a click from another edge moves it there).
    pub fn toggle_popup(&self, edge: &str, offset: i32) {
        if let Some(popup) = self.popup() {
            let controller = popup.controller();
            controller.set_position(edge, offset);
            controller.activate();
            if popup.window().is_visible() {
                self.log("popup");
            }
            return;
        }
        let weak = self.weak();
        let open_settings: Rc<dyn Fn()> = Rc::new(move || {
            let Some(this) = Self::with(&weak) else { return };
            this.show_manager();
            if let Some(popup) = this.popup() {
                popup.controller().dismiss();
            }
        });
        let popup = PrintersPopup::new(Some(&self.0.app), self.backend(), edge, offset, open_settings);
        let weak = self.weak();
        popup.window().connect_visible_notify(move |window| {
            if window.is_visible() {
                return;
            }
            let (weak, window) = (weak.clone(), window.clone());
            glib::idle_add_local_once(move || if let Some(this) = Self::with(&weak) { this.popup_hidden(&window) });
        });
        self.0.popup.replace(Some(popup.clone()));
        popup.controller().show();
        self.log("popup");
    }

    /// A dismissed popup is destroyed (its polling stops); the process exits
    /// when no window is left.
    fn popup_hidden(&self, window: &gtk::Window) {
        let Some(popup) = self.popup() else { return };
        if popup.window() != window || window.is_visible() || popup.controller().show_pending() {
            return;
        }
        self.0.popup.replace(None);
        popup.close();
        self.log("popup-hidden");
    }

    fn shutdown(&self) {
        if let Some(popup) = self.0.popup.take() {
            popup.close();
        }
        if let Some(manager) = self.0.manager.take() {
            manager.close();
        }
    }

    pub fn run(&self, argv: &[String]) -> glib::ExitCode {
        self.0.app.run_with_args(argv)
    }
}
