//! `org.freedesktop.ScreenSaver` for applications (#124).
//!
//! Games, video players and browsers ask the desktop to stay awake with
//! `Inhibit(application, reason)` and end it with `UnInhibit(cookie)` (Steam
//! does when a game starts; SDL, Chromium, Firefox and mpv do too). While any
//! such request is held, Keep Awake holds a logind `idle` block inhibitor of
//! its own, the same kind tessel-power checks before dimming, locking,
//! turning displays off or suspending on idle (and tessel-brightness before
//! dimming). Unlike the manual Keep Awake switch it does not block `sleep`:
//! choosing Suspend still works while a game runs.
//!
//! Requests end with `UnInhibit`, or when the application that made them
//! leaves the bus (it quit or crashed). Exported at `/ScreenSaver` and
//! `/org/freedesktop/ScreenSaver`, as KDE does; the name is never taken from
//! another owner.

use crate::backend::{BusSource, InhibitArgs, InhibitorBackend};
use gio::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

pub const BUS_NAME: &str = "org.freedesktop.ScreenSaver";
pub const INTERFACE: &str = "org.freedesktop.ScreenSaver";
pub const OBJECT_PATHS: [&str; 2] = ["/ScreenSaver", "/org/freedesktop/ScreenSaver"];
/// The logind inhibitor held while any application inhibits.
pub const INHIBIT_ARGS: InhibitArgs =
    ("idle", "Keep Awake", "An application asked to keep the screen on", "block");
/// Requests one bus connection may hold, and in all.
pub const PER_CLIENT: usize = 64;
pub const TOTAL: usize = 512;
const MAX_TEXT: usize = 1024;

pub const INTROSPECTION: &str = r#"
<node><interface name="org.freedesktop.ScreenSaver">
  <method name="Inhibit">
    <arg name="application_name" type="s" direction="in"/>
    <arg name="reason_for_inhibit" type="s" direction="in"/>
    <arg name="cookie" type="u" direction="out"/>
  </method>
  <method name="UnInhibit"><arg name="cookie" type="u" direction="in"/></method>
  <method name="SimulateUserActivity"/>
  <method name="GetActive"><arg type="b" direction="out"/></method>
</interface></node>
"#;

/// One `Inhibit` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub sender: String,
    pub application: String,
    pub reason: String,
}

struct Inner {
    connection: gio::DBusConnection,
    backend: InhibitorBackend,
    requests: RefCell<BTreeMap<u32, Request>>,
    next: Cell<u32>,
    watches: RefCell<HashMap<String, Box<dyn FnOnce()>>>,
    registrations: RefCell<Vec<gio::RegistrationId>>,
    owner: RefCell<Option<gio::OwnerId>>,
    owned: Cell<bool>,
    closed: Cell<bool>,
}

/// The service; `start()` after the application registered, `close()` on shutdown.
#[derive(Clone)]
pub struct ScreenSaver(Rc<Inner>);

fn clip(text: String) -> String {
    if text.len() <= MAX_TEXT {
        return text;
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

impl ScreenSaver {
    /// `connection`: the session bus; `logind`: where logind is (the system bus).
    pub fn new(connection: &gio::DBusConnection, logind: BusSource) -> Self {
        Self(Rc::new(Inner {
            connection: connection.clone(),
            backend: InhibitorBackend::with_args(Rc::new(|| {}), logind, INHIBIT_ARGS),
            requests: RefCell::new(BTreeMap::new()),
            next: Cell::new(0),
            watches: RefCell::new(HashMap::new()),
            registrations: RefCell::new(Vec::new()),
            owner: RefCell::new(None),
            owned: Cell::new(false),
            closed: Cell::new(false),
        }))
    }

    pub fn backend(&self) -> &InhibitorBackend { &self.0.backend }
    /// The name is ours.
    pub fn owned(&self) -> bool { self.0.owned.get() }
    pub fn requests(&self) -> Vec<(u32, Request)> {
        self.0.requests.borrow().iter().map(|(k, v)| (*k, v.clone())).collect()
    }

    pub fn start(&self) -> Result<(), String> {
        if self.0.closed.get() || self.0.owner.borrow().is_some() {
            return Ok(());
        }
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).map_err(|e| e.to_string())?;
        let info = node.lookup_interface(INTERFACE).ok_or("no interface")?;
        for path in OBJECT_PATHS {
            let weak = Rc::downgrade(&self.0);
            let registration = self.0.connection.register_object(path, &info)
                .method_call(move |_, sender, _, _, method, parameters, invocation| match weak.upgrade() {
                    Some(inner) => ScreenSaver(inner).method_call(sender, method, &parameters, invocation),
                    None => invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", "Keep Awake is stopping."),
                })
                .build().map_err(|e| e.to_string())?;
            self.0.registrations.borrow_mut().push(registration);
        }
        self.0.backend.start();
        let (acquired, lost) = (Rc::downgrade(&self.0), Rc::downgrade(&self.0));
        // No replacement either way: another desktop's screen saver keeps its name.
        let owner = gio::bus_own_name_on_connection(&self.0.connection, BUS_NAME, gio::BusNameOwnerFlags::NONE,
            move |_, _| {
                if let Some(inner) = acquired.upgrade() {
                    inner.owned.set(true);
                }
            },
            move |_, _| {
                if let Some(inner) = lost.upgrade() {
                    inner.owned.set(false);
                }
            });
        self.0.owner.replace(Some(owner));
        Ok(())
    }

    fn method_call(&self, sender: Option<&str>, method: &str, parameters: &glib::Variant, invocation: gio::DBusMethodInvocation) {
        let sender = sender.unwrap_or_default().to_owned();
        match method {
            "Inhibit" => {
                let Some((application, reason)) = parameters.get::<(String, String)>() else {
                    return invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Expected (ss)");
                };
                match self.inhibit(&sender, application, reason) {
                    Ok(cookie) => invocation.return_value(Some(&(cookie,).to_variant())),
                    Err(error) => invocation.return_dbus_error("org.freedesktop.DBus.Error.LimitsExceeded", &error),
                }
            }
            "UnInhibit" => {
                let Some((cookie,)) = parameters.get::<(u32,)>() else {
                    return invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Expected (u)");
                };
                self.uninhibit(&sender, cookie);
                invocation.return_value(None);
            }
            "SimulateUserActivity" => invocation.return_value(None),
            "GetActive" => invocation.return_value(Some(&(false,).to_variant())),
            _ => invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
        }
    }

    /// `Inhibit`: a new cookie (never 0) for `sender`.
    pub fn inhibit(&self, sender: &str, application: String, reason: String) -> Result<u32, String> {
        if self.0.closed.get() {
            return Err("Keep Awake is stopping.".into());
        }
        {
            let requests = self.0.requests.borrow();
            if requests.len() >= TOTAL || requests.values().filter(|r| r.sender == sender).count() >= PER_CLIENT {
                return Err("Too many screen saver inhibitions.".into());
            }
        }
        let cookie = loop {
            let next = self.0.next.get().wrapping_add(1).max(1);
            self.0.next.set(next);
            if !self.0.requests.borrow().contains_key(&next) {
                break next;
            }
        };
        self.0.requests.borrow_mut().insert(cookie, Request { sender: sender.to_owned(), application: clip(application), reason: clip(reason) });
        self.watch(sender);
        self.update();
        Ok(cookie)
    }

    /// `UnInhibit`: only the connection that made a request ends it; unknown
    /// cookies are ignored, as KDE does.
    pub fn uninhibit(&self, sender: &str, cookie: u32) {
        let removed = {
            let mut requests = self.0.requests.borrow_mut();
            match requests.get(&cookie) {
                Some(request) if request.sender == sender => requests.remove(&cookie).is_some(),
                _ => false,
            }
        };
        if removed {
            self.unwatch_if_done(sender);
            self.update();
        }
    }

    /// Everything `sender` held ends (it left the bus).
    pub fn sender_left(&self, sender: &str) {
        let before = self.0.requests.borrow().len();
        self.0.requests.borrow_mut().retain(|_, request| request.sender != sender);
        self.unwatch_if_done(sender);
        if self.0.requests.borrow().len() != before {
            self.update();
        }
    }

    fn watch(&self, sender: &str) {
        if sender.is_empty() || self.0.watches.borrow().contains_key(sender) {
            return;
        }
        let weak: Weak<Inner> = Rc::downgrade(&self.0);
        let name = sender.to_owned();
        let id = gio::bus_watch_name_on_connection(&self.0.connection, sender, gio::BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, _| {
                if let Some(inner) = weak.upgrade() {
                    ScreenSaver(inner).sender_left(&name);
                }
            });
        self.0.watches.borrow_mut().insert(sender.to_owned(), Box::new(move || gio::bus_unwatch_name(id)));
    }

    fn unwatch_if_done(&self, sender: &str) {
        if self.0.requests.borrow().values().any(|r| r.sender == sender) {
            return;
        }
        let unwatch = self.0.watches.borrow_mut().remove(sender);
        if let Some(unwatch) = unwatch {
            unwatch();
        }
    }

    fn update(&self) {
        let wanted = !self.0.closed.get() && !self.0.requests.borrow().is_empty();
        if wanted != self.0.backend.requested() {
            self.0.backend.set_enabled(wanted);
        }
    }

    /// Release the name, the objects and the logind inhibitor (idempotent).
    pub fn close(&self) {
        if self.0.closed.replace(true) {
            return;
        }
        if let Some(owner) = self.0.owner.take() {
            gio::bus_unown_name(owner);
        }
        self.0.owned.set(false);
        for registration in self.0.registrations.take() {
            let _ = self.0.connection.unregister_object(registration);
        }
        for (_, unwatch) in self.0.watches.take() {
            unwatch();
        }
        self.0.requests.borrow_mut().clear();
        self.0.backend.close();
    }
}
