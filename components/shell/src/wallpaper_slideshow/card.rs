//! The slideshow's settings, shared by Wallpaper Settings and Global Settings'
//! Theme & Wallpaper. Changes are saved at once in `slideshow.json`; the shell
//! daemon follows it and turns it off there when a wallpaper is chosen by hand.
//! The window using it styles `.subtitle` and `.warning` and the card itself.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use tessel_core::tr;

use super::{self as slideshow, SlideshowConfig, Source, INTERVALS};
use crate::wallpaper_chooser::{media, media_chooser};
use crate::wallpaper_schedule::{self as schedule, Schedule};

fn label(text: &str, css: Option<&str>) -> gtk::Label {
    let widget = gtk::Label::builder().label(text).xalign(0.0).wrap(true).build();
    if let Some(css) = css {
        widget.add_css_class(css);
    }
    widget
}

fn accessible_label(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
}

fn interval_name(seconds: i64) -> String {
    match seconds {
        60 => tr!("1 minute"),
        300 => tr!("5 minutes"),
        900 => tr!("15 minutes"),
        1800 => tr!("30 minutes"),
        3600 => tr!("1 hour"),
        10_800 => tr!("3 hours"),
        21_600 => tr!("6 hours"),
        _ => tr!("1 day"),
    }
}

/// The offered interval nearest to a saved one.
pub fn interval_index(seconds: i64) -> u32 {
    (0..INTERVALS.len()).min_by_key(|i| (INTERVALS[*i] - seconds).abs()).unwrap_or(0) as u32
}

fn row(title: &str, detail: Option<&str>, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(16).margin_top(8).build();
    let labels = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(5).hexpand(true).valign(gtk::Align::Center).build();
    labels.append(&label(title, None));
    if let Some(detail) = detail {
        labels.append(&label(detail, Some("subtitle")));
    }
    row.append(&labels);
    control.set_valign(gtk::Align::Center);
    row.append(control);
    row
}

fn dropdown(title: &str, items: &[String]) -> gtk::DropDown {
    let widget = gtk::DropDown::from_strings(&items.iter().map(String::as_str).collect::<Vec<_>>());
    accessible_label(&widget, title);
    widget
}

pub struct SlideshowCard {
    /// The window the choosers open over.
    parent: Box<dyn Fn() -> Option<gtk::Window>>,
    path: PathBuf,
    day_night_path: PathBuf,
    pub card: gtk::Box,
    pub switch: gtk::Switch,
    /// Everything below the switch, shown while the slideshow is on.
    pub options: gtk::Box,
    pub source: gtk::DropDown,
    folder_row: gtk::Box,
    pub folder: gtk::Label,
    pub browse: gtk::Button,
    /// The chosen pictures, each with its remove button.
    pub pictures: gtk::Box,
    pub add: gtk::Button,
    pub interval: gtk::DropDown,
    pub shuffle: gtk::Switch,
    /// How many pictures the folder has.
    pub found: gtk::Label,
    pub day_night_note: gtk::Label,
    pub status: gtk::Label,
    config: RefCell<SlideshowConfig>,
    updating: Cell<bool>,
    closed: Cell<bool>,
    count: Cell<u64>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    picker: RefCell<Option<media_chooser::MediaChooser>>,
    folder_dialog: gio::Cancellable,
}

impl SlideshowCard {
    pub fn new(parent: impl Fn() -> Option<gtk::Window> + 'static, path: PathBuf, day_night_path: PathBuf) -> Rc<Self> {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let switch = gtk::Switch::new();
        accessible_label(&switch, &tr!("Slideshow"));
        let top = row(&tr!("Slideshow"), Some(&tr!("Show a different picture at regular intervals. Pictures only, no videos.")), &switch);
        top.set_margin_top(0);
        card.append(&top);
        let options = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.append(&options);
        options.append(&label(&tr!("Shown on every display. Each display keeps its placement."), Some("subtitle")));
        options.append(&label(&tr!("Choosing a wallpaper above turns the slideshow off."), Some("subtitle")));
        let day_night_note = label(&tr!("While the slideshow is on, the Day & Night wallpapers are not used."), Some("subtitle"));
        options.append(&day_night_note);

        let source = dropdown(&tr!("Pictures from"), &[tr!("Folder"), tr!("Chosen pictures")]);
        options.append(&row(&tr!("Pictures from"), None, &source));
        let browse = gtk::Button::with_label(&tr!("Browse…"));
        accessible_label(&browse, &tr!("Choose a Folder"));
        let folder = label("", None);
        folder.set_wrap(false);
        folder.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let found = label("", Some("subtitle"));
        let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(5).hexpand(true).build();
        texts.append(&folder);
        texts.append(&label(&tr!("Subfolders are included."), Some("subtitle")));
        texts.append(&found);
        let folder_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(16).margin_top(8).build();
        folder_row.append(&texts);
        browse.set_valign(gtk::Align::Center);
        folder_row.append(&browse);
        options.append(&folder_row);
        let pictures = gtk::Box::new(gtk::Orientation::Vertical, 8);
        options.append(&pictures);
        let add = gtk::Button::builder().label(tr!("Add pictures")).halign(gtk::Align::End).build();
        options.append(&add);
        let interval = dropdown(&tr!("Change picture every"), &INTERVALS.map(interval_name));
        options.append(&row(&tr!("Change picture every"), None, &interval));
        let shuffle = gtk::Switch::new();
        accessible_label(&shuffle, &tr!("Shuffle"));
        options.append(&row(&tr!("Shuffle"), Some(&tr!("Show the pictures in random order.")), &shuffle));
        let status = label("", Some("warning"));
        status.set_visible(false);
        card.append(&status);

        let this = Rc::new(Self {
            parent: Box::new(parent), path, day_night_path, card, switch, options, source, folder_row, folder, browse, pictures, add, interval,
            shuffle, found, day_night_note, status, config: RefCell::default(), updating: Cell::new(false), closed: Cell::new(false),
            count: Cell::new(0), monitor: RefCell::new(None), picker: RefCell::new(None), folder_dialog: gio::Cancellable::new(),
        });
        this.show(slideshow::load(&this.path));
        let weak = Rc::downgrade(&this);
        this.switch.connect_active_notify(move |switch| if let Some(this) = weak.upgrade() { this.switched(switch.is_active()) });
        let weak = Rc::downgrade(&this);
        this.source.connect_selected_notify(move |source| {
            let source = if source.selected() == 1 { Source::Pictures } else { Source::Folder };
            if let Some(this) = weak.upgrade() { this.change(|config| config.source = source) }
        });
        let weak = Rc::downgrade(&this);
        this.interval.connect_selected_notify(move |interval| {
            let Some(seconds) = INTERVALS.get(interval.selected() as usize) else { return };
            if let Some(this) = weak.upgrade() { this.change(|config| config.interval = *seconds) }
        });
        let weak = Rc::downgrade(&this);
        this.shuffle.connect_active_notify(move |shuffle| {
            let active = shuffle.is_active();
            if let Some(this) = weak.upgrade() { this.change(|config| config.shuffle = active) }
        });
        let weak = Rc::downgrade(&this);
        this.browse.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.browse_folder() });
        let weak = Rc::downgrade(&this);
        this.add.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.browse_pictures() });
        if let Ok(monitor) = gio::File::for_path(&this.path).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            let weak = Rc::downgrade(&this);
            monitor.connect_changed(move |_, _, _, _| if let Some(this) = weak.upgrade() { this.sync() });
            this.monitor.replace(Some(monitor));
        }
        this
    }

    /// Whether the slideshow is on, as saved.
    pub fn is_on(&self) -> bool {
        slideshow::load(&self.path).enabled
    }

    /// Show what is saved now (the shell turns it off for a chosen wallpaper).
    pub fn sync(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        self.sync_day_night();
        let saved = slideshow::load(&self.path);
        if saved != *self.config.borrow() {
            self.show(saved);
        }
    }

    fn sync_day_night(&self) {
        let config = schedule::load(&self.day_night_path);
        self.day_night_note.set_visible(config.schedule != Schedule::Off && (config.day_wallpaper.is_some() || config.night_wallpaper.is_some()));
    }

    fn show(self: &Rc<Self>, config: SlideshowConfig) {
        self.updating.set(true);
        self.switch.set_active(config.enabled);
        self.options.set_visible(config.enabled);
        let folder = config.source == Source::Folder;
        self.source.set_selected(u32::from(!folder));
        self.folder_row.set_visible(folder);
        self.folder.set_text(config.folder.as_deref().unwrap_or_default());
        self.folder.set_tooltip_text(config.folder.as_deref());
        self.pictures.set_visible(!folder && !config.pictures.is_empty());
        self.add.set_visible(!folder);
        self.interval.set_selected(interval_index(config.interval));
        self.shuffle.set_active(config.shuffle);
        self.updating.set(false);
        if self.config.borrow().pictures != config.pictures {
            self.show_pictures(&config.pictures);
        }
        self.sync_day_night();
        let recount = config.enabled && folder && (self.found.text().is_empty() || self.config.borrow().folder != config.folder);
        self.config.replace(config);
        if recount {
            self.count_pictures();
        }
    }

    fn show_pictures(self: &Rc<Self>, pictures: &[String]) {
        while let Some(line) = self.pictures.first_child() {
            self.pictures.remove(&line);
        }
        for path in pictures {
            let remove = gtk::Button::builder().icon_name("list-remove-symbolic").tooltip_text(tr!("Remove from slideshow")).build();
            accessible_label(&remove, &tr!("Remove from slideshow"));
            let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let line = row(&name, None, &remove);
            line.set_tooltip_text(Some(path));
            let (weak, path) = (Rc::downgrade(self), path.clone());
            remove.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.change(|config| config.pictures.retain(|p| *p != path)) });
            self.pictures.append(&line);
        }
    }

    /// Count the folder's pictures on a worker.
    fn count_pictures(self: &Rc<Self>) {
        self.found.set_text("");
        self.found.set_visible(false);
        let serial = self.count.get() + 1;
        self.count.set(serial);
        let (config, weak) = (self.config.borrow().clone(), Rc::downgrade(self));
        glib::MainContext::default().spawn_local(async move {
            let count = gio::spawn_blocking(move || slideshow::list(&config, None).len()).await.ok();
            let (Some(this), Some(count)) = (weak.upgrade().filter(|t| t.count.get() == serial && !t.closed.get()), count) else { return };
            this.found.set_text(&if count == 0 { tr!("No pictures were found. The current wallpaper stays.") } else { tr!("Pictures found: {count}", count = count) });
            this.found.set_visible(true);
        });
    }

    fn switched(self: &Rc<Self>, on: bool) {
        self.change(|config| {
            config.enabled = on;
            if on && config.folder.is_none() {
                config.folder = Some(media::default_wallpaper_folder().to_string_lossy().into_owned());
            }
        });
    }

    /// Save one change on top of what is saved now, and show the result.
    pub fn change(self: &Rc<Self>, change: impl FnOnce(&mut SlideshowConfig)) {
        if self.updating.get() || self.closed.get() {
            return;
        }
        let result = slideshow::update(&self.path, change);
        self.status.set_visible(result.is_err());
        match result {
            Ok(config) => self.show(config),
            Err(error) => {
                self.status.set_text(&tr!("Slideshow settings could not be saved: {error}", error = error.to_string()));
                self.show(slideshow::load(&self.path));
            }
        }
    }

    pub fn set_folder(self: &Rc<Self>, folder: &Path) {
        let Some(folder) = folder.to_str().map(str::to_owned) else { return };
        self.change(|config| config.folder = Some(folder));
    }

    pub fn add_pictures(self: &Rc<Self>, paths: &[PathBuf]) {
        self.change(|config| {
            for path in paths.iter().filter_map(|p| p.to_str()) {
                if config.pictures.len() < slideshow::MAX_PICTURES && !config.pictures.iter().any(|p| p == path) {
                    config.pictures.push(path.to_owned());
                }
            }
        });
    }

    fn browse_folder(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title(tr!("Choose a Folder")).modal(true).build();
        if let Some(folder) = self.config.borrow().folder.as_deref().filter(|f| Path::new(f).is_dir()) {
            dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let weak = Rc::downgrade(self);
        dialog.select_folder((self.parent)().as_ref(), Some(&self.folder_dialog), move |result| {
            if let (Some(this), Some(path)) = (weak.upgrade(), result.ok().and_then(|f| f.path())) {
                this.set_folder(&path);
            }
        });
    }

    fn browse_pictures(self: &Rc<Self>) {
        if let Some(picker) = self.picker.borrow().as_ref() {
            picker.present();
            return;
        }
        let pictures: Vec<&'static str> = media::IMAGE_SUFFIXES.iter().copied().filter(|s| *s != "gif").collect();
        let config = media_chooser::Config {
            title: tr!("Add pictures"),
            initial_folder: media::default_wallpaper_folder(),
            filters: vec![(tr!("Pictures"), pictures)],
            validate: Some(Arc::new(media::validate_media)),
            multiple: true,
            accept_label: None,
        };
        let Some(parent) = (self.parent)() else { return };
        let weak = Rc::downgrade(self);
        let picker = media_chooser::MediaChooser::new(&parent, move |files| {
            let Some(this) = weak.upgrade() else { return };
            this.picker.take();
            let paths: Vec<PathBuf> = files.unwrap_or_default().iter().filter_map(|f| f.path()).collect();
            if !paths.is_empty() {
                this.add_pictures(&paths);
            }
        }, config);
        self.picker.replace(Some(picker.clone()));
        picker.present();
    }

    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.folder_dialog.cancel();
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        let picker = self.picker.take();
        if let Some(picker) = picker {
            picker.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_intervals_show_the_nearest_choice() {
        for (index, seconds) in INTERVALS.iter().enumerate() {
            assert_eq!(interval_index(*seconds), index as u32);
        }
        assert_eq!((interval_index(5), interval_index(1000), interval_index(604_800)), (0, 2, 7));
    }
}
