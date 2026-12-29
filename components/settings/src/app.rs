//! `global_settings.py`: the GApplication (`org.tessel.GlobalSettings`).
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::cli;
use crate::window::{GlobalSettingsWindow, PageFactory};

pub const APPLICATION_ID: &str = "org.tessel.GlobalSettings";

/// The Keyboard Shortcuts overview (`shortcuts_page.CheatSheet`).
pub trait CheatSheet {
    fn present(&self);
    fn close(&self);
    fn closed(&self) -> bool;
    fn window(&self) -> gtk::Window;
}

pub type WindowFactory = Rc<dyn Fn(&gtk::Application) -> GlobalSettingsWindow>;
pub type CheatSheetFactory = Rc<dyn Fn(&gtk::Application) -> Rc<dyn CheatSheet>>;

#[derive(Clone)]
pub struct GlobalSettingsApplication {
    pub app: gtk::Application,
    pub window: Rc<RefCell<Option<GlobalSettingsWindow>>>,
    pub cheat_sheet: Rc<RefCell<Option<Rc<dyn CheatSheet>>>>,
    /// The window was made only for the snap layout editor (`--snap-editor`)
    /// and is not shown: closing the editor closes it too.
    pub editor_only: Rc<Cell<bool>>,
    window_factory: WindowFactory,
    cheat_factory: CheatSheetFactory,
}

pub fn default_window_factory(page_factory: Option<PageFactory>) -> WindowFactory {
    Rc::new(move |app: &gtk::Application| GlobalSettingsWindow::new(app, page_factory.clone()))
}

impl GlobalSettingsApplication {
    pub fn new(application_id: &str, window_factory: Option<WindowFactory>,
               cheat_factory: Option<CheatSheetFactory>) -> GlobalSettingsApplication {
        let app = gtk::Application::new(Some(application_id), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
        glib::set_prgname(Some(application_id));
        let this = GlobalSettingsApplication {
            app: app.clone(),
            window: Rc::default(),
            cheat_sheet: Rc::default(),
            editor_only: Rc::default(),
            window_factory: window_factory.unwrap_or_else(|| default_window_factory(None)),
            cheat_factory: cheat_factory.unwrap_or_else(|| Rc::new(crate::default_cheat_sheet)),
        };
        let handle = this.clone();
        app.connect_startup(|_| if let Some(display) = gtk::gdk::Display::default() { tessel_gtk::utils::keep_builtin_gtk_theme(&display) });
        app.connect_activate(move |_| handle.show(None));
        let handle = this.clone();
        app.connect_command_line(move |_app, command_line| {
            let arguments: Vec<String> = command_line.arguments().iter().skip(1)
                .map(|a| a.to_string_lossy().into_owned()).collect();
            glib::ExitCode::from(handle.command_line(&arguments, Some(command_line)) as u8)
        });
        this
    }

    /// `do_command_line`; returns the exit status.
    pub fn command_line(&self, arguments: &[String], command_line: Option<&gio::ApplicationCommandLine>) -> i32 {
        let args = match cli::parse(arguments) {
            Ok(args) => args,
            Err((code, out, err)) => {
                // argparse prints in the primary instance, like the Python version.
                print!("{out}");
                eprint!("{err}");
                return code;
            }
        };
        if args.quit {
            let window = self.window.borrow().clone();
            if let Some(window) = window.filter(|w| !w.closed.get()) {
                window.window.close();
                if !window.closed.get() {
                    if let Some(line) = command_line {
                        line.printerr_literal("A settings operation is still in progress.\n");
                    } else {
                        eprint!("A settings operation is still in progress.\n");
                    }
                    return 1;
                }
            }
            self.app.quit();
        } else if args.shortcuts {
            self.toggle_shortcuts();
        } else if let Some(connector) = args.snap_editor.as_deref() {
            self.open_snap_editor(connector);
        } else if args.find.is_none() {
            self.show(args.section.as_deref());
            if let (Some(section), Some(key)) = (args.section.as_deref(), args.key.as_deref()) {
                let window = self.window.borrow().clone();
                if let Some(window) = window.filter(|w| !w.closed.get()) {
                    window.show_setting(section, key);
                }
            }
        }
        0
    }

    pub fn toggle_shortcuts(&self) {
        let sheet = self.cheat_sheet.borrow().clone();
        if let Some(sheet) = sheet.filter(|s| !s.closed()) {
            // Pressing Super+/ again dismisses the overview.
            sheet.close();
            return;
        }
        let sheet = (self.cheat_factory)(&self.app);
        *self.cheat_sheet.borrow_mut() = Some(sheet.clone());
        sheet.present();
        self.raise(sheet.window());
    }

    /// `--snap-editor[=CONNECTOR]` (Super+Shift+T, issue #114): the
    /// full-screen snap layout editor. An open Settings window goes to
    /// Desktop Behavior's snap layouts under it and stays as it is when the
    /// editor closes. Without one, Settings stays hidden behind the editor and
    /// closing the editor (Done or Escape) closes it too, as if only the
    /// editor had been opened. Without a screen to edit, the window is shown
    /// at the snap layouts.
    pub fn open_snap_editor(&self, connector: &str) {
        let existing = self.window.borrow().clone().filter(|w| !w.closed.get());
        let hidden = existing.as_ref().is_none_or(|w| !w.window.is_visible());
        let window = match existing {
            Some(window) => window,
            None => {
                let window = (self.window_factory)(&self.app);
                *self.window.borrow_mut() = Some(window.clone());
                window
            }
        };
        if hidden {
            self.editor_only.set(true);
        } else {
            window.show_setting("behavior", "snap_layouts");
        }
        let this = self.clone();
        window.clone().open_snap_editor(connector, Box::new(move |editor| {
            let Some(editor) = editor else {
                this.show(None);
                window.show_setting("behavior", "snap_layouts");
                return;
            };
            // Done and Escape close the editor window.
            let only = this.editor_only.clone();
            editor.connect_close_request(move |_| {
                if only.get() && !window.closed.get() {
                    only.set(false);
                    let window = window.clone();
                    glib::idle_add_local_once(move || {
                        if window.window.is_realized() {
                            window.window.close();
                        } else {
                            // Never shown: GTK ignores close() on it.
                            window.cleanup();
                            window.window.destroy();
                        }
                    });
                }
                glib::Propagation::Proceed
            });
            // Run from a key while Settings was open: bring the editor to the front.
            let id = this.app.application_id().map(|s| s.to_string()).unwrap_or_default();
            glib::idle_add_local_once(move || tessel_gtk::utils::raise_window(&id, &editor, |w| w.get_visible()));
        }));
    }

    pub fn show(&self, section: Option<&str>) {
        // Shown now: closing a snap layout editor no longer closes it.
        self.editor_only.set(false);
        let existing = self.window.borrow().clone();
        let window = match existing.filter(|w| !w.closed.get()) {
            Some(window) => window,
            None => {
                let window = (self.window_factory)(&self.app);
                *self.window.borrow_mut() = Some(window.clone());
                window
            }
        };
        if section.is_some() || window.current_section().is_none() {
            let _ = window.show_section(section.unwrap_or("audio"));
        }
        window.window.unminimize();
        window.window.present();
        self.raise(window.window.clone().upcast());
    }

    fn raise(&self, target: gtk::Window) {
        let window = Rc::downgrade(&self.window);
        let sheet = Rc::downgrade(&self.cheat_sheet);
        let id = self.app.application_id().map(|s| s.to_string()).unwrap_or_default();
        glib::idle_add_local_once(move || {
            let valid = move |candidate: &gtk::Window| {
                let is_window = window.upgrade().and_then(|w| w.borrow().clone())
                    .is_some_and(|w| w.window.upcast_ref::<gtk::Window>() == candidate);
                let is_sheet = sheet.upgrade().and_then(|s| s.borrow().clone())
                    .is_some_and(|s| &s.window() == candidate);
                (is_window || is_sheet) && candidate.get_visible()
            };
            if valid(&target) {
                tessel_gtk::utils::raise_window(&id, &target, valid);
            }
        });
    }
}

pub fn main(argv: Vec<String>) -> i32 {
    if let Err((code, out, err)) = cli::parse(&argv[1.min(argv.len())..]) {
        print!("{out}");
        eprint!("{err}");
        return code;
    }
    tessel_core::i18n::initialize();
    // `--find`: answer from the search index alone, without a window or GTK.
    if let Ok(cli::Arguments { find: Some(query), .. }) = cli::parse(&argv[1.min(argv.len())..]) {
        let translate = |text: &str| tessel_core::i18n::translate(text);
        let index = crate::search::SearchIndex::new(crate::window::SECTIONS, &translate);
        println!("{}", index.find_json(&query, 8, &translate));
        return 0;
    }
    let app = GlobalSettingsApplication::new(APPLICATION_ID, None, None);
    i32::from(app.app.run_with_args(&argv).get())
}
