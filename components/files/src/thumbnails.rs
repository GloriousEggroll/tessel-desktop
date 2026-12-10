//! files_pane.Thumbnails: decode only visible images, with bounded work
//! (two decodes at a time) and a small shared texture cache (96 entries).
//! Rust-only (issue #63): a local file without a valid cached thumbnail that
//! cannot be decoded here gets one from its registered freedesktop thumbnailer
//! ([`crate::thumbnailers::Generator`], two runs at a time, off the decode slots).

use crate::thumbnailers::{Generator, Job, Thumbnailer};
use tessel_files_model::model::FileItem;
use gtk::{gdk, gdk_pixbuf, glib};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

pub const CACHE_LIMIT: usize = 96;
pub const RUNNING_LIMIT: usize = 2;
pub const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub uri: String,
    pub paths: Vec<String>,
    pub size: i32,
    pub modified: u64,
    pub usec: u32,
    pub nsec: u32,
    pub bytes: u64,
}

/// A decoded pixbuf moved whole from the worker to the main thread.
struct SendDecoded(Decoded);
// SAFETY: the pixbuf is created on the worker and only touched by the receiver.
unsafe impl Send for SendDecoded {}

pub type Notify = Rc<dyn Fn(Option<gdk::Texture>)>;

/// What to generate when nothing in `paths` decodes.
#[derive(Clone)]
pub struct Plan {
    pub job: Job,
    pub thumbnailer: Thumbnailer,
    /// Where the generated thumbnail for this size is (or will be).
    pub cache_path: PathBuf,
}

type Queued = (Key, Vec<String>, i32, Option<Plan>);

#[derive(Default)]
struct State {
    cache: VecDeque<(Key, gdk::Texture)>,
    pending: HashMap<Key, Vec<(u64, Notify)>>,
    queued: VecDeque<Queued>,
    running: Vec<Key>,
    /// Keys waiting for a thumbnailer, with the generator's ticket.
    generating: HashMap<Key, u64>,
    generator: Option<Generator>,
    closed: bool,
    next_id: u64,
    decoder: Option<Decoder>,
}

enum Decoded {
    Pixbuf(Option<gdk_pixbuf::Pixbuf>),
    Generate(Plan),
}

/// Replaces [`decode`] (tests: `patch.object(service, '_decode', ...)`).
pub type Decoder = std::sync::Arc<dyn Fn(&[String], i32) -> Option<gdk_pixbuf::Pixbuf> + Send + Sync>;

#[derive(Clone, Default)]
pub struct Thumbnails(Rc<RefCell<State>>);

/// Cancels one request (Python's returned lambda).
pub struct Cancel {
    owner: Weak<RefCell<State>>,
    key: Key,
    id: u64,
}

impl Cancel {
    pub fn cancel(self) {
        if let Some(state) = self.owner.upgrade() {
            let mut s = state.borrow_mut();
            let empty = match s.pending.get_mut(&self.key) {
                Some(callbacks) => {
                    callbacks.retain(|(id, _)| *id != self.id);
                    callbacks.is_empty()
                }
                None => true,
            };
            if empty && !s.running.contains(&self.key) {
                s.pending.remove(&self.key);
                s.queued.retain(|(k, ..)| *k != self.key);
                // A queued thumbnailer run is dropped; a running one finishes into the cache.
                if let (Some(ticket), Some(generator)) = (s.generating.get(&self.key).copied(), s.generator.clone()) {
                    if generator.cancel(ticket) {
                        s.generating.remove(&self.key);
                    }
                }
            }
        }
    }
}

/// Decode one candidate after another: `new_from_file_at_scale` + embedded orientation.
pub fn decode(paths: &[String], size: i32) -> Option<gdk_pixbuf::Pixbuf> {
    for path in paths {
        match std::fs::metadata(path) {
            Ok(meta) if meta.len() <= MAX_SOURCE_BYTES => {}
            _ => continue,
        }
        if let Ok(pixbuf) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, size, size, true) {
            return Some(pixbuf.apply_embedded_orientation().unwrap_or(pixbuf));
        }
    }
    None
}

impl Thumbnails {
    /// Generation through the thumbnailers of the XDG directories.
    pub fn new() -> Self {
        Self::with_generator(Some(Generator::new(crate::thumbnailers::Config::from_env())))
    }

    /// `None`: only cached thumbnails and images decoded here.
    pub fn with_generator(generator: Option<Generator>) -> Self {
        let this = Self::default();
        this.0.borrow_mut().generator = generator;
        this
    }

    pub fn generator(&self) -> Option<Generator> {
        self.0.borrow().generator.clone()
    }

    pub fn request(&self, item: &FileItem, size: i32, callback: Notify) -> Option<Cancel> {
        let mut paths = Vec::new();
        let mut cached = false;
        if let Some(thumbnail) = item.thumbnail_path() {
            if item.thumbnail_valid() {
                paths.push(thumbnail);
                cached = true;
            }
        }
        let generator = self.0.borrow().generator.clone();
        let plan = match generator {
            Some(generator) if !cached && !item.is_dir() => {
                let path = item.path();
                generator.thumbnailer_for(&item.uri(), path.as_deref(), &item.content_type()).map(|thumbnailer| {
                    let job = Job { uri: item.uri(), path: path.unwrap_or_default(), mtime: item.modified(), size };
                    Plan { cache_path: generator.cache_path(&job.uri, size), job, thumbnailer }
                })
            }
            _ => None,
        };
        if let Some(path) = item.path() {
            let path = path.to_string_lossy().into_owned();
            if item.content_type().starts_with("image/") && !paths.contains(&path) {
                paths.push(path);
            }
        }
        let info = item.info();
        let key = Key {
            uri: item.uri(), paths: paths.clone(), size, modified: item.modified(), usec: info.attribute_uint32("time::modified-usec"),
            nsec: info.attribute_uint32("time::modified-nsec"), bytes: item.size(),
        };
        self.request_plan(key, paths, size, plan, callback)
    }

    pub fn request_key(&self, key: Key, paths: Vec<String>, size: i32, callback: Notify) -> Option<Cancel> {
        self.request_plan(key, paths, size, None, callback)
    }

    /// `plan`: run a thumbnailer when none of `paths` decodes.
    pub fn request_plan(&self, key: Key, paths: Vec<String>, size: i32, plan: Option<Plan>, callback: Notify) -> Option<Cancel> {
        let cached = {
            let mut s = self.0.borrow_mut();
            if s.closed || (paths.is_empty() && plan.is_none()) {
                return None;
            }
            match s.cache.iter().position(|(k, _)| *k == key) {
                Some(index) => {
                    let entry = s.cache.remove(index).unwrap();
                    let texture = entry.1.clone();
                    s.cache.push_back(entry);
                    Some(texture)
                }
                None => None,
            }
        };
        if let Some(texture) = cached {
            callback(Some(texture));
            return None;
        }
        let id = {
            let mut s = self.0.borrow_mut();
            s.next_id += 1;
            let id = s.next_id;
            match s.pending.get_mut(&key) {
                Some(list) => list.push((id, callback)),
                None => {
                    s.pending.insert(key.clone(), vec![(id, callback)]);
                    s.queued.push_back((key.clone(), paths, size, plan));
                }
            }
            id
        };
        self.start_next();
        Some(Cancel { owner: Rc::downgrade(&self.0), key, id })
    }

    fn start_next(&self) {
        loop {
            let (key, mut paths, size, plan) = {
                let mut s = self.0.borrow_mut();
                if s.closed || s.running.len() >= RUNNING_LIMIT {
                    return;
                }
                let Some(next) = s.queued.pop_front() else { return };
                s.running.push(next.0.clone());
                next
            };
            let this = self.clone();
            let decoder = self.0.borrow().decoder.clone();
            glib::spawn_future_local(async move {
                let decoded = gtk::gio::spawn_blocking(move || {
                    // A thumbnail generated earlier (maybe after the folder was listed) comes first.
                    let have_generated = plan.as_ref().is_some_and(|p| {
                        crate::thumbnailers::is_valid(&p.cache_path, &p.job.uri, p.job.mtime)
                    });
                    if have_generated {
                        paths.insert(0, plan.as_ref().unwrap().cache_path.to_string_lossy().into_owned());
                    }
                    let pixbuf = match decoder {
                        Some(decoder) => decoder(&paths, size),
                        None => decode(&paths, size),
                    };
                    match plan {
                        Some(plan) if pixbuf.is_none() && !have_generated => SendDecoded(Decoded::Generate(plan)),
                        _ => SendDecoded(Decoded::Pixbuf(pixbuf)),
                    }
                }).await.ok().map(|d| d.0);
                match decoded {
                    Some(Decoded::Generate(plan)) => this.generate(key, size, plan),
                    Some(Decoded::Pixbuf(pixbuf)) => this.finish(key, pixbuf),
                    None => this.finish(key, None),
                }
            });
        }
    }

    /// Hand the key to the thumbnailer queue and free its decode slot.
    fn generate(&self, key: Key, size: i32, plan: Plan) {
        let generator = {
            let mut s = self.0.borrow_mut();
            s.running.retain(|k| *k != key);
            if s.closed {
                return;
            }
            if !s.pending.contains_key(&key) {
                drop(s);
                self.start_next();
                return;
            }
            s.generator.clone()
        };
        let Some(generator) = generator else { return self.finish(key, None) };
        let this = self.clone();
        let done_key = key.clone();
        let ticket = generator.request(plan.job, plan.thumbnailer, Box::new(move |outcome| {
            this.generated(done_key, size, outcome.path());
        }));
        match ticket {
            Some(ticket) => {
                self.0.borrow_mut().generating.insert(key, ticket);
                self.start_next();
            }
            None => self.finish(key, None),
        }
    }

    fn generated(&self, key: Key, size: i32, path: Option<PathBuf>) {
        {
            let mut s = self.0.borrow_mut();
            s.generating.remove(&key);
            if s.closed || !s.pending.contains_key(&key) {
                return;
            }
            if let Some(path) = &path {
                // Decode the new thumbnail before anything else that is waiting.
                s.queued.push_front((key.clone(), vec![path.to_string_lossy().into_owned()], size, None));
            }
        }
        match path {
            Some(_) => self.start_next(),
            None => self.finish(key, None),
        }
    }

    fn finish(&self, key: Key, pixbuf: Option<gdk_pixbuf::Pixbuf>) {
        let callbacks = {
            let mut s = self.0.borrow_mut();
            s.running.retain(|k| *k != key);
            let callbacks = s.pending.remove(&key).unwrap_or_default();
            if s.closed {
                return;
            }
            callbacks
        };
        #[allow(deprecated)]
        let texture = pixbuf.map(|p| gdk::Texture::for_pixbuf(&p));
        if let Some(texture) = &texture {
            let mut s = self.0.borrow_mut();
            s.cache.push_back((key, texture.clone()));
            while s.cache.len() > CACHE_LIMIT {
                s.cache.pop_front();
            }
        }
        self.start_next();
        for (_, notify) in callbacks {
            notify(texture.clone());
        }
    }

    pub fn set_decoder(&self, decoder: Option<Decoder>) {
        self.0.borrow_mut().decoder = decoder;
    }

    pub fn close(&self) {
        let mut s = self.0.borrow_mut();
        s.closed = true;
        s.pending.clear();
        s.queued.clear();
        s.cache.clear();
        s.generating.clear();
        if let Some(generator) = &s.generator {
            generator.close();
        }
    }

    pub fn closed(&self) -> bool {
        self.0.borrow().closed
    }
    pub fn cache_len(&self) -> usize {
        self.0.borrow().cache.len()
    }
    pub fn queued_len(&self) -> usize {
        self.0.borrow().queued.len()
    }
    pub fn pending_len(&self) -> usize {
        self.0.borrow().pending.len()
    }
    pub fn running_len(&self) -> usize {
        self.0.borrow().running.len()
    }
    /// Keys waiting for (or running) a thumbnailer.
    pub fn generating_len(&self) -> usize {
        self.0.borrow().generating.len()
    }
}
