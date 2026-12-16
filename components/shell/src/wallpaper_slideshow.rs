//! Wallpaper slideshow: a different picture on every display at regular
//! intervals, from a folder (its subfolders included) or a chosen set.
//!
//! The settings live in `~/.config/tessel/shell/slideshow.json`; Global
//! Settings writes them and the shell daemon follows them. Its place (the
//! picture shown, when it changed, the shuffle) is in
//! `~/.local/state/tessel/shell/slideshow.json`, so a restarted shell goes on
//! where it was.
//!
//! - One timer, armed on the wall clock for the next change: it fires at once
//!   after a suspend that skipped it, and one change follows however many were
//!   missed. Between changes nothing runs; the folder is listed when the next
//!   picture is due, which also picks up added files.
//! - Listing and decoding run on a worker. A picture that cannot be read is
//!   skipped; when none can, the wallpaper stays and it looks again after
//!   [`RETRY`] seconds (or the interval, when that is shorter).
//! - While it is on it decides the wallpaper: Day & Night only switches the
//!   style. Choosing a wallpaper by hand turns it off ([`Slideshow::end`]).

use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gio::prelude::*;
use gtk::gdk;
use serde_json::{Map, Value};

/// The intervals offered in Global Settings, in seconds.
pub const INTERVALS: [i64; 8] = [60, 300, 900, 1800, 3600, 10_800, 21_600, 86_400];
pub const DEFAULT_INTERVAL: i64 = 1800;
/// What a hand-edited file may ask for.
pub const MIN_INTERVAL: i64 = 5;
pub const MAX_INTERVAL: i64 = 7 * 86_400;
/// How long to wait before looking again when no picture could be shown.
pub const RETRY: i64 = 300;
/// Unreadable pictures skipped for one change.
pub const MAX_TRIES: usize = 10;
pub const MAX_PICTURES: usize = 2000;
/// What the dock's colour matching reads too.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: i64 = 100_000_000;
const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Folder,
    Pictures,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlideshowConfig {
    pub enabled: bool,
    pub source: Source,
    pub folder: Option<String>,
    /// The chosen pictures, in the order they are shown.
    pub pictures: Vec<String>,
    /// Seconds between two pictures.
    pub interval: i64,
    pub shuffle: bool,
}

impl Default for SlideshowConfig {
    fn default() -> Self {
        SlideshowConfig { enabled: false, source: Source::Folder, folder: None, pictures: Vec::new(), interval: DEFAULT_INTERVAL, shuffle: false }
    }
}

/// `~/.config/tessel/shell/slideshow.json`.
pub fn config_path() -> PathBuf {
    tessel_core::paths::component_config_dir("shell").join("slideshow.json")
}

/// `~/.local/state/tessel/shell/slideshow.json`.
pub fn state_path() -> PathBuf {
    tessel_core::paths::component_state_dir("shell").join("slideshow.json")
}

fn text(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned)
}

impl SlideshowConfig {
    /// Read leniently: a missing or wrong value keeps its default.
    pub fn from_value(value: &Value) -> Self {
        let mut config = Self::default();
        let Value::Object(map) = value else { return config };
        let flag = |key: &str| map.get(key).and_then(Value::as_bool).unwrap_or(false);
        (config.enabled, config.shuffle) = (flag("enabled"), flag("shuffle"));
        if map.get("source").and_then(Value::as_str) == Some("pictures") {
            config.source = Source::Pictures;
        }
        config.folder = text(map, "folder");
        for path in map.get("pictures").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if config.pictures.len() < MAX_PICTURES && !path.is_empty() && !config.pictures.iter().any(|p| p == path) {
                config.pictures.push(path.to_owned());
            }
        }
        if let Some(interval) = map.get("interval").and_then(Value::as_i64) {
            config.interval = interval.clamp(MIN_INTERVAL, MAX_INTERVAL);
        }
        config
    }

    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "enabled": self.enabled,
            "source": match self.source { Source::Folder => "folder", Source::Pictures => "pictures" },
            "folder": self.folder,
            "pictures": self.pictures,
            "interval": self.interval,
            "shuffle": self.shuffle,
        })
    }

    /// Whether `path` is one of the pictures this slideshow shows.
    fn covers(&self, path: &str) -> bool {
        match self.source {
            Source::Folder => self.folder.as_deref().is_some_and(|folder| Path::new(path).starts_with(folder)),
            Source::Pictures => self.pictures.iter().any(|p| p == path),
        }
    }
}

fn read_json(path: &Path) -> Value {
    match std::fs::metadata(path) {
        Ok(info) if info.len() <= MAX_SETTINGS_BYTES => std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let style = tessel_core::pyfmt::JsonStyle { indent: Some(2), ensure_ascii: false, ..tessel_core::pyfmt::JsonStyle::DEFAULT };
    tessel_core::clock::atomic_write(path, (tessel_core::pyfmt::json_dumps(value, &style) + "\n").as_bytes(), ".slideshow-")
}

pub fn load(path: &Path) -> SlideshowConfig {
    SlideshowConfig::from_value(&read_json(path))
}

pub fn save(path: &Path, config: &SlideshowConfig) -> std::io::Result<()> {
    write_json(path, &config.to_value())
}

/// Change the saved settings, starting from what the file says now (the
/// shell and Global Settings both write it).
pub fn update(path: &Path, change: impl FnOnce(&mut SlideshowConfig)) -> std::io::Result<SlideshowConfig> {
    let old = load(path);
    let mut new = old.clone();
    change(&mut new);
    if new != old {
        save(path, &new)?;
    }
    Ok(new)
}

/// A wallpaper was chosen by hand: turn a saved slideshow off.
pub fn turn_off(path: &Path) -> std::io::Result<()> {
    update(path, |config| config.enabled = false).map(|_| ())
}

/// The slideshow's place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// The last picture tried: the next one follows it.
    pub position: Option<String>,
    /// Its index, for a chosen picture that was removed from the list.
    pub index: usize,
    /// The picture on the displays.
    pub shown: Option<String>,
    /// When it was put there (Unix seconds).
    pub changed: i64,
    /// This round's shuffle.
    pub seed: u64,
}

impl State {
    fn from_value(value: &Value) -> State {
        let Value::Object(map) = value else { return State::default() };
        State {
            position: text(map, "position"),
            index: map.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
            shown: text(map, "shown"),
            changed: map.get("changed").and_then(Value::as_i64).unwrap_or(0),
            seed: map.get("seed").and_then(Value::as_u64).unwrap_or(0),
        }
    }

    fn to_value(&self) -> Value {
        serde_json::json!({"position": self.position, "index": self.index, "shown": self.shown, "changed": self.changed, "seed": self.seed})
    }
}

/// FNV-1a with a final mix: the same order for a seed in every version.
fn shuffle_key(seed: u64, path: &str) -> u64 {
    let hash = path.bytes().fold(0xcbf2_9ce4_8422_2325 ^ seed, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    let hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^ (hash >> 31)
}

/// The place after `state` in `pictures` (listed in order), or `None` when
/// there are none. A shuffled round shows every picture once, then a new one
/// starts with another picture than the last.
pub fn next_place(pictures: &[String], config: &SlideshowConfig, state: &State) -> Option<State> {
    let order = |seed: u64| {
        let mut order: Vec<&String> = pictures.iter().collect();
        if config.shuffle {
            order.sort_by_cached_key(|p| (shuffle_key(seed, p), (*p).clone()));
        }
        order
    };
    let mut seed = state.seed;
    let mut order_now = order(seed);
    let mut index = match state.position.as_ref() {
        None => 0,
        Some(last) => match order_now.iter().position(|p| *p == last) {
            Some(index) => index + 1,
            // The picture is gone: go on from where it was.
            None if config.shuffle => order_now.partition_point(|p| (shuffle_key(seed, p), *p) < (shuffle_key(seed, last), last)),
            None if config.source == Source::Folder => order_now.partition_point(|p| sort_key(p) < sort_key(last)),
            None => state.index,
        },
    };
    if index >= order_now.len() {
        index = 0;
        if config.shuffle {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            order_now = order(seed);
            if order_now.len() > 1 && Some(order_now[0]) == state.position.as_ref() {
                index = 1;
            }
        }
    }
    let position = (*order_now.get(index)?).clone();
    Some(State { position: Some(position), index, seed, ..state.clone() })
}

/// A folder's pictures go folder by folder, by name, upper or lower case alike.
fn sort_key(path: &str) -> (String, String) {
    (tessel_core::pyjson::casefold(path), path.to_owned())
}

/// Still pictures only: animated GIFs and videos play in mpvpaper.
pub fn is_picture(path: &Path) -> bool {
    use crate::wallpaper_chooser::media;
    media::suffix_of(path) != "gif" && media::is_image(path)
}

/// The slideshow's pictures now, in order (worker thread). Chosen pictures
/// that are missing are left out when their turn comes.
pub fn list(config: &SlideshowConfig, screen: Option<(i32, i32)>) -> Vec<String> {
    match config.source {
        Source::Pictures => config.pictures.clone(),
        Source::Folder => {
            let Some(folder) = config.folder.as_deref() else { return Vec::new() };
            let listed = tessel_core::wallpaper::list_pictures(Path::new(folder), screen, &is_picture).unwrap_or_default();
            let mut pictures: Vec<String> = listed.into_iter().filter(|p| !p.dark).filter_map(|p| p.path.to_str().map(str::to_owned)).collect();
            pictures.sort_by_cached_key(|p| sort_key(p));
            pictures
        }
    }
}

/// Decode a picture on a worker; `None` for a loader that draws nothing (tests).
pub type Loader = Arc<dyn Fn(&Path) -> Result<Option<gdk::Texture>, String> + Send + Sync>;

/// The same decoding as a wallpaper chosen by hand, off the main thread.
pub fn load_picture(path: &Path) -> Result<Option<gdk::Texture>, String> {
    use glib::translate::{from_glib_full, ToGlibPtr};
    let info = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !info.is_file() || info.len() > MAX_FILE_BYTES || !is_picture(path) {
        return Err("not a picture that can be shown".into());
    }
    match gtk::gdk_pixbuf::Pixbuf::file_info(path) {
        Some((_, width, height)) if width > 0 && height > 0 && width as i64 * height as i64 <= MAX_PIXELS => {}
        _ => return Err("not a picture that can be shown".into()),
    }
    // gdk_texture_new_from_filename() is documented as thread-safe; the Rust
    // wrapper only allows the main thread.
    // SAFETY: a valid path and error location; the result is owned by us.
    unsafe {
        let mut error = std::ptr::null_mut();
        let texture = gdk::ffi::gdk_texture_new_from_filename(path.to_glib_none().0, &mut error);
        if error.is_null() {
            Ok(Some(from_glib_full(texture)))
        } else {
            let error: glib::Error = from_glib_full(error);
            Err(error.to_string())
        }
    }
}

/// Give every decoded picture its own mapping, so dropping it frees it.
/// glibc otherwise raises its mapping threshold to the size of a picture and
/// keeps the next ones in the heap of whichever worker thread decoded them,
/// one 4K picture (25 MB) per thread, where `malloc_trim` does not reach.
fn return_pictures_to_the_system() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: mallopt only sets a parameter of the allocator.
    ONCE.call_once(|| unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 1024 * 1024);
    });
}

/// Where the pictures go (the desktop, or a test).
pub trait Target {
    /// Put the picture on every display that does not show it yet.
    fn show(&self, path: &str, texture: Option<&gdk::Texture>);
    /// The screen a picture is for, when it comes in several sizes.
    fn screen(&self) -> Option<(i32, i32)> {
        None
    }
}

struct Outcome {
    state: State,
    found: usize,
    texture: Option<Option<gdk::Texture>>,
}

/// List, then take the next picture that can be read (worker thread).
fn pick(config: &SlideshowConfig, mut state: State, screen: Option<(i32, i32)>, loader: &Loader) -> Outcome {
    let pictures = list(config, screen);
    for _ in 0..pictures.len().min(MAX_TRIES) {
        let Some(next) = next_place(&pictures, config, &state) else { break };
        state = next;
        let Some(path) = state.position.clone() else { break };
        match loader(Path::new(&path)) {
            Ok(texture) => {
                state.shown = Some(path);
                return Outcome { state, found: pictures.len(), texture: Some(texture) };
            }
            Err(error) => eprintln!("Wallpaper slideshow: skipped {path}: {error}"),
        }
    }
    Outcome { state, found: pictures.len(), texture: None }
}

/// A one-shot alarm at a wall clock time. Unlike a GLib timeout it counts
/// the time spent suspended, and it also ends when the clock is set.
struct Alarm {
    source: Option<glib::SourceId>,
    _fd: OwnedFd,
}

impl Alarm {
    fn at(time: i64, ring: impl Fn() + 'static) -> std::io::Result<Alarm> {
        // SAFETY: plain timerfd calls with a valid timespec; the descriptor is ours.
        let fd = unsafe {
            let fd = libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC);
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut spec: libc::itimerspec = std::mem::zeroed();
            // 32 bits on i386.
            spec.it_value.tv_sec = libc::time_t::try_from(time.max(1)).unwrap_or(libc::time_t::MAX);
            if libc::timerfd_settime(fd.as_raw_fd(), libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET, &spec, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            fd
        };
        let source = tessel_core::glib_compat::unix_fd_add_local(fd.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
            ring();
            // `ring` drops this alarm, which removes the source.
            glib::ControlFlow::Continue
        });
        Ok(Alarm { source: Some(source), _fd: fd })
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            source.remove();
        }
    }
}

/// The running slideshow of the shell daemon.
pub struct Slideshow {
    config_path: PathBuf,
    state_path: PathBuf,
    target: Rc<dyn Target>,
    clock: Rc<dyn Fn() -> i64>,
    loader: Loader,
    /// Tests: pick on the calling thread, without main loop sources.
    inline: bool,
    config: RefCell<SlideshowConfig>,
    state: RefCell<State>,
    alarm: RefCell<Option<Alarm>>,
    due: Cell<Option<i64>>,
    /// Look again at this time: the last change found nothing to show.
    retry: Cell<Option<i64>>,
    busy: Cell<bool>,
    generation: Cell<u64>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    reload: RefCell<Option<glib::SourceId>>,
}

impl Slideshow {
    /// Follow the settings and, when it is on, go on where it was.
    pub fn start(config_path: PathBuf, state_path: PathBuf, target: Rc<dyn Target>) -> Rc<Slideshow> {
        Self::start_with(config_path, state_path, target, Rc::new(crate::wallpaper_schedule::wall_clock), Arc::new(load_picture), false)
    }

    fn start_with(config_path: PathBuf, state_path: PathBuf, target: Rc<dyn Target>, clock: Rc<dyn Fn() -> i64>, loader: Loader, inline: bool) -> Rc<Slideshow> {
        let this = Rc::new(Slideshow {
            config: RefCell::new(load(&config_path)), state: RefCell::new(State::from_value(&read_json(&state_path))),
            config_path, state_path, target, clock, loader, inline, alarm: RefCell::default(), due: Cell::default(), retry: Cell::default(),
            busy: Cell::default(), generation: Cell::default(), monitor: RefCell::default(), reload: RefCell::default(),
        });
        match gio::File::for_path(&this.config_path).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            Ok(monitor) => {
                let weak = Rc::downgrade(&this);
                monitor.connect_changed(move |_, _, _, event| {
                    use gio::FileMonitorEvent as E;
                    if let Some(this) = weak.upgrade().filter(|_| !matches!(event, E::AttributeChanged | E::PreUnmount | E::Unmounted)) {
                        this.reload_soon();
                    }
                });
                this.monitor.replace(Some(monitor));
            }
            Err(error) => eprintln!("Wallpaper slideshow: cannot watch {}: {error}", this.config_path.display()),
        }
        this.show_again();
        this.check();
        this
    }

    pub fn enabled(&self) -> bool {
        self.config.borrow().enabled
    }

    /// The slideshow's picture, while it is on.
    pub fn shown(&self) -> Option<String> {
        if self.enabled() { self.state.borrow().shown.clone() } else { None }
    }

    /// Put the current picture on displays that do not show it (a display
    /// connected since it was changed).
    pub fn show_again(&self) {
        if let Some(path) = self.shown().filter(|p| Path::new(p).is_file()) {
            self.target.show(&path, None);
        }
    }

    fn reload_soon(self: &Rc<Self>) {
        if let Some(source) = self.reload.take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        self.reload.replace(Some(glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(this) = weak.upgrade() {
                this.reload.take();
                this.reload();
            }
        })));
    }

    /// Follow changed settings. The next picture comes at once when the
    /// slideshow was turned on or no longer contains the one shown.
    pub fn reload(self: &Rc<Self>) {
        let new = load(&self.config_path);
        let old = self.config.replace(new.clone());
        if new == old {
            return;
        }
        self.cancel();
        if !new.enabled {
            return;
        }
        let keep = old.enabled && self.state.borrow().shown.as_deref().is_some_and(|shown| new.covers(shown));
        if keep { self.check() } else { self.advance() }
    }

    /// Forget the alarm and any picture being loaded.
    fn cancel(&self) {
        self.alarm.take();
        self.due.set(None);
        self.retry.set(None);
        self.busy.set(false);
        self.generation.set(self.generation.get() + 1);
    }

    /// Change the picture when it is time, else wait for that.
    pub fn check(self: &Rc<Self>) {
        self.alarm.take();
        self.due.set(None);
        if !self.enabled() || self.busy.get() {
            return;
        }
        let now = (self.clock)();
        let interval = self.config.borrow().interval;
        let due = match self.retry.get() {
            Some(retry) => retry.min(now + RETRY),
            None if self.state.borrow().shown.is_none() => now,
            // A clock that was set back must not stretch the interval.
            None => self.state.borrow().changed.min(now) + interval,
        };
        if now >= due {
            self.advance();
            return;
        }
        self.due.set(Some(due));
        if self.inline {
            return;
        }
        let weak = Rc::downgrade(self);
        match Alarm::at(due, move || if let Some(this) = weak.upgrade() { this.check() }) {
            Ok(alarm) => {
                self.alarm.replace(Some(alarm));
            }
            Err(error) => eprintln!("Wallpaper slideshow: no timer: {error}"),
        }
    }

    /// Next Wallpaper: the next picture now; the interval starts again.
    pub fn next(self: &Rc<Self>) {
        if self.enabled() {
            self.advance();
        }
    }

    fn advance(self: &Rc<Self>) {
        if self.busy.replace(true) {
            return;
        }
        self.alarm.take();
        self.due.set(None);
        let generation = self.generation.get();
        let (config, mut state, screen, loader) = (self.config.borrow().clone(), self.state.borrow().clone(), self.target.screen(), self.loader.clone());
        if state.seed == 0 {
            state.seed = (glib::random_int() as u64) << 32 | glib::random_int() as u64 | 1;
        }
        let work = move || pick(&config, state, screen, &loader);
        if self.inline {
            self.finish(generation, Some(work()));
            return;
        }
        return_pictures_to_the_system();
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let outcome = gio::spawn_blocking(work).await.ok();
            if let Some(this) = weak.upgrade() {
                this.finish(generation, outcome);
            }
        });
    }

    fn finish(self: &Rc<Self>, generation: u64, outcome: Option<Outcome>) {
        if generation != self.generation.get() {
            return;
        }
        self.busy.set(false);
        let now = (self.clock)();
        match outcome {
            Some(Outcome { mut state, texture: Some(texture), .. }) => {
                state.changed = now;
                let path = state.shown.clone().unwrap_or_default();
                self.save_state(state);
                self.retry.set(None);
                self.target.show(&path, texture.as_ref());
                drop(texture);
                // The picture before this one is free now.
                if !self.inline {
                    tessel_gtk::utils::trim_heap_after(Duration::from_secs(2));
                }
            }
            outcome => {
                // Nothing to show: the wallpaper stays.
                if let Some(Outcome { state, found, .. }) = outcome {
                    if found > 0 {
                        self.save_state(state);
                    }
                }
                self.retry.set(Some(now + self.config.borrow().interval.min(RETRY)));
            }
        }
        self.check();
    }

    fn save_state(&self, state: State) {
        if let Err(error) = write_json(&self.state_path, &state.to_value()) {
            eprintln!("Wallpaper slideshow: cannot save {}: {error}", self.state_path.display());
        }
        self.state.replace(state);
    }

    /// A wallpaper was chosen by hand: the slideshow is off from now on.
    pub fn end(&self) {
        if !self.enabled() {
            return;
        }
        self.cancel();
        self.config.borrow_mut().enabled = false;
        if let Err(error) = turn_off(&self.config_path) {
            eprintln!("Wallpaper slideshow: cannot save {}: {error}", self.config_path.display());
        }
    }

    pub fn stop(&self) {
        self.cancel();
        if let Some(source) = self.reload.take() {
            source.remove();
        }
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
    }
}

pub mod card;
#[cfg(test)]
mod tests;
