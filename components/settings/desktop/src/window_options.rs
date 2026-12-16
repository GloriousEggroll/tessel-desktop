//! Desktop Behavior "Windows": options of tessel-wc that live only in rc.xml.
//! - "Keep above button" and "All workspaces button": `above` and `desk` in
//!   `<theme><titlebar><layout>` (tessel-dock keeps them when it changes the side);
//! - "Middle click on a title bar": a managed mousebind inside `<mouse>`;
//! - "Prevent focus stealing": `<focus><focusStealingPrevention>`, a managed
//!   block before the closing root element (default no).
//! Everything else in rc.xml is kept; tessel-wc then reads it again.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gs_base::style::setting_row;
use gtk::prelude::*;
use tessel_core::tr;
use tessel_displays::compat::fsx::{self, Replace};
use tessel_displays::labwc::{labwc_config_path, lock_rc, rc_lock_path, reconfigure_labwc, BlockWrite};
use tessel_dock::appearance::rc_xml::{self, MiddleClick, MiddleClickState};
use tessel_dock::appearance::window_buttons::{buttons_on_left, extra_buttons, labwc_layout_with};

use crate::present_timing::Reconfigure;
use crate::util::Runner;
use crate::window_positions::{with_marked_block, Markers};

pub const FOCUS_MARKERS: Markers = ("<!-- tessel focus stealing begin -->", "<!-- tessel focus stealing end -->");
pub const MIDDLE_CLICKS: [MiddleClick; 3] = [MiddleClick::Nothing, MiddleClick::Close, MiddleClick::Minimize];

// ------------------------------------------------------------------ rc.xml

/// What rc.xml says; the default is a file that says nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowOptions {
    pub above_button: bool,
    pub desk_button: bool,
    pub middle_click: MiddleClickState,
    pub prevent_stealing: bool,
}

/// One change of the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// A title bar button ("above" or "desk") is shown or not.
    Button(&'static str, bool),
    MiddleClick(MiddleClick),
    PreventStealing(bool),
}

/// tessel-wc's `parse_bool`, with its default no.
fn prevents(data: &[u8]) -> Result<bool, String> {
    Ok(rc_xml::section_value(data, "focus", "focusStealingPrevention")?
        .is_some_and(|v| ["yes", "true", "on", "1"].iter().any(|yes| v.eq_ignore_ascii_case(yes))))
}

impl WindowOptions {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        let extra = extra_buttons(&rc_xml::title_layout(data)?.unwrap_or_default());
        Ok(Self {
            above_button: extra.contains(&"above"), desk_button: extra.contains(&"desk"),
            middle_click: rc_xml::middle_click(data)?, prevent_stealing: prevents(data)?,
        })
    }

    /// rc.xml's options; a missing file says nothing.
    pub fn read(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => Self::parse(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(fsx::read_error(&error, path)),
        }
    }
}

fn focus_block(on: bool) -> String {
    format!("{}\n  <focus><focusStealingPrevention>{}</focusStealingPrevention></focus>\n  {}", FOCUS_MARKERS.0, if on { "yes" } else { "no" }, FOCUS_MARKERS.1)
}

/// rc.xml with `change` made, everything else kept.
pub fn with_change(text: &str, change: Change) -> Result<String, String> {
    let data = text.as_bytes();
    let string = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|e| e.to_string());
    match change {
        Change::Button(name, on) => {
            let layout = rc_xml::title_layout(data)?.unwrap_or_default();
            let mut extra = extra_buttons(&layout);
            if extra.contains(&name) == on {
                return Ok(text.to_owned());
            }
            extra.retain(|item| *item != name);
            if on {
                extra.push(name);
            }
            string(rc_xml::with_title_layout(data, &labwc_layout_with(buttons_on_left(&layout), &extra))?)
        }
        Change::MiddleClick(choice) => string(rc_xml::with_middle_click(data, choice)?),
        Change::PreventStealing(on) => {
            // Without the block, unless an entry of the user's own says otherwise;
            // last, so that it wins over one.
            let without = with_marked_block(text, FOCUS_MARKERS, None)?;
            if prevents(without.as_bytes())? == on {
                return Ok(without);
            }
            Ok(with_marked_block(&without, FOCUS_MARKERS, Some(&focus_block(on)))?.replacen(&format!("\n{}", FOCUS_MARKERS.0), &format!("\n  {}", FOCUS_MARKERS.0), 1))
        }
    }
}

/// Make `change` in rc.xml under the shared rc.xml lock; only when that changed
/// the file, have tessel-wc read it again. A missing rc.xml is created only
/// for a change from the defaults.
pub fn apply_with(path: &Path, change: Change, replace: Replace,
                  reconfigure: &dyn Fn() -> (bool, Option<String>)) -> Result<BlockWrite, String> {
    // Write through a linked rc.xml to the file it points to.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let off = matches!(change, Change::Button(_, false) | Change::MiddleClick(MiddleClick::Nothing) | Change::PreventStealing(false));
    if off && !path.exists() {
        return Ok(BlockWrite::NoFile);
    }
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory).map_err(|error| tessel_core::pyerr::os_error_path(&error, directory))?;
    {
        let _lock = lock_rc(&path).map_err(|error| tessel_core::pyerr::os_error_path(&error, &rc_lock_path(&path)))?;
        let (text, mode) = match std::fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| format!("'utf-8' codec can't decode file '{}'", path.display()))?;
                (text, fsx::mode_of(&path).map_err(|error| fsx::read_error(&error, &path))?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound =>
                ("<?xml version=\"1.0\"?>\n<labwc_config>\n</labwc_config>\n".to_owned(), 0o600),
            Err(error) => return Err(fsx::read_error(&error, &path)),
        };
        let updated = with_change(&text, change)?;
        if updated == text {
            return Ok(BlockWrite::Unchanged);
        }
        fsx::atomic_write_with(&path, updated.as_bytes(), mode, ".rc.xml.", replace)?;
    }
    match reconfigure() {
        (true, _) => Ok(BlockWrite::Written),
        (false, error) => Err(format!("tessel-wc did not reload rc.xml: {}", error.unwrap_or_default())),
    }
}

// --------------------------------------------------------------------- GTK

/// Test seams; each None is the real one.
#[derive(Clone, Default)]
pub struct WindowOptionsOptions {
    /// rc.xml; the running tessel-wc's when None.
    pub rc: Option<PathBuf>,
    pub reconfigure: Option<Reconfigure>,
    /// Where rc.xml is read and written; the default is a worker thread.
    pub runner: Option<Runner>,
}

/// The "Windows" card of Desktop Behavior.
pub struct WindowOptionsGroup {
    pub widget: gtk::Box,
    pub above: gtk::Switch,
    pub desk: gtk::Switch,
    pub middle: gtk::DropDown,
    /// Says that rc.xml has a middle-click binding of the user's own.
    pub own_binding: gtk::Label,
    pub stealing: gtk::Switch,
    pub error: gtk::Label,
    shown: RefCell<WindowOptions>,
    rc: Option<PathBuf>,
    reconfigure: Reconfigure,
    runner: Runner,
    /// The controls are being set from rc.xml, not by the user.
    updating: Cell<bool>,
    busy: Cell<bool>,
    me: Weak<Self>,
}

fn switch() -> gtk::Switch {
    gtk::Switch::builder().valign(gtk::Align::Center).halign(gtk::Align::End).build()
}

impl WindowOptionsGroup {
    pub fn new(options: WindowOptionsOptions) -> Rc<Self> {
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["settings-card"]).build();
        widget.add_css_class("tessel-window-options");
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        heading.add_css_class("settings-section-heading");
        heading.append(&gtk::Label::builder().label(tr!("Windows")).xalign(0.0).css_classes(["settings-section-title"]).build());
        widget.append(&heading);
        let row = |title: &str, detail: &str, control: &gtk::Widget| widget.append(&setting_row(title, Some(detail), Some(control)).root);
        let (above, desk, stealing) = (switch(), switch(), switch());
        row(&tr!("Keep above button"),
            &tr!("Show a button in title bars that keeps the window above the others. Apps that draw their own title bar, such as most GNOME apps, cannot show it."),
            above.upcast_ref());
        row(&tr!("All workspaces button"),
            &tr!("Show a button in title bars that pins the window to all workspaces. Apps that draw their own title bar, such as most GNOME apps, cannot show it."),
            desk.upcast_ref());
        let labels = [tr!("Nothing"), tr!("Close window"), tr!("Minimize")];
        let middle = gtk::DropDown::from_strings(&labels.each_ref().map(|l| l.as_str()));
        row(&tr!("Middle click on a title bar"),
            &tr!("Apps that draw their own title bar, such as most GNOME apps, do not follow this."), middle.upcast_ref());
        let own_binding = gtk::Label::builder().label(tr!("Your rc.xml has its own middle-click binding for title bars. Change it there."))
            .xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["settings-muted"]).build();
        widget.append(&own_binding);
        row(&tr!("Prevent focus stealing"),
            &tr!("A window that asks for the focus gets it only if you have just used its app or the app that opened it. New windows are focused as usual."),
            stealing.upcast_ref());
        let error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        widget.append(&error);
        let this = Rc::new_cyclic(|me| Self {
            widget, above, desk, middle, own_binding, stealing, error, shown: RefCell::default(), rc: options.rc,
            reconfigure: options.reconfigure.unwrap_or_else(|| std::sync::Arc::new(reconfigure_labwc)),
            runner: options.runner.unwrap_or_default(), updating: Cell::new(false), busy: Cell::new(false), me: me.clone(),
        });
        this.set_sensitive(false);
        for (switch, change) in [(&this.above, (|on| Change::Button("above", on)) as fn(bool) -> Change),
                                 (&this.desk, |on| Change::Button("desk", on)), (&this.stealing, Change::PreventStealing)] {
            let weak = Rc::downgrade(&this);
            switch.connect_active_notify(move |switch| {
                if let Some(this) = weak.upgrade() {
                    this.changed(change(switch.is_active()));
                }
            });
        }
        let weak = Rc::downgrade(&this);
        this.middle.connect_selected_notify(move |middle| {
            if let (Some(this), Some(choice)) = (weak.upgrade(), MIDDLE_CLICKS.get(middle.selected() as usize)) {
                this.changed(Change::MiddleClick(*choice));
            }
        });
        this.refresh();
        this
    }

    fn rc_path(&self) -> PathBuf { self.rc.clone().unwrap_or_else(labwc_config_path) }

    /// What the controls show.
    pub fn shown(&self) -> WindowOptions { *self.shown.borrow() }

    pub fn is_busy(&self) -> bool { self.busy.get() }

    fn set_sensitive(&self, sensitive: bool) {
        for switch in [&self.above, &self.desk, &self.stealing] {
            switch.set_sensitive(sensitive);
        }
        // Nothing is the only choice that would not add a second binding.
        let state = self.shown().middle_click;
        self.middle.set_sensitive(sensitive && (!state.own_binding || state.choice != MiddleClick::Nothing));
    }

    fn show(&self, options: WindowOptions) {
        self.shown.replace(options);
        self.updating.set(true);
        self.above.set_active(options.above_button);
        self.desk.set_active(options.desk_button);
        self.stealing.set_active(options.prevent_stealing);
        self.middle.set_selected(MIDDLE_CLICKS.iter().position(|c| *c == options.middle_click.choice).unwrap_or(0) as u32);
        self.own_binding.set_visible(options.middle_click.own_binding);
        self.updating.set(false);
    }

    fn show_error(&self, message: Option<String>) {
        self.error.set_text(message.as_deref().unwrap_or(""));
        self.error.set_visible(message.is_some());
    }

    /// Read rc.xml again (page activation); not while a change is being written.
    pub fn refresh(&self) {
        if self.busy.get() {
            return;
        }
        let (path, weak) = (self.rc_path(), self.me.clone());
        self.runner.run(move || WindowOptions::read(&path), move |result| {
            let Some(this) = weak.upgrade() else { return };
            if this.busy.get() {
                return;
            }
            match result.unwrap_or_else(|| Err("worker failed".into())) {
                Ok(options) => {
                    this.show(options);
                    this.show_error(None);
                    this.set_sensitive(true);
                }
                // An rc.xml that cannot be read is not changed either.
                Err(error) => {
                    this.show_error(Some(error));
                    this.set_sensitive(false);
                }
            }
        });
    }

    fn changed(&self, change: Change) {
        if self.updating.get() {
            return;
        }
        self.busy.set(true);
        self.set_sensitive(false);
        self.show_error(None);
        let (path, reconfigure, weak) = (self.rc_path(), self.reconfigure.clone(), self.me.clone());
        self.runner.run(move || {
            let result = apply_with(&path, change, &fsx::os_replace, &*reconfigure);
            (result, WindowOptions::read(&path))
        }, move |result| {
            let Some(this) = weak.upgrade() else { return };
            this.busy.set(false);
            let (result, now) = result.unwrap_or_else(|| (Err("worker failed".into()), Err(String::new())));
            // The controls say what rc.xml says now; when that is unknown, what they said before.
            this.show(now.unwrap_or_else(|_| this.shown()));
            this.set_sensitive(true);
            if let Err(error) = result {
                this.show_error(Some(tr!("Could not change the window options: {error}", error = error)));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RC: &str = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <!-- mine -->\n  <mouse>\n    <default/>\n  </mouse>\n  <theme>\n    <cornerRadius>8</cornerRadius>\n  </theme>\n</labwc_config>\n";

    fn parse(text: &str) -> WindowOptions { WindowOptions::parse(text.as_bytes()).unwrap() }

    #[test]
    fn nothing_is_on_by_default_and_turning_off_changes_nothing() {
        assert_eq!(parse(RC), WindowOptions::default());
        for change in [Change::Button("above", false), Change::Button("desk", false), Change::MiddleClick(MiddleClick::Nothing), Change::PreventStealing(false)] {
            assert_eq!(with_change(RC, change).unwrap(), RC);
        }
    }

    #[test]
    fn every_option_is_written_read_and_taken_back() {
        let mut text = RC.to_owned();
        for change in [Change::Button("above", true), Change::Button("desk", true), Change::MiddleClick(MiddleClick::Close), Change::PreventStealing(true)] {
            text = with_change(&text, change).unwrap();
        }
        assert_eq!(parse(&text), WindowOptions { above_button: true, desk_button: true, prevent_stealing: true,
                                                 middle_click: MiddleClickState { choice: MiddleClick::Close, own_binding: false } });
        assert!(text.contains("<layout>icon:desk,above,iconify,max,close</layout>") && text.contains("<!-- mine -->"), "{text}");
        assert!(text.contains("\n\n  <!-- tessel focus stealing begin -->\n  <focus><focusStealingPrevention>yes"), "{text}");
        assert_eq!(text.matches("<mouse>").count(), 1);
        for change in [Change::Button("desk", false), Change::MiddleClick(MiddleClick::Nothing), Change::PreventStealing(false), Change::Button("above", false)] {
            text = with_change(&text, change).unwrap();
        }
        assert_eq!(parse(&text), WindowOptions::default());
        assert!(text.contains("<layout>icon:iconify,max,close</layout>") && !text.contains("tessel"), "{text}");
    }

    #[test]
    fn buttons_go_to_the_side_the_others_are_on() {
        let left = RC.replace("    <cornerRadius>", "    <titlebar><layout>close,iconify,max:</layout></titlebar>\n    <cornerRadius>");
        assert!(with_change(&left, Change::Button("above", true)).unwrap().contains("<layout>close,iconify,max,above:</layout>"));
    }

    #[test]
    fn a_focus_entry_of_the_users_own_is_overruled_not_edited() {
        let own = RC.replace("  <theme>", "  <focus><focusStealingPrevention>yes</focusStealingPrevention></focus>\n  <theme>");
        assert!(parse(&own).prevent_stealing);
        let off = with_change(&own, Change::PreventStealing(false)).unwrap();
        assert!(!parse(&off).prevent_stealing && off.contains("<focusStealingPrevention>yes"));
        assert_eq!(with_change(&off, Change::PreventStealing(true)).unwrap(), own);
    }

    #[test]
    fn files_are_written_once_and_created_only_when_needed() {
        let dir = std::env::temp_dir().join(format!("gs-desktop-window-options-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rc = dir.join("tessel-wc/rc.xml");
        let calls = Cell::new(0);
        let reload = || { calls.set(calls.get() + 1); (true, None) };
        assert_eq!(apply_with(&rc, Change::PreventStealing(false), &fsx::os_replace, &reload), Ok(BlockWrite::NoFile));
        assert!(!dir.exists());
        assert_eq!(apply_with(&rc, Change::MiddleClick(MiddleClick::Minimize), &fsx::os_replace, &reload), Ok(BlockWrite::Written));
        assert_eq!(apply_with(&rc, Change::MiddleClick(MiddleClick::Minimize), &fsx::os_replace, &reload), Ok(BlockWrite::Unchanged));
        assert_eq!(calls.get(), 1);
        assert_eq!(WindowOptions::read(&rc).unwrap().middle_click.choice, MiddleClick::Minimize);
        std::fs::write(&rc, "<labwc_config><theme>").unwrap();
        assert!(apply_with(&rc, Change::Button("above", true), &fsx::os_replace, &reload).is_err());
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), "<labwc_config><theme>");
        assert_eq!(calls.get(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
