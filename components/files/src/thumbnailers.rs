//! Thumbnail generation through the freedesktop thumbnailers (Thumbnail Managing
//! Standard, issue #63; not in the Python original). `.thumbnailer` files are read
//! from `$XDG_DATA_HOME/thumbnailers`, then every `$XDG_DATA_DIRS/thumbnailers`
//! (a file name found earlier hides the same name later; for a MIME type claimed by
//! several thumbnailers the earliest one wins). A run writes a temporary PNG next to
//! its final place in `$XDG_CACHE_HOME/thumbnails/<size>/<md5(uri)>.png`, the result
//! is checked (and `Thumb::URI`/`Thumb::MTime` added or the picture scaled down when
//! the thumbnailer did not) and renamed into place. A failure or timeout leaves a
//! marker in `fail/tessel-files/` so the file is not tried again until it changes.
//! [`Generator`] runs at most `Config::max_running` thumbnailers at once, each in its
//! own process group, killed after `Config::timeout`.

use gtk::{gdk_pixbuf, gio, glib};
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

pub const APP: &str = "tessel-files";
pub const GROUP: &str = "Thumbnailer Entry";
pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_RUNNING: usize = 2;
/// Parents too broad to pick a thumbnailer by inheritance.
const GENERIC: [&str; 4] = ["application/octet-stream", "text/plain", "all/all", "all/allfiles"];

/// Where thumbnailers are looked up and thumbnails are written (injectable for tests).
#[derive(Clone, Debug)]
pub struct Config {
    /// `thumbnailers` directories, highest priority first.
    pub thumbnailer_dirs: Vec<PathBuf>,
    /// `~/.cache/thumbnails`.
    pub cache_dir: PathBuf,
    pub app: String,
    pub timeout: Duration,
    pub max_running: usize,
}

impl Config {
    pub fn from_env() -> Self {
        let mut thumbnailer_dirs = vec![glib::user_data_dir().join("thumbnailers")];
        for dir in glib::system_data_dirs() {
            let dir = dir.join("thumbnailers");
            if !thumbnailer_dirs.contains(&dir) {
                thumbnailer_dirs.push(dir);
            }
        }
        Self { thumbnailer_dirs, cache_dir: glib::user_cache_dir().join("thumbnails"), app: APP.into(), timeout: TIMEOUT, max_running: MAX_RUNNING }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnailer {
    /// File name without `.thumbnailer`.
    pub id: String,
    pub try_exec: Option<String>,
    pub exec: String,
    pub mime_types: Vec<String>,
}

/// Parse one `.thumbnailer` file; `None` without `Exec` or `MimeType`.
pub fn parse(id: &str, text: &str) -> Option<Thumbnailer> {
    let keyfile = glib::KeyFile::new();
    keyfile.load_from_data(text, glib::KeyFileFlags::NONE).ok()?;
    let exec = keyfile.string(GROUP, "Exec").ok()?.trim().to_string();
    let try_exec = keyfile.string(GROUP, "TryExec").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let mime_types: Vec<String> = keyfile.string_list(GROUP, "MimeType").ok()?.iter()
        .map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect();
    (!exec.is_empty() && !mime_types.is_empty()).then(|| Thumbnailer { id: id.into(), try_exec, exec, mime_types })
}

fn program_exists(program: &str) -> bool {
    let path = Path::new(program);
    if path.is_absolute() {
        use std::os::unix::fs::PermissionsExt;
        return std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    }
    glib::find_program_in_path(program).is_some()
}

impl Thumbnailer {
    /// `TryExec` and the `Exec` program are both present.
    pub fn available(&self) -> bool {
        if self.try_exec.as_deref().is_some_and(|p| !program_exists(p)) {
            return false;
        }
        match glib::shell_parse_argv(&self.exec) {
            Ok(argv) => argv.first().and_then(|p| p.to_str()).is_some_and(program_exists),
            Err(_) => false,
        }
    }
}

/// The thumbnailers of every directory, in priority order.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    pub thumbnailers: Vec<Thumbnailer>,
}

impl Registry {
    pub fn load(dirs: &[PathBuf]) -> Self {
        let mut seen = HashSet::new();
        let mut thumbnailers = Vec::new();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "thumbnailer")).collect();
            names.sort();
            for path in names {
                let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                if let Some(thumbnailer) = parse(&id, &text).filter(Thumbnailer::available) {
                    thumbnailers.push(thumbnailer);
                }
            }
        }
        Self { thumbnailers }
    }

    /// An exact (or alias) match first, then the first thumbnailer for a parent type.
    pub fn lookup(&self, content_type: &str) -> Option<&Thumbnailer> {
        if content_type.is_empty() || content_type == "inode/directory" {
            return None;
        }
        let exact = |m: &String| m == content_type || gio::content_type_equals(content_type, m);
        self.thumbnailers.iter().find(|t| t.mime_types.iter().any(exact)).or_else(|| {
            self.thumbnailers.iter().find(|t| t.mime_types.iter()
                .any(|m| !GENERIC.contains(&m.as_str()) && gio::content_type_is_a(content_type, m)))
        })
    }
}

/// The cache directory and pixel size for a requested icon size.
pub fn size_dir(size: i32) -> (&'static str, i32) {
    match size {
        ..=128 => ("normal", 128),
        129..=256 => ("large", 256),
        257..=512 => ("x-large", 512),
        _ => ("xx-large", 1024),
    }
}

pub fn md5(uri: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).map(|s| s.to_string()).unwrap_or_default()
}

pub fn cache_path(cache_dir: &Path, uri: &str, size: i32) -> PathBuf {
    cache_dir.join(size_dir(size).0).join(format!("{}.png", md5(uri)))
}

pub fn fail_path(cache_dir: &Path, app: &str, uri: &str) -> PathBuf {
    cache_dir.join("fail").join(app).join(format!("{}.png", md5(uri)))
}

/// `Thumb::URI` and `Thumb::MTime` of a PNG.
pub fn read_meta(path: &Path) -> Option<(String, u64)> {
    let pixbuf = gdk_pixbuf::Pixbuf::from_file(path).ok()?;
    let uri = pixbuf.option("tEXt::Thumb::URI")?.to_string();
    let mtime = pixbuf.option("tEXt::Thumb::MTime")?.trim().parse().ok()?;
    Some((uri, mtime))
}

/// A thumbnail (or fail marker) for this URI and modification time.
pub fn is_valid(path: &Path, uri: &str, mtime: u64) -> bool {
    path.is_file() && read_meta(path).is_some_and(|(u, m)| u == uri && m == mtime)
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

fn set_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

fn save_png(pixbuf: &gdk_pixbuf::Pixbuf, path: &Path, uri: &str, mtime: u64) -> bool {
    let mtime = mtime.to_string();
    pixbuf.savev(path, "png", &[("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", &mtime), ("tEXt::Software", "Tessel Files")]).is_ok()
}

/// Leave a fail marker (a 1×1 PNG with the URI and modification time).
pub fn write_fail(config: &Config, uri: &str, mtime: u64) -> bool {
    let path = fail_path(&config.cache_dir, &config.app, uri);
    let Some(parent) = path.parent() else { return false };
    if private_dir(parent).is_err() {
        return false;
    }
    let Some(pixbuf) = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, true, 8, 1, 1) else { return false };
    pixbuf.fill(0);
    let temp = parent.join(format!(".{}.{}.tmp.png", md5(uri), std::process::id()));
    let ok = save_png(&pixbuf, &temp, uri, mtime) && { set_private(&temp); std::fs::rename(&temp, &path).is_ok() };
    if !ok {
        let _ = std::fs::remove_file(&temp);
    }
    ok
}

pub fn has_failed(config: &Config, uri: &str, mtime: u64) -> bool {
    is_valid(&fail_path(&config.cache_dir, &config.app, uri), uri, mtime)
}

/// Exec with `%i` (path), `%u` (URI), `%o` (output), `%s` (size) and `%%`; each
/// shell word stays one argument.
pub fn expand_exec(exec: &str, input: &Path, uri: &str, output: &Path, size: i32) -> Option<Vec<std::ffi::OsString>> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let words = glib::shell_parse_argv(exec).ok()?;
    let mut argv = Vec::with_capacity(words.len());
    for word in words {
        let bytes = word.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 1 < bytes.len() {
                match bytes[index + 1] {
                    b'i' => out.extend_from_slice(input.as_os_str().as_bytes()),
                    b'u' => out.extend_from_slice(uri.as_bytes()),
                    b'o' => out.extend_from_slice(output.as_os_str().as_bytes()),
                    b's' => out.extend_from_slice(size.to_string().as_bytes()),
                    b'%' => out.push(b'%'),
                    _ => {}
                }
                index += 2;
            } else {
                out.push(bytes[index]);
                index += 1;
            }
        }
        argv.push(std::ffi::OsString::from_vec(out));
    }
    (!argv.is_empty()).then_some(argv)
}

/// Check a thumbnailer's output and move it into place: a PNG at most `size`
/// pixels with the right `Thumb::URI`/`Thumb::MTime` is renamed as written,
/// anything else is scaled/re-saved with them first.
pub fn finish_output(temp: &Path, target: &Path, uri: &str, mtime: u64, size: i32) -> bool {
    let Ok(pixbuf) = gdk_pixbuf::Pixbuf::from_file(temp) else { return false };
    let (width, height) = (pixbuf.width(), pixbuf.height());
    if width <= 0 || height <= 0 {
        return false;
    }
    let is_png = std::fs::read(temp).is_ok_and(|b| b.starts_with(b"\x89PNG\r\n\x1a\n"));
    let meta_ok = pixbuf.option("tEXt::Thumb::URI").is_some_and(|u| u == uri)
        && pixbuf.option("tEXt::Thumb::MTime").and_then(|m| m.trim().parse::<u64>().ok()) == Some(mtime);
    if is_png && meta_ok && width <= size && height <= size {
        set_private(temp);
        return std::fs::rename(temp, target).is_ok();
    }
    let pixbuf = if width > size || height > size {
        let scale = size as f64 / width.max(height) as f64;
        let (w, h) = (((width as f64 * scale).round() as i32).max(1), ((height as f64 * scale).round() as i32).max(1));
        match pixbuf.scale_simple(w, h, gdk_pixbuf::InterpType::Bilinear) {
            Some(p) => p,
            None => return false,
        }
    } else {
        pixbuf
    };
    let fixed = temp.with_extension("fixed.png");
    let ok = save_png(&pixbuf, &fixed, uri, mtime) && { set_private(&fixed); std::fs::rename(&fixed, target).is_ok() };
    let _ = std::fs::remove_file(&fixed);
    let _ = std::fs::remove_file(temp);
    ok
}

/// One file to thumbnail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub uri: String,
    pub path: PathBuf,
    pub mtime: u64,
    pub size: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Written by this run.
    Generated(PathBuf),
    /// Already valid in the cache.
    Cached(PathBuf),
    /// Not tried: a fail marker for this mtime, a remote filesystem or the thumbnail cache itself.
    Skipped,
    /// The thumbnailer failed (marker written).
    Failed,
    /// Killed after the timeout (marker written).
    TimedOut,
}

impl Outcome {
    pub fn path(&self) -> Option<PathBuf> {
        match self {
            Self::Generated(p) | Self::Cached(p) => Some(p.clone()),
            _ => None,
        }
    }
}

enum Before {
    Skip,
    Cached(PathBuf),
    Run,
}

/// The file lies in the thumbnail cache (thumbnails of thumbnails are never made).
pub fn inside_cache(config: &Config, path: &Path) -> bool {
    let canonical = std::fs::canonicalize(&config.cache_dir).unwrap_or_else(|_| config.cache_dir.clone());
    let source = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path.starts_with(&config.cache_dir) || source.starts_with(&canonical)
}

fn before(config: &Config, job: &Job) -> Before {
    let target = cache_path(&config.cache_dir, &job.uri, job.size);
    if inside_cache(config, &job.path) {
        return Before::Skip;
    }
    let file = gio::File::for_path(&job.path);
    if file.query_filesystem_info("filesystem::remote", None::<&gio::Cancellable>).is_ok_and(|i| i.boolean("filesystem::remote")) {
        return Before::Skip;
    }
    if is_valid(&target, &job.uri, job.mtime) {
        return Before::Cached(target);
    }
    if has_failed(config, &job.uri, job.mtime) {
        return Before::Skip;
    }
    Before::Run
}

/// Run `thumbnailer` for `job` (main-context future; blocking work runs in GIO's pool).
pub async fn generate(config: Config, thumbnailer: Thumbnailer, job: Job) -> Outcome {
    let (c, j) = (config.clone(), job.clone());
    match gio::spawn_blocking(move || before(&c, &j)).await {
        Ok(Before::Run) => {}
        Ok(Before::Cached(path)) => return Outcome::Cached(path),
        _ => return Outcome::Skipped,
    }
    let (dir_name, pixels) = size_dir(job.size);
    let dir = config.cache_dir.join(dir_name);
    let target = cache_path(&config.cache_dir, &job.uri, job.size);
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = dir.join(format!("{}-tessel-{}-{serial}.png", md5(&job.uri), std::process::id()));
    let fail = |timed_out: bool| {
        let (c, j, t) = (config.clone(), job.clone(), temp.clone());
        async move {
            let _ = gio::spawn_blocking(move || {
                let _ = std::fs::remove_file(&t);
                write_fail(&c, &j.uri, j.mtime);
            }).await;
            if timed_out { Outcome::TimedOut } else { Outcome::Failed }
        }
    };
    if private_dir(&dir).is_err() {
        return Outcome::Skipped;
    }
    let Some(argv) = expand_exec(&thumbnailer.exec, &job.path, &job.uri, &temp, pixels) else { return fail(false).await };
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE);
    // Own process group: a timeout kills helpers a wrapper script started as well.
    launcher.set_child_setup(|| unsafe {
        libc::setpgid(0, 0);
    });
    let args: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
    let Ok(process) = launcher.spawn(&args) else { return fail(false).await };
    let pid: i32 = process.identifier().and_then(|s| s.parse().ok()).unwrap_or(0);
    // The timeout source lives on the thread-default context, like the wait itself.
    let Ok(waited) = glib::future_with_timeout(config.timeout, process.wait_future()).await else {
        if pid > 0 {
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        process.force_exit();
        let _ = process.wait_future().await;
        return fail(true).await;
    };
    if waited.is_err() || !process.is_successful() {
        return fail(false).await;
    }
    let (t, target2, uri, mtime) = (temp.clone(), target.clone(), job.uri.clone(), job.mtime);
    if gio::spawn_blocking(move || finish_output(&t, &target2, &uri, mtime, pixels)).await.unwrap_or(false) {
        Outcome::Generated(target)
    } else {
        fail(false).await
    }
}

pub type Done = Box<dyn FnOnce(Outcome)>;

struct GenState {
    config: Config,
    registry: Option<Rc<Registry>>,
    /// Modification times of the thumbnailer directories when `registry` was read.
    stamps: Vec<Option<std::time::SystemTime>>,
    queue: VecDeque<(u64, Job, Thumbnailer, Done)>,
    running: usize,
    peak: usize,
    next_id: u64,
    closed: bool,
}

/// Queue of thumbnailer runs with at most `max_running` at once.
#[derive(Clone)]
pub struct Generator(Rc<RefCell<GenState>>);

impl Generator {
    pub fn new(config: Config) -> Self {
        Self(Rc::new(RefCell::new(GenState { config, registry: None, stamps: Vec::new(), queue: VecDeque::new(), running: 0, peak: 0, next_id: 0, closed: false })))
    }

    pub fn config(&self) -> Config {
        self.0.borrow().config.clone()
    }

    /// Read on first use and again when a thumbnailer directory changed (a
    /// thumbnailer installed or removed while Files runs).
    pub fn registry(&self) -> Rc<Registry> {
        let dirs = self.0.borrow().config.thumbnailer_dirs.clone();
        let stamps: Vec<_> = dirs.iter().map(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok()).collect();
        {
            let s = self.0.borrow();
            if let Some(registry) = &s.registry {
                if s.stamps == stamps {
                    return registry.clone();
                }
            }
        }
        let registry = Rc::new(Registry::load(&dirs));
        let mut s = self.0.borrow_mut();
        s.registry = Some(registry.clone());
        s.stamps = stamps;
        registry
    }

    /// A local (`file://`) file outside the thumbnail cache with a registered thumbnailer.
    pub fn thumbnailer_for(&self, uri: &str, path: Option<&Path>, content_type: &str) -> Option<Thumbnailer> {
        let path = path?;
        if !uri.starts_with("file://") || inside_cache(&self.0.borrow().config, path) {
            return None;
        }
        self.registry().lookup(content_type).cloned()
    }

    pub fn cache_path(&self, uri: &str, size: i32) -> PathBuf {
        cache_path(&self.0.borrow().config.cache_dir, uri, size)
    }

    /// Queue a run; `done` is called on the main context unless cancelled first.
    pub fn request(&self, job: Job, thumbnailer: Thumbnailer, done: Done) -> Option<u64> {
        let id = {
            let mut s = self.0.borrow_mut();
            if s.closed {
                return None;
            }
            s.next_id += 1;
            let id = s.next_id;
            s.queue.push_back((id, job, thumbnailer, done));
            id
        };
        self.start_next();
        Some(id)
    }

    /// Drop a queued run; a running one finishes (its thumbnail is still cached).
    pub fn cancel(&self, id: u64) -> bool {
        let mut s = self.0.borrow_mut();
        let before = s.queue.len();
        s.queue.retain(|(i, ..)| *i != id);
        s.queue.len() != before
    }

    fn start_next(&self) {
        loop {
            let (job, thumbnailer, done, config) = {
                let mut s = self.0.borrow_mut();
                if s.closed || s.running >= s.config.max_running.max(1) {
                    return;
                }
                let Some((_, job, thumbnailer, done)) = s.queue.pop_front() else { return };
                s.running += 1;
                s.peak = s.peak.max(s.running);
                (job, thumbnailer, done, s.config.clone())
            };
            let this = self.clone();
            glib::spawn_future_local(async move {
                let outcome = generate(config, thumbnailer, job).await;
                let closed = {
                    let mut s = this.0.borrow_mut();
                    s.running -= 1;
                    s.closed
                };
                if !closed {
                    done(outcome);
                    this.start_next();
                }
            });
        }
    }

    pub fn close(&self) {
        let mut s = self.0.borrow_mut();
        s.closed = true;
        s.queue.clear();
    }
    pub fn running_len(&self) -> usize {
        self.0.borrow().running
    }
    pub fn queued_len(&self) -> usize {
        self.0.borrow().queue.len()
    }
    /// Most runs seen at the same time.
    pub fn peak_running(&self) -> usize {
        self.0.borrow().peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Instant;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("files-thumbnailers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn png(path: &Path, width: i32, height: i32) {
        let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
        pixbuf.fill(0x3366ccff);
        pixbuf.savev(path, "png", &[]).unwrap();
    }

    fn thumbnailer_file(dir: &Path, id: &str, exec: &str, mimes: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{id}.thumbnailer")), format!("[Thumbnailer Entry]\nTryExec=/bin/sh\nExec={exec}\nMimeType={mimes}\n")).unwrap();
    }

    fn config(root: &Path) -> Config {
        Config { thumbnailer_dirs: vec![root.join("home/thumbnailers"), root.join("sys/thumbnailers")], cache_dir: root.join("cache/thumbnails"),
                 app: APP.into(), timeout: Duration::from_secs(10), max_running: 2 }
    }

    fn job(path: &Path, size: i32) -> Job {
        let uri = gio::File::for_path(path).uri().to_string();
        let mtime = std::fs::metadata(path).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        Job { uri, path: path.to_path_buf(), mtime, size }
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let context = glib::MainContext::new();
        context.with_thread_default(|| context.block_on(future)).unwrap()
    }

    fn sample(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, b"a,b\n1,2\n").unwrap();
        path
    }

    #[test]
    fn parses_thumbnailer_files() {
        let t = parse("ffmpegthumbnailer", "[Thumbnailer Entry]\nTryExec=ffmpegthumbnailer\nExec=ffmpegthumbnailer -s %s -i %i -o %o -c png -f\nMimeType=video/mp4;video/x-matroska;\n").unwrap();
        assert_eq!(t.try_exec.as_deref(), Some("ffmpegthumbnailer"));
        assert_eq!(t.exec, "ffmpegthumbnailer -s %s -i %i -o %o -c png -f");
        assert_eq!(t.mime_types, ["video/mp4", "video/x-matroska"]);
        assert!(parse("x", "[Thumbnailer Entry]\nMimeType=a/b;\n").is_none(), "no Exec");
        assert!(parse("x", "[Thumbnailer Entry]\nExec=foo %i %o\n").is_none(), "no MimeType");
        assert!(parse("x", "[Other]\nExec=foo\nMimeType=a/b;\n").is_none());
        assert!(parse("x", "not a key file").is_none());
        assert!(!parse("x", "[Thumbnailer Entry]\nTryExec=/nonexistent/tessel-thumb\nExec=/bin/sh %i\nMimeType=a/b;\n").unwrap().available());
        assert!(!parse("x", "[Thumbnailer Entry]\nExec=tessel-no-such-program %i\nMimeType=a/b;\n").unwrap().available());
        assert!(parse("x", "[Thumbnailer Entry]\nTryExec=sh\nExec=/bin/sh %i\nMimeType=a/b;\n").unwrap().available());
    }

    #[test]
    fn exec_codes_expand_per_word() {
        let argv = expand_exec("thumb -s %s -i %i --uri=%u -o %o 100%% %x", Path::new("/a b/c.mp4"), "file:///a%20b/c.mp4", Path::new("/out/x.png"), 256).unwrap();
        let argv: Vec<String> = argv.into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(argv, ["thumb", "-s", "256", "-i", "/a b/c.mp4", "--uri=file:///a%20b/c.mp4", "-o", "/out/x.png", "100%", ""]);
        assert!(expand_exec("unterminated 'quote", Path::new("/a"), "file:///a", Path::new("/o"), 128).is_none());
    }

    #[test]
    fn mime_match_and_directory_precedence() {
        let root = scratch("precedence");
        let (home, sys) = (root.join("home/thumbnailers"), root.join("sys/thumbnailers"));
        thumbnailer_file(&home, "video", "/bin/sh home %i %o", "video/mp4;");
        thumbnailer_file(&sys, "video", "/bin/sh hidden %i %o", "video/mp4;video/webm;");
        thumbnailer_file(&sys, "another", "/bin/sh sys %i %o", "video/mp4;video/x-matroska;");
        thumbnailer_file(&sys, "text", "/bin/sh text %i %o", "text/plain;");
        thumbnailer_file(&sys, "xml", "/bin/sh xml %i %o", "application/xml;");
        thumbnailer_file(&sys, "missing", "/nonexistent/thumb %i %o", "image/x-tessel-missing;");
        let registry = Registry::load(&config(&root).thumbnailer_dirs);
        let ids: Vec<&str> = registry.thumbnailers.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["video", "another", "text", "xml"], "same name hidden, unavailable dropped");
        // The home copy hides the system file of the same name: webm is not claimed any more.
        assert_eq!(registry.lookup("video/mp4").unwrap().exec, "/bin/sh home %i %o");
        assert_eq!(registry.lookup("video/x-matroska").unwrap().id, "another");
        assert!(registry.lookup("video/webm").is_none());
        // Exact match only for text/plain itself; plain-text subclasses do not inherit it.
        assert_eq!(registry.lookup("text/plain").unwrap().id, "text");
        assert!(registry.lookup("text/x-python").is_none());
        // Other parents are inherited (image/svg+xml is a subclass of application/xml).
        if gio::content_type_is_a("image/svg+xml", "application/xml") {
            assert_eq!(registry.lookup("image/svg+xml").unwrap().id, "xml");
        }
        assert!(registry.lookup("inode/directory").is_none());
        assert!(registry.lookup("").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn registry_is_read_again_when_a_directory_changes() {
        let root = scratch("reload");
        let generator = Generator::new(config(&root));
        let source = sample(&root, "late.csv");
        let uri = gio::File::for_path(&source).uri().to_string();
        assert!(generator.thumbnailer_for(&uri, Some(&source), "text/csv").is_none());
        thumbnailer_file(&root.join("sys/thumbnailers"), "late", "/bin/sh %i %o", "text/csv;");
        assert_eq!(generator.thumbnailer_for(&uri, Some(&source), "text/csv").unwrap().id, "late");
        let first = generator.registry();
        assert!(Rc::ptr_eq(&first, &generator.registry()), "unchanged directories are not read again");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_paths_use_md5_of_uri_and_size_dir() {
        let base = Path::new("/c/thumbnails");
        let uri = "file:///home/jens/photos/me.png";
        // Example from the Thumbnail Managing Standard.
        assert_eq!(md5(uri), "c6ee772d9e49320e97ec29a7eb5b1697");
        assert_eq!(cache_path(base, uri, 64), base.join("normal/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(cache_path(base, uri, 128), base.join("normal/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(cache_path(base, uri, 129), base.join("large/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(cache_path(base, uri, 512), base.join("x-large/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(cache_path(base, uri, 600), base.join("xx-large/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(fail_path(base, APP, uri), base.join("fail/tessel-files/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!([size_dir(32).1, size_dir(200).1, size_dir(400).1, size_dir(2000).1], [128, 256, 512, 1024]);
    }

    #[test]
    fn fail_markers_hold_until_the_file_changes() {
        let root = scratch("fail");
        let config = config(&root);
        let uri = "file:///x/y.csv";
        assert!(!has_failed(&config, uri, 100));
        assert!(write_fail(&config, uri, 100));
        assert!(has_failed(&config, uri, 100));
        assert!(!has_failed(&config, uri, 101), "a newer mtime is tried again");
        assert!(!has_failed(&config, "file:///x/other.csv", 100));
        assert_eq!(read_meta(&fail_path(&config.cache_dir, APP, uri)), Some((uri.to_string(), 100)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn generated_thumbnail_gets_metadata_and_size_limit() {
        let root = scratch("generate");
        let config = config(&root);
        let fixed = root.join("fixed.png");
        png(&fixed, 400, 200);
        let log = root.join("calls.log");
        script(&root.join("thumb"), &format!("echo \"$@\" >> '{}'\ncp '{}' \"$2\"", log.display(), fixed.display()));
        let t = parse("fake", &format!("[Thumbnailer Entry]\nExec={} %i %o %s %u\nMimeType=text/csv;\n", root.join("thumb").display())).unwrap();
        let source = sample(&root, "data file.csv");
        let job = job(&source, 64);
        let outcome = block_on(generate(config.clone(), t.clone(), job.clone()));
        let target = cache_path(&config.cache_dir, &job.uri, 64);
        assert_eq!(outcome, Outcome::Generated(target.clone()));
        assert!(is_valid(&target, &job.uri, job.mtime));
        let pixbuf = gdk_pixbuf::Pixbuf::from_file(&target).unwrap();
        assert_eq!((pixbuf.width(), pixbuf.height()), (128, 64), "scaled into normal/ (128 px)");
        let args = std::fs::read_to_string(&log).unwrap();
        assert!(args.contains(&format!("{} ", source.display())) && args.contains(" 128 ") && args.trim_end().ends_with(&job.uri), "{args}");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(target.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        // No temporary files are left behind.
        assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
        // A second run finds the cached copy without running the thumbnailer.
        assert_eq!(block_on(generate(config.clone(), t, job.clone())), Outcome::Cached(target));
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn complete_output_is_renamed_unchanged() {
        let root = scratch("unchanged");
        let config = config(&root);
        let source = sample(&root, "keep.csv");
        let job = job(&source, 256);
        let made = root.join("made.png");
        let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, 200, 100).unwrap();
        pixbuf.fill(0);
        let mtime = job.mtime.to_string();
        pixbuf.savev(&made, "png", &[("tEXt::Thumb::URI", job.uri.as_str()), ("tEXt::Thumb::MTime", mtime.as_str()), ("tEXt::Software", "fake")]).unwrap();
        script(&root.join("thumb"), &format!("cp '{}' \"$2\"", made.display()));
        let t = parse("fake", &format!("[Thumbnailer Entry]\nExec={} %i %o\nMimeType=text/csv;\n", root.join("thumb").display())).unwrap();
        let target = cache_path(&config.cache_dir, &job.uri, 256);
        assert_eq!(block_on(generate(config, t, job)), Outcome::Generated(target.clone()));
        assert!(target.starts_with(root.join("cache/thumbnails/large")));
        assert_eq!(std::fs::read(&target).unwrap(), std::fs::read(&made).unwrap(), "the thumbnailer's own PNG is kept");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn failures_leave_a_marker_and_are_not_retried() {
        let root = scratch("failure");
        let config = config(&root);
        let log = root.join("calls.log");
        script(&root.join("thumb"), &format!("echo run >> '{}'\nexit 1", log.display()));
        let t = parse("fake", &format!("[Thumbnailer Entry]\nExec={} %i %o\nMimeType=text/csv;\n", root.join("thumb").display())).unwrap();
        let source = sample(&root, "bad.csv");
        let job = job(&source, 128);
        assert_eq!(block_on(generate(config.clone(), t.clone(), job.clone())), Outcome::Failed);
        assert!(has_failed(&config, &job.uri, job.mtime));
        assert!(!cache_path(&config.cache_dir, &job.uri, 128).exists());
        assert_eq!(block_on(generate(config.clone(), t.clone(), job.clone())), Outcome::Skipped);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1, "not retried");
        // A changed file is tried again.
        assert_eq!(block_on(generate(config.clone(), t.clone(), Job { mtime: job.mtime + 5, ..job.clone() })), Outcome::Failed);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2);
        // Output that is not an image counts as a failure too.
        script(&root.join("thumb"), "echo garbage > \"$2\"");
        let other = self::job(&sample(&root, "garbage.csv"), 128);
        assert_eq!(block_on(generate(config.clone(), t, other.clone())), Outcome::Failed);
        assert!(has_failed(&config, &other.uri, other.mtime));
        assert_eq!(std::fs::read_dir(config.cache_dir.join("normal")).unwrap().count(), 0, "temporary output removed");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn files_in_the_cache_are_never_thumbnailed() {
        let root = scratch("inside");
        let config = config(&root);
        let dir = config.cache_dir.join("normal");
        std::fs::create_dir_all(&dir).unwrap();
        let inside = sample(&dir, "x.csv");
        let log = root.join("calls.log");
        script(&root.join("thumb"), &format!("echo run >> '{}'", log.display()));
        let t = parse("fake", &format!("[Thumbnailer Entry]\nExec={} %i %o\nMimeType=text/csv;\n", root.join("thumb").display())).unwrap();
        assert_eq!(block_on(generate(config.clone(), t, job(&inside, 64))), Outcome::Skipped);
        assert!(!log.exists());
        let generator = Generator::new(config);
        assert!(generator.thumbnailer_for(&gio::File::for_path(&inside).uri(), Some(&inside), "text/csv").is_none());
        assert!(generator.thumbnailer_for("sftp://host/x.csv", None, "text/csv").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn timeout_kills_the_thumbnailer_and_its_children() {
        let root = scratch("timeout");
        let mut config = config(&root);
        config.timeout = Duration::from_millis(300);
        let pid_file = root.join("child.pid");
        script(&root.join("thumb"), &format!("sleep 30 &\necho $! > '{}'\nwait", pid_file.display()));
        let t = parse("fake", &format!("[Thumbnailer Entry]\nExec={} %i %o\nMimeType=text/csv;\n", root.join("thumb").display())).unwrap();
        let job = job(&sample(&root, "slow.csv"), 64);
        let started = Instant::now();
        assert_eq!(block_on(generate(config.clone(), t, job.clone())), Outcome::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(has_failed(&config, &job.uri, job.mtime));
        let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        // The killed grandchild is reaped by init; it must not still be running.
        let alive = || std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "));
        while alive() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "sleep {pid} survived the timeout");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn generator_caps_concurrent_runs_and_drops_cancelled_jobs() {
        let root = scratch("cap");
        let config = config(&root);
        let fixed = root.join("fixed.png");
        png(&fixed, 32, 32);
        let log = root.join("calls.log");
        script(&root.join("thumb"), &format!("echo \"$1\" >> '{}'\nsleep 0.3\ncp '{}' \"$2\"", log.display(), fixed.display()));
        let t = parse("fake", &format!("[Thumbnailer Entry]\nExec={} %i %o\nMimeType=text/csv;\n", root.join("thumb").display())).unwrap();
        let context = glib::MainContext::new();
        context.with_thread_default(|| {
            let generator = Generator::new(config.clone());
            let done = Rc::new(Cell::new(0));
            let mut ids = Vec::new();
            for index in 0..6 {
                let job = job(&sample(&root, &format!("f{index}.csv")), 64);
                let done = done.clone();
                ids.push(generator.request(job, t.clone(), Box::new(move |outcome| {
                    assert!(matches!(outcome, Outcome::Generated(_)), "{outcome:?}");
                    done.set(done.get() + 1);
                })).unwrap());
            }
            assert_eq!((generator.running_len(), generator.queued_len()), (2, 4));
            assert!(generator.cancel(ids[5]), "queued job dropped");
            assert!(!generator.cancel(ids[0]), "running job is not dropped");
            let end = Instant::now() + Duration::from_secs(20);
            while done.get() < 5 && Instant::now() < end {
                context.iteration(true);
            }
            assert_eq!(done.get(), 5);
            assert_eq!(generator.peak_running(), 2);
            assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 5);
            assert!(!std::fs::read_to_string(&log).unwrap().contains("f5.csv"));
        }).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
