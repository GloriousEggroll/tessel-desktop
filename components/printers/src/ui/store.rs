//! The UI's view of the print system: a [`Monitor`] polled on a worker
//! thread while the view is visible (every 2 s while jobs are active, 5 s
//! otherwise), plus backend operations run off the main loop. Results that
//! arrive after [`Store::close`] are dropped.

use crate::backend::{Job, PrintBackend, PrintError, WhichJobs};
use crate::monitor::{Monitor, Snapshot};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Poll interval while jobs are active / otherwise.
pub const ACTIVE_INTERVAL: Duration = Duration::from_secs(2);
pub const IDLE_INTERVAL: Duration = Duration::from_secs(5);

/// Run `work` on a worker thread and `done` on the GTK main loop
/// (`None` when the worker panicked).
pub fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(Option<T>) + 'static) {
    let handle = gio::spawn_blocking(work);
    glib::spawn_future_local(async move {
        done(handle.await.ok());
    });
}

type Listener = Rc<dyn Fn()>;

struct Inner {
    backend: Arc<dyn PrintBackend>,
    monitor: Arc<Mutex<Monitor>>,
    snapshot: RefCell<Snapshot>,
    loaded: Cell<bool>,
    completed: RefCell<Vec<Job>>,
    want_completed: Cell<bool>,
    in_flight: Cell<bool>,
    again: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    active: Cell<bool>,
    closed: Cell<bool>,
    busy: Cell<u32>,
    polls: Cell<u64>,
    changed: RefCell<Vec<Listener>>,
    busy_changed: RefCell<Vec<Listener>>,
}

#[derive(Clone)]
pub struct Store(Rc<Inner>);

impl Store {
    pub fn new(backend: Arc<dyn PrintBackend>) -> Self {
        let monitor = Arc::new(Mutex::new(Monitor::new(backend.clone())));
        Self(Rc::new(Inner {
            backend, monitor, snapshot: RefCell::default(), loaded: Cell::new(false), completed: RefCell::default(),
            want_completed: Cell::new(false), in_flight: Cell::new(false), again: Cell::new(false),
            timer: RefCell::new(None), active: Cell::new(false), closed: Cell::new(false), busy: Cell::new(0),
            polls: Cell::new(0), changed: RefCell::default(), busy_changed: RefCell::default(),
        }))
    }

    fn weak(&self) -> Weak<Inner> { Rc::downgrade(&self.0) }

    pub fn backend(&self) -> Arc<dyn PrintBackend> { self.0.backend.clone() }
    pub fn snapshot(&self) -> Snapshot { self.0.snapshot.borrow().clone() }
    /// The first poll has answered.
    pub fn loaded(&self) -> bool { self.0.loaded.get() }
    pub fn completed_jobs(&self) -> Vec<Job> { self.0.completed.borrow().clone() }
    pub fn busy(&self) -> bool { self.0.busy.get() > 0 }
    pub fn closed(&self) -> bool { self.0.closed.get() }
    /// Polling enabled (the view is visible).
    pub fn active(&self) -> bool { self.0.active.get() }
    /// Number of polls started (tests).
    pub fn polls(&self) -> u64 { self.0.polls.get() }
    /// A poll is scheduled or running.
    pub fn polling(&self) -> bool { self.0.timer.borrow().is_some() || self.0.in_flight.get() }

    pub fn connect_changed(&self, listener: impl Fn() + 'static) { self.0.changed.borrow_mut().push(Rc::new(listener)); }
    pub fn connect_busy(&self, listener: impl Fn() + 'static) { self.0.busy_changed.borrow_mut().push(Rc::new(listener)); }

    fn emit(list: &RefCell<Vec<Listener>>) {
        let listeners: Vec<Listener> = list.borrow().clone();
        for listener in listeners {
            listener();
        }
    }

    /// Also fetch finished jobs on every poll (the "Completed" queue view).
    pub fn set_want_completed(&self, want: bool) {
        if self.0.want_completed.replace(want) != want && want {
            self.refresh();
        }
    }

    /// Start (immediately polling) or stop polling.
    pub fn set_active(&self, active: bool) {
        if self.0.closed.get() {
            return;
        }
        if active {
            if !self.0.active.replace(true) {
                self.refresh();
            }
        } else {
            self.0.active.set(false);
            self.cancel_timer();
        }
    }

    fn cancel_timer(&self) {
        if let Some(id) = self.0.timer.take() {
            id.remove();
        }
    }

    /// Poll now (coalesced with a poll already running).
    pub fn refresh(&self) {
        if self.0.closed.get() {
            return;
        }
        if self.0.in_flight.get() {
            self.0.again.set(true);
            return;
        }
        self.cancel_timer();
        self.0.in_flight.set(true);
        self.0.polls.set(self.0.polls.get() + 1);
        let monitor = self.0.monitor.clone();
        let backend = self.0.backend.clone();
        let want_completed = self.0.want_completed.get();
        let weak = self.weak();
        spawn(move || {
            let (snapshot, _events) = monitor.lock().unwrap_or_else(|e| e.into_inner()).poll();
            let completed = (want_completed && snapshot.available).then(|| backend.jobs(WhichJobs::Completed, false).ok()).flatten();
            (snapshot, completed)
        }, move |result| {
            let Some(inner) = weak.upgrade() else { return };
            let store = Store(inner);
            store.0.in_flight.set(false);
            if store.0.closed.get() {
                return;
            }
            if let Some((snapshot, completed)) = result {
                if let Some(mut completed) = completed {
                    // Newest first.
                    completed.sort_by(|a, b| b.completed.unwrap_or(b.created).cmp(&a.completed.unwrap_or(a.created)).then(b.id.cmp(&a.id)));
                    store.0.completed.replace(completed);
                }
                store.0.snapshot.replace(snapshot);
                store.0.loaded.set(true);
                Self::emit(&store.0.changed);
            }
            if store.0.again.replace(false) {
                store.refresh();
            } else {
                store.schedule();
            }
        });
    }

    fn schedule(&self) {
        self.cancel_timer();
        if !self.0.active.get() || self.0.closed.get() {
            return;
        }
        let interval = if self.0.snapshot.borrow().active_jobs.is_empty() { IDLE_INTERVAL } else { ACTIVE_INTERVAL };
        let weak = self.weak();
        let id = glib::timeout_add_local_once(interval, move || {
            let Some(inner) = weak.upgrade() else { return };
            // The source is gone once it ran: forget its id without removing it.
            drop(inner.timer.take());
            Store(inner).refresh();
        });
        self.0.timer.replace(Some(id));
    }

    /// Run a backend call on a worker; `done` runs on the main loop unless the
    /// store was closed meanwhile; a refresh follows when `refresh` is set.
    pub fn call<T: Send + 'static>(&self, refresh: bool, work: impl FnOnce(&dyn PrintBackend) -> Result<T, PrintError> + Send + 'static,
                                   done: impl FnOnce(Result<T, PrintError>) + 'static) {
        if self.0.closed.get() {
            return;
        }
        self.0.busy.set(self.0.busy.get() + 1);
        Self::emit(&self.0.busy_changed);
        let backend = self.0.backend.clone();
        let weak = self.weak();
        spawn(move || work(backend.as_ref()), move |result| {
            let Some(inner) = weak.upgrade() else { return };
            let store = Store(inner);
            store.0.busy.set(store.0.busy.get().saturating_sub(1));
            if store.0.closed.get() {
                return;
            }
            Self::emit(&store.0.busy_changed);
            done(result.unwrap_or_else(|| Err(PrintError::Other("internal error".into()))));
            if refresh {
                store.refresh();
            }
        });
    }

    /// Stop for good: no more polls, results and callbacks are dropped.
    pub fn close(&self) {
        if self.0.closed.replace(true) {
            return;
        }
        self.0.active.set(false);
        self.cancel_timer();
        self.0.changed.borrow_mut().clear();
        self.0.busy_changed.borrow_mut().clear();
    }
}
