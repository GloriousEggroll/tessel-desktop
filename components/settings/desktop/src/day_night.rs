//! Day & Night: a lighter wallpaper and the light style during the day, a
//! darker wallpaper and the dark style at night, switched by the shell
//! daemon at sunrise and sunset or at chosen times
//! (`tessel_shell::wallpaper_schedule`). Changes are saved at once.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gs_base::widgets::{dropdown, label, label_with, status_text, Page};
use gs_base::{Host, SettingsPage};
use gtk::prelude::*;
use gtk::{gio, glib};
use tessel_core::sun::SunDay;
use tessel_core::tr;
use tessel_shell::wallpaper_schedule::{self as schedule, DayNightConfig, Location, Schedule};

const SCHEDULES: [Schedule; 3] = [Schedule::Off, Schedule::Sun, Schedule::Custom];

/// Test seams.
#[derive(Default)]
pub struct DayNightOptions {
    pub config_path: Option<PathBuf>,
    pub weather_path: Option<PathBuf>,
    /// The time shown in the status line (Unix seconds); the wall clock by default.
    pub clock: Option<Rc<dyn Fn() -> i64>>,
}

/// One phase's wallpaper choice.
pub struct WallpaperRow {
    pub name: gtk::Label,
    pub choose: gtk::Button,
    pub clear: gtk::Button,
}

pub struct DayNightPage {
    pub page: Page,
    host: Option<Host>,
    pub config_path: PathBuf,
    pub weather_path: PathBuf,
    clock: Rc<dyn Fn() -> i64>,
    pub config: RefCell<DayNightConfig>,
    loading: Cell<bool>,
    pub schedule: gtk::DropDown,
    pub location_note: gtk::Label,
    pub latitude: gtk::Entry,
    pub longitude: gtk::Entry,
    pub location_row: gtk::Box,
    pub day_starts: gtk::Entry,
    pub night_starts: gtk::Entry,
    pub times_row: gtk::Box,
    pub sun_times: gtk::Label,
    pub day: WallpaperRow,
    pub night: WallpaperRow,
    /// Shown while the wallpaper slideshow is on: it decides the wallpaper.
    pub slideshow_note: gtk::Label,
    pub switch_style: gtk::Switch,
    pub status: gtk::Label,
    save_source: RefCell<Option<glib::SourceId>>,
    pickers: RefCell<Vec<(gio::Cancellable, tessel_shell::wallpaper_chooser::WallpaperChooser)>>,
}

fn coordinate_entry(value: Option<f64>, placeholder: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder().max_length(12).width_chars(10).input_purpose(gtk::InputPurpose::Number).build();
    entry.set_placeholder_text(Some(placeholder));
    if let Some(value) = value {
        entry.set_text(&format_coordinate(value));
    }
    entry
}

/// Up to four decimals (about ten metres), without trailing zeros.
pub fn format_coordinate(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

/// A typed coordinate: a decimal number, with a comma accepted as the
/// decimal mark. Empty gives `Ok(None)`.
pub fn parse_coordinate(text: &str, valid: fn(f64) -> bool) -> Result<Option<f64>, ()> {
    let text = text.trim().replace(',', ".");
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<f64>() {
        Ok(value) if valid(value) => Ok(Some(value)),
        _ => Err(()),
    }
}

fn file_label(path: Option<&str>) -> String {
    match path {
        Some(path) => Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned()),
        None => tr!("Unchanged"),
    }
}

impl DayNightPage {
    pub fn new(host: Option<Host>, options: DayNightOptions) -> Rc<DayNightPage> {
        let page = Page::new("day-night-page", &tr!("Day & Night"),
            &tr!("Use a lighter wallpaper and style during the day and a darker one at night, switched at sunrise and sunset or at times you choose."),
            Some("daytime-sunset-symbolic"));
        let config_path = options.config_path.unwrap_or_else(schedule::config_path);
        let weather_path = options.weather_path.unwrap_or_else(schedule::weather_path);
        let clock = options.clock.unwrap_or_else(|| Rc::new(schedule::wall_clock));
        let config = schedule::load(&config_path);

        let card = page.group(None, None, None);
        let selected = SCHEDULES.iter().position(|s| *s == config.schedule).unwrap_or(0) as i32;
        let schedule = dropdown(&[tr!("Off"), tr!("Sunrise to sunset"), tr!("Custom times")], selected);
        Page::row(&card, &tr!("Schedule"), Some(schedule.upcast_ref()), None);
        let location_note = label("", Some("detail"));
        card.append(&location_note);
        let coordinates = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let latitude = coordinate_entry(config.latitude, "61.2181");
        let longitude = coordinate_entry(config.longitude, "-149.9003");
        for (title, entry) in [(tr!("Latitude"), &latitude), (tr!("Longitude"), &longitude)] {
            coordinates.append(&label_with(&title, None, false));
            entry.update_property(&[gtk::accessible::Property::Label(&title)]);
            coordinates.append(entry);
        }
        let location_row = Page::row(&card, &tr!("Location"), Some(coordinates.upcast_ref()),
            Some(&tr!("Degrees north and east. Use negative numbers for south and west.")));
        let times = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let day_starts = gs_system::night_light_page::time_entry(&config.day_starts);
        let night_starts = gs_system::night_light_page::time_entry(&config.night_starts);
        for (title, entry) in [(tr!("Day starts"), &day_starts), (tr!("Night starts"), &night_starts)] {
            times.append(&label_with(&title, None, false));
            entry.update_property(&[gtk::accessible::Property::Label(&title)]);
            times.append(entry);
        }
        let times_row = Page::row(&card, &tr!("Times"), Some(times.upcast_ref()), None);
        let sun_times = label("", Some("detail"));
        card.append(&sun_times);

        let wallpapers = page.group(Some(&tr!("Wallpapers")), Some(&tr!("Shown on every display. Each display keeps its placement.")), None);
        let slideshow_note = label(&tr!("The wallpaper slideshow is on, so these wallpapers are not used. Turn it off in Theme & Wallpaper to use them."), Some("detail"));
        wallpapers.append(&slideshow_note);
        let day = Self::wallpaper_row(&wallpapers, &tr!("Day wallpaper"), config.day_wallpaper.as_deref());
        let night = Self::wallpaper_row(&wallpapers, &tr!("Night wallpaper"), config.night_wallpaper.as_deref());
        let switch_style = gtk::Switch::builder().active(config.switch_style).build();
        Page::row(&wallpapers, &tr!("Switch light and dark style"), Some(switch_style.upcast_ref()),
            Some(&tr!("Use the light style during the day and the dark style at night.")));
        let status = label("", Some("detail"));
        page.content.append(&status);

        let this = Rc::new(DayNightPage {
            page, host, config_path, weather_path, clock, config: RefCell::new(config), loading: Cell::new(true),
            schedule, location_note, latitude, longitude, location_row, day_starts, night_starts, times_row, sun_times,
            day, night, slideshow_note, switch_style, status, save_source: RefCell::new(None), pickers: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&this);
        this.schedule.connect_selected_notify(move |_| if let Some(t) = weak.upgrade() { t.changed(false) });
        let weak = Rc::downgrade(&this);
        this.switch_style.connect_active_notify(move |_| if let Some(t) = weak.upgrade() { t.changed(false) });
        for entry in [&this.latitude, &this.longitude, &this.day_starts, &this.night_starts] {
            let weak = Rc::downgrade(&this);
            entry.connect_activate(move |_| if let Some(t) = weak.upgrade() { t.changed(false) });
            let weak = Rc::downgrade(&this);
            entry.connect_changed(move |_| if let Some(t) = weak.upgrade() { t.changed(true) });
        }
        for is_day in [true, false] {
            let row = if is_day { &this.day } else { &this.night };
            let weak = Rc::downgrade(&this);
            row.choose.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.choose_wallpaper(is_day) });
            let weak = Rc::downgrade(&this);
            row.clear.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.set_wallpaper(is_day, None) });
        }
        this.update_visibility();
        this.sync_slideshow();
        this.loading.set(false);
        this
    }

    fn wallpaper_row(card: &gtk::Box, title: &str, path: Option<&str>) -> WallpaperRow {
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name = label_with(&file_label(path), Some("detail"), false);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_max_width_chars(28);
        let choose = gtk::Button::with_label(&tr!("Browse…"));
        choose.update_property(&[gtk::accessible::Property::Label(title)]);
        let clear = gtk::Button::from_icon_name("edit-clear-symbolic");
        clear.set_tooltip_text(Some(&tr!("Keep the current wallpaper")));
        clear.update_property(&[gtk::accessible::Property::Label(&tr!("Keep the current wallpaper"))]);
        clear.set_sensitive(path.is_some());
        controls.append(&name);
        controls.append(&choose);
        controls.append(&clear);
        // Page::row labels the controls box; the buttons keep their own names.
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        row.add_css_class("gs-row");
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
        text.append(&label(title, Some("row-title")));
        row.append(&text);
        controls.set_valign(gtk::Align::Center);
        row.append(&controls);
        card.append(&row);
        WallpaperRow { name, choose, clear }
    }

    /// The slideshow's settings are next to this page's.
    pub fn sync_slideshow(&self) {
        let path = self.config_path.with_file_name("slideshow.json");
        self.slideshow_note.set_visible(tessel_shell::wallpaper_slideshow::load(&path).enabled);
    }

    pub fn selected_schedule(&self) -> Schedule {
        SCHEDULES.get(self.schedule.selected() as usize).copied().unwrap_or_default()
    }

    pub fn location(&self) -> Option<Location> {
        schedule::location(&self.config.borrow(), &self.weather_path)
    }

    fn update_visibility(&self) {
        let selected = self.selected_schedule();
        let weather = schedule::weather_location(&self.weather_path);
        let manual = self.config.borrow().manual_location();
        let sun = selected == Schedule::Sun;
        self.location_row.set_visible(sun && weather.is_none());
        self.times_row.set_visible(selected == Schedule::Custom || (sun && weather.is_none() && manual.is_none()));
        let note = match (selected, weather) {
            (Schedule::Sun, Some((name, _, _))) => {
                let name = if name.is_empty() { tr!("Unknown") } else { name };
                tr!("Using the location from Weather settings: {value1}", value1 = name)
            }
            (Schedule::Sun, None) if manual.is_none() =>
                tr!("Set a location in Weather settings or enter one below to follow sunrise and sunset. Until then, these times are used."),
            _ => String::new(),
        };
        self.location_note.set_text(&note);
        self.location_note.set_visible(!note.is_empty());
        self.update_sun_times();
    }

    /// Today's sunrise and sunset and the next switch, in the user's clock format.
    pub fn update_sun_times(&self) {
        let config = self.config.borrow().clone();
        let now = (self.clock)();
        let zone = glib::TimeZone::local();
        let location = self.location();
        let Some(phase) = schedule::plan(&config, location.as_ref(), now, &zone) else {
            self.sun_times.set_text("");
            self.sun_times.set_visible(false);
            return;
        };
        let clock = tessel_core::clock::ClockPreferencesStore::default().load();
        let today = glib::DateTime::from_unix_utc(now).and_then(|t| t.to_timezone(&zone)).ok();
        let when = |time: i64| -> String {
            let Ok(moment) = glib::DateTime::from_unix_utc(time).and_then(|t| t.to_timezone(&zone)) else { return String::new() };
            let same_day = today.as_ref().is_some_and(|t| t.year() == moment.year() && t.day_of_year() == moment.day_of_year());
            if same_day { clock.format_time(&moment) } else { format!("{} {}", clock.format_date(&moment), clock.format_time(&moment)) }
        };
        let mut lines = Vec::new();
        if let (Schedule::Sun, Some(location)) = (config.schedule, &location) {
            let (latitude, longitude) = location.coordinates();
            lines.push(match schedule::local_sun_day(now, latitude, longitude, &zone) {
                SunDay::Normal { sunrise, sunset } => tr!("Today: sunrise {value1}, sunset {value2}.", value1 = when(sunrise), value2 = when(sunset)),
                SunDay::PolarDay => tr!("The sun does not set today."),
                SunDay::PolarNight => tr!("The sun does not rise today."),
            });
        }
        lines.push(match (phase.day, phase.next_change) {
            (true, Some(next)) => tr!("Now: day. Night starts {value1}.", value1 = when(next)),
            (false, Some(next)) => tr!("Now: night. Day starts {value1}.", value1 = when(next)),
            (true, None) => tr!("Now: day."),
            (false, None) => tr!("Now: night."),
        });
        self.sun_times.set_text(&lines.join("\n"));
        self.sun_times.set_visible(true);
    }

    /// The settings as the controls show them, or the message for the first
    /// invalid entry.
    fn current(&self) -> Result<DayNightConfig, String> {
        let mut config = self.config.borrow().clone();
        config.schedule = self.selected_schedule();
        config.switch_style = self.switch_style.is_active();
        let (day, night) = (schedule::normalize_time(&self.day_starts.text()), schedule::normalize_time(&self.night_starts.text()));
        let (Some(day), Some(night)) = (day, night) else { return Err(tr!("Times must use the 24-hour HH:MM format.")) };
        (config.day_starts, config.night_starts) = (day, night);
        let latitude = parse_coordinate(&self.latitude.text(), schedule::valid_latitude)
            .map_err(|_| tr!("Latitude must be a number from -90 to 90."))?;
        let longitude = parse_coordinate(&self.longitude.text(), schedule::valid_longitude)
            .map_err(|_| tr!("Longitude must be a number from -180 to 180."))?;
        match (latitude, longitude) {
            (Some(_), Some(_)) | (None, None) => (config.latitude, config.longitude) = (latitude, longitude),
            _ => return Err(tr!("Enter both the latitude and the longitude.")),
        }
        Ok(config)
    }

    fn changed(self: &Rc<Self>, delay: bool) {
        if self.loading.get() {
            return;
        }
        if let Some(source) = self.save_source.borrow_mut().take() {
            source.remove();
        }
        if delay {
            let weak = Rc::downgrade(self);
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
                if let Some(t) = weak.upgrade() {
                    t.save_source.borrow_mut().take();
                    t.save();
                }
            });
            *self.save_source.borrow_mut() = Some(id);
            return;
        }
        self.save();
    }

    /// Save what the controls show; the shell daemon follows the file.
    pub fn save(&self) {
        let config = match self.current() {
            Ok(config) => config,
            Err(message) => {
                status_text(&self.status, &message, Some("error"));
                // Keep the rest of the page in step with what is shown.
                self.config.borrow_mut().schedule = self.selected_schedule();
                self.update_visibility();
                return;
            }
        };
        if let Err(error) = schedule::save(&self.config_path, &config) {
            status_text(&self.status, &tr!("Day and night settings could not be saved: {value1}", value1 = error.to_string()), Some("error"));
            return;
        }
        *self.config.borrow_mut() = config;
        status_text(&self.status, "", None);
        self.update_visibility();
    }

    /// Flush a pending delayed save now.
    pub fn flush(&self) {
        if let Some(source) = self.save_source.borrow_mut().take() {
            source.remove();
            self.save();
        }
    }

    pub fn set_wallpaper(&self, day: bool, path: Option<String>) {
        let row = if day { &self.day } else { &self.night };
        row.name.set_text(&file_label(path.as_deref()));
        row.clear.set_sensitive(path.is_some());
        {
            let mut config = self.config.borrow_mut();
            if day { config.day_wallpaper = path } else { config.night_wallpaper = path }
        }
        self.save();
    }

    fn choose_wallpaper(self: &Rc<Self>, day: bool) {
        let Some(parent) = self.host.as_ref().map(|h| h.window()) else { return };
        let cancellable = gio::Cancellable::new();
        let token = cancellable.clone();
        let weak = Rc::downgrade(self);
        let options = tessel_shell::wallpaper_chooser::Options { cancellable: Some(cancellable.clone()), ..Default::default() };
        let picker = tessel_shell::wallpaper_chooser::WallpaperChooser::with_options(Some(&parent), move |path| {
            let Some(page) = weak.upgrade() else { return };
            page.pickers.borrow_mut().retain(|(c, _)| c != &token);
            if let Some(path) = path {
                page.set_wallpaper(day, Some(path.to_string_lossy().into_owned()));
            }
        }, options);
        self.pickers.borrow_mut().push((cancellable, picker.clone()));
        tessel_gtk::theme::attach(picker.window(), None);
        picker.present();
    }

    pub fn close(&self) {
        self.flush();
        for (cancellable, _) in self.pickers.borrow_mut().drain(..) {
            cancellable.cancel();
        }
        self.page.close();
    }
}

pub fn build_day_night_page_with(host: Option<Host>, options: DayNightOptions) -> SettingsPage {
    let controller = DayNightPage::new(host, options);
    let weak = Rc::downgrade(&controller);
    let page = SettingsPage::new(controller.page.widget.clone()).with_close(move || if let Some(c) = weak.upgrade() { c.close() });
    let weak = Rc::downgrade(&controller);
    page.set_activate(move || if let Some(c) = weak.upgrade() { c.sync_slideshow() });
    page.add_target("daynight-schedule", &controller.schedule);
    page.add_target("daynight-wallpapers", &controller.day.choose);
    page.add_target("daynight-style", &controller.switch_style);
    page.add_target("daynight-location", &controller.latitude);
    page.add_target("daynight-times", &controller.day_starts);
    page.set_controller(controller);
    page
}

pub fn build_day_night_page(host: &Host) -> SettingsPage {
    build_day_night_page_with(Some(host.clone()), DayNightOptions::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_parse_and_format() {
        assert_eq!(parse_coordinate("61.2181", schedule::valid_latitude), Ok(Some(61.2181)));
        assert_eq!(parse_coordinate(" -149,9003 ", schedule::valid_longitude), Ok(Some(-149.9003)));
        assert_eq!(parse_coordinate("", schedule::valid_latitude), Ok(None));
        assert_eq!(parse_coordinate("91", schedule::valid_latitude), Err(()));
        assert_eq!(parse_coordinate("north", schedule::valid_latitude), Err(()));
        assert_eq!(parse_coordinate("NaN", schedule::valid_latitude), Err(()));
        assert_eq!(format_coordinate(61.21810), "61.2181");
        assert_eq!(format_coordinate(-150.0), "-150");
        assert_eq!(format_coordinate(-0.00001), "0");
    }
}
