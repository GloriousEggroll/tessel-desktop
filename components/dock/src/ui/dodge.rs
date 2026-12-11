//! Dodge windows (#72): a dock or bar with `dodge_windows` stays shown while
//! no window overlaps it and hides, as auto-hide does, while one does.
//!
//! Foreign-toplevel carries no geometry, so the window areas come from
//! tessel-wc's control socket (`windows`, the request tiling and Move to
//! Workspace already use): asked every [`POLL`] while any dock dodges and
//! right after a window change. Without an answer (another compositor, an
//! old tessel-wc) nothing overlaps and the dock stays shown.

use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::app::App;
use crate::wl::compositor_ctl::{self, Area};

/// How often the window areas are asked for while a dock dodges windows.
pub const POLL: Duration = Duration::from_millis(300);

/// Whether any of the window `areas` overlaps the `panel`.
pub fn overlapped(areas: &[Area], panel: Area) -> bool {
    areas.iter().any(|area| compositor_ctl::overlaps(*area, panel))
}

#[derive(Default)]
pub struct DodgeWatcher {
    timer: RefCell<Option<glib::SourceId>>,
    /// A request is on its way; `again` asks for one more after it.
    busy: Cell<bool>,
    again: Cell<bool>,
}

impl DodgeWatcher {
    pub fn new() -> Rc<Self> { Rc::default() }

    pub fn running(&self) -> bool { self.timer.borrow().is_some() }

    /// Start or stop watching after the docks were (re)built.
    pub fn configure(&self, app: &Rc<App>) {
        let wanted = app.docks().iter().any(|dock| dock.config.dodge_windows);
        if !wanted {
            if let Some(source) = self.timer.borrow_mut().take() {
                source.remove();
            }
            return;
        }
        if self.timer.borrow().is_none() {
            let weak = Rc::downgrade(app);
            let source = glib::timeout_add_local(POLL, move || match weak.upgrade() {
                Some(app) => {
                    app.dodge().poll(&app);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
            self.timer.replace(Some(source));
        }
        self.poll(app);
    }

    /// Ask for the window areas now (coalesced with a request on its way).
    pub fn poll(&self, app: &Rc<App>) {
        if !self.running() {
            return;
        }
        // Nothing to dodge without a window on screen: no need to ask.
        let any_window = app.backend().is_none_or(|backend| backend.windows().values().any(|w| !w.minimized));
        if !any_window {
            Self::apply(app, &[]);
            return;
        }
        if self.busy.replace(true) {
            self.again.set(true);
            return;
        }
        let weak: Weak<App> = Rc::downgrade(app);
        glib::spawn_future_local(async move {
            let reply = gio::spawn_blocking(|| compositor_ctl::request("windows")).await;
            let Some(app) = weak.upgrade() else { return };
            let areas = match reply {
                Ok(Ok(reply)) => compositor_ctl::shown_window_areas(&reply),
                _ => Vec::new(),
            };
            Self::apply(&app, &areas);
            let watcher = app.dodge();
            watcher.busy.set(false);
            if watcher.again.replace(false) {
                watcher.poll(&app);
            }
        });
    }

    fn apply(app: &Rc<App>, areas: &[Area]) {
        for dock in app.docks() {
            if dock.config.dodge_windows && !dock.is_destroyed() {
                dock.set_overlapped(overlapped(areas, dock.panel_area()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dock_is_overlapped_by_any_window_over_its_panel() {
        let panel = (440, 660, 400, 52);
        assert!(!overlapped(&[], panel), "no windows");
        assert!(!overlapped(&[(100, 100, 500, 400), (1280, 0, 1280, 720)], panel), "windows elsewhere");
        assert!(overlapped(&[(100, 100, 500, 400), (0, 0, 1280, 720)], panel), "a maximized window");
        assert!(overlapped(&[(830, 600, 300, 61)], panel), "one pixel is enough");
        assert!(!overlapped(&[(830, 600, 300, 60)], panel), "touching is not overlapping");
    }
}
