//! Row widgets of the virtualized views (Python sets `box._picture`,
//! `box._label`, `box._bound_uri`, `box._cancel_thumbnail` and
//! `widget._files_controllers` on plain Gtk.Box/Label objects).

use crate::thumbnails::Cancel;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::{Cell, RefCell};

/// Left and right padding of `.files-tile` in the icons view (style.rs).
const TILE_PADDING: i32 = 22;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FileTile {
        pub picture: RefCell<Option<gtk::Image>>,
        pub label: RefCell<Option<gtk::Label>>,
        pub bound_uri: RefCell<Option<String>>,
        pub cancel: RefCell<Option<Cancel>>,
        pub controllers: RefCell<Vec<gtk::EventController>>,
        /// The grid cell width this tile is fitted to (icons view only).
        pub cell_width: Cell<Option<i32>>,
        pub fit_pending: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileTile {
        const NAME: &'static str = "TesselFilesFileTile";
        type Type = super::FileTile;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for FileTile {}
    impl WidgetImpl for FileTile {
        fn root(&self) {
            self.parent_root();
            self.obj().fit();
        }
        fn map(&self) {
            self.parent_map();
            self.obj().fit_later();
        }
        fn system_setting_changed(&self, settings: &gtk::SystemSetting) {
            self.parent_system_setting_changed(settings);
            self.obj().fit_later();
        }
    }
    impl BoxImpl for FileTile {}
}

glib::wrapper! {
    /// A tile/row box (`files-tile`) or a plain text cell.
    pub struct FileTile(ObjectSubclass<imp::FileTile>) @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl FileTile {
    pub fn new(orientation: gtk::Orientation, spacing: i32) -> Self {
        glib::Object::builder().property("orientation", orientation).property("spacing", spacing).build()
    }

    pub fn set_parts(&self, picture: Option<gtk::Image>, label: gtk::Label) {
        *self.imp().picture.borrow_mut() = picture;
        *self.imp().label.borrow_mut() = Some(label);
    }
    pub fn picture(&self) -> Option<gtk::Image> {
        self.imp().picture.borrow().clone()
    }
    pub fn label(&self) -> Option<gtk::Label> {
        self.imp().label.borrow().clone()
    }
    pub fn bound_uri(&self) -> Option<String> {
        self.imp().bound_uri.borrow().clone()
    }
    pub fn set_bound_uri(&self, uri: Option<String>) {
        *self.imp().bound_uri.borrow_mut() = uri;
    }
    /// Icons view: keep the grid cell at least `width` wide, but let the item
    /// (what is highlighted, clicked and dragged) be only as wide as its icon
    /// or name; the rest of the cell is blank space of the folder.
    pub fn fit_cell(&self, width: i32) {
        self.imp().cell_width.set(Some(width));
        self.fit();
    }

    fn fit(&self) {
        let (Some(width), Some(picture), Some(label)) = (self.imp().cell_width.get(), self.picture(), self.label()) else { return };
        let natural = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Horizontal, -1).1;
        let item = (natural(picture.upcast_ref()).max(natural(label.upcast_ref())) + TILE_PADDING).min(width);
        self.set_size_request(item, -1);
        // The list's own item widget selects on a click and draws the
        // highlight. Its margins count for the column width, not as the item.
        // A new one is bound before the view owns it: taking a reference to the
        // still floating widget would destroy it, so wait for `root`.
        if self.root().is_none() {
            return;
        }
        if let Some(cell) = self.parent().filter(|parent| parent.css_name() == "child") {
            cell.set_halign(gtk::Align::Center);
            cell.set_valign(gtk::Align::Start);
            cell.set_margin_start((width - item) / 2);
            cell.set_margin_end(width - item - (width - item) / 2);
        }
    }

    /// Shown for the first time, or the font changed: names measure differently.
    fn fit_later(&self) {
        if self.imp().cell_width.get().is_none() || self.imp().fit_pending.replace(true) {
            return;
        }
        let weak = self.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(tile) = weak.upgrade() {
                tile.imp().fit_pending.set(false);
                tile.fit();
            }
        });
    }

    pub fn cancel_thumbnail(&self) {
        if let Some(cancel) = self.imp().cancel.borrow_mut().take() {
            cancel.cancel();
        }
    }
    pub fn set_cancel(&self, cancel: Option<Cancel>) {
        *self.imp().cancel.borrow_mut() = cancel;
    }
}

const CONTROLLERS: &str = "tessel-files-controllers";

/// `widget._files_controllers = [...]` for any widget (tiles, text cells, views).
pub fn set_controllers(widget: &gtk::Widget, controllers: Vec<gtk::EventController>) {
    if let Some(tile) = widget.downcast_ref::<FileTile>() {
        *tile.imp().controllers.borrow_mut() = controllers;
    } else {
        unsafe { widget.set_data(CONTROLLERS, controllers) };
    }
}

/// `BrowserPane._remove_controllers`: detach the gestures (they close over the row).
pub fn remove_controllers(widget: &gtk::Widget) {
    let controllers: Vec<gtk::EventController> = match widget.downcast_ref::<FileTile>() {
        Some(tile) => std::mem::take(&mut *tile.imp().controllers.borrow_mut()),
        None => unsafe { widget.steal_data::<Vec<gtk::EventController>>(CONTROLLERS) }.unwrap_or_default(),
    };
    for controller in controllers {
        widget.remove_controller(&controller);
    }
}

/// The Python `_bound_uri` lookup tests use: the tile bound to `uri` below `root`.
pub fn tile_for_uri(root: &gtk::Widget, uri: &str) -> Option<FileTile> {
    let mut stack = vec![root.clone()];
    while let Some(widget) = stack.pop() {
        if let Some(tile) = widget.downcast_ref::<FileTile>() {
            if tile.bound_uri().as_deref() == Some(uri) {
                return Some(tile.clone());
            }
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            stack.push(current);
        }
    }
    None
}

/// Every widget below (and including) `root`, depth first (test helper `descendants`).
pub fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut result = vec![root.clone()];
    let mut child = root.first_child();
    while let Some(current) = child {
        result.extend(descendants(&current));
        child = current.next_sibling();
    }
    result
}

const LOCATION: &str = "tessel-files-location-uri";

/// `button._location_uri`.
pub fn set_location_uri(widget: &impl IsA<gtk::Widget>, uri: Option<String>) {
    unsafe { widget.as_ref().set_data(LOCATION, uri) };
}

pub fn location_uri(widget: &impl IsA<gtk::Widget>) -> Option<String> {
    unsafe { widget.as_ref().data::<Option<String>>(LOCATION).and_then(|p| p.as_ref().clone()) }
}
