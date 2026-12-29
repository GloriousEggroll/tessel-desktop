//! Desktop Behavior "Window Switcher": what Alt+Tab shows, and where
//! Activities (every open window at once) is found. The option lives in the
//! shell's `~/.config/tessel/shell/switcher.json`
//! (`tessel_shell::switcher::config`); the shell reads it at every Alt+Tab.
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gs_base::style::setting_row;
use gtk::prelude::*;
use tessel_core::tr;
use tessel_shell::switcher::config::{self, SwitcherConfig};

#[derive(Clone, Default)]
pub struct SwitcherOptions {
    /// The file to read and write; the default is the shell's.
    pub path: Option<PathBuf>,
}

pub struct WindowSwitcherGroup {
    pub widget: gtk::Box,
    /// "Window previews in Alt+Tab".
    pub previews: gtk::Switch,
    /// How to open Activities.
    pub activities: gtk::Label,
    pub error: gtk::Label,
    path: Option<PathBuf>,
    /// The controls are being set from the file, not by the user.
    updating: Cell<bool>,
    me: Weak<Self>,
}

impl WindowSwitcherGroup {
    pub fn new(options: SwitcherOptions) -> Rc<Self> {
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["settings-card"]).build();
        widget.add_css_class("tessel-window-switcher");
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        heading.add_css_class("settings-section-heading");
        let title = gtk::Label::builder().label(tr!("Window Switcher")).xalign(0.0).css_classes(["settings-section-title"]).build();
        heading.append(&title);
        gs_base::info::add_feature(&title, "switcher");
        widget.append(&heading);
        let activities = gtk::Label::builder()
            .label(tr!("Activities shows every open window at once. Open it with Super+Shift+W, the Activities button of the dock, a swipe up with three or four fingers, or a hot corner. Keyboard Shortcuts can change the key."))
            .xalign(0.0).wrap(true).max_width_chars(60).css_classes(["settings-muted"]).build();
        widget.append(&activities);
        let previews = gtk::Switch::builder().valign(gtk::Align::Center).halign(gtk::Align::End).build();
        widget.append(&setting_row(&tr!("Window previews in Alt+Tab"),
            Some(&tr!("Show a picture of each window above its name. Icons show at once; the pictures follow while the switcher is open.")),
            Some(previews.upcast_ref())).root);
        let error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        widget.append(&error);
        let this = Rc::new_cyclic(|me| Self {
            widget, previews, activities, error, path: options.path, updating: Cell::new(false), me: me.clone(),
        });
        let weak = this.me.clone();
        this.previews.connect_active_notify(move |switch| {
            if let Some(this) = weak.upgrade() {
                this.changed(switch.is_active());
            }
        });
        this.refresh();
        this
    }

    fn path(&self) -> PathBuf {
        self.path.clone().unwrap_or_else(config::config_path)
    }

    /// Read the file again (page activation).
    pub fn refresh(&self) {
        let shown = config::load(&self.path());
        self.updating.set(true);
        self.previews.set_active(shown.window_previews);
        self.updating.set(false);
    }

    fn changed(&self, on: bool) {
        if self.updating.get() {
            return;
        }
        let path = self.path();
        let mut wanted = config::load(&path);
        wanted.window_previews = on;
        match config::save(&path, &wanted) {
            Ok(()) => {
                self.error.set_visible(false);
            }
            Err(error) => {
                self.error.set_text(&tr!("Could not save the window switcher settings: {error}", error = error.to_string()));
                self.error.set_visible(true);
                // The switch says what the file says.
                let SwitcherConfig { window_previews } = config::load(&path);
                self.updating.set(true);
                self.previews.set_active(window_previews);
                self.updating.set(false);
            }
        }
    }
}
