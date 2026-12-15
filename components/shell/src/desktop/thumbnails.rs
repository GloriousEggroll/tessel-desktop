//! Pictures of the desktop's files in place of their type icons (issue #93).
//!
//! The same pictures as Tessel Files (`components/files/src/{thumbnails,
//! thumbnailers}.rs`, a program crate the shell cannot link): a valid entry of
//! the freedesktop cache `$XDG_CACHE_HOME/thumbnails`, else an image decoded
//! here, else the file's registered `.thumbnailer`, whose result goes into that
//! cache. Everything that touches the file runs on GIO's worker threads: at most
//! [`DECODE_LIMIT`] decodes and [`GENERATE_LIMIT`] thumbnailers at once, each
//! thumbnailer in its own process group and killed after `Config::timeout`.
//! Only regular files on local filesystems. A failed thumbnailer leaves a marker
//! in `fail/tessel-shell/`, so the file is not tried again until it changes.

use gtk::gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const APP: &str = "tessel-shell";
pub const DECODE_LIMIT: usize = 2;
pub const GENERATE_LIMIT: usize = 2;
pub const CACHE_LIMIT: usize = 64;
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Larger images are left to a thumbnailer (the limit Files has).
pub const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
/// A small file can still hold a huge picture; those go to a thumbnailer too.
pub const MAX_SOURCE_PIXELS: i64 = 64_000_000;
/// The largest picture read back from the cache or from a thumbnailer.
const MAX_THUMBNAIL_SIDE: i32 = 4096;
/// A file changed more recently may still be being written: no thumbnailer yet
/// (its failure would be remembered for this modification time).
const SETTLE: Duration = Duration::from_secs(2);
const GROUP: &str = "Thumbnailer Entry";
/// Parents too broad to pick a thumbnailer by inheritance.
const GENERIC: [&str; 4] = ["application/octet-stream", "text/plain", "all/all", "all/allfiles"];
const SIZES: [(&str, i32); 4] = [("normal", 128), ("large", 256), ("x-large", 512), ("xx-large", 1024)];

/// Files' Show Previews (`show_previews` in its preferences); on when unset.
pub fn previews_file() -> PathBuf {
    tessel_core::paths::suite_config_dir().join("file-manager.json")
}

pub fn load_show_previews() -> bool {
    std::fs::read(previews_file()).ok().is_none_or(|bytes| show_previews(&bytes))
}

fn show_previews(json: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(json).ok().and_then(|v| v.get("show_previews")?.as_bool()).unwrap_or(true)
}

/// One state of one file, at one size in device pixels.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub path: PathBuf,
    pub inode: u64,
    /// Seconds and nanoseconds.
    pub modified: (i64, i64),
    pub bytes: u64,
    pub pixels: i32,
}

impl Key {
    /// `None` for anything but a regular file (links are followed, as in Files).
    pub fn new(path: &Path, pixels: i32) -> Option<Self> {
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        Some(Self { path: path.to_owned(), inode: meta.ino(), modified: (meta.mtime(), meta.mtime_nsec()), bytes: meta.len(), pixels })
    }

    pub fn at(&self, pixels: i32) -> Self {
        Self { pixels, ..self.clone() }
    }

    /// The file is still the one this key was made for.
    fn current(&self) -> bool {
        Self::new(&self.path, self.pixels).as_ref() == Some(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnailer {
    pub exec: String,
    pub mime_types: Vec<String>,
}

fn program_exists(program: &str) -> bool {
    let path = Path::new(program);
    if path.is_absolute() {
        return std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    }
    glib::find_program_in_path(program).is_some()
}

/// One `.thumbnailer` file; `None` when unusable or its program is missing.
fn parse(text: &str) -> Option<Thumbnailer> {
    let file = glib::KeyFile::new();
    file.load_from_data(text, glib::KeyFileFlags::NONE).ok()?;
    let exec = file.string(GROUP, "Exec").ok()?.trim().to_owned();
    let mime_types: Vec<String> = file.string_list(GROUP, "MimeType").ok()?.iter().map(|m| m.trim().to_owned()).filter(|m| !m.is_empty()).collect();
    let try_exec = file.string(GROUP, "TryExec").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let program = glib::shell_parse_argv(&exec).ok()?.first()?.to_str()?.to_owned();
    (!mime_types.is_empty() && try_exec.is_none_or(|p| program_exists(&p)) && program_exists(&program)).then_some(Thumbnailer { exec, mime_types })
}

/// The thumbnailers of every directory, highest priority first. A file name
/// found earlier hides the same name later.
fn load_thumbnailers(dirs: &[PathBuf]) -> Vec<Thumbnailer> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "thumbnailer")).collect();
        paths.sort();
        for path in paths {
            if !seen.insert(path.file_name().map(ToOwned::to_owned)) {
                continue;
            }
            found.extend(std::fs::read_to_string(&path).ok().and_then(|text| parse(&text)));
        }
    }
    found
}

/// An exact (or alias) match first, then the first thumbnailer of a parent type.
fn find_thumbnailer<'a>(thumbnailers: &'a [Thumbnailer], content_type: &str) -> Option<&'a Thumbnailer> {
    let with = |matches: &dyn Fn(&str) -> bool| thumbnailers.iter().find(|t| t.mime_types.iter().any(|m| matches(m)));
    with(&|m| gio::content_type_equals(content_type, m)).or_else(|| with(&|m| !GENERIC.contains(&m) && gio::content_type_is_a(content_type, m)))
}

type Stamps = Vec<Option<SystemTime>>;

/// Where thumbnailers are found and thumbnails kept (tests use their own).
pub struct Config {
    pub thumbnailer_dirs: Vec<PathBuf>,
    pub cache_dir: PathBuf,
    pub timeout: Duration,
    /// The thumbnailers read last, with their directories' modification times.
    registry: Mutex<Option<(Stamps, Arc<Vec<Thumbnailer>>)>>,
}

impl Config {
    pub fn new(thumbnailer_dirs: Vec<PathBuf>, cache_dir: PathBuf, timeout: Duration) -> Self {
        Self { thumbnailer_dirs, cache_dir, timeout, registry: Mutex::default() }
    }

    pub fn from_env() -> Self {
        let mut dirs = vec![tessel_core::paths::data_home().join("thumbnailers")];
        for dir in glib::system_data_dirs() {
            let dir = dir.join("thumbnailers");
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        Self::new(dirs, tessel_core::paths::cache_home().join("thumbnails"), TIMEOUT)
    }

    fn thumbnailers(&self) -> Arc<Vec<Thumbnailer>> {
        let stamps: Stamps = self.thumbnailer_dirs.iter().map(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok()).collect();
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        match &*registry {
            Some((read, list)) if *read == stamps => list.clone(),
            _ => {
                let list = Arc::new(load_thumbnailers(&self.thumbnailer_dirs));
                *registry = Some((stamps, list.clone()));
                list
            }
        }
    }
}

fn size_dir(pixels: i32) -> (&'static str, i32) {
    SIZES.into_iter().find(|(_, side)| pixels <= *side).unwrap_or(SIZES[3])
}

fn md5(uri: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).map(|s| s.to_string()).unwrap_or_default()
}

/// A picture no larger than `side` pixels either way and [`MAX_SOURCE_BYTES`].
fn load_small(path: &Path, side: i32) -> Option<Pixbuf> {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_SOURCE_BYTES) {
        return None;
    }
    let (_, width, height) = Pixbuf::file_info(path)?;
    if width <= 0 || height <= 0 || width > side || height > side {
        return None;
    }
    Pixbuf::from_file(path).ok()
}

/// The cache entry at `path` when it is this URI at this modification time.
fn load_valid(path: &Path, uri: &str, mtime: u64) -> Option<Pixbuf> {
    let pixbuf = load_small(path, MAX_THUMBNAIL_SIDE)?;
    let of_file = pixbuf.option("tEXt::Thumb::URI").is_some_and(|u| u == uri)
        && pixbuf.option("tEXt::Thumb::MTime").and_then(|m| m.trim().parse().ok()) == Some(mtime);
    of_file.then_some(pixbuf)
}

/// `pixbuf` scaled down (never up) to fit a square, its shape kept.
fn fit(pixbuf: Pixbuf, side: i32) -> Option<Pixbuf> {
    let (width, height) = (pixbuf.width(), pixbuf.height());
    if width <= side && height <= side {
        return Some(pixbuf);
    }
    let scale = f64::from(side) / f64::from(width.max(height));
    let scaled = |length: i32| ((f64::from(length) * scale).round() as i32).max(1);
    pixbuf.scale_simple(scaled(width), scaled(height), InterpType::Bilinear)
}

fn texture(pixbuf: &Pixbuf) -> gdk::Texture {
    let format = if pixbuf.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    gdk::MemoryTexture::new(pixbuf.width(), pixbuf.height(), format, &pixbuf.read_pixel_bytes(), pixbuf.rowstride() as usize).upcast()
}

fn decode_image(key: &Key) -> Option<Pixbuf> {
    if key.bytes > MAX_SOURCE_BYTES {
        return None;
    }
    let (_, width, height) = Pixbuf::file_info(&key.path)?;
    if i64::from(width) * i64::from(height) > MAX_SOURCE_PIXELS {
        return None;
    }
    let pixbuf = Pixbuf::from_file_at_scale(&key.path, key.pixels, key.pixels, true).ok()?;
    Some(pixbuf.apply_embedded_orientation().unwrap_or(pixbuf))
}

/// A file to hand to a thumbnailer.
#[derive(Clone)]
struct Job {
    uri: String,
    mtime: u64,
    exec: String,
}

enum Looked {
    Ready(gdk::Texture),
    Generate(Job),
    Nothing,
}

fn cached(config: &Config, uri: &str, mtime: u64, pixels: i32, large_enough: bool) -> Option<Pixbuf> {
    let name = format!("{}.png", md5(uri));
    let mut dirs: Vec<_> = SIZES.iter().filter(|(_, side)| (*side >= pixels) == large_enough).collect();
    if !large_enough {
        dirs.reverse();
    }
    dirs.into_iter().find_map(|(dir, _)| load_valid(&config.cache_dir.join(dir).join(&name), uri, mtime))
}

/// Worker: the picture from the cache or the file itself, or who can make it.
fn look(config: &Config, key: &Key) -> Looked {
    let file = gio::File::for_path(&key.path);
    let remote = || file.query_filesystem_info("filesystem::remote", gio::Cancellable::NONE).is_ok_and(|i| i.boolean("filesystem::remote"));
    let real = std::fs::canonicalize(&key.path).unwrap_or_default();
    // Never a thumbnail of a thumbnail (a link into the cache).
    if !key.current() || remote() || real.starts_with(std::fs::canonicalize(&config.cache_dir).unwrap_or_else(|_| config.cache_dir.clone())) {
        return Looked::Nothing;
    }
    let Ok(mtime) = u64::try_from(key.modified.0) else { return Looked::Nothing };
    let uri = file.uri().to_string();
    let ready = |pixbuf: Pixbuf| fit(pixbuf, key.pixels).map_or(Looked::Nothing, |p| Looked::Ready(texture(&p)));
    if let Some(pixbuf) = cached(config, &uri, mtime, key.pixels, true) {
        return ready(pixbuf);
    }
    let content_type = file.query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok().and_then(|i| i.content_type()).unwrap_or_default();
    if content_type.starts_with("image/") {
        if let Some(pixbuf) = decode_image(key) {
            return ready(pixbuf);
        }
    }
    if let Some(thumbnailer) = find_thumbnailer(&config.thumbnailers(), &content_type) {
        return Looked::Generate(Job { uri, mtime, exec: thumbnailer.exec.clone() });
    }
    cached(config, &uri, mtime, key.pixels, false).map_or(Looked::Nothing, ready)
}

/// `Exec` with `%i` (path), `%u` (URI), `%o` (output), `%s` (size) and `%%`;
/// each shell word stays one argument.
fn expand_exec(exec: &str, input: &Path, uri: &str, output: &Path, size: i32) -> Option<Vec<OsString>> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let words = glib::shell_parse_argv(exec).ok()?;
    let argv: Vec<OsString> = words.iter().map(|word| {
        let mut out = Vec::new();
        let mut bytes = word.as_bytes().iter().copied();
        while let Some(byte) = bytes.next() {
            if byte != b'%' {
                out.push(byte);
                continue;
            }
            match bytes.next() {
                Some(b'i') => out.extend_from_slice(input.as_os_str().as_bytes()),
                Some(b'u') => out.extend_from_slice(uri.as_bytes()),
                Some(b'o') => out.extend_from_slice(output.as_os_str().as_bytes()),
                Some(b's') => out.extend_from_slice(size.to_string().as_bytes()),
                Some(b'%') | None => out.push(b'%'),
                Some(_) => {}
            }
        }
        OsString::from_vec(out)
    }).collect();
    (!argv.is_empty()).then_some(argv)
}

/// Run to the end, the timeout or `stop`; the whole process group is killed.
fn run(argv: &[OsString], timeout: Duration, stop: &AtomicBool) -> Option<bool> {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn() else {
        return Some(false);
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if Instant::now() < deadline && !stop.load(Ordering::Relaxed) => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                // SAFETY: the child is not reaped yet, so its group id is still its own.
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.wait();
                return (!stop.load(Ordering::Relaxed)).then_some(false);
            }
        }
    }
}

fn private_dir(path: &Path) -> bool {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path).is_ok()
}

fn temp_name(uri: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("{}-{APP}-{}-{}.png", md5(uri), std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Write a cache entry (0600) and move it into place.
fn save(pixbuf: &Pixbuf, target: &Path, job: &Job) -> bool {
    let temp = target.with_file_name(temp_name(&job.uri));
    let saved = pixbuf.savev(&temp, "png", &[("tEXt::Thumb::URI", &job.uri), ("tEXt::Thumb::MTime", &job.mtime.to_string()), ("tEXt::Software", "Tessel Shell")]).is_ok()
        && std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600)).is_ok()
        && std::fs::rename(&temp, target).is_ok();
    if !saved {
        let _ = std::fs::remove_file(&temp);
    }
    saved
}

/// Worker: run the thumbnailer, keep its picture in the cache.
fn generate(config: &Config, key: &Key, job: &Job, stop: &AtomicBool) -> Option<gdk::Texture> {
    let name = format!("{}.png", md5(&job.uri));
    let failed = config.cache_dir.join("fail").join(APP).join(&name);
    let (dir, side) = size_dir(key.pixels);
    let dir = config.cache_dir.join(dir);
    let smaller = || cached(config, &job.uri, job.mtime, key.pixels, false).and_then(|p| fit(p, key.pixels)).map(|p| texture(&p));
    // Made meanwhile (Files, or the same file on another size).
    if let Some(pixbuf) = cached(config, &job.uri, job.mtime, key.pixels, true) {
        return fit(pixbuf, key.pixels).map(|p| texture(&p));
    }
    // An unreadable file is not a failure to remember: its permissions may change.
    if stop.load(Ordering::Relaxed) || !key.current() || std::fs::File::open(&key.path).is_err() || !private_dir(&dir) {
        return None;
    }
    if load_valid(&failed, &job.uri, job.mtime).is_some() {
        return smaller();
    }
    let output = dir.join(temp_name(&job.uri));
    let ran = match expand_exec(&job.exec, &key.path, &job.uri, &output, side) {
        Some(argv) => run(&argv, config.timeout, stop),
        None => Some(false),
    };
    let made = if ran == Some(true) { load_small(&output, MAX_THUMBNAIL_SIDE).and_then(|p| fit(p, side)) } else { None };
    let _ = std::fs::remove_file(&output);
    // Stopped, or changed while the thumbnailer read it: says nothing about the file.
    if ran.is_none() || !key.current() {
        return None;
    }
    let Some(made) = made else {
        if let Some(marker) = Pixbuf::new(Colorspace::Rgb, true, 8, 1, 1).filter(|_| failed.parent().is_some_and(private_dir)) {
            marker.fill(0);
            save(&marker, &failed, job);
        }
        return smaller();
    };
    save(&made, &dir.join(&name), job);
    fit(made, key.pixels).map(|p| texture(&p))
}

/// How much longer a file changed at `modified` may still be being written.
fn unsettled(modified: (i64, i64), now: Duration) -> Option<Duration> {
    let modified = Duration::new(u64::try_from(modified.0).ok()?, modified.1 as u32);
    // A time in the future tells nothing: no waiting.
    (modified + SETTLE).checked_sub(now).filter(|left| !left.is_zero() && *left <= SETTLE)
}

struct Waiter {
    /// False once the icon is gone or wants another picture.
    wanted: Box<dyn Fn() -> bool>,
    done: Box<dyn FnOnce(gdk::Texture)>,
}

struct State {
    config: Arc<Config>,
    cache: VecDeque<(Key, gdk::Texture)>,
    waiting: HashMap<Key, Vec<Waiter>>,
    looks: VecDeque<Key>,
    jobs: VecDeque<(Key, Job)>,
    looking: usize,
    generating: usize,
    stop: Arc<AtomicBool>,
}

/// The queue shared by the desktops of every monitor (GTK thread).
#[derive(Clone)]
pub struct Thumbnails(Rc<RefCell<State>>);

impl Thumbnails {
    pub fn new(config: Config) -> Self {
        Self(Rc::new(RefCell::new(State {
            config: Arc::new(config), cache: VecDeque::new(), waiting: HashMap::new(), looks: VecDeque::new(), jobs: VecDeque::new(),
            looking: 0, generating: 0, stop: Arc::default(),
        })))
    }

    /// `done` gets the picture: at once when it is in memory, later when it can
    /// be made and is still `wanted`, else never.
    pub fn request(&self, key: Key, wanted: impl Fn() -> bool + 'static, done: impl FnOnce(gdk::Texture) + 'static) {
        let hit = {
            let mut s = self.0.borrow_mut();
            let entry = s.cache.iter().position(|(k, _)| *k == key).and_then(|index| s.cache.remove(index));
            if let Some(entry) = &entry {
                s.cache.push_back(entry.clone());
            }
            entry
        };
        if let Some((_, texture)) = hit {
            return done(texture);
        }
        {
            let mut s = self.0.borrow_mut();
            let waiter = Waiter { wanted: Box::new(wanted), done: Box::new(done) };
            match s.waiting.get_mut(&key) {
                Some(waiters) => waiters.push(waiter),
                None => {
                    s.waiting.insert(key.clone(), vec![waiter]);
                    s.looks.push_back(key);
                }
            }
        }
        self.start_next();
    }

    /// Somebody still wants it; otherwise it is forgotten.
    fn still_wanted(&self, key: &Key) -> bool {
        let waiters = self.0.borrow_mut().waiting.remove(key).unwrap_or_default();
        let waiters: Vec<Waiter> = waiters.into_iter().filter(|w| (w.wanted)()).collect();
        let wanted = !waiters.is_empty();
        if wanted {
            self.0.borrow_mut().waiting.insert(key.clone(), waiters);
        }
        wanted
    }

    fn start_next(&self) {
        loop {
            let next = {
                let mut s = self.0.borrow_mut();
                if s.looking < DECODE_LIMIT { s.looks.pop_front() } else { None }
            };
            let Some(key) = next else { break };
            if self.still_wanted(&key) {
                self.start_look(key);
            }
        }
        loop {
            let next = {
                let mut s = self.0.borrow_mut();
                if s.generating < GENERATE_LIMIT { s.jobs.pop_front() } else { None }
            };
            let Some((key, job)) = next else { break };
            if self.still_wanted(&key) {
                self.start_job(key, job);
            }
        }
    }

    fn start_look(&self, key: Key) {
        let config = {
            let mut s = self.0.borrow_mut();
            s.looking += 1;
            s.config.clone()
        };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let asked = key.clone();
            let looked = gio::spawn_blocking(move || look(&config, &asked)).await.unwrap_or(Looked::Nothing);
            this.0.borrow_mut().looking -= 1;
            match looked {
                Looked::Ready(texture) => this.finish(key, Some(texture)),
                Looked::Nothing => this.finish(key, None),
                Looked::Generate(job) => {
                    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
                    match unsettled(key.modified, now) {
                        Some(left) => {
                            let later = this.clone();
                            glib::timeout_add_local_once(left, move || later.queue_job(key, job));
                        }
                        None => this.queue_job(key, job),
                    }
                }
            }
            this.start_next();
        });
    }

    fn queue_job(&self, key: Key, job: Job) {
        self.0.borrow_mut().jobs.push_back((key, job));
        self.start_next();
    }

    fn start_job(&self, key: Key, job: Job) {
        let (config, stop) = {
            let mut s = self.0.borrow_mut();
            s.generating += 1;
            (s.config.clone(), s.stop.clone())
        };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let asked = key.clone();
            let made = gio::spawn_blocking(move || generate(&config, &asked, &job, &stop)).await.ok().flatten();
            this.0.borrow_mut().generating -= 1;
            this.finish(key, made);
            this.start_next();
        });
    }

    fn finish(&self, key: Key, texture: Option<gdk::Texture>) {
        let waiters = self.0.borrow_mut().waiting.remove(&key).unwrap_or_default();
        let Some(texture) = texture.filter(|_| !waiters.is_empty()) else { return };
        {
            let mut s = self.0.borrow_mut();
            s.cache.push_back((key, texture.clone()));
            while s.cache.len() > CACHE_LIMIT {
                s.cache.pop_front();
            }
        }
        for waiter in waiters {
            if (waiter.wanted)() {
                (waiter.done)(texture.clone());
            }
        }
    }

    /// Forget everything and kill running thumbnailers (shutdown, previews off).
    pub fn clear(&self) {
        let old = {
            let mut s = self.0.borrow_mut();
            s.stop.store(true, Ordering::Relaxed);
            s.stop = Arc::default();
            s.cache.clear();
            s.looks.clear();
            s.jobs.clear();
            std::mem::take(&mut s.waiting)
        };
        drop(old);
    }

    /// (decodes, thumbnailers) running now, and pictures kept.
    pub fn load(&self) -> (usize, usize, usize) {
        let s = self.0.borrow();
        (s.looking, s.generating, s.cache.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("shell-thumbnails-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("thumbnailers")).unwrap();
            Self(dir)
        }

        fn config(&self) -> Config {
            Config::new(vec![self.0.join("thumbnailers")], self.0.join("cache"), Duration::from_secs(10))
        }

        /// A video "thumbnailer" that logs its run, then does `body`.
        fn thumbnailer(&self, body: &str) {
            let script = self.0.join("make");
            std::fs::write(&script, format!("#!/bin/sh\necho run >> '{}'\n{body}\n", self.0.join("log").display())).unwrap();
            std::fs::write(self.0.join("thumbnailers/v.thumbnailer"), format!("[Thumbnailer Entry]\nExec=/bin/sh {} %i %o %s\nMimeType=video/mp4;\n", script.display())).unwrap();
        }

        fn runs(&self) -> usize {
            std::fs::read_to_string(self.0.join("log")).map_or(0, |t| t.lines().count())
        }

        fn video(&self) -> PathBuf {
            let path = self.0.join("clip.mp4");
            std::fs::write(&path, b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom").unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn png(path: &Path, width: i32, height: i32) {
        let pixbuf = Pixbuf::new(Colorspace::Rgb, false, 8, width, height).unwrap();
        pixbuf.fill(0x3366ccff);
        pixbuf.savev(path, "png", &[]).unwrap();
    }

    fn job_of(looked: Looked) -> Job {
        match looked {
            Looked::Generate(job) => job,
            Looked::Ready(_) => panic!("ready without a thumbnailer"),
            Looked::Nothing => panic!("no thumbnailer found"),
        }
    }

    fn side(looked: Looked) -> Option<(i32, i32)> {
        if let Looked::Ready(t) = looked { Some((t.width(), t.height())) } else { None }
    }

    #[test]
    fn preference_of_files() {
        assert!(show_previews(b"{}") && show_previews(b"broken") && show_previews(br#"{"show_previews": 0}"#));
        assert!(show_previews(br#"{"show_previews": true}"#) && !show_previews(br#"{"show_previews": false}"#));
    }

    #[test]
    fn only_regular_files_get_a_key() {
        let s = Scratch::new("key");
        assert!(Key::new(&s.0, 64).is_none(), "a folder");
        assert!(Key::new(&s.0.join("missing"), 64).is_none());
        let fifo = s.0.join("fifo");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(Key::new(&fifo, 64).is_none(), "a pipe");
        let video = s.video();
        std::os::unix::fs::symlink(&video, s.0.join("link")).unwrap();
        let key = Key::new(&s.0.join("link"), 64).unwrap();
        assert!(key.current() && key.at(128).pixels == 128);
        std::fs::write(&video, b"other").unwrap();
        assert!(!key.current(), "the file changed");
    }

    #[test]
    fn images_keep_their_shape() {
        let s = Scratch::new("shape");
        for (name, width, height, want) in [("wide.png", 400, 100, (64, 16)), ("tall.png", 100, 400, (16, 64))] {
            let path = s.0.join(name);
            png(&path, width, height);
            assert_eq!(side(look(&s.config(), &Key::new(&path, 64).unwrap())), Some(want), "{name}");
        }
        assert!(!s.0.join("cache").exists(), "images decoded here are not written to the cache (as in Files)");
        // Neither a broken image nor a text file has a picture.
        let broken = s.0.join("broken.png");
        std::fs::write(&broken, b"\x89PNG\r\n\x1a\nnothing").unwrap();
        assert!(matches!(look(&s.config(), &Key::new(&broken, 64).unwrap()), Looked::Nothing));
        let text = s.0.join("a.txt");
        std::fs::write(&text, b"text").unwrap();
        assert!(matches!(look(&s.config(), &Key::new(&text, 64).unwrap()), Looked::Nothing));
    }

    #[test]
    fn large_images_are_not_decoded_here() {
        let s = Scratch::new("limit");
        let path = s.0.join("big.png");
        png(&path, 10, 10);
        let file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.set_len(MAX_SOURCE_BYTES + 1).unwrap();
        assert!(matches!(look(&s.config(), &Key::new(&path, 64).unwrap()), Looked::Nothing));
    }

    #[test]
    fn thumbnailers_fill_the_shared_cache() {
        let s = Scratch::new("generate");
        let sample = s.0.join("sample.png");
        png(&sample, 640, 360);
        s.thumbnailer(&format!("cp '{}' \"$2\"", sample.display()));
        let (config, key) = (s.config(), Key::new(&s.video(), 64).unwrap());
        let job = job_of(look(&config, &key));
        let made = generate(&config, &key, &job, &AtomicBool::new(false)).expect("a picture");
        assert_eq!((made.width(), made.height()), (64, 36));
        let entry = s.0.join("cache/normal").join(format!("{}.png", md5(&job.uri)));
        assert_eq!(std::fs::metadata(&entry).unwrap().permissions().mode() & 0o777, 0o600);
        let stored = load_valid(&entry, &job.uri, job.mtime).expect("URI and time are in the entry");
        assert_eq!((stored.width(), stored.height()), (128, 72));
        assert_eq!(std::fs::read_dir(s.0.join("cache/normal")).unwrap().count(), 1, "no temporary files left");
        // From now on it comes from the cache, until the file changes.
        assert_eq!(side(look(&config, &key)), Some((64, 36)));
        assert_eq!(s.runs(), 1);
        std::fs::File::options().write(true).open(&key.path).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1000)).unwrap();
        assert!(matches!(look(&config, &key), Looked::Nothing), "a key of the old file");
        job_of(look(&config, &Key::new(&key.path, 64).unwrap()));
        // A bigger icon needs a bigger picture.
        let large = Key::new(&key.path, 192).unwrap();
        let job = job_of(look(&config, &large));
        assert_eq!(generate(&config, &large, &job, &AtomicBool::new(false)).unwrap().width(), 192);
        assert!(s.0.join("cache/large").join(format!("{}.png", md5(&job.uri))).exists());
    }

    #[test]
    fn failures_are_remembered_and_hangs_are_killed() {
        let s = Scratch::new("fail");
        s.thumbnailer("sleep 60 & echo $! > \"$(dirname \"$0\")/pid\"; wait");
        let mut config = s.config();
        config.timeout = Duration::from_millis(500);
        let key = Key::new(&s.video(), 64).unwrap();
        let job = job_of(look(&config, &key));
        // Stopped at shutdown: killed, not remembered.
        assert!(generate(&config, &key, &job, &AtomicBool::new(true)).is_none());
        assert_eq!(s.runs(), 0);
        let start = Instant::now();
        assert!(generate(&config, &key, &job, &AtomicBool::new(false)).is_none());
        assert!(start.elapsed() < Duration::from_secs(5), "killed at the timeout");
        let helper: i32 = std::fs::read_to_string(s.0.join("pid")).unwrap().trim().parse().unwrap();
        let gone = || std::fs::read_to_string(format!("/proc/{helper}/stat")).map_or(true, |t| t.contains(") Z "));
        let end = Instant::now() + Duration::from_secs(3);
        while !gone() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(gone(), "its helper too");
        assert!(s.0.join("cache/fail/tessel-shell").join(format!("{}.png", md5(&job.uri))).exists());
        assert!(generate(&config, &key, &job, &AtomicBool::new(false)).is_none());
        assert_eq!(s.runs(), 1, "not tried again");
    }

    #[test]
    fn exec_codes_and_settling() {
        let argv = expand_exec("t -s %s '%i' --u=%u %o 5%% %x", Path::new("/a b"), "file:///a%20b", Path::new("/o"), 128).unwrap();
        assert_eq!(argv, ["t", "-s", "128", "/a b", "--u=file:///a%20b", "/o", "5%", ""]);
        assert!(expand_exec("open 'quote", Path::new("/a"), "", Path::new("/o"), 1).is_none());
        let at = |s| Duration::from_secs(s);
        assert_eq!(unsettled((100, 0), at(101)), Some(at(1)));
        assert_eq!(unsettled((100, 0), at(102)), None);
        assert_eq!(unsettled((500, 0), at(100)), None, "a time in the future");
        assert_eq!([size_dir(48).0, size_dir(128).0, size_dir(192).0, size_dir(300).0, size_dir(5000).0], ["normal", "normal", "large", "x-large", "xx-large"]);
    }

    /// Never more than the limits at once; pictures nobody wants are not made.
    #[test]
    fn bounded_and_cancelled() {
        let s = Scratch::new("bounded");
        let paths: Vec<PathBuf> = (0..12).map(|i| s.0.join(format!("{i}.png"))).collect();
        for path in &paths {
            png(path, 300, 200);
        }
        let context = glib::MainContext::new();
        context.with_thread_default(|| {
            let thumbnails = Thumbnails::new(s.config());
            let done: Rc<RefCell<Vec<usize>>> = Rc::default();
            for (index, path) in paths.iter().enumerate() {
                let out = done.clone();
                thumbnails.request(Key::new(path, 64).unwrap(), move || index % 2 == 0, move |_| out.borrow_mut().push(index));
            }
            let end = Instant::now() + Duration::from_secs(20);
            while done.borrow().len() < 6 && Instant::now() < end {
                assert!(thumbnails.load().0 <= DECODE_LIMIT);
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut got = done.borrow().clone();
            got.sort();
            assert_eq!(got, [0, 2, 4, 6, 8, 10]);
            assert_eq!(thumbnails.load(), (0, 0, 6));
            // In memory now: at once.
            let out = done.clone();
            thumbnails.request(Key::new(&paths[0], 64).unwrap(), || true, move |_| out.borrow_mut().push(99));
            assert_eq!(done.borrow().last(), Some(&99));
            thumbnails.clear();
            assert_eq!(thumbnails.load(), (0, 0, 0));
        }).unwrap();
    }
}
