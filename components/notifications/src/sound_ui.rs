//! The sound chooser of the notification settings page (issue #99): a menu
//! of the theme sound, none, every sound of the sound theme and a custom file,
//! with a ▶ preview button.

use gtk::prelude::*;
use gtk::gio;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use tessel_core::tr;
use tessel_gtk::utils::accessible;

/// The menu value that opens the file chooser.
pub const CUSTOM: &str = "\u{1}custom";

/// "message-new-instant" → "Message new instant" (theme names are not translated).
pub fn pretty_name(name: &str) -> String {
    let spaced = name.replace(['-', '_'], " ");
    let mut chars = spaced.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// `(label, value)` menu items for a choice `current`: the default, none, the
/// theme's sounds, the current file or name when not listed, then "Custom file…".
pub fn sound_items(theme_sounds: &[String], current: &str, default_label: &str) -> Vec<(String, String)> {
    let mut items = vec![(default_label.to_owned(), String::new()), (tr!("None"), "none".to_owned())];
    items.extend(theme_sounds.iter().map(|name| (pretty_name(name), name.clone())));
    if current.starts_with('/') {
        let name = Path::new(current).file_name().map_or_else(|| current.to_owned(), |n| n.to_string_lossy().into_owned());
        items.push((name, current.to_owned()));
    } else if !current.is_empty() && current != "none" && !theme_sounds.iter().any(|n| n == current) {
        items.push((pretty_name(current), current.to_owned()));
    }
    items.push((tr!("Custom file…"), CUSTOM.to_owned()));
    items
}

struct ChooserInner {
    root: gtk::Box,
    dropdown: gtk::DropDown,
    list: gtk::StringList,
    preview: gtk::Button,
    values: RefCell<Vec<String>>,
    syncing: Cell<bool>,
}

/// Menu plus preview button; `on_choice` gets the chosen value (maybe [`CUSTOM`]).
#[derive(Clone)]
pub struct SoundChooser(Rc<ChooserInner>);

impl SoundChooser {
    pub fn new(name: &str, default_label: &str, on_choice: Rc<dyn Fn(&str)>, on_preview: Rc<dyn Fn()>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        root.set_valign(gtk::Align::Center);
        let list = gtk::StringList::new(&[]);
        let dropdown = gtk::DropDown::new(Some(list.clone()), None::<gtk::Expression>);
        dropdown.set_valign(gtk::Align::Center);
        accessible(&dropdown, &tr!("Sound for {name}", name = name));
        let preview = gtk::Button::from_icon_name("media-playback-start-symbolic");
        preview.set_valign(gtk::Align::Center);
        preview.set_tooltip_text(Some(&tr!("Play this sound")));
        accessible(&preview, &tr!("Play the sound for {name}", name = name));
        root.append(&dropdown);
        root.append(&preview);
        let chooser = Self(Rc::new(ChooserInner { root, dropdown: dropdown.clone(), list, preview: preview.clone(),
                                                  values: RefCell::new(Vec::new()), syncing: Cell::new(false) }));
        chooser.set(&[], "", default_label);
        let weak = Rc::downgrade(&chooser.0);
        dropdown.connect_selected_notify(move |dropdown| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.syncing.get() {
                return;
            }
            let value = inner.values.borrow().get(dropdown.selected() as usize).cloned();
            if let Some(value) = value {
                on_choice(&value);
            }
        });
        preview.connect_clicked(move |_| on_preview());
        chooser
    }

    pub fn widget(&self) -> &gtk::Box { &self.0.root }
    pub fn dropdown(&self) -> &gtk::DropDown { &self.0.dropdown }
    pub fn preview_button(&self) -> &gtk::Button { &self.0.preview }
    pub fn values(&self) -> Vec<String> { self.0.values.borrow().clone() }

    /// Show `current` (rebuilding the menu only when its items change).
    pub fn set(&self, theme_sounds: &[String], current: &str, default_label: &str) {
        let items = sound_items(theme_sounds, current, default_label);
        let values: Vec<String> = items.iter().map(|i| i.1.clone()).collect();
        self.0.syncing.set(true);
        if *self.0.values.borrow() != values {
            let labels: Vec<&str> = items.iter().map(|i| i.0.as_str()).collect();
            self.0.list.splice(0, self.0.list.n_items(), &labels);
            self.0.values.replace(values.clone());
        }
        let index = values.iter().position(|v| v == current).unwrap_or(0) as u32;
        if self.0.dropdown.selected() != index {
            self.0.dropdown.set_selected(index);
        }
        self.0.syncing.set(false);
    }

    pub fn set_sensitive(&self, sensitive: bool) {
        self.0.root.set_sensitive(sensitive);
    }
}

/// Asks for an audio file; `None` when cancelled.
pub type FilePicker = Rc<dyn Fn(Option<gtk::Window>, Box<dyn FnOnce(Option<PathBuf>)>)>;

/// The GTK file dialog, audio files first.
pub fn pick_audio_file() -> FilePicker {
    Rc::new(|parent, done| {
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        let audio = gtk::FileFilter::new();
        audio.set_name(Some(&tr!("Audio files")));
        audio.add_mime_type("audio/*");
        for pattern in ["*.oga", "*.ogg", "*.opus", "*.wav", "*.flac", "*.mp3"] {
            audio.add_pattern(pattern);
        }
        filters.append(&audio);
        let all = gtk::FileFilter::new();
        all.set_name(Some(&tr!("All files")));
        all.add_pattern("*");
        filters.append(&all);
        let dialog = gtk::FileDialog::builder().title(tr!("Choose a sound")).modal(true).filters(&filters).default_filter(&audio).build();
        let done = RefCell::new(Some(done));
        dialog.open(parent.as_ref(), None::<&gio::Cancellable>, move |result| {
            if let Some(done) = done.take() {
                done(result.ok().and_then(|file| file.path()));
            }
        });
    })
}

/// The GTK sound theme setting, else "freedesktop".
pub fn theme_name() -> String {
    tessel_core::sound::theme_or_fallback(gtk::Settings::default().and_then(|s| s.gtk_sound_theme_name()).map(|n| n.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_lists_default_none_theme_current_and_custom() {
        let theme = vec!["bell".to_string(), "message-new-instant".to_string()];
        let values = |current: &str| sound_items(&theme, current, "Theme sound").into_iter().map(|i| i.1).collect::<Vec<_>>();
        assert_eq!(values(""), ["", "none", "bell", "message-new-instant", CUSTOM]);
        assert_eq!(values("bell"), ["", "none", "bell", "message-new-instant", CUSTOM]);
        assert_eq!(values("/home/u/wilhelm.ogg"), ["", "none", "bell", "message-new-instant", "/home/u/wilhelm.ogg", CUSTOM]);
        assert_eq!(values("gone"), ["", "none", "bell", "message-new-instant", "gone", CUSTOM], "a name the theme lacks stays chosen");
        let labels: Vec<String> = sound_items(&theme, "/home/u/wilhelm.ogg", "Theme sound").into_iter().map(|i| i.0).collect();
        assert_eq!(labels[..5], ["Theme sound", "None", "Bell", "Message new instant", "wilhelm.ogg"]);
        assert_eq!(pretty_name("network-connectivity-lost"), "Network connectivity lost");
        assert_eq!(pretty_name(""), "");
    }
}
