//! Drag & drop between the menu and the dock (`tessel-dock-app:<desktop-id>`
//! strings; external file drops): `drag_content`, `install_button_drag_source`
//! (dock buttons), [`DropHost`] + `install_drop_target` / `dropped` (the
//! dock's panel). Launchers pin wherever they land; other files dropped on an
//! application button open with that application (highlighted while hovered),
//! and hovering an external drag over a running application raises its
//! window after [`SPRING_DELAY_MS`] so the drop can go into it. Menu tiles get
//! their source in `app_menu`.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;

use super::logic::{drop_before, pin_drop_index, plan_drop, DropButtonTarget, DropPlan, DropValue, DRAG_PREFIX};
use super::popup::{children, translate};
use crate::core::app_catalog::AppCatalog;

/// `drag_content(desktop_id)`: a `G_TYPE_STRING` provider `tessel-dock-app:<id>`.
pub fn drag_content(desktop_id: &str) -> gdk::ContentProvider {
    gdk::ContentProvider::for_value(&format!("{DRAG_PREFIX}{desktop_id}").to_value())
}

/// `_button_drag_source(button)`: MOVE|COPY; `desktop_id(widget)` reads the
/// button's current `dock_item.desktop_id` at prepare time (`""` = no drag).
/// `begin` = cancel preview timer + close preview + `enter("drag")`;
/// `end` = `leave("drag")`.
pub fn install_button_drag_source(
    button: &impl IsA<gtk::Widget>,
    desktop_id: impl Fn(&gtk::Widget) -> String + 'static,
    begin: impl Fn() + 'static,
    end: impl Fn() + 'static,
) -> gtk::DragSource {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::MOVE | gdk::DragAction::COPY);
    // Read the widget from the controller so the closure never owns the button.
    source.connect_prepare(move |source, _x, _y| {
        let ident = source.widget().map(|w| desktop_id(&w)).unwrap_or_default();
        (!ident.is_empty()).then(|| drag_content(&ident))
    });
    source.connect_drag_begin(move |_s, _d| begin());
    source.connect_drag_end(move |_s, _d, _delete| end());
    button.add_controller(source.clone());
    source
}

/// What a drop on the dock needs (`DockSurface` + `self.app`).
pub trait DropHost {
    fn catalog(&self) -> Rc<RefCell<AppCatalog>>;
    /// `self.panel` (drop coordinates are translated into it).
    fn panel(&self) -> gtk::Widget;
    /// `self.pinned_box` children in order with their `dock_item.desktop_id`
    /// (`None` for children without a dock item). Visibility is checked here.
    fn pinned_children(&self) -> Vec<(gtk::Widget, Option<String>)>;
    fn horizontal(&self) -> bool;
    /// `self.app.place_pin(desktop_id, before)` (insert before that pin; `None` appends).
    fn place_pin(&self, desktop_id: &str, before: Option<&str>);
    fn enter(&self, zone: &str);
    fn leave(&self, zone: &str);
    /// The application button at a point in panel coordinates (not Home,
    /// Settings or Trash).
    fn button_at(&self, _x: f64, _y: f64) -> Option<DropButton> {
        None
    }
    /// Launch `desktop_id` with the dropped URIs (the dock's launch path).
    fn open_with(&self, _desktop_id: &str, _uris: &[String]) {}
    /// Spring-loading: bring the application's most recent window forward
    /// like a click, without minimizing a focused one or opening previews.
    fn spring_activate(&self, _item_id: &str) {}
}

/// An application button under a drag.
#[derive(Clone, Debug)]
pub struct DropButton {
    pub widget: gtk::Widget,
    /// The dock item's ID (spring-loading).
    pub item_id: String,
    /// The desktop entry's ID; empty for windows without one.
    pub desktop_id: String,
    /// The entry's `Exec` line, field codes included.
    pub exec: Option<String>,
    pub has_windows: bool,
}

impl DropButton {
    pub fn target(&self) -> DropButtonTarget<'_> {
        DropButtonTarget { desktop_id: &self.desktop_id, exec: self.exec.as_deref() }
    }
}

/// How long a drag rests on a running application before its window comes forward.
pub const SPRING_DELAY_MS: u64 = 600;
/// The class of the application button a drop would open files with.
pub const DROP_TARGET_CLASS: &str = "tessel-dock-drop-target";

/// Convert a dropped `glib::Value` (string or `GdkFileList`).
pub fn drop_value(value: &glib::Value) -> Option<DropValue> {
    if let Ok(text) = value.get::<String>() {
        return Some(DropValue::Text(text));
    }
    if let Ok(files) = value.get::<gdk::FileList>() {
        return Some(DropValue::Files(files.files().iter().map(|f| f.path().map(|p| p.to_string_lossy().into_owned())).collect()));
    }
    None
}

/// `pin_drop_index(x, y)` for a point in panel coordinates.
pub fn pin_index_at(host: &dyn DropHost, x: f64, y: f64) -> usize {
    let horizontal = host.horizontal();
    let panel = host.panel();
    let coordinate = if horizontal { x } else { y };
    let buttons: Vec<Option<(f64, f64)>> = host
        .pinned_children()
        .into_iter()
        .filter(|(button, _)| button.get_visible())
        .map(|(button, _)| {
            translate(&button, &panel, 0.0, 0.0).map(|point| {
                // The origin is the button's visible edge, so its middle is half of
                // the visible size (the allocated size would add its CSS margins).
                let extent = if horizontal { button.width() } else { button.height() };
                (if horizontal { point.0 } else { point.1 }, extent as f64)
            })
        })
        .collect();
    pin_drop_index(coordinate, &buttons)
}

/// The button at a point in `widget` coordinates.
fn button_under(host: &dyn DropHost, widget: &gtk::Widget, x: f64, y: f64) -> Option<DropButton> {
    let (px, py) = translate(widget, &host.panel(), x, y).unwrap_or((x, y));
    host.button_at(px, py)
}

/// `_dropped(target, value, x, y)`: `widget` is the drop target's widget.
pub fn dropped(host: &dyn DropHost, widget: &gtk::Widget, value: &DropValue, x: f64, y: f64) -> bool {
    let button = button_under(host, widget, x, y);
    let plan = plan_drop(value, &host.catalog().borrow(), button.as_ref().map(DropButton::target));
    match plan {
        DropPlan::Refuse => false,
        DropPlan::Open { desktop_id, uris } => {
            host.open_with(&desktop_id, &uris);
            true
        }
        DropPlan::Pin(identities) => {
            let (px, py) = translate(widget, &host.panel(), x, y).unwrap_or((x, y));
            let index = pin_index_at(host, px, py);
            let pinned: Vec<String> = host
                .pinned_children()
                .into_iter()
                .filter(|(b, id)| b.get_visible() && id.is_some())
                .filter_map(|(_, id)| id)
                .collect();
            let before = drop_before(index, &pinned);
            for ident in identities {
                host.place_pin(&ident, before.as_deref());
            }
            true
        }
    }
}

/// One drag over the dock: the highlighted button and the spring-loading timer.
#[derive(Default)]
struct Hover {
    highlighted: RefCell<Option<gtk::Widget>>,
    /// The item the spring timer runs for (or already fired for) and the timer.
    spring: RefCell<Option<(String, Option<glib::SourceId>)>>,
}

impl Hover {
    fn highlight(&self, widget: Option<&gtk::Widget>) {
        let mut current = self.highlighted.borrow_mut();
        if current.as_ref() == widget {
            return;
        }
        if let Some(old) = current.take() {
            old.remove_css_class(DROP_TARGET_CLASS);
        }
        if let Some(widget) = widget {
            widget.add_css_class(DROP_TARGET_CLASS);
            *current = Some(widget.clone());
        }
    }

    fn cancel_spring(&self) {
        if let Some((_, Some(source))) = self.spring.borrow_mut().take() {
            source.remove();
        }
    }

    fn clear(&self) {
        self.highlight(None);
        self.cancel_spring();
    }
}

/// Spring-load `item_id`: (re)start the timer when the drag reaches a new item.
fn spring(hover: &Rc<Hover>, host: &std::rc::Weak<dyn DropHost>, item_id: Option<&str>) {
    let same = hover.spring.borrow().as_ref().map(|(id, _)| id.as_str()) == item_id;
    if same {
        return;
    }
    hover.cancel_spring();
    let Some(item_id) = item_id else { return };
    let (weak_hover, host, ident) = (Rc::downgrade(hover), host.clone(), item_id.to_owned());
    let source = glib::timeout_add_local_once(std::time::Duration::from_millis(SPRING_DELAY_MS), move || {
        let Some(hover) = weak_hover.upgrade() else { return };
        // Fired: keep the item (so it fires once per visit) but drop the source.
        if let Some((_, source)) = hover.spring.borrow_mut().as_mut() {
            source.take();
        }
        if let Some(host) = host.upgrade() {
            host.spring_activate(&ident);
        }
    });
    hover.spring.replace(Some((item_id.to_owned(), Some(source))));
}

/// The action at a point: what [`dropped`] would do with the drag's value
/// (preloaded; while it loads the dock offers a copy like it always did),
/// highlighting the application button files would open with and
/// spring-loading running applications for drags from other programs.
fn hover_at(target: &gtk::DropTarget, hover: &Rc<Hover>, host: &std::rc::Weak<dyn DropHost>, x: f64, y: f64) -> gdk::DragAction {
    let (Some(strong), Some(widget)) = (host.upgrade(), target.widget()) else { return gdk::DragAction::empty() };
    let button = button_under(&*strong, &widget, x, y);
    let value = target.value().as_ref().and_then(drop_value);
    let plan = value.as_ref().map(|value| plan_drop(value, &strong.catalog().borrow(), button.as_ref().map(DropButton::target)));
    hover.highlight(match (&plan, &button) {
        (Some(DropPlan::Open { .. }), Some(button)) => Some(&button.widget),
        _ => None,
    });
    // The dock's own icons (reordering, menu tiles) never raise windows.
    let external = target.current_drop().is_some_and(|drop| drop.drag().is_none());
    let spring_item = button.as_ref().filter(|b| external && b.has_windows).map(|b| b.item_id.as_str());
    spring(hover, host, spring_item);
    match plan {
        Some(DropPlan::Refuse) => gdk::DragAction::empty(),
        _ => gdk::DragAction::COPY,
    }
}

/// `_install_drop_target(widget)`: file lists and strings, COPY|MOVE. The
/// value is preloaded so hovering can show whether a drop would work.
pub fn install_drop_target(widget: &impl IsA<gtk::Widget>, host: std::rc::Weak<dyn DropHost>) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY | gdk::DragAction::MOVE);
    target.set_types(&[gdk::FileList::static_type(), glib::Type::STRING]);
    target.set_preload(true);
    let hover: Rc<Hover> = Rc::default();
    let (enter, state) = (host.clone(), hover.clone());
    target.connect_enter(move |target, x, y| {
        if let Some(host) = enter.upgrade() {
            host.enter("drop");
        }
        hover_at(target, &state, &enter, x, y)
    });
    let (motion, state) = (host.clone(), hover.clone());
    target.connect_motion(move |target, x, y| hover_at(target, &state, &motion, x, y));
    let (leave, state) = (host.clone(), hover.clone());
    target.connect_leave(move |_t| {
        state.clear();
        if let Some(host) = leave.upgrade() {
            host.leave("drop");
        }
    });
    let state = hover.clone();
    target.connect_drop(move |target, value, x, y| {
        state.clear();
        let (Some(host), Some(widget), Some(value)) = (host.upgrade(), target.widget(), drop_value(value)) else { return false };
        dropped(&*host, &widget, &value, x, y)
    });
    widget.add_controller(target.clone());
    target
}

/// Visible children of a box (helper for hosts' `pinned_children`).
pub fn visible_children(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    children(widget).into_iter().filter(|w| w.get_visible()).collect()
}
