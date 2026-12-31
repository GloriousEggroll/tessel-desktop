//! Login Screen (login_page.py): appearance of the system Wayland login
//! screen, saved through the privileged helper
//! `pkexec /usr/local/lib/tessel/tessel-login-helper`
//! (JSON request on stdin). The helper argv is injectable; tests only ever
//! run it against a fake `pkexec`.
//!
//! "Use My Display Layout" sends the user's Displays layout (the cfg.yaml keys
//! that arrange screens) and primary output to the same helper as
//! `{"displays": …}`; it writes `/etc/tessel/login/displays.json`, which the
//! login screen's compositor applies (`tessel-displays --login-screen`).
//! "Reset to Automatic" sends `{"displays": null}`.
//!
//! "Sign in automatically" sends `{"autologin": {"user", "session"}}` (or
//! `{"autologin": null}`); the helper writes greetd's `[initial_session]` in
//! `/etc/greetd/tessel-config.toml`, which this page reads for the current state.
/// Moved to the shared `tessel-locking` crate (wave 5).
pub use tessel_locking::login_model as model;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gs_base::style::page_header;
use gs_base::{Host, SettingsPage};
use gtk::prelude::*;
use serde_json::{Map, Value};
use tessel_core::pyfmt::{json_dumps, JsonStyle};
use tessel_core::tr;

use model::{Appearance, Session, PLACEMENTS};
use tessel_locking::login_autologin as autologin;
use tessel_locking::login_displays;

pub const HELPER_COMMAND: [&str; 2] = ["pkexec", tessel_core::system_program!("tessel-login-helper")];

/// The user's Displays settings: cfg.yaml's text and the primary output.
pub type LayoutSource = Rc<dyn Fn() -> (String, Option<String>)>;

/// Python keyword seams: appearance file, session roots, helper argv; and the
/// login screen's layout file and the user's layout (tests).
#[derive(Default, Clone)]
pub struct LoginOptions {
    pub config_path: Option<PathBuf>,
    pub session_roots: Option<Vec<PathBuf>>,
    pub helper_command: Option<Vec<String>>,
    pub displays_path: Option<PathBuf>,
    pub layout_source: Option<LayoutSource>,
    /// Tessel Login's greetd configuration (automatic sign-in).
    pub greetd_config_path: Option<PathBuf>,
    /// The passwd file the account choice comes from.
    pub passwd_path: Option<PathBuf>,
    /// The account chosen first (default: the signed-in user).
    pub current_user: Option<String>,
}

/// The automatic sign-in that is saved: `(user, session ident)`; the ident is
/// empty when the command is not one of an installed session.
pub type AutoLoginChoice = Option<(String, String)>;

/// What Displays saved: the first cfg.yaml the displays daemon would read, and
/// the primary output it stored (CALLBACK_CMD block, else the tessel-wc
/// environment block).
pub fn current_layout() -> (String, Option<String>) {
    use tessel_displays::daemon::config::{read_candidates, Cfg};
    use tessel_displays::primary;
    let text = read_candidates().iter().find_map(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let callback = Cfg::load(&text).map(|cfg| cfg.callback).unwrap_or_default();
    let primary = primary::split_primary_callback(&callback).1
        .or_else(|| primary::read_labwc_primary_environment(&primary::labwc_environment_path()));
    (text, primary)
}

/// The `{"displays": …}` layout for cfg.yaml's text and a primary output: only
/// the keys that arrange screens (never the callback command or adaptive sync),
/// checked as the helper checks them.
pub fn layout_request(cfg_text: &str, primary: Option<&str>) -> Result<Map<String, Value>, String> {
    let cfg = tessel_displays::daemon::config::Cfg::load(cfg_text)?;
    let Value::Object(mut layout) = cfg.to_value() else { return Err("Invalid display layout".into()) };
    layout.retain(|key, _| login_displays::KEYS.contains(&key.as_str()));
    if let Some(primary) = primary.map(str::trim).filter(|p| login_displays::valid_connector(p)) {
        layout.insert("PRIMARY".into(), primary.into());
    }
    login_displays::validate(&Value::Object(layout))
}

/// The sentence under "Displays on the login screen" for a saved layout (or none).
pub fn layout_state_text(layout: Option<&Map<String, Value>>) -> String {
    match layout {
        None => tr!("Automatic: the login screen arranges the displays itself."),
        Some(layout) => match layout.get("PRIMARY").and_then(Value::as_str) {
            Some(output) => tr!("Using your display layout. Sign-in starts on {output}.", output = output),
            None => tr!("Using your display layout."),
        },
    }
}

pub struct LoginSettings {
    pub host: Host,
    pub root: gtk::Box,
    pub busy: Cell<bool>,
    chooser: RefCell<Option<tessel_shell::wallpaper_chooser::WallpaperChooser>>,
    pub search_targets: RefCell<HashMap<String, gtk::Widget>>,
    pub original: RefCell<Map<String, Value>>,
    pub picture: gtk::Entry,
    pub placement: gtk::DropDown,
    pub color: gtk::Entry,
    pub scales: Vec<(String, gtk::Scale)>,
    pub idle: gtk::SpinButton,
    pub clock: gtk::Switch,
    pub sessions: Vec<Session>,
    pub session: gtk::DropDown,
    pub status: gtk::Label,
    pub apply: gtk::Button,
    pub use_layout: gtk::Button,
    pub reset_layout: gtk::Button,
    pub layout_state: gtk::Label,
    pub layout_status: gtk::Label,
    pub autologin: gtk::Switch,
    pub autologin_users: Vec<model::User>,
    pub autologin_user: gtk::DropDown,
    pub autologin_session: gtk::DropDown,
    pub autologin_apply: gtk::Button,
    pub autologin_status: gtk::Label,
    pub autologin_saved: RefCell<AutoLoginChoice>,
    layout_source: LayoutSource,
    helper: Vec<String>,
}

fn title_case(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}

impl LoginSettings {
    pub fn new(host: &Host, options: LoginOptions) -> Result<Rc<Self>, String> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 18);
        tessel_gtk::utils::set_margins(&root, 24);
        let original = Appearance::load(options.config_path.as_deref())?.to_map();
        root.append(&page_header(&tr!("Login Screen"),
            Some(&tr!("System-wide appearance shown before signing in. Changes apply the next time the login screen starts.")),
            Some("system-users-symbolic")).root);
        let mut targets: HashMap<String, gtk::Widget> = HashMap::new();
        let row = |title: &str, key: &str, control: &gtk::Widget, targets: &mut HashMap<String, gtk::Widget>| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
            line.append(&gtk::Label::builder().label(tr!(title)).xalign(0.0).hexpand(true).build());
            line.append(control);
            root.append(&line);
            targets.insert(key.into(), control.clone());
        };
        let text = |key: &str| original.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let number = |key: &str| original.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let picture = gtk::Entry::builder().text(text("picture")).hexpand(true).build();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&picture);
        let browse = gtk::Button::with_label(&tr!("Browse"));
        line.append(&browse);
        row("Wallpaper", "picture", line.upcast_ref(), &mut targets);
        root.append(&gtk::Label::builder()
            .label(tr!("Choose an image readable by all users, such as one in /usr/share/wallpapers. Leave empty for a solid background."))
            .xalign(0.0).wrap(true).build());
        let names: Vec<String> = PLACEMENTS.iter().map(|p| tr!(title_case(p))).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let placement = gtk::DropDown::from_strings(&refs);
        placement.set_selected(PLACEMENTS.iter().position(|p| *p == text("placement")).unwrap_or(0) as u32);
        row("Wallpaper placement", "placement", placement.upcast_ref(), &mut targets);
        let color = gtk::Entry::builder().text(text("background_color")).max_length(7).build();
        row("Background color", "background_color", color.upcast_ref(), &mut targets);
        let mut scales = Vec::new();
        for (key, title) in [("blur_strength", "Blur strength"), ("transparency", "Transparency")] {
            let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
            scale.set_draw_value(true);
            scale.set_value(number(key));
            scale.set_hexpand(true);
            row(title, key, scale.upcast_ref(), &mut targets);
            scales.push((key.to_owned(), scale));
        }
        let idle = gtk::SpinButton::with_range(10.0, 3600.0, 5.0);
        idle.set_value(number("idle_seconds"));
        row("Show idle clock after (seconds)", "idle_seconds", idle.upcast_ref(), &mut targets);
        let clock = gtk::Switch::builder().active(original.get("clock_24h").and_then(Value::as_bool).unwrap_or(false))
            .valign(gtk::Align::Center).build();
        row("24-hour clock", "clock_24h", clock.upcast_ref(), &mut targets);
        let sessions = model::sessions(&options.session_roots.clone().unwrap_or_else(model::default_session_roots));
        let session_names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
        let session = gtk::DropDown::from_strings(&session_names);
        let default_session = text("default_session");
        session.set_selected(sessions.iter().position(|s| s.ident == default_session).unwrap_or(0) as u32);
        row("Default session", "default_session", session.upcast_ref(), &mut targets);
        let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
        root.append(&status);
        let apply = gtk::Button::builder().label(tr!("Apply")).halign(gtk::Align::End).sensitive(!sessions.is_empty()).build();
        apply.add_css_class("suggested-action");
        root.append(&apply);

        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let heading = gtk::Label::builder().label(tr!("Automatic sign-in")).xalign(0.0).build();
        heading.add_css_class("heading");
        root.append(&heading);
        root.append(&gtk::Label::builder()
            .label(tr!("Signs in without a password when the computer starts. Signing out shows the login screen."))
            .xalign(0.0).wrap(true).build());
        let greetd_path = options.greetd_config_path.clone().unwrap_or_else(|| PathBuf::from(autologin::GREETD_CONFIG));
        let passwd = std::fs::read_to_string(options.passwd_path.clone().unwrap_or_else(|| PathBuf::from(autologin::PASSWD)))
            .unwrap_or_default();
        let autologin_users = autologin::local_users(&passwd);
        let user_names: Vec<String> = autologin_users.iter()
            .map(|u| if u.name == u.username { u.username.clone() } else { format!("{} ({})", u.name, u.username) }).collect();
        let autologin_user = gtk::DropDown::from_strings(&user_names.iter().map(String::as_str).collect::<Vec<_>>());
        let autologin_session = gtk::DropDown::from_strings(&session_names);
        let current_user = options.current_user.clone().unwrap_or_else(|| glib::user_name().to_string_lossy().into_owned());
        let autologin_status = gtk::Label::builder().xalign(0.0).wrap(true).build();
        let (saved, installed) = match std::fs::read_to_string(&greetd_path) {
            Ok(text) => match autologin::read(&text) {
                Ok(value) => (value, true),
                Err(error) => {
                    autologin_status.set_text(&error);
                    (None, true)
                }
            },
            Err(_) => {
                autologin_status.set_text(&tr!("Automatic sign-in needs Tessel Login's greetd configuration, {path}.",
                                               path = greetd_path.display().to_string()));
                (None, false)
            }
        };
        let saved_session = saved.as_ref().and_then(|value| autologin::session_for(&value.command, &sessions)).map(|s| s.ident.clone());
        if saved.is_some() && saved_session.is_none() {
            autologin_status.set_text(&tr!("Automatic sign-in starts a session that is not installed or was set outside Settings."));
        }
        let user = saved.as_ref().map(|value| value.user.clone()).unwrap_or(current_user);
        autologin_user.set_selected(autologin_users.iter().position(|u| u.username == user).unwrap_or(0) as u32);
        let session_ident = saved_session.clone().unwrap_or_else(|| "tessel".into());
        autologin_session.set_selected(sessions.iter().position(|s| s.ident == session_ident)
            .or_else(|| sessions.iter().position(|s| s.ident == default_session)).unwrap_or(0) as u32);
        let autologin_saved: AutoLoginChoice = saved.map(|value| (value.user, saved_session.unwrap_or_default()));
        let autologin = gtk::Switch::builder().active(autologin_saved.is_some()).valign(gtk::Align::Center).sensitive(installed).build();
        row("Sign in automatically", "autologin", autologin.upcast_ref(), &mut targets);
        row("User", "autologin_user", autologin_user.upcast_ref(), &mut targets);
        row("Session", "autologin_session", autologin_session.upcast_ref(), &mut targets);
        root.append(&autologin_status);
        let autologin_apply = gtk::Button::builder().label(tr!("Apply")).halign(gtk::Align::End).build();
        root.append(&autologin_apply);

        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let heading = gtk::Label::builder().label(tr!("Displays on the login screen")).xalign(0.0).build();
        heading.add_css_class("heading");
        root.append(&heading);
        root.append(&gtk::Label::builder()
            .label(tr!("The login screen arranges your displays on its own. Copy your layout from Displays to rotate and place them as on your desktop and to show the sign-in on your primary display."))
            .xalign(0.0).wrap(true).build());
        let displays_path = options.displays_path.clone().unwrap_or_else(|| PathBuf::from(login_displays::DISPLAYS));
        let saved = login_displays::load(&displays_path);
        let layout_state = gtk::Label::builder().label(layout_state_text(saved.as_ref())).xalign(0.0).wrap(true).build();
        root.append(&layout_state);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let reset_layout = gtk::Button::builder().label(tr!("Reset to Automatic")).sensitive(displays_path.exists()).build();
        let use_layout = gtk::Button::with_label(&tr!("Use My Display Layout"));
        buttons.append(&reset_layout);
        buttons.append(&use_layout);
        root.append(&buttons);
        let layout_status = gtk::Label::builder().xalign(0.0).wrap(true).build();
        root.append(&layout_status);
        targets.insert("login_displays".into(), use_layout.clone().upcast());

        let this = Rc::new(Self {
            host: host.clone(), root, busy: Cell::new(false), chooser: RefCell::new(None),
            search_targets: RefCell::new(targets), original: RefCell::new(original), picture, placement, color, scales,
            idle, clock, sessions, session, status, apply: apply.clone(),
            use_layout: use_layout.clone(), reset_layout: reset_layout.clone(), layout_state, layout_status,
            autologin: autologin.clone(), autologin_users, autologin_user: autologin_user.clone(),
            autologin_session: autologin_session.clone(), autologin_apply: autologin_apply.clone(), autologin_status,
            autologin_saved: RefCell::new(autologin_saved),
            layout_source: options.layout_source.unwrap_or_else(|| Rc::new(current_layout)),
            helper: options.helper_command.unwrap_or_else(|| HELPER_COMMAND.iter().map(|s| s.to_string()).collect()),
        });
        this.update_autologin();
        let weak = Rc::downgrade(&this);
        autologin.connect_active_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.update_autologin();
            }
        });
        for dropdown in [&autologin_user, &autologin_session] {
            let weak = Rc::downgrade(&this);
            dropdown.connect_selected_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.update_autologin();
                }
            });
        }
        let weak = Rc::downgrade(&this);
        autologin_apply.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save_autologin();
            }
        });
        let weak = Rc::downgrade(&this);
        use_layout.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.use_display_layout();
            }
        });
        let weak = Rc::downgrade(&this);
        reset_layout.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.reset_display_layout();
            }
        });
        let weak = Rc::downgrade(&this);
        browse.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.browse();
            }
        });
        let weak = Rc::downgrade(&this);
        apply.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save();
            }
        });
        Ok(this)
    }

    pub fn browse(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let chooser = tessel_shell::wallpaper_chooser::WallpaperChooser::new(Some(&self.host.window()), move |path| {
            if let Some(this) = weak.upgrade() {
                this.chooser.take();
                if let Some(path) = path {
                    this.picture.set_text(&path.to_string_lossy());
                }
            }
        });
        self.chooser.replace(Some(chooser.clone()));
        chooser.present();
    }

    /// The `{"expected", "appearance"}` request for the current controls.
    pub fn request_value(&self) -> Result<Map<String, Value>, String> {
        let mut value = self.original.borrow().clone();
        value.insert("picture".into(), tessel_core::pyjson::py_strip(&self.picture.text()).to_owned().into());
        value.insert("placement".into(), PLACEMENTS[(self.placement.selected() as usize).min(3)].into());
        value.insert("background_color".into(), tessel_core::pyjson::py_strip(&self.color.text()).to_owned().into());
        value.insert("clock_24h".into(), self.clock.is_active().into());
        value.insert("idle_seconds".into(), (self.idle.value_as_int() as i64).into());
        let session = self.sessions.get(self.session.selected() as usize).ok_or("list index out of range")?;
        value.insert("default_session".into(), session.ident.clone().into());
        for (key, scale) in &self.scales {
            value.insert(key.clone(), crate::util::py_round(scale.value()).into());
        }
        Appearance::from_dict(&Value::Object(value.clone()))?;
        Ok(value)
    }

    pub fn save(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let value = match self.request_value() {
            Ok(value) => value,
            Err(error) => {
                self.status.set_text(&error);
                return;
            }
        };
        let mut request = Map::new();
        request.insert("expected".into(), Value::Object(self.original.borrow().clone()));
        request.insert("appearance".into(), Value::Object(value.clone()));
        self.run_helper(request, self.status.clone(), Box::new(move |this| {
            this.original.replace(value);
            this.status.set_text(&tr!("Login screen settings saved."));
        }));
    }

    /// `pkexec tessel-login-helper` with `request` on stdin; errors go to `status`.
    fn run_helper(self: &Rc<Self>, request: Map<String, Value>, status: gtk::Label, done: Box<dyn FnOnce(&Rc<Self>)>) {
        let args: Vec<&std::ffi::OsStr> = self.helper.iter().map(std::ffi::OsStr::new).collect();
        let process = match gio::Subprocess::newv(&args, gio::SubprocessFlags::STDIN_PIPE
            | gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_PIPE) {
            Ok(process) => process,
            Err(error) => {
                status.set_text(&tessel_core::pyerr::python_error_text(&error));
                return;
            }
        };
        self.busy.set(true);
        self.root.set_sensitive(false);
        let payload = json_dumps(&Value::Object(request), &JsonStyle::DEFAULT);
        let weak = Rc::downgrade(self);
        let child = process.clone();
        process.communicate_utf8_async(Some(payload), gio::Cancellable::NONE, move |result| {
            let Some(this) = weak.upgrade() else { return };
            this.busy.set(false);
            this.root.set_sensitive(true);
            match result {
                Ok((_out, error)) => {
                    if !child.is_successful() {
                        let error = error.map(|e| e.to_string()).unwrap_or_default();
                        let error = tessel_core::pyjson::py_strip(&error).to_owned();
                        status.set_text(&if error.is_empty() { tr!("Changes were not applied.") } else { error });
                        return;
                    }
                    done(&this);
                }
                Err(error) => status.set_text(&tessel_core::pyerr::python_error_text(&error)),
            }
        });
    }

    /// The automatic sign-in the controls ask for: `(user, session ident)`.
    pub fn autologin_choice(&self) -> AutoLoginChoice {
        if !self.autologin.is_active() {
            return None;
        }
        let user = self.autologin_users.get(self.autologin_user.selected() as usize).map(|u| u.username.clone()).unwrap_or_default();
        let session = self.sessions.get(self.autologin_session.selected() as usize).map(|s| s.ident.clone()).unwrap_or_default();
        Some((user, session))
    }

    /// User and session only while the switch is on; Apply only for a change
    /// that can be saved.
    fn update_autologin(&self) {
        let on = self.autologin.is_active();
        self.autologin_user.set_sensitive(on && !self.autologin_users.is_empty());
        self.autologin_session.set_sensitive(on && !self.sessions.is_empty());
        let choice = self.autologin_choice();
        let complete = choice.as_ref().is_none_or(|(user, session)| !user.is_empty() && !session.is_empty());
        self.autologin_apply.set_sensitive(self.autologin.is_sensitive() && complete && choice != *self.autologin_saved.borrow());
    }

    /// Apply in "Automatic sign-in": greetd's `[initial_session]` through the helper.
    pub fn save_autologin(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let choice = self.autologin_choice();
        let mut request = Map::new();
        request.insert("autologin".into(), match &choice {
            None => Value::Null,
            Some((user, session)) => {
                if user.is_empty() {
                    self.autologin_status.set_text(&tr!("Choose a local user account for automatic sign-in"));
                    return;
                }
                let mut value = Map::new();
                value.insert("user".into(), user.clone().into());
                value.insert("session".into(), session.clone().into());
                Value::Object(value)
            }
        });
        self.run_helper(request, self.autologin_status.clone(), Box::new(move |this| {
            this.autologin_status.set_text(&if choice.is_some() {
                tr!("Automatic sign-in is on. It applies the next time the computer starts.")
            } else {
                tr!("Automatic sign-in is off.")
            });
            this.autologin_saved.replace(choice);
            this.update_autologin();
        }));
    }

    /// "Use My Display Layout": the user's Displays layout and primary output.
    pub fn use_display_layout(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let (text, primary) = (self.layout_source)();
        let layout = match layout_request(&text, primary.as_deref()) {
            Ok(layout) => layout,
            Err(error) => {
                self.layout_status.set_text(&error);
                return;
            }
        };
        let mut request = Map::new();
        request.insert("displays".into(), Value::Object(layout.clone()));
        self.run_helper(request, self.layout_status.clone(), Box::new(move |this| {
            this.layout_state.set_text(&layout_state_text(Some(&layout)));
            this.reset_layout.set_sensitive(true);
            this.layout_status.set_text(&tr!("Login screen display layout saved. It applies the next time the login screen starts."));
        }));
    }

    /// "Reset to Automatic": the login screen arranges the displays itself again.
    pub fn reset_display_layout(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let mut request = Map::new();
        request.insert("displays".into(), Value::Null);
        self.run_helper(request, self.layout_status.clone(), Box::new(|this| {
            this.layout_state.set_text(&layout_state_text(None));
            this.reset_layout.set_sensitive(false);
            this.layout_status.set_text(&tr!("The login screen arranges the displays automatically again."));
        }));
    }

    pub fn close(&self) {
        if let Some(chooser) = self.chooser.take() {
            chooser.close();
        }
    }
}

/// `login_page.build_page("login", host)` with injection.
pub fn build_login_page(host: &Host, options: LoginOptions) -> Result<SettingsPage, String> {
    let controller = LoginSettings::new(host, options)?;
    let scroll = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).build();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(&controller.root));
    let page = SettingsPage::new(scroll);
    let (c1, c2) = (controller.clone(), controller.clone());
    page.set_close(move || c1.close());
    page.set_can_close(move || !c2.busy.get());
    for (key, widget) in controller.search_targets.borrow().iter() {
        page.add_target(key, widget);
    }
    page.set_controller(controller);
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CFG: &str = "ARRANGE: ROW\nALIGN: MIDDLE\nORDER:\n- HDMI-A-1\n- Dell Inc. AW3225QF (DP-2)\nSCALE:\n  DP-2: 1.25\nTRANSFORM:\n  HDMI-A-1: 90\n\
MODE:\n  DP-2:\n    WIDTH: 3840\n    HEIGHT: 2160\n    HZ: 59.94\nVRR_ALWAYS:\n- DP-2\nVRR_OFF:\n- HDMI-A-1\nVRR_AUTO:\n- DP-3\n\
CALLBACK_CMD: \"# tessel-displays primary output begin\\n# output: DP-2\\nxrandr --output DP-2 --primary\\n# tessel-displays primary output end\\nnotify-send x\"\n\
LOG_THRESHOLD: DEBUG\n";

    #[test]
    fn the_request_keeps_only_the_layout_and_the_primary_output() {
        let layout = layout_request(CFG, Some("DP-2")).unwrap();
        for key in ["CALLBACK_CMD", "VRR_ALWAYS", "VRR_OFF", "VRR_AUTO", "LOG_THRESHOLD"] {
            assert!(!layout.contains_key(key), "{key}");
        }
        assert!(layout.keys().all(|key| login_displays::KEYS.contains(&key.as_str())));
        assert_eq!(layout["PRIMARY"], json!("DP-2"));
        assert_eq!(layout["TRANSFORM"], json!({"HDMI-A-1": "90"}));
        assert_eq!(layout["ORDER"], json!(["HDMI-A-1", "Dell Inc. AW3225QF (DP-2)"]));
        assert_eq!(layout["MODE"], json!({"DP-2": {"WIDTH": 3840, "HEIGHT": 2160, "HZ": 59.94}}));
        // What the helper writes is read back by the displays daemon as the same layout.
        let text = login_displays::file_text(&layout);
        let cfg = tessel_displays::daemon::login_screen_cfg(&text).unwrap();
        let user = tessel_displays::daemon::config::Cfg::load(CFG).unwrap();
        assert_eq!((cfg.order, cfg.scales, cfg.modes, cfg.transforms, cfg.disabled, cfg.arrange, cfg.align),
                   (user.order, user.scales, user.modes, user.transforms, user.disabled, user.arrange, user.align));
        assert_eq!((cfg.callback.as_str(), cfg.vrr_always.len()), ("", 0));
    }

    #[test]
    fn no_primary_or_an_unusable_one_is_left_out() {
        assert!(!layout_request(CFG, None).unwrap().contains_key("PRIMARY"));
        assert!(!layout_request(CFG, Some("DP 2; reboot")).unwrap().contains_key("PRIMARY"));
        assert_eq!(layout_request("", Some(" eDP-1 ")).unwrap()["PRIMARY"], json!("eDP-1"));
        assert!(layout_request("[", None).is_err());
        assert!(layout_request("ORDER:\n- \"a\\nb\"\n", None).unwrap_err().contains("ORDER"));
    }

    #[test]
    fn the_state_sentence() {
        assert_eq!(layout_state_text(None), "Automatic: the login screen arranges the displays itself.");
        let with = login_displays::validate(&json!({"PRIMARY": "DP-2"})).unwrap();
        assert_eq!(layout_state_text(Some(&with)), "Using your display layout. Sign-in starts on DP-2.");
        assert_eq!(layout_state_text(Some(&Map::new())), "Using your display layout.");
    }
}
