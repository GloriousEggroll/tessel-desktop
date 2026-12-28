//! Day and night: a lighter wallpaper (and light style) during the day and a
//! darker one at night, switched at sunrise and sunset for the user's
//! location or at times the user chooses.
//!
//! The settings live in `~/.config/tessel/shell/day-night.json`; Global
//! Settings writes them and the shell daemon follows them. The location is
//! the one saved in Weather settings, or else a latitude and longitude typed
//! into Day & Night. Nothing is looked up on the network. Without any
//! location "Sunrise to sunset" uses the chosen times instead, like Night
//! Light does.
//!
//! The daemon switches only when the phase changes (or the setting for the
//! current phase changes), so a wallpaper or style the user picks by hand
//! stays until the next sunrise or sunset. Its timer fires at the next
//! switch but never sleeps longer than a minute: monotonic timers stop
//! during suspend, so after a resume or a clock change the phase is worked
//! out again from the wall clock within a minute.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use serde_json::{Map, Value};
use tessel_core::sun::{self, Phase, SunDay};

/// How often the phase is checked at most, in seconds.
pub const MAX_SLEEP: i64 = 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Schedule {
    #[default]
    Off,
    /// Sunrise to sunset at the location.
    Sun,
    /// Day and night start at fixed local times.
    Custom,
}

impl Schedule {
    pub fn key(self) -> &'static str {
        match self {
            Schedule::Off => "off",
            Schedule::Sun => "sun",
            Schedule::Custom => "custom",
        }
    }

    pub fn from_key(key: &str) -> Option<Schedule> {
        match key {
            "off" => Some(Schedule::Off),
            "sun" => Some(Schedule::Sun),
            "custom" => Some(Schedule::Custom),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DayNightConfig {
    pub schedule: Schedule,
    /// The wallpaper for the day, `None` = leave the wallpaper alone.
    pub day_wallpaper: Option<String>,
    pub night_wallpaper: Option<String>,
    /// Also switch between the light and the dark style.
    pub switch_style: bool,
    /// Local "HH:MM" when the day starts (custom times, or no location).
    pub day_starts: String,
    pub night_starts: String,
    /// A location typed in by hand, used when Weather has none.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

impl Default for DayNightConfig {
    fn default() -> Self {
        DayNightConfig {
            schedule: Schedule::Off,
            day_wallpaper: None,
            night_wallpaper: None,
            switch_style: true,
            day_starts: "07:00".into(),
            night_starts: "19:00".into(),
            latitude: None,
            longitude: None,
        }
    }
}

/// `~/.config/tessel/shell/day-night.json`.
pub fn config_path() -> PathBuf {
    tessel_core::paths::component_config_dir("shell").join("day-night.json")
}

/// The Weather settings file, whose location is used first.
pub fn weather_path() -> PathBuf {
    tessel_core::paths::component_config_dir("weather").join("config.json")
}

/// `(hours, minutes)` of a 24-hour "H:MM" or "HH:MM".
pub fn parse_time(text: &str) -> Option<(u32, u32)> {
    let (hours, minutes) = text.trim().split_once(':')?;
    if hours.is_empty() || hours.len() > 2 || minutes.len() != 2 || !(hours.chars().chain(minutes.chars())).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours < 24 && minutes < 60).then_some((hours, minutes))
}

/// "HH:MM" of a valid time, `None` otherwise.
pub fn normalize_time(text: &str) -> Option<String> {
    parse_time(text).map(|(h, m)| format!("{h:02}:{m:02}"))
}

pub fn valid_latitude(value: f64) -> bool {
    value.is_finite() && (-90.0..=90.0).contains(&value)
}

pub fn valid_longitude(value: f64) -> bool {
    value.is_finite() && (-180.0..=180.0).contains(&value)
}

impl DayNightConfig {
    /// Read leniently: a missing, unreadable or wrong value keeps its default.
    pub fn from_value(value: &Value) -> DayNightConfig {
        let mut config = DayNightConfig::default();
        let Value::Object(map) = value else { return config };
        if let Some(schedule) = map.get("schedule").and_then(Value::as_str).and_then(Schedule::from_key) {
            config.schedule = schedule;
        }
        let path = |key: &str| map.get(key).and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned);
        config.day_wallpaper = path("day_wallpaper");
        config.night_wallpaper = path("night_wallpaper");
        if let Some(switch) = map.get("switch_style").and_then(Value::as_bool) {
            config.switch_style = switch;
        }
        if let Some(time) = map.get("day_starts").and_then(Value::as_str).and_then(normalize_time) {
            config.day_starts = time;
        }
        if let Some(time) = map.get("night_starts").and_then(Value::as_str).and_then(normalize_time) {
            config.night_starts = time;
        }
        let latitude = map.get("latitude").and_then(Value::as_f64).filter(|v| valid_latitude(*v));
        let longitude = map.get("longitude").and_then(Value::as_f64).filter(|v| valid_longitude(*v));
        if latitude.is_some() && longitude.is_some() {
            (config.latitude, config.longitude) = (latitude, longitude);
        }
        config
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        let text = |v: &Option<String>| v.clone().map(Value::String).unwrap_or(Value::Null);
        let number = |v: Option<f64>| v.and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or(Value::Null);
        map.insert("schedule".into(), self.schedule.key().into());
        map.insert("day_wallpaper".into(), text(&self.day_wallpaper));
        map.insert("night_wallpaper".into(), text(&self.night_wallpaper));
        map.insert("switch_style".into(), self.switch_style.into());
        map.insert("day_starts".into(), self.day_starts.clone().into());
        map.insert("night_starts".into(), self.night_starts.clone().into());
        map.insert("latitude".into(), number(self.latitude));
        map.insert("longitude".into(), number(self.longitude));
        Value::Object(map)
    }

    /// The manual location, when both halves are set.
    pub fn manual_location(&self) -> Option<(f64, f64)> {
        Some((self.latitude?, self.longitude?))
    }

    /// The wallpaper for a phase.
    pub fn wallpaper(&self, day: bool) -> Option<&str> {
        if day { self.day_wallpaper.as_deref() } else { self.night_wallpaper.as_deref() }
    }
}

pub fn load(path: &Path) -> DayNightConfig {
    let text = match std::fs::metadata(path) {
        Ok(info) if info.len() <= 65536 => std::fs::read_to_string(path).unwrap_or_default(),
        _ => String::new(),
    };
    serde_json::from_str::<Value>(&text).map(|v| DayNightConfig::from_value(&v)).unwrap_or_default()
}

pub fn save(path: &Path, config: &DayNightConfig) -> std::io::Result<()> {
    let style = tessel_core::pyfmt::JsonStyle { indent: Some(2), ensure_ascii: false, ..tessel_core::pyfmt::JsonStyle::DEFAULT };
    let text = tessel_core::pyfmt::json_dumps(&config.to_value(), &style) + "\n";
    tessel_core::clock::atomic_write(path, text.as_bytes(), ".day-night-")
}

/// `(name, latitude, longitude)` saved in Weather settings (the same reading
/// as Night Light's).
pub fn weather_location(path: &Path) -> Option<(String, f64, f64)> {
    if std::fs::metadata(path).ok()?.len() > 65536 {
        return None;
    }
    let data: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let number = |v: &Value| match v { Value::Number(n) => n.as_f64(), _ => None };
    let latitude = number(data.get("latitude")?)?;
    let longitude = number(data.get("longitude")?)?;
    if !valid_latitude(latitude) || !valid_longitude(longitude) {
        return None;
    }
    let name = data.get("name").filter(|v| tessel_core::pyjson::truthy(v)).map(tessel_core::pyjson::py_str).unwrap_or_default();
    Some((name, latitude, longitude))
}

/// Where the sun is followed from.
#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    /// From Weather settings, with its place name.
    Weather(String, f64, f64),
    Manual(f64, f64),
}

impl Location {
    pub fn coordinates(&self) -> (f64, f64) {
        match self {
            Location::Weather(_, latitude, longitude) | Location::Manual(latitude, longitude) => (*latitude, *longitude),
        }
    }
}

/// The Weather location, else the manual one.
pub fn location(config: &DayNightConfig, weather: &Path) -> Option<Location> {
    weather_location(weather).map(|(name, lat, lon)| Location::Weather(name, lat, lon))
        .or_else(|| config.manual_location().map(|(lat, lon)| Location::Manual(lat, lon)))
}

/// The day and night start times around `now` in `zone` (from yesterday to
/// the day after tomorrow, local dates), as `(unix, becomes_day)`.
/// Equal times give nothing: the day never ends.
pub fn custom_switches(now: i64, day_starts: &str, night_starts: &str, zone: &glib::TimeZone) -> Vec<(i64, bool)> {
    let (Some(day), Some(night)) = (parse_time(day_starts), parse_time(night_starts)) else { return Vec::new() };
    if day == night {
        return Vec::new();
    }
    let Ok(today) = glib::DateTime::from_unix_utc(now).and_then(|t| t.to_timezone(zone)) else { return Vec::new() };
    let mut switches = Vec::new();
    for offset in -1..=2 {
        let Ok(date) = today.add_days(offset) else { continue };
        for ((hours, minutes), becomes_day) in [(day, true), (night, false)] {
            // A time skipped by a daylight saving change is moved by GLib.
            if let Ok(moment) = glib::DateTime::new(zone, date.year(), date.month(), date.day_of_month(), hours as i32, minutes as i32, 0.0) {
                switches.push((moment.to_unix(), becomes_day));
            }
        }
    }
    switches.sort();
    switches
}

/// What the schedule says at `now`: `None` when it is off. "Sunrise to
/// sunset" without a location uses the chosen times.
pub fn plan(config: &DayNightConfig, location: Option<&Location>, now: i64, zone: &glib::TimeZone) -> Option<Phase> {
    match (config.schedule, location) {
        (Schedule::Off, _) => None,
        (Schedule::Sun, Some(location)) => {
            let (latitude, longitude) = location.coordinates();
            Some(sun::sun_phase(now, latitude, longitude))
        }
        _ => {
            let switches = custom_switches(now, &config.day_starts, &config.night_starts, zone);
            Some(sun::phase_from_events(now, &switches, true))
        }
    }
}

/// Sunrise and sunset of the local day containing `now` (the sun day whose
/// noon falls on that local date), for the settings page.
pub fn local_sun_day(now: i64, latitude: f64, longitude: f64, zone: &glib::TimeZone) -> SunDay {
    let Ok(local) = glib::DateTime::from_unix_utc(now).and_then(|t| t.to_timezone(zone)) else {
        return sun::sun_day(now.div_euclid(86_400), latitude, longitude);
    };
    // The UTC date of local noon is the date whose solar noon is nearest.
    let noon = glib::DateTime::new(zone, local.year(), local.month(), local.day_of_month(), 12, 0, 0.0)
        .map(|t| t.to_unix()).unwrap_or(now);
    sun::sun_day(noon.div_euclid(86_400), latitude, longitude)
}

/// How long to sleep before looking again, in seconds (1..=MAX_SLEEP).
pub fn sleep_seconds(phase: Option<Phase>, now: i64) -> u64 {
    let until = phase.and_then(|p| p.next_change).map_or(MAX_SLEEP, |next| (next - now).clamp(1, MAX_SLEEP));
    until as u64
}

/// What the switch does at one phase: the wallpaper to show and the
/// `color-scheme` to set (`None` = leave alone).
#[derive(Clone, Debug, PartialEq)]
pub struct Switch {
    pub day: bool,
    pub wallpaper: Option<String>,
    pub color_scheme: Option<&'static str>,
}

pub fn switch_for(config: &DayNightConfig, day: bool) -> Switch {
    Switch {
        day,
        wallpaper: config.wallpaper(day).map(str::to_owned),
        color_scheme: config.switch_style.then_some(if day { "prefer-light" } else { "prefer-dark" }),
    }
}

/// Where a switch is applied (the shell daemon, or a test).
pub trait Target {
    fn apply(&self, switch: &Switch);
}

/// The running schedule of the shell daemon.
pub struct DayNight {
    config_path: PathBuf,
    weather_path: PathBuf,
    target: Rc<dyn Target>,
    clock: Rc<dyn Fn() -> i64>,
    applied: RefCell<Option<Switch>>,
    timer: RefCell<Option<glib::SourceId>>,
    reload: RefCell<Option<glib::SourceId>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
}

/// The wall clock in Unix seconds.
pub fn wall_clock() -> i64 {
    glib::real_time() / 1_000_000
}

impl DayNight {
    /// Start following the settings: applies the current phase now when the
    /// schedule is on, then at every switch.
    pub fn start(config_path: PathBuf, weather_path: PathBuf, target: Rc<dyn Target>, clock: Rc<dyn Fn() -> i64>) -> Rc<DayNight> {
        let this = Rc::new(DayNight {
            config_path, weather_path, target, clock,
            applied: RefCell::new(None), timer: RefCell::new(None), reload: RefCell::new(None), monitors: RefCell::new(Vec::new()),
        });
        for path in [this.config_path.clone(), this.weather_path.clone()] {
            let file = gio::File::for_path(&path);
            match file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
                Ok(monitor) => {
                    let weak = Rc::downgrade(&this);
                    monitor.connect_changed(move |_, _, _, event| {
                        if matches!(event, gio::FileMonitorEvent::AttributeChanged | gio::FileMonitorEvent::PreUnmount | gio::FileMonitorEvent::Unmounted) {
                            return;
                        }
                        if let Some(this) = weak.upgrade() {
                            this.reload_soon();
                        }
                    });
                    this.monitors.borrow_mut().push(monitor);
                }
                Err(error) => eprintln!("Day and night: cannot watch {}: {error}", path.display()),
            }
        }
        this.check();
        this
    }

    fn reload_soon(self: &Rc<Self>) {
        if let Some(source) = self.reload.borrow_mut().take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(this) = weak.upgrade() {
                this.reload.borrow_mut().take();
                this.check();
            }
        });
        *self.reload.borrow_mut() = Some(id);
    }

    /// Work out the phase from the wall clock, switch if it changed, and
    /// sleep until the next switch (a minute at most).
    pub fn check(self: &Rc<Self>) {
        if let Some(source) = self.timer.borrow_mut().take() {
            source.remove();
        }
        let config = load(&self.config_path);
        let now = (self.clock)();
        let location = location(&config, &self.weather_path);
        let Some(phase) = plan(&config, location.as_ref(), now, &glib::TimeZone::local()) else {
            // Off: nothing to follow until the settings change.
            self.applied.replace(None);
            return;
        };
        let switch = switch_for(&config, phase.day);
        if self.applied.borrow().as_ref() != Some(&switch) {
            self.target.apply(&switch);
            self.applied.replace(Some(switch));
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(sleep_seconds(Some(phase), now)), move || {
            if let Some(this) = weak.upgrade() {
                this.timer.borrow_mut().take();
                this.check();
            }
        });
        *self.timer.borrow_mut() = Some(id);
    }

    /// The switch applied last, `None` while the schedule is off.
    pub fn applied(&self) -> Option<Switch> {
        self.applied.borrow().clone()
    }

    pub fn stop(&self) {
        for slot in [&self.timer, &self.reload] {
            if let Some(source) = slot.borrow_mut().take() {
                source.remove();
            }
        }
        for monitor in self.monitors.borrow_mut().drain(..) {
            monitor.cancel();
        }
    }
}

/// `(mode, color)` of a monitor's saved wallpaper entry, for showing the
/// scheduled picture the way that monitor shows pictures. "Color Only"
/// becomes "Fill" so the picture is seen.
pub fn monitor_style(entry: Option<&Value>) -> (String, String) {
    let mode = entry.and_then(|e| e.get("mode")).and_then(Value::as_str).filter(|m| *m != "Color Only").unwrap_or("Fill");
    let color = entry.and_then(|e| e.get("color")).and_then(Value::as_str).unwrap_or("black");
    (mode.to_owned(), color.to_owned())
}

/// The picture a monitor's saved entry shows, if any.
pub fn monitor_file(entry: Option<&Value>) -> Option<&str> {
    let entry = entry?;
    if entry.get("mode").and_then(Value::as_str) == Some("Color Only") {
        return None;
    }
    entry.get("file_path").and_then(Value::as_str)
}

/// Set the shared light/dark preference, when the schema is installed.
pub fn set_color_scheme(value: &str) {
    let Some(source) = gio::SettingsSchemaSource::default() else { return };
    let Some(schema) = source.lookup("org.gnome.desktop.interface", true) else { return };
    if !schema.has_key("color-scheme") {
        return;
    }
    let settings = gio::Settings::new("org.gnome.desktop.interface");
    if settings.string("color-scheme") != value {
        if let Err(error) = settings.set_string("color-scheme", value) {
            eprintln!("Day and night: cannot set the color scheme: {error}");
        }
        gio::Settings::sync();
    }
    // GTK 3 apps ignore color-scheme and follow only their theme name.
    tessel_core::gtk_theme::follow_scheme_in_session(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-day-night-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn zone(offset: &str) -> glib::TimeZone {
        glib::TimeZone::from_identifier(Some(offset)).expect("time zone")
    }

    /// Unix seconds of a UTC date and time.
    fn utc(year: i32, month: i32, day: i32, hour: i32, minute: i32) -> i64 {
        glib::DateTime::from_utc(year, month, day, hour, minute, 0.0).unwrap().to_unix()
    }

    #[test]
    fn times_parse() {
        assert_eq!(parse_time("7:05"), Some((7, 5)));
        assert_eq!(parse_time(" 23:59 "), Some((23, 59)));
        for bad in ["24:00", "7:5", "07:60", "", "x:00", "-1:00", "123:00", "7"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
        assert_eq!(normalize_time("7:05").as_deref(), Some("07:05"));
    }

    #[test]
    fn config_round_trip_and_lenient_reading() {
        let dir = scratch("config");
        let path = dir.join("day-night.json");
        assert_eq!(load(&path), DayNightConfig::default());
        let config = DayNightConfig {
            schedule: Schedule::Sun, day_wallpaper: Some("/w/day.jpg".into()), night_wallpaper: None, switch_style: false,
            day_starts: "06:30".into(), night_starts: "21:15".into(), latitude: Some(61.2181), longitude: Some(-149.9003),
        };
        save(&path, &config).unwrap();
        assert_eq!(load(&path), config);
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"schedule\": \"sun\""));
        std::fs::write(&path, r#"{"schedule": "sometimes", "day_starts": "25:00", "night_starts": "8:05", "latitude": 95, "longitude": 10, "switch_style": "yes", "day_wallpaper": ""}"#).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded, DayNightConfig { night_starts: "08:05".into(), ..DayNightConfig::default() });
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load(&path), DayNightConfig::default());
    }

    #[test]
    fn weather_location_comes_first() {
        let dir = scratch("location");
        let weather = dir.join("weather.json");
        let manual = DayNightConfig { latitude: Some(1.0), longitude: Some(2.0), ..DayNightConfig::default() };
        assert_eq!(location(&DayNightConfig::default(), &weather), None);
        assert_eq!(location(&manual, &weather), Some(Location::Manual(1.0, 2.0)));
        std::fs::write(&weather, r#"{"name": "Anchorage", "latitude": 61.2181, "longitude": -149.9003}"#).unwrap();
        assert_eq!(location(&manual, &weather), Some(Location::Weather("Anchorage".into(), 61.2181, -149.9003)));
        std::fs::write(&weather, r#"{"name": "Nowhere", "latitude": 120, "longitude": 0}"#).unwrap();
        assert_eq!(location(&manual, &weather), Some(Location::Manual(1.0, 2.0)));
    }

    #[test]
    fn custom_times_in_local_time() {
        // Alaska standard time, UTC-9: day 07:00 = 16:00 UTC, night 19:00 = 04:00 UTC next day.
        let ak = zone("-09:00");
        let config = DayNightConfig { schedule: Schedule::Custom, ..DayNightConfig::default() };
        let at = |h, m| plan(&config, None, utc(2026, 12, 11, h, m), &ak).unwrap();
        assert_eq!(at(15, 59), Phase { day: false, next_change: Some(utc(2026, 12, 11, 16, 0)) });
        assert_eq!(at(16, 0), Phase { day: true, next_change: Some(utc(2026, 12, 12, 4, 0)) });
        assert_eq!(plan(&config, None, utc(2026, 12, 12, 4, 0), &ak).unwrap(),
                   Phase { day: false, next_change: Some(utc(2026, 12, 12, 16, 0)) });
        // A night that starts before the day does in the clock's order.
        let shift = DayNightConfig { day_starts: "20:00".into(), night_starts: "08:00".into(), ..config.clone() };
        let utc0 = zone("+00:00");
        assert!(!plan(&shift, None, utc(2026, 12, 11, 12, 0), &utc0).unwrap().day);
        assert!(plan(&shift, None, utc(2026, 12, 11, 23, 0), &utc0).unwrap().day);
        // The same time for both: always day.
        let same = DayNightConfig { day_starts: "08:00".into(), night_starts: "08:00".into(), ..config };
        assert_eq!(plan(&same, None, utc(2026, 12, 11, 23, 0), &utc0).unwrap(), Phase { day: true, next_change: None });
    }

    #[test]
    fn sun_schedule_and_fallback() {
        let ak = zone("-09:00");
        let anchorage = Location::Weather("Anchorage".into(), 61.2181, -149.9003);
        let config = DayNightConfig { schedule: Schedule::Sun, ..DayNightConfig::default() };
        assert_eq!(plan(&DayNightConfig::default(), Some(&anchorage), 0, &ak), None);
        // 12:00 AKST on the winter solstice is daylight; 16:00 is after sunset (15:42).
        assert!(plan(&config, Some(&anchorage), utc(2026, 12, 21, 21, 0), &ak).unwrap().day);
        let evening = plan(&config, Some(&anchorage), utc(2026, 12, 22, 1, 0), &ak).unwrap();
        assert!(!evening.day);
        let next = evening.next_change.unwrap();
        assert!((next - utc(2026, 12, 22, 19, 14)).abs() < 180, "next sunrise {next}");
        // Polar night in Utqiagvik: night all day long, at noon too.
        let utqiagvik = Location::Manual(71.2906, -156.7886);
        assert!(!plan(&config, Some(&utqiagvik), utc(2026, 12, 21, 22, 0), &ak).unwrap().day);
        // No location: the chosen times.
        assert_eq!(plan(&config, None, utc(2026, 12, 11, 16, 0), &ak).unwrap().day, true);
        assert_eq!(plan(&config, None, utc(2026, 12, 11, 15, 0), &ak).unwrap().day, false);
        // The local day's sunrise and sunset for the page.
        match local_sun_day(utc(2026, 12, 21, 21, 0), 61.2181, -149.9003, &ak) {
            SunDay::Normal { sunrise, sunset } => {
                assert!((sunrise - utc(2026, 12, 21, 19, 14)).abs() < 180);
                assert!((sunset - utc(2026, 12, 22, 0, 42)).abs() < 180);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sleeps_until_the_switch_but_at_most_a_minute() {
        let phase = |next| Some(Phase { day: true, next_change: next });
        assert_eq!(sleep_seconds(phase(Some(1030)), 1000), 30);
        assert_eq!(sleep_seconds(phase(Some(5000)), 1000), 60);
        assert_eq!(sleep_seconds(phase(Some(1000)), 1000), 1);
        assert_eq!(sleep_seconds(phase(None), 1000), 60);
        assert_eq!(sleep_seconds(None, 1000), 60);
    }

    #[test]
    fn monitor_entries() {
        let entry = serde_json::json!({"file_path": "/w/a.png", "mode": "Fit", "color": "rgb(1,2,3)"});
        assert_eq!(monitor_style(Some(&entry)), ("Fit".into(), "rgb(1,2,3)".into()));
        assert_eq!(monitor_file(Some(&entry)), Some("/w/a.png"));
        let color = serde_json::json!({"file_path": null, "mode": "Color Only", "color": "red"});
        assert_eq!(monitor_style(Some(&color)), ("Fill".into(), "red".into()));
        assert_eq!(monitor_file(Some(&color)), None);
        assert_eq!(monitor_style(None), ("Fill".into(), "black".into()));
    }

    struct Recorder(RefCell<Vec<Switch>>);

    impl Target for Recorder {
        fn apply(&self, switch: &Switch) {
            self.0.borrow_mut().push(switch.clone());
        }
    }

    /// The daemon side with a fake clock: switches once per phase change,
    /// again when the setting for the phase changes, not on every check.
    #[test]
    fn switches_only_when_something_changes() {
        let dir = scratch("daemon");
        let (config_path, weather) = (dir.join("day-night.json"), dir.join("weather.json"));
        // Fixed times in UTC terms do not depend on the test machine's zone:
        // use a location instead (the equator at Greenwich: sunrise ~06:00,
        // sunset ~18:00 UTC).
        std::fs::write(&weather, r#"{"name": "Null Island", "latitude": 0, "longitude": 0}"#).unwrap();
        let mut config = DayNightConfig { schedule: Schedule::Sun, day_wallpaper: Some("/w/day.png".into()),
                                          night_wallpaper: Some("/w/night.png".into()), ..DayNightConfig::default() };
        save(&config_path, &config).unwrap();
        let now = Rc::new(Cell::new(utc(2026, 12, 11, 12, 0)));
        let recorder = Rc::new(Recorder(RefCell::new(Vec::new())));
        let clock = { let now = now.clone(); Rc::new(move || now.get()) };
        let daemon = DayNight::start(config_path.clone(), weather, recorder.clone(), clock);
        let day = Switch { day: true, wallpaper: Some("/w/day.png".into()), color_scheme: Some("prefer-light") };
        let night = Switch { day: false, wallpaper: Some("/w/night.png".into()), color_scheme: Some("prefer-dark") };
        assert_eq!(*recorder.0.borrow(), [day.clone()]);
        daemon.check();
        assert_eq!(recorder.0.borrow().len(), 1);
        // Evening, also after a "suspend" that skipped the timer: one switch to night.
        now.set(utc(2026, 12, 11, 22, 0));
        daemon.check();
        daemon.check();
        assert_eq!(*recorder.0.borrow(), [day.clone(), night.clone()]);
        // A new night wallpaper is shown at once.
        config.night_wallpaper = Some("/w/stars.png".into());
        save(&config_path, &config).unwrap();
        daemon.check();
        assert_eq!(recorder.0.borrow().last().unwrap().wallpaper.as_deref(), Some("/w/stars.png"));
        // Off: nothing more happens.
        config.schedule = Schedule::Off;
        save(&config_path, &config).unwrap();
        now.set(utc(2026, 12, 12, 12, 0));
        daemon.check();
        assert_eq!(recorder.0.borrow().len(), 3);
        assert_eq!(daemon.applied(), None);
        daemon.stop();
    }
}
