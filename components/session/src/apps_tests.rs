//! Session save/restore (issue #50) with a fake window helper, fake launches and
//! files in a scratch directory: no compositor, no systemd, no real home.

use super::*;
use crate::windows::{Changed, ErrorFn};
use std::time::Duration;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tessel-session-apps-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn window(id: &str, app_id: &str, outputs: &[&str]) -> Window {
    Window { outputs: outputs.iter().map(|s| s.to_string()).collect(), ..Window::new(id, app_id, "title") }
}

fn catalog() -> Vec<App> {
    vec![
        App { executable: "gnome-text-editor".into(), command: "gnome-text-editor".into(), ..App::new("org.gnome.TextEditor.desktop") },
        App { wm_class: "firefox".into(), executable: "firefox".into(), command: "firefox".into(), ..App::new("org.mozilla.firefox.desktop") },
        App { executable: "foot".into(), command: "foot".into(), ..App::new("foot.desktop") },
        App { executable: "flatpak".into(), command: "/usr/bin/flatpak run com.discordapp.Discord".into(), ..App::new("com.discordapp.Discord.desktop") },
        App { executable: "tessel-files".into(), command: "tessel-files".into(), ..App::new("org.tessel.Files.desktop") },
        App { executable: "tessel-network".into(), command: "tessel-network".into(), ..App::new("org.tessel.NetworkManager.desktop") },
        App { shown: false, executable: "helper".into(), ..App::new("org.example.Helper.desktop") },
        App { terminal: true, executable: "htop".into(), ..App::new("htop.desktop") },
        App { executable: "steam".into(), command: "steam".into(), ..App::new("steam.desktop") },
    ]
}

#[test]
fn the_list_survives_a_round_trip_and_damage_is_an_empty_list() {
    let state = State {
        apps: vec![SavedApp { desktop_id: "foot.desktop".into(), app_id: "foot".into(), outputs: vec!["DP-1".into()] }],
        restoring: vec!["foot.desktop".into()],
    };
    assert_eq!(parse_state(&state_json(&state)), state);
    for text in ["", "{", "[]", "{\"version\": 2, \"apps\": []}", "{\"apps\": [{\"desktop_id\": \"foot.desktop\"}]}"] {
        assert_eq!(parse_state(text), State::default(), "{text}");
    }
    // Paths, other files and repeats are not launch targets.
    let text = r#"{"version":1,"apps":[{"desktop_id":"../x.desktop"},{"desktop_id":"foot"},{"desktop_id":"foot.desktop"},{"desktop_id":"foot.desktop"}]}"#;
    assert_eq!(parse_state(text).apps.iter().map(|a| a.desktop_id.as_str()).collect::<Vec<_>>(), ["foot.desktop"]);
}

#[test]
fn settings_say_apps_or_nothing() {
    let dir = scratch("settings");
    let path = dir.join(SETTINGS_FILE);
    assert!(!restore_enabled(&path));
    for (text, on) in [("{\"restore\": \"apps\"}", true), ("{\"restore\": \"none\"}", false), ("{\"restore\": true}", false), ("junk", false)] {
        std::fs::write(&path, text).unwrap();
        assert_eq!(restore_enabled(&path), on, "{text}");
    }
}

#[test]
fn app_ids_map_to_desktop_entries_as_the_dock_matches_them() {
    let apps = catalog();
    let id = |app_id: &str| resolve(&apps, app_id).map(|a| a.id.clone());
    assert_eq!(id("org.gnome.TextEditor").as_deref(), Some("org.gnome.TextEditor.desktop"));
    assert_eq!(id("org.gnome.texteditor").as_deref(), Some("org.gnome.TextEditor.desktop"));
    assert_eq!(id("firefox").as_deref(), Some("org.mozilla.firefox.desktop"));
    assert_eq!(id("foot").as_deref(), Some("foot.desktop"));
    assert_eq!(id("com.discordapp.Discord").as_deref(), Some("com.discordapp.Discord.desktop"));
    // A wrapper program name is no evidence; dotted ids are never guessed.
    assert_eq!(id("flatpak"), None);
    assert_eq!(id("org.example.Unknown"), None);
    assert_eq!(id(""), None);
    // Two entries with the same last part: ambiguous.
    let twice = vec![App::new("org.one.Thing.desktop"), App::new("org.two.Thing.desktop")];
    assert_eq!(resolve(&twice, "thing").map(|a| a.id.as_str()), None);
    assert_eq!(resolve(&twice[..1], "thing").map(|a| a.id.as_str()), Some("org.one.Thing.desktop"));
    // The case-insensitive id wins over a guess.
    assert_eq!(resolve(&apps, "FOOT").map(|a| a.id.as_str()), Some("foot.desktop"));
}

#[test]
fn a_snapshot_lists_each_app_once_without_dialogs_or_session_parts() {
    let apps = catalog();
    let mut dialog = window("9", "org.gnome.TextEditor", &[]);
    dialog.parent_id = "1".into();
    let windows = vec![
        window("1", "org.gnome.TextEditor", &["DP-1"]),
        window("2", "firefox", &["HDMI-A-1"]),
        window("3", "org.gnome.TextEditor", &["HDMI-A-1", "DP-1"]),
        dialog,
        window("4", "org.tessel.NetworkManager", &[]),
        window("5", "org.tessel.Files", &[]),
        window("6", "org.example.Helper", &[]),
        window("7", "htop", &[]),
        window("8", "unknown-app", &[]),
    ];
    let saved = snapshot(&windows, &apps);
    assert_eq!(saved, vec![
        SavedApp { desktop_id: "org.gnome.TextEditor.desktop".into(), app_id: "org.gnome.TextEditor".into(), outputs: vec!["DP-1".into(), "HDMI-A-1".into()] },
        SavedApp { desktop_id: "org.mozilla.firefox.desktop".into(), app_id: "firefox".into(), outputs: vec!["HDMI-A-1".into()] },
        SavedApp { desktop_id: "org.tessel.Files.desktop".into(), app_id: "org.tessel.Files".into(), outputs: vec![] },
    ]);
    for component in ["org.tessel.Prompt.desktop", "org.tessel.Welcome.desktop", "tessel-icon-theme.desktop", "tessel.desktop"] {
        assert!(is_session_component(component), "{component}");
    }
    assert!(!is_session_component("org.tessel.TextEditor.desktop"));
}

fn autostart_dirs(root: &Path) -> Vec<PathBuf> {
    let (user, system) = (root.join("user"), root.join("system"));
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(&system).unwrap();
    let put = |dir: &Path, name: &str, text: &str| std::fs::write(dir.join(name), format!("[Desktop Entry]\nType=Application\nName=x\n{text}")).unwrap();
    put(&system, "steam.desktop", "Exec=/usr/bin/steam %U -silent\n");
    put(&system, "discord.desktop", "Exec=/usr/bin/flatpak run com.discordapp.Discord\n");
    put(&system, "firefox.desktop", "Exec=firefox\nOnlyShowIn=GNOME;\n");
    put(&system, "foot.desktop", "Exec=foot --server\n");
    put(&user, "foot.desktop", "Exec=foot --server\nHidden=true\n");
    put(&system, "editor.desktop", "Exec=gnome-text-editor\nX-GNOME-Autostart-enabled=false\n");
    vec![user, system]
}

#[test]
fn autostart_apps_are_known_by_file_command_or_program() {
    let root = scratch("autostart");
    let autostart = Autostart::read(&autostart_dirs(&root), &["Tessel", "wlroots"]);
    let apps = catalog();
    let by_id = |id: &str| apps.iter().find(|a| a.id == id).unwrap();
    assert!(autostart.starts(by_id("steam.desktop")), "same program");
    assert!(autostart.starts(by_id("com.discordapp.Discord.desktop")), "same command, field codes aside");
    assert!(!autostart.starts(by_id("org.mozilla.firefox.desktop")), "another desktop's");
    assert!(!autostart.starts(by_id("foot.desktop")), "hidden by the user's copy");
    assert!(!autostart.starts(by_id("org.gnome.TextEditor.desktop")), "turned off");
    // `flatpak` alone says nothing about other Flatpak apps.
    let other = App { executable: "flatpak".into(), command: "/usr/bin/flatpak run org.other.App".into(), ..App::new("org.other.App.desktop") };
    assert!(!autostart.starts(&other));
}

#[test]
fn a_restore_skips_open_autostarted_removed_and_crashed_apps() {
    let root = scratch("plan");
    let autostart = Autostart::read(&autostart_dirs(&root), &["Tessel", "wlroots"]);
    let saved = |id: &str| SavedApp { desktop_id: id.into(), ..SavedApp::default() };
    let state = State {
        apps: ["org.gnome.TextEditor.desktop", "foot.desktop", "steam.desktop", "org.mozilla.firefox.desktop", "gone.desktop",
               "org.tessel.NetworkManager.desktop", "org.tessel.Files.desktop"].iter().map(|id| saved(id)).collect(),
        restoring: vec!["org.mozilla.firefox.desktop".into()],
    };
    let open: HashSet<String> = ["foot.desktop".to_owned()].into();
    let (launch, keep) = plan_restore(&state, &catalog(), &open, &autostart);
    assert_eq!(launch, ["org.gnome.TextEditor.desktop", "org.tessel.Files.desktop"]);
    assert_eq!(keep.iter().map(|a| a.desktop_id.as_str()).collect::<Vec<_>>(),
               ["org.gnome.TextEditor.desktop", "foot.desktop", "steam.desktop", "org.tessel.Files.desktop"]);
}

#[test]
fn launches_are_separate_app_services_like_the_docks() {
    let environment: Vec<String> = ["WAYLAND_DISPLAY", "INVOCATION_ID", "PATH", "bad-name", "PATH"].iter().map(|s| s.to_string()).collect();
    let command = launch_command("/usr/lib/tessel/tessel-dock-launch", "foot.desktop", &environment, "app-tessel-dock-0.service");
    assert_eq!(command.join(" "), "/usr/bin/systemd-run --user --collect --quiet --service-type=forking --property=GuessMainPID=no \
        --property=ExitType=cgroup --property=TimeoutStartSec=90s --slice=app.slice --expand-environment=no \
        --unit=app-tessel-dock-0.service --setenv=PATH --setenv=WAYLAND_DISPLAY -- /usr/lib/tessel/tessel-dock-launch --launch-desktop foot.desktop");
    let unit = unit_name();
    assert!(unit.starts_with("app-tessel-dock-") && unit.ends_with(".service") && unit.len() == "app-tessel-dock-.service".len() + 32, "{unit}");
}

// ---- the watcher with a fake helper ---------------------------------------------

#[derive(Default)]
struct Fake {
    changed: RefCell<Option<Changed>>,
    error: RefCell<Option<ErrorFn>>,
    ready: Cell<bool>,
    windows: RefCell<Vec<Window>>,
    closed: Cell<bool>,
    starts: Cell<u32>,
}

struct Source(Rc<Fake>);

impl WindowSource for Source {
    fn start(&self) { self.0.starts.set(self.0.starts.get() + 1) }
    fn ready(&self) -> bool { self.0.ready.get() }
    fn windows(&self) -> Vec<Window> { self.0.windows.borrow().clone() }
    fn close_window(&self, _id: &str) -> bool { false }
    fn close(&self) { self.0.closed.set(true) }
}

impl Fake {
    fn show(&self, windows: Vec<Window>) {
        self.ready.set(true);
        self.windows.replace(windows);
        let changed = self.changed.borrow().clone().unwrap();
        changed();
    }
    fn lose(&self) {
        self.ready.set(false);
        self.windows.borrow_mut().clear();
        let error = self.error.borrow().clone().unwrap();
        error("The compositor's window connection ended.".into());
    }
}

struct Rig {
    root: PathBuf,
    fake: Rc<Fake>,
    launched: Rc<RefCell<Vec<String>>>,
    quits: Rc<Cell<u32>>,
    watcher: Watcher,
}

impl Rig {
    fn new(name: &str, enabled: bool, state: Option<State>) -> Self {
        let root = scratch(name);
        if enabled {
            std::fs::write(root.join(SETTINGS_FILE), "{\"restore\": \"apps\"}\n").unwrap();
        }
        if let Some(state) = state {
            write_state(&root.join("state").join(STATE_FILE), &state).unwrap();
        }
        let fake = Rc::new(Fake::default());
        let holder = fake.clone();
        let factory: WindowFactory = Rc::new(move |changed, error| {
            holder.changed.replace(Some(changed));
            holder.error.replace(Some(error));
            Rc::new(Source(holder.clone())) as Rc<dyn WindowSource>
        });
        let launched = Rc::new(RefCell::new(Vec::new()));
        let log = launched.clone();
        let quits = Rc::new(Cell::new(0));
        let quit = quits.clone();
        let dirs = autostart_dirs(&root.join("autostart"));
        let options = Options {
            settings: root.join(SETTINGS_FILE), state: root.join("state").join(STATE_FILE), ending: root.join(ENDING_FILE),
            factory: Some(factory), apps: Rc::new(catalog), autostart: Rc::new(move || Autostart::read(&dirs, &["Tessel", "wlroots"])),
            launch: Rc::new(move |id: &str| log.borrow_mut().push(id.to_owned())),
            restore_deadline: 400, write_delay: 30, launch_gap: 5, on_quit: Rc::new(move || quit.set(quit.get() + 1)),
        };
        Rig { root, fake, launched, quits, watcher: Watcher::new(options) }
    }
    fn state(&self) -> State { read_state(&self.root.join("state").join(STATE_FILE)) }
    fn ids(&self) -> Vec<String> { self.state().apps.into_iter().map(|a| a.desktop_id).collect() }
}

fn on_context(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context.with_thread_default(|| test(&context)).unwrap();
}

fn settle(context: &glib::MainContext, ms: u64) { timer::settle(context, Duration::from_millis(ms)) }

fn saved(ids: &[&str]) -> Vec<SavedApp> {
    ids.iter().map(|id| SavedApp { desktop_id: id.to_string(), ..SavedApp::default() }).collect()
}

#[test]
fn off_records_nothing_and_removes_an_old_list() {
    on_context(|context| {
        let rig = Rig::new("off", false, Some(State { apps: saved(&["foot.desktop"]), restoring: vec![] }));
        std::fs::write(rig.root.join(ENDING_FILE), b"").unwrap();
        rig.watcher.start();
        settle(context, 50);
        assert!(!rig.watcher.is_enabled());
        assert_eq!(rig.fake.starts.get(), 0, "no window helper while off");
        assert!(!rig.root.join("state").join(STATE_FILE).exists());
        assert!(!rig.root.join(ENDING_FILE).exists(), "a stale ending flag is removed at sign-in");
        assert!(rig.launched.borrow().is_empty());
    });
}

#[test]
fn sign_in_reopens_the_list_then_records_what_opens() {
    on_context(|context| {
        let state = State { apps: saved(&["org.gnome.TextEditor.desktop", "foot.desktop", "steam.desktop", "org.mozilla.firefox.desktop"]), restoring: vec![] };
        let rig = Rig::new("restore", true, Some(state));
        rig.watcher.start();
        assert_eq!(rig.fake.starts.get(), 1);
        // foot is already open (started by the user's own autostart.local, say); steam is autostarted.
        rig.fake.show(vec![window("1", "foot", &["DP-1"])]);
        assert!(timer::wait_for(context, Duration::from_secs(2), || rig.launched.borrow().len() == 2));
        assert_eq!(*rig.launched.borrow(), ["org.gnome.TextEditor.desktop", "org.mozilla.firefox.desktop"]);
        // Written before the apps open: they are "restoring" until a window shows.
        assert_eq!(rig.state().restoring, ["org.gnome.TextEditor.desktop", "org.mozilla.firefox.desktop"]);
        rig.fake.show(vec![window("1", "foot", &["DP-1"]), window("2", "firefox", &["DP-1"])]);
        settle(context, 100);
        assert_eq!(rig.watcher.pending(), ["org.gnome.TextEditor.desktop"]);
        let state = rig.state();
        assert_eq!(state.restoring, ["org.gnome.TextEditor.desktop"]);
        assert_eq!(rig.ids(), ["foot.desktop", "org.mozilla.firefox.desktop", "org.gnome.TextEditor.desktop"]);
        // The editor never shows a window: after the deadline it is dropped.
        settle(context, 450);
        assert!(rig.watcher.pending().is_empty());
        assert_eq!(rig.state(), State { apps: snapshot(&rig.fake.windows.borrow(), &catalog()), restoring: vec![] });
        // Steam was in the list but is autostarted: it is not reopened, and as it is not open it leaves the list.
        assert_eq!(rig.ids(), ["foot.desktop", "org.mozilla.firefox.desktop"]);
    });
}

#[test]
fn an_app_left_restoring_by_the_last_session_is_not_reopened() {
    on_context(|context| {
        let state = State { apps: saved(&["org.gnome.TextEditor.desktop", "org.mozilla.firefox.desktop"]),
                            restoring: vec!["org.gnome.TextEditor.desktop".into()] };
        let rig = Rig::new("crashed", true, Some(state));
        rig.watcher.start();
        rig.fake.show(vec![]);
        assert!(timer::wait_for(context, Duration::from_secs(2), || !rig.launched.borrow().is_empty()));
        settle(context, 50);
        assert_eq!(*rig.launched.borrow(), ["org.mozilla.firefox.desktop"]);
        assert_eq!(rig.ids(), ["org.mozilla.firefox.desktop"]);
    });
}

#[test]
fn closing_windows_while_the_session_ends_keeps_the_list() {
    on_context(|context| {
        let rig = Rig::new("ending", true, None);
        rig.watcher.start();
        rig.fake.show(vec![]);
        settle(context, 200);
        assert!(rig.launched.borrow().is_empty());
        rig.fake.show(vec![window("1", "foot", &[]), window("2", "firefox", &[])]);
        // Log out begins before the change is written: the list as it was then is still written.
        std::fs::write(rig.root.join(ENDING_FILE), b"").unwrap();
        rig.fake.show(vec![window("2", "firefox", &[])]);
        rig.fake.show(vec![]);
        settle(context, 150);
        assert_eq!(rig.ids(), ["foot.desktop", "org.mozilla.firefox.desktop"]);
        // Cancelled: recording goes on.
        std::fs::remove_file(rig.root.join(ENDING_FILE)).unwrap();
        rig.fake.show(vec![window("3", "org.gnome.TextEditor", &[])]);
        settle(context, 150);
        assert_eq!(rig.ids(), ["org.gnome.TextEditor.desktop"]);
    });
}

#[test]
fn losing_the_compositor_drops_an_unwritten_change_and_quits() {
    on_context(|context| {
        let rig = Rig::new("lost", true, None);
        rig.watcher.start();
        rig.fake.show(vec![window("1", "foot", &[])]);
        settle(context, 300);
        assert_eq!(rig.ids(), ["foot.desktop"]);
        // The compositor goes down: its windows vanish, then the helper is lost.
        rig.fake.show(vec![]);
        rig.fake.lose();
        settle(context, 100);
        assert_eq!(rig.ids(), ["foot.desktop"]);
        assert_eq!(rig.quits.get(), 1);
    });
}

#[test]
fn turning_it_on_during_a_session_records_without_reopening() {
    on_context(|context| {
        let rig = Rig::new("toggle", false, Some(State { apps: saved(&["foot.desktop"]), restoring: vec![] }));
        rig.watcher.start();
        std::fs::write(rig.root.join(SETTINGS_FILE), "{\"restore\": \"apps\"}\n").unwrap();
        assert!(timer::wait_for(context, Duration::from_secs(5), || rig.watcher.is_enabled()), "the settings file is watched");
        rig.fake.show(vec![window("2", "firefox", &[])]);
        settle(context, 300);
        assert!(rig.launched.borrow().is_empty(), "nothing is reopened in the middle of a session");
        assert_eq!(rig.ids(), ["org.mozilla.firefox.desktop"]);
        std::fs::write(rig.root.join(SETTINGS_FILE), "{\"restore\": \"none\"}\n").unwrap();
        assert!(timer::wait_for(context, Duration::from_secs(5), || !rig.watcher.is_enabled()));
        assert!(rig.fake.closed.get());
        assert!(!rig.root.join("state").join(STATE_FILE).exists());
        rig.watcher.close();
    });
}
