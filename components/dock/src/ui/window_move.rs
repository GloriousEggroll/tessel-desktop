//! "Move" in a window preview tile's menu: the compositor picks the window up
//! so it follows the pointer without a button held (the next click drops it).
//!
//! The dock knows windows by their foreign-toplevel ids; tessel-wc's control
//! socket knows them by its own integer ids. [`start_move`] bridges the two:
//! activate the window, wait until it reports `activated`, ask the socket for
//! `windows`, take the single `"active": true` entry, check its `app_id`, and
//! send `move-window <id>`.
//!
//! "Move to Workspace" in a running application's menu uses the same bridge
//! ([`start_request`] with [`WindowRequest::ToWorkspace`]) and then sends
//! [`workspace_command`]: `send-window <id> <workspace>` when the compositor
//! offers it (`"send_window_supported": true`), otherwise tiling's
//! `action send <workspace>`, which moves the (just verified) active window
//! while window tiling is on. Either way the desktop follows the window.
//!
//! "Move to Monitor" does the same with [`WindowRequest::ToOutput`] and
//! [`output_command`]: `send-window-output <id> <output>`, offered only when
//! the compositor reports `"send_output_supported": true`. It keeps the
//! window fullscreen or maximized and focuses it there. [`monitor_targets`]
//! names the monitors the menus list.
//!
//! Everything that talks to the socket or waits goes through [`WindowMover`]
//! ([`SocketMover`] in the dock, fakes in tests), so no test opens a real
//! control socket and nothing blocks the GTK main loop: the socket exchange
//! runs on a GIO worker thread.

use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::ui::preview::WindowActions;
use crate::wl::compositor_ctl::{self, CtlError, Reply};
use tessel_core::tr;

/// A request's answer.
pub type Done = Box<dyn FnOnce(Result<Reply, CtlError>)>;

/// The compositor side of Move (see the module documentation).
pub trait WindowMover {
    /// The cached `move_supported` answer; never blocks (false until known).
    fn supported(&self) -> bool;
    /// A preview opened: ask again if the last attempt got no answer.
    fn prepare(&self) {}
    /// Sends `command` and calls `done` on the main loop with the reply.
    fn request(&self, command: String, done: Done);
    /// Runs `callback` on the main loop after `delay`.
    fn later(&self, delay: Duration, callback: Box<dyn FnOnce()>);
    /// How long to wait for the window to become active.
    fn timing(&self) -> MoveTiming { MoveTiming::default() }
    /// The cached `send_output_supported` answer (Move to Monitor); never
    /// blocks (false until known).
    fn output_supported(&self) -> bool { false }
}

/// The activation wait: `attempts` checks `poll` apart (1.5 s by default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveTiming {
    pub poll: Duration,
    pub attempts: u32,
}

impl Default for MoveTiming {
    fn default() -> Self { Self { poll: Duration::from_millis(15), attempts: 100 } }
}

/// Why a Move did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveError {
    /// The window vanished, or activating it failed.
    Gone,
    /// It did not report `activated` in time.
    NotActivated,
    /// The compositor's active window is not that window (or none is).
    WrongWindow,
    /// The control socket failed or refused.
    Ctl(CtlError),
    /// The compositor offers no way to move a window to another workspace.
    NoWorkspaceMove,
    /// The compositor cannot move a window to another monitor.
    NoOutputMove,
}

/// What to do with the window once the compositor's id for it is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowRequest {
    /// Pick it up to follow the pointer (`move-window`).
    Move,
    /// Move it to the workspace of that name, and follow it there.
    ToWorkspace(String),
    /// Move it to the monitor of that connector name (`DP-1`), keeping it
    /// fullscreen or maximized.
    ToOutput(String),
}

/// The request that moves compositor window `id` to workspace `name`, given a
/// control-socket reply (its capability flags and tiling state); `None` when
/// this compositor cannot do it.
pub fn workspace_command(reply: &Reply, id: i64, name: &str) -> Option<String> {
    use serde_json::Value;
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    if reply.get("send_window_supported") == Some(&Value::Bool(true)) {
        return Some(format!("send-window {id} {name}")).filter(|command| command.len() <= 255);
    }
    // Tiling's action reads one word of at most 31 bytes, and only while
    // tiling is on.
    let one_word = name.len() <= 31 && !name.chars().any(char::is_whitespace);
    (reply.get("enabled") == Some(&Value::Bool(true)) && one_word).then(|| format!("action send {name}"))
}

/// The request that moves compositor window `id` to output `output` (a
/// connector name as in the `windows` reply's `output_name`); `None` when the
/// compositor lacks `send-window-output` or the name cannot be sent.
pub fn output_command(reply: &Reply, id: i64, output: &str) -> Option<String> {
    if !compositor_ctl::send_output_supported(reply) || output.is_empty()
        || output.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    Some(format!("send-window-output {id} {output}")).filter(|command| command.len() <= 255)
}

/// The monitors Move to Monitor offers for a window: every entry of
/// `monitors` (`(connector, label)` as the dock names them, label like
/// "DP-1 · Dell Inc. U2720Q") that the window is not on (`current`), as
/// `(connector, menu title)`. The title is the model or description alone,
/// with the connector added when two monitors read alike (or the connector
/// alone without one). Empty with fewer than two monitors.
pub fn monitor_targets(monitors: &[(String, String)], current: &[String]) -> Vec<(String, String)> {
    if monitors.len() < 2 {
        return Vec::new();
    }
    let detail = |(name, label): &(String, String)| -> String {
        label.strip_prefix(name.as_str()).and_then(|rest| rest.strip_prefix(" · ")).unwrap_or("").trim().to_owned()
    };
    let details: Vec<String> = monitors.iter().map(detail).collect();
    monitors.iter().zip(&details).filter(|((name, _), _)| !current.contains(name)).map(|((name, label), text)| {
        let alike = details.iter().filter(|other| *other == text).count() > 1;
        let title = if text.is_empty() {
            name.clone()
        } else if alike {
            label.clone()
        } else {
            text.clone()
        };
        (name.clone(), title)
    }).collect()
}

/// A compositor refusal, translated when it is one of tessel-wc's own texts.
pub fn refusal_text(english: &str) -> String {
    match english {
        "No such window." => tr!("This window is no longer available."),
        "No such output." => tr!("That monitor is no longer connected."),
        "This window cannot be moved." => tr!("This window cannot be moved."),
        "Another window operation is in progress." => tr!("Another window operation is in progress."),
        "The session is locked." => tr!("The session is locked."),
        other => other.to_owned(),
    }
}

/// The message shown for a failed Move.
pub fn error_text(error: &MoveError) -> String {
    match error {
        MoveError::Gone => tr!("This window is no longer available."),
        MoveError::NotActivated => tr!("The window did not become active in time."),
        MoveError::WrongWindow => tr!("Another window became active before the move could start."),
        MoveError::Ctl(CtlError::Unavailable) => tr!("Moving windows is unavailable in this session."),
        MoveError::Ctl(CtlError::NoReply) => tr!("The compositor did not respond."),
        MoveError::Ctl(CtlError::Unsupported) => tr!("This compositor cannot move windows."),
        MoveError::Ctl(CtlError::Refused(text)) => refusal_text(text),
        MoveError::NoWorkspaceMove => tr!("This compositor cannot move windows to another workspace."),
        MoveError::NoOutputMove => tr!("This compositor cannot move windows to another monitor."),
    }
}

struct Sequence {
    window_id: String,
    request: WindowRequest,
    app_id: String,
    actions: Rc<dyn WindowActions>,
    mover: Rc<dyn WindowMover>,
    timing: MoveTiming,
    done: RefCell<Option<Box<dyn FnOnce(Result<(), MoveError>)>>>,
}

impl Sequence {
    fn finish(&self, result: Result<(), MoveError>) {
        if let Some(done) = self.done.borrow_mut().take() {
            done(result);
        }
    }
}

/// Runs the Move sequence for `window_id`; `done` gets the outcome once.
/// The caller has already closed the menu and the preview.
pub fn start_move(window_id: &str, actions: Rc<dyn WindowActions>, mover: Rc<dyn WindowMover>,
                  done: Box<dyn FnOnce(Result<(), MoveError>)>) {
    start_request(window_id, WindowRequest::Move, actions, mover, done)
}

/// Runs `request` for `window_id` through the same activate-and-identify
/// sequence as [`start_move`]; `done` gets the outcome once.
pub fn start_request(window_id: &str, request: WindowRequest, actions: Rc<dyn WindowActions>, mover: Rc<dyn WindowMover>,
                     done: Box<dyn FnOnce(Result<(), MoveError>)>) {
    let Some(window) = actions.window(window_id) else { return done(Err(MoveError::Gone)) };
    // Activation also unminimizes.
    if !actions.activate(window_id) {
        return done(Err(MoveError::Gone));
    }
    let timing = mover.timing();
    let sequence = Rc::new(Sequence {
        window_id: window_id.to_owned(), request, app_id: window.app_id, actions, mover, timing, done: RefCell::new(Some(done)),
    });
    poll(sequence, 0);
}

fn poll(sequence: Rc<Sequence>, attempt: u32) {
    match sequence.actions.window(&sequence.window_id) {
        None => sequence.finish(Err(MoveError::Gone)),
        Some(window) if window.activated && !window.minimized => query(sequence),
        Some(_) if attempt >= sequence.timing.attempts => sequence.finish(Err(MoveError::NotActivated)),
        Some(_) => {
            let (mover, delay) = (sequence.mover.clone(), sequence.timing.poll);
            mover.later(delay, Box::new(move || poll(sequence, attempt + 1)));
        }
    }
}

fn query(sequence: Rc<Sequence>) {
    let mover = sequence.mover.clone();
    mover.request("windows".into(), Box::new(move |reply| {
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => return sequence.finish(Err(MoveError::Ctl(error))),
        };
        match compositor_ctl::active_window(&reply) {
            Some((id, app_id)) if app_id == sequence.app_id => {
                let command = match &sequence.request {
                    WindowRequest::Move => format!("move-window {id}"),
                    WindowRequest::ToWorkspace(name) => match workspace_command(&reply, id, name) {
                        Some(command) => command,
                        None => return sequence.finish(Err(MoveError::NoWorkspaceMove)),
                    },
                    WindowRequest::ToOutput(output) => match output_command(&reply, id, output) {
                        Some(command) => command,
                        None => return sequence.finish(Err(MoveError::NoOutputMove)),
                    },
                };
                let mover = sequence.mover.clone();
                mover.request(command, Box::new(move |reply| {
                    sequence.finish(reply.map(|_| ()).map_err(MoveError::Ctl));
                }));
            }
            _ => sequence.finish(Err(MoveError::WrongWindow)),
        }
    }));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    Unknown,
    Pending,
    Known(bool),
    /// No answer (no socket yet, timeout): ask again on the next preview.
    Failed,
}

/// The dock's [`WindowMover`]: the real control socket on a worker thread,
/// `move_supported` cached per window-backend connection.
pub struct SocketMover {
    probe: Cell<Probe>,
    /// `send_output_supported` of the same answer as `probe`.
    output_move: Cell<bool>,
    generation: Cell<u64>,
    session: Cell<Option<u64>>,
    this: Weak<SocketMover>,
}

impl SocketMover {
    pub fn new() -> Rc<Self> {
        Rc::new_cyclic(|this| SocketMover {
            probe: Cell::new(Probe::Unknown), output_move: Cell::new(false), generation: Cell::new(0), session: Cell::new(None), this: this.clone(),
        })
    }

    /// The window backend's connection: `Some(session)` while it is ready.
    /// A new connection (the compositor restarted or reconnected) asks again.
    pub fn connection(&self, session: Option<u64>) {
        if self.session.replace(session) == session {
            return;
        }
        match session {
            Some(_) => self.ask(),
            None => {
                self.generation.set(self.generation.get() + 1);
                self.probe.set(Probe::Unknown);
                self.output_move.set(false);
            }
        }
    }

    fn ask(&self) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.probe.set(Probe::Pending);
        let this = self.this.clone();
        self.request("status".into(), Box::new(move |reply| {
            let Some(this) = this.upgrade() else { return };
            if this.generation.get() != generation {
                return;
            }
            this.output_move.set(reply.as_ref().is_ok_and(compositor_ctl::send_output_supported));
            this.probe.set(match reply {
                Ok(reply) => Probe::Known(compositor_ctl::move_supported(&reply)),
                Err(CtlError::Unavailable | CtlError::NoReply) => Probe::Failed,
                Err(_) => Probe::Known(false),
            });
        }));
    }
}

impl WindowMover for SocketMover {
    fn supported(&self) -> bool { self.probe.get() == Probe::Known(true) }

    fn output_supported(&self) -> bool { self.supported() && self.output_move.get() }

    fn prepare(&self) {
        if matches!(self.probe.get(), Probe::Unknown | Probe::Failed) && self.session.get().is_some() {
            self.ask();
        }
    }

    fn request(&self, command: String, done: Done) {
        glib::spawn_future_local(async move {
            let reply = gio::spawn_blocking(move || compositor_ctl::request(&command)).await;
            done(reply.unwrap_or(Err(CtlError::NoReply)));
        });
    }

    fn later(&self, delay: Duration, callback: Box<dyn FnOnce()>) {
        glib::timeout_add_local_once(delay, callback);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wl::Window;
    use indexmap::IndexMap;
    use std::collections::VecDeque;

    /// Windows whose activation takes effect after `delay` polls.
    #[derive(Default)]
    struct FakeWindows {
        windows: RefCell<IndexMap<String, Window>>,
        /// Polls until an activated window reports `activated` (None = never).
        delay: Cell<Option<u32>>,
        pending: RefCell<Option<(String, u32)>>,
        calls: RefCell<Vec<String>>,
    }

    impl FakeWindows {
        fn with(windows: &[(&str, &str, bool)]) -> Rc<Self> {
            let fake = Rc::new(FakeWindows::default());
            for (id, app, active) in windows {
                let mut window = Window::new(id, app, id);
                window.activated = *active;
                fake.windows.borrow_mut().insert(id.to_string(), window);
            }
            fake.delay.set(Some(0));
            fake
        }
    }

    impl WindowActions for FakeWindows {
        fn window(&self, id: &str) -> Option<Window> {
            let mut pending = self.pending.borrow_mut();
            if let Some((target, left)) = pending.as_mut() {
                if *left == 0 {
                    for (key, window) in self.windows.borrow_mut().iter_mut() {
                        window.activated = key == target;
                        if key == target {
                            window.minimized = false;
                        }
                    }
                    *pending = None;
                } else {
                    *left -= 1;
                }
            }
            drop(pending);
            self.windows.borrow().get(id).cloned()
        }
        fn activate(&self, id: &str) -> bool {
            self.calls.borrow_mut().push(format!("activate {id}"));
            if !self.windows.borrow().contains_key(id) {
                return false;
            }
            if let Some(delay) = self.delay.get() {
                *self.pending.borrow_mut() = Some((id.to_owned(), delay));
            }
            true
        }
        fn minimize(&self, _id: &str) -> bool { true }
        fn unminimize(&self, _id: &str) -> bool { true }
        fn close_window(&self, _id: &str) -> bool { true }
    }

    /// A scripted socket and a virtual clock (callbacks run when `run` drains them).
    #[derive(Default)]
    struct FakeMover {
        supported: Cell<bool>,
        replies: RefCell<VecDeque<Result<Reply, CtlError>>>,
        commands: RefCell<Vec<String>>,
        queue: RefCell<VecDeque<Box<dyn FnOnce()>>>,
        waited: Cell<Duration>,
    }

    impl WindowMover for FakeMover {
        fn supported(&self) -> bool { self.supported.get() }
        fn request(&self, command: String, done: Done) {
            self.commands.borrow_mut().push(command);
            let reply = self.replies.borrow_mut().pop_front().unwrap_or(Err(CtlError::NoReply));
            self.queue.borrow_mut().push_back(Box::new(move || done(reply)));
        }
        fn later(&self, delay: Duration, callback: Box<dyn FnOnce()>) {
            self.waited.set(self.waited.get() + delay);
            self.queue.borrow_mut().push_back(callback);
        }
    }

    impl FakeMover {
        fn run(&self) {
            loop {
                let next = self.queue.borrow_mut().pop_front();
                match next {
                    Some(callback) => callback(),
                    None => break,
                }
            }
        }
    }

    fn reply(text: &str) -> Result<Reply, CtlError> { compositor_ctl::parse_reply(text.as_bytes()) }

    fn windows_reply(active_id: i64, app_id: &str) -> Result<Reply, CtlError> {
        reply(&format!(r#"{{"version":1,"ready":true,"error":"","move_supported":true,"windows":[
            {{"id":2,"active":false,"app_id":"files","title":"Downloads","minimized":false,"fullscreen":false,"output_name":"DP-1"}},
            {{"id":{active_id},"active":true,"app_id":"{app_id}","title":"Mail","minimized":false,"fullscreen":false,"output_name":"DP-1"}}]}}"#))
    }

    fn ok() -> Result<Reply, CtlError> { reply(r#"{"version":1,"ready":true,"error":"","move_supported":true}"#) }

    fn run(window: &str, actions: &Rc<FakeWindows>, mover: &Rc<FakeMover>) -> Option<Result<(), MoveError>> {
        let outcome = Rc::new(RefCell::new(None));
        let sink = outcome.clone();
        start_move(window, actions.clone(), mover.clone(), Box::new(move |result| *sink.borrow_mut() = Some(result)));
        mover.run();
        outcome.take()
    }

    #[test]
    fn move_activates_waits_and_sends_the_compositor_id() {
        let actions = FakeWindows::with(&[("1:a", "browser", false), ("1:b", "files", true)]);
        actions.delay.set(Some(3));
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply(7, "browser"), ok()]);
        assert_eq!(run("1:a", &actions, &mover), Some(Ok(())));
        assert_eq!(*actions.calls.borrow(), ["activate 1:a"]);
        assert_eq!(*mover.commands.borrow(), ["windows", "move-window 7"]);
        assert_eq!(mover.waited.get(), Duration::from_millis(45), "three polls before it reported activated");
    }

    #[test]
    fn an_already_active_window_needs_no_wait() {
        let actions = FakeWindows::with(&[("1:a", "browser", true)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply(4, "browser"), ok()]);
        assert_eq!(run("1:a", &actions, &mover), Some(Ok(())));
        assert_eq!(mover.waited.get(), Duration::ZERO);
    }

    #[test]
    fn activation_timeout_stops_before_asking_the_socket() {
        let actions = FakeWindows::with(&[("1:a", "browser", false)]);
        actions.delay.set(None);
        let mover = Rc::new(FakeMover::default());
        assert_eq!(run("1:a", &actions, &mover), Some(Err(MoveError::NotActivated)));
        assert!(mover.commands.borrow().is_empty());
        assert_eq!(mover.waited.get(), Duration::from_millis(1500), "gives up after about 1.5 s");
    }

    #[test]
    fn a_different_active_app_is_never_moved() {
        let actions = FakeWindows::with(&[("1:a", "browser", false)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(windows_reply(9, "terminal"));
        assert_eq!(run("1:a", &actions, &mover), Some(Err(MoveError::WrongWindow)));
        assert_eq!(*mover.commands.borrow(), ["windows"]);
        // No active entry at all.
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(reply(r#"{"version":1,"ready":true,"error":"","windows":[]}"#));
        assert_eq!(run("1:a", &actions, &mover), Some(Err(MoveError::WrongWindow)));
    }

    #[test]
    fn compositor_refusals_and_socket_failures_are_reported() {
        let actions = FakeWindows::with(&[("1:a", "browser", false)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply(7, "browser"), reply(r#"{"version":1,"ready":true,"error":"The session is locked."}"#)]);
        let refused = run("1:a", &actions, &mover);
        assert_eq!(refused, Some(Err(MoveError::Ctl(CtlError::Refused("The session is locked.".into())))));
        assert_eq!(*mover.commands.borrow(), ["windows", "move-window 7"]);
        // No socket.
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(Err(CtlError::Unavailable));
        assert_eq!(run("1:a", &actions, &mover), Some(Err(MoveError::Ctl(CtlError::Unavailable))));
        // Silence.
        let mover = Rc::new(FakeMover::default());
        assert_eq!(run("1:a", &actions, &mover), Some(Err(MoveError::Ctl(CtlError::NoReply))));
    }

    #[test]
    fn a_vanished_window_is_not_activated_or_moved() {
        let actions = FakeWindows::with(&[("1:a", "browser", false)]);
        let mover = Rc::new(FakeMover::default());
        assert_eq!(run("1:gone", &actions, &mover), Some(Err(MoveError::Gone)));
        assert!(actions.calls.borrow().is_empty());
        assert!(mover.commands.borrow().is_empty());
        // It closes while the dock waits for it.
        actions.delay.set(None);
        let outcome = Rc::new(RefCell::new(None));
        let sink = outcome.clone();
        start_move("1:a", actions.clone(), mover.clone(), Box::new(move |result| *sink.borrow_mut() = Some(result)));
        actions.windows.borrow_mut().clear();
        mover.run();
        assert_eq!(outcome.take(), Some(Err(MoveError::Gone)));
    }

    #[test]
    fn errors_have_translated_texts_and_unknown_refusals_pass_through() {
        assert_eq!(refusal_text("No such window."), "This window is no longer available.");
        for known in ["This window cannot be moved.", "Another window operation is in progress.", "The session is locked."] {
            assert_eq!(refusal_text(known), known);
        }
        assert_eq!(refusal_text("Something new."), "Something new.");
        assert_eq!(error_text(&MoveError::Ctl(CtlError::Refused("Something new.".into()))), "Something new.");
        assert_eq!(error_text(&MoveError::Ctl(CtlError::Unavailable)), "Moving windows is unavailable in this session.");
        assert_eq!(error_text(&MoveError::NotActivated), "The window did not become active in time.");
        assert_eq!(error_text(&MoveError::WrongWindow), "Another window became active before the move could start.");
    }

    fn run_request(window: &str, request: WindowRequest, actions: &Rc<FakeWindows>, mover: &Rc<FakeMover>) -> Option<Result<(), MoveError>> {
        let outcome = Rc::new(RefCell::new(None));
        let sink = outcome.clone();
        start_request(window, request, actions.clone(), mover.clone(), Box::new(move |result| *sink.borrow_mut() = Some(result)));
        mover.run();
        outcome.take()
    }

    fn windows_reply_with(flags: &str, active_id: i64, app_id: &str) -> Result<Reply, CtlError> {
        reply(&format!(r#"{{"version":1,"ready":true,"error":"",{flags}"move_supported":true,"windows":[
            {{"id":{active_id},"active":true,"app_id":"{app_id}","title":"Library","minimized":false,"fullscreen":false,"output_name":"DP-1"}}]}}"#))
    }

    #[test]
    fn move_to_workspace_uses_send_window_when_the_compositor_offers_it() {
        let actions = FakeWindows::with(&[("1:a", "steam", false), ("1:b", "files", true)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply_with(r#""send_window_supported":true,"enabled":false,"#, 12, "steam"), ok()]);
        assert_eq!(run_request("1:a", WindowRequest::ToWorkspace("3".into()), &actions, &mover), Some(Ok(())));
        assert_eq!(*actions.calls.borrow(), ["activate 1:a"]);
        assert_eq!(*mover.commands.borrow(), ["windows", "send-window 12 3"]);
    }

    #[test]
    fn move_to_workspace_falls_back_to_the_tiling_action_while_tiling_is_on() {
        let actions = FakeWindows::with(&[("1:a", "steam", false)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply_with(r#""enabled":true,"#, 12, "steam"), ok()]);
        assert_eq!(run_request("1:a", WindowRequest::ToWorkspace("2".into()), &actions, &mover), Some(Ok(())));
        assert_eq!(*mover.commands.borrow(), ["windows", "action send 2"]);
        // Tiling off and no send-window: nothing is sent, the user is told.
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(windows_reply_with(r#""enabled":false,"#, 12, "steam"));
        assert_eq!(run_request("1:a", WindowRequest::ToWorkspace("2".into()), &actions, &mover), Some(Err(MoveError::NoWorkspaceMove)));
        assert_eq!(*mover.commands.borrow(), ["windows"]);
        assert_eq!(error_text(&MoveError::NoWorkspaceMove), "This compositor cannot move windows to another workspace.");
        // Another app became active: never moved.
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(windows_reply_with(r#""send_window_supported":true,"#, 4, "terminal"));
        assert_eq!(run_request("1:a", WindowRequest::ToWorkspace("2".into()), &actions, &mover), Some(Err(MoveError::WrongWindow)));
    }

    #[test]
    fn workspace_commands_quote_nothing_and_respect_the_action_limits() {
        let send = reply(r#"{"version":1,"ready":true,"error":"","send_window_supported":true}"#).unwrap();
        assert_eq!(workspace_command(&send, 5, "Work stuff").as_deref(), Some("send-window 5 Work stuff"));
        assert_eq!(workspace_command(&send, 5, ""), None);
        assert_eq!(workspace_command(&send, 5, "a\nb"), None);
        let tiling = reply(r#"{"version":1,"ready":true,"error":"","enabled":true}"#).unwrap();
        assert_eq!(workspace_command(&tiling, 5, "4").as_deref(), Some("action send 4"));
        assert_eq!(workspace_command(&tiling, 5, "Work stuff"), None, "the action reads one word");
        assert_eq!(workspace_command(&tiling, 5, &"x".repeat(32)), None);
        let neither = reply(r#"{"version":1,"ready":true,"error":"","enabled":false}"#).unwrap();
        assert_eq!(workspace_command(&neither, 5, "4"), None);
    }

    #[test]
    fn move_to_monitor_sends_the_window_and_the_connector() {
        let actions = FakeWindows::with(&[("1:a", "steam", false), ("1:b", "files", true)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply_with(r#""send_output_supported":true,"send_window_supported":true,"#, 12, "steam"), ok()]);
        assert_eq!(run_request("1:a", WindowRequest::ToOutput("HDMI-A-1".into()), &actions, &mover), Some(Ok(())));
        assert_eq!(*actions.calls.borrow(), ["activate 1:a"], "the same verified bridge as Move to Workspace");
        assert_eq!(*mover.commands.borrow(), ["windows", "send-window-output 12 HDMI-A-1"]);
        // Another app became active: never moved.
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(windows_reply_with(r#""send_output_supported":true,"#, 4, "terminal"));
        assert_eq!(run_request("1:a", WindowRequest::ToOutput("HDMI-A-1".into()), &actions, &mover), Some(Err(MoveError::WrongWindow)));
        assert_eq!(*mover.commands.borrow(), ["windows"]);
    }

    #[test]
    fn move_to_monitor_without_the_command_sends_nothing_and_says_so() {
        let actions = FakeWindows::with(&[("1:a", "steam", false)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().push_back(windows_reply_with(r#""send_window_supported":true,"enabled":true,"#, 12, "steam"));
        assert_eq!(run_request("1:a", WindowRequest::ToOutput("DP-2".into()), &actions, &mover), Some(Err(MoveError::NoOutputMove)));
        assert_eq!(*mover.commands.borrow(), ["windows"], "no tiling fallback for monitors");
        assert_eq!(error_text(&MoveError::NoOutputMove), "This compositor cannot move windows to another monitor.");
    }

    #[test]
    fn move_to_monitor_refusals_are_shown_in_words() {
        let actions = FakeWindows::with(&[("1:a", "steam", false)]);
        let mover = Rc::new(FakeMover::default());
        mover.replies.borrow_mut().extend([windows_reply_with(r#""send_output_supported":true,"#, 12, "steam"),
            reply(r#"{"version":1,"ready":true,"error":"No such output.","send_output_supported":true}"#)]);
        let outcome = run_request("1:a", WindowRequest::ToOutput("DP-9".into()), &actions, &mover);
        assert_eq!(outcome, Some(Err(MoveError::Ctl(CtlError::Refused("No such output.".into())))));
        assert_eq!(*mover.commands.borrow(), ["windows", "send-window-output 12 DP-9"]);
        assert_eq!(error_text(&outcome.unwrap().unwrap_err()), "That monitor is no longer connected.");
        assert_eq!(refusal_text("No such window."), "This window is no longer available.");
    }

    #[test]
    fn output_commands_need_the_capability_and_a_plain_connector() {
        let send = reply(r#"{"version":1,"ready":true,"error":"","send_output_supported":true}"#).unwrap();
        assert_eq!(output_command(&send, 5, "DP-1").as_deref(), Some("send-window-output 5 DP-1"));
        assert_eq!(output_command(&send, 5, ""), None);
        assert_eq!(output_command(&send, 5, "DP 1"), None);
        assert_eq!(output_command(&send, 5, "DP-1\n"), None);
        assert_eq!(output_command(&send, 5, &"x".repeat(300)), None);
        let without = reply(r#"{"version":1,"ready":true,"error":"","send_window_supported":true,"enabled":true}"#).unwrap();
        assert_eq!(output_command(&without, 5, "DP-1"), None);
    }

    fn monitors(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(name, label)| (name.to_string(), label.to_string())).collect()
    }

    #[test]
    fn monitor_targets_list_the_other_monitors_by_name() {
        let two = monitors(&[("DP-1", "DP-1 · Dell Inc. U2720Q"), ("HDMI-A-1", "HDMI-A-1 · LG Electronics OLED42C2")]);
        assert_eq!(monitor_targets(&two, &["DP-1".into()]), [("HDMI-A-1".to_owned(), "LG Electronics OLED42C2".to_owned())]);
        assert_eq!(monitor_targets(&two, &[]).len(), 2, "a window on no known monitor may go to either");
        assert!(monitor_targets(&two, &["DP-1".into(), "HDMI-A-1".into()]).is_empty(), "nowhere else to go");
        // One monitor: no entry at all.
        assert!(monitor_targets(&two[..1], &[]).is_empty());
        assert!(monitor_targets(&[], &[]).is_empty());
        // Two alike: the connector tells them apart; no description: the connector.
        let alike = monitors(&[("DP-1", "DP-1 · Dell Inc. U2720Q"), ("DP-2", "DP-2 · Dell Inc. U2720Q"), ("HDMI-A-1", "HDMI-A-1")]);
        assert_eq!(monitor_targets(&alike, &["HDMI-A-1".into()]),
                   [("DP-1".to_owned(), "DP-1 · Dell Inc. U2720Q".to_owned()), ("DP-2".to_owned(), "DP-2 · Dell Inc. U2720Q".to_owned())]);
        assert_eq!(monitor_targets(&alike, &["DP-1".into()]),
                   [("DP-2".to_owned(), "DP-2 · Dell Inc. U2720Q".to_owned()), ("HDMI-A-1".to_owned(), "HDMI-A-1".to_owned())]);
    }

    #[test]
    fn socket_mover_starts_unsupported_and_forgets_on_disconnect() {
        let mover = SocketMover::new();
        assert!(!mover.supported());
        // Known answers are per connection.
        mover.probe.set(Probe::Known(true));
        mover.session.set(Some(1));
        assert!(mover.supported());
        mover.connection(Some(1));
        assert!(mover.supported(), "the same connection keeps its answer");
        assert!(!mover.output_supported(), "Move to Monitor needs its own flag");
        mover.output_move.set(true);
        assert!(mover.output_supported());
        mover.connection(None);
        assert!(!mover.supported());
        assert!(!mover.output_supported());
        assert_eq!(mover.probe.get(), Probe::Unknown);
        // Without a connection a preview does not ask.
        mover.prepare();
        assert_eq!(mover.probe.get(), Probe::Unknown);
    }
}
