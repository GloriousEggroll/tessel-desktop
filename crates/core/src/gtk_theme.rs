//! The GTK 3 theme that follows Tessel's light/dark style.
//!
//! GTK 3 ignores `org.gnome.desktop.interface color-scheme`: it is light or
//! dark only through its theme (and `gtk-application-prefer-dark-theme`).
//! When the style changes to Light or Dark (Global Settings, Welcome, Day &
//! Night) and at login, Tessel sets the GTK 3 theme to `adw-gtk3` or
//! `adw-gtk3-dark`, but only when that theme is installed and the current
//! GTK 3 theme is one Tessel may replace: an `adw-gtk3` variant, an
//! `Adwaita` variant, none, or a theme that is not installed (e.g. `Breeze`
//! left behind by KDE without breeze-gtk). Any other installed theme was
//! chosen by the user and is left alone. Automatic changes nothing: it
//! follows the GTK theme.
//!
//! The theme is written where GTK 3 reads it: gsettings
//! `org.gnome.desktop.interface gtk-theme` (what GTK uses on Wayland) and
//! `gtk-theme-name` plus `gtk-application-prefer-dark-theme` in
//! `$XDG_CONFIG_HOME/gtk-3.0/settings.ini` (edited in place). Everything
//! takes explicit paths and a fakeable setting, so tests never touch the
//! real ones.
use std::path::{Path, PathBuf};

use crate::icon_theme::{ini_get, write_ini_values, INI_SECTION};

/// The light and dark theme Tessel uses.
pub const LIGHT: &str = "adw-gtk3";
pub const DARK: &str = "adw-gtk3-dark";
/// `org.gnome.desktop.interface` key.
pub const GSETTINGS_KEY: &str = "gtk-theme";
/// `[Settings]` keys of `gtk-3.0/settings.ini`.
pub const INI_THEME_KEY: &str = "gtk-theme-name";
pub const INI_PREFER_DARK_KEY: &str = "gtk-application-prefer-dark-theme";
/// Themes compiled into GTK 3 besides Adwaita: installed without a directory.
pub const BUILTIN: [&str; 2] = ["HighContrast", "HighContrastInverse"];

/// `prefer-dark` → dark, `prefer-light` → light, anything else (Automatic) → `None`.
pub fn scheme_is_dark(scheme: &str) -> Option<bool> {
    match scheme {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        _ => None,
    }
}

/// `$XDG_DATA_HOME/themes`, `~/.themes`, `$XDG_DATA_DIRS/*/themes` (GTK 3's order).
pub fn search_dirs() -> Vec<PathBuf> {
    let data_dirs: Vec<PathBuf> = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into())
        .split(':').filter(|p| !p.is_empty()).map(PathBuf::from).collect();
    search_dirs_for(&crate::paths::data_home(), &crate::paths::home(), &data_dirs)
}

pub fn search_dirs_for(data_home: &Path, home: &Path, data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = vec![data_home.join("themes"), home.join(".themes")];
    dirs.extend(data_dirs.iter().map(|d| d.join("themes")));
    let mut seen = Vec::new();
    dirs.retain(|d| if seen.contains(d) { false } else { seen.push(d.clone()); true });
    dirs
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains('/')
}

/// Whether GTK 3 can load `name`: built in, or a `<dir>/<name>/gtk-3.*/gtk.css`
/// (a directory with only key bindings or GTK 2 files is no GTK 3 theme).
pub fn is_installed(dirs: &[PathBuf], name: &str) -> bool {
    if BUILTIN.contains(&name) || name == "Adwaita" {
        return true;
    }
    valid_name(name) && dirs.iter().any(|dir| {
        std::fs::read_dir(dir.join(name)).into_iter().flatten().flatten().any(|entry| {
            entry.file_name().to_str().is_some_and(|n| n.starts_with("gtk-3.")) && entry.path().join("gtk.css").is_file()
        })
    })
}

/// Whether Tessel may replace the GTK 3 theme `name` (`None` = not set).
pub fn replaceable(dirs: &[PathBuf], name: Option<&str>) -> bool {
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else { return true };
    let lower = name.to_ascii_lowercase();
    lower.starts_with("adw-gtk3") || lower.starts_with("adwaita") || !is_installed(dirs, name)
}

/// The gsettings key (tests use a fake).
pub trait ThemeSetting {
    fn get(&self) -> Option<String>;
    fn set(&self, theme: &str) -> bool;
}

pub struct GioThemeSetting(pub gio::Settings);

impl GioThemeSetting {
    /// The shared interface settings when the schema has `gtk-theme`.
    pub fn from_session() -> Option<Self> {
        let schema = gio::SettingsSchemaSource::default()?.lookup("org.gnome.desktop.interface", true)?;
        schema.has_key(GSETTINGS_KEY).then(|| Self(gio::Settings::new("org.gnome.desktop.interface")))
    }
}

impl ThemeSetting for GioThemeSetting {
    fn get(&self) -> Option<String> {
        use gio::prelude::*;
        Some(self.0.string(GSETTINGS_KEY).to_string())
    }

    fn set(&self, theme: &str) -> bool {
        use gio::prelude::*;
        let ok = self.0.set_string(GSETTINGS_KEY, theme).is_ok();
        // Callers may exit right away (the login check): write it out now.
        gio::Settings::sync();
        ok
    }
}

/// Where the themes and the GTK 3 settings are.
#[derive(Clone, Debug)]
pub struct Gtk3Paths {
    pub theme_dirs: Vec<PathBuf>,
    pub config_home: PathBuf,
}

impl Gtk3Paths {
    pub fn from_session() -> Self {
        Self { theme_dirs: search_dirs(), config_home: crate::paths::config_home() }
    }

    pub fn ini(&self) -> PathBuf {
        self.config_home.join("gtk-3.0/settings.ini")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Already the wanted theme everywhere.
    Unchanged(String),
    /// `to` is set now (`Err` lists what could not be written).
    Set { from: Option<String>, to: String, result: Result<(), String> },
    /// Would set (`apply` false).
    WouldSet { from: Option<String>, to: String },
    /// An installed theme the user chose: left alone.
    UserTheme(String),
    /// The wanted adw-gtk3 variant is not installed: nothing changed.
    NotInstalled(String),
}

fn truthy(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Make the GTK 3 theme follow a dark (`true`) or light style, when allowed.
pub fn follow(setting: Option<&dyn ThemeSetting>, paths: &Gtk3Paths, dark: bool, apply: bool) -> Outcome {
    let to = if dark { DARK } else { LIGHT };
    if !is_installed(&paths.theme_dirs, to) {
        return Outcome::NotInstalled(to.to_owned());
    }
    let ini_path = paths.ini();
    let ini_text = std::fs::read_to_string(&ini_path).unwrap_or_default();
    let ini_theme = ini_get(&ini_text, INI_SECTION, INI_THEME_KEY).filter(|v| !v.is_empty());
    let gsettings = setting.and_then(|s| s.get()).filter(|v| !v.trim().is_empty());
    // A theme named in either place that the user chose keeps both as they are.
    for current in [&gsettings, &ini_theme].into_iter().flatten() {
        if !replaceable(&paths.theme_dirs, Some(current)) {
            return Outcome::UserTheme(current.clone());
        }
    }
    let set_gsettings = setting.is_some() && gsettings.as_deref() != Some(to);
    let mut ini_values: Vec<(&str, &str)> = Vec::new();
    if ini_theme.as_deref() != Some(to) {
        ini_values.push((INI_THEME_KEY, to));
    }
    let prefer = ini_get(&ini_text, INI_SECTION, INI_PREFER_DARK_KEY);
    if prefer.as_deref().and_then(truthy) != Some(dark) {
        ini_values.push((INI_PREFER_DARK_KEY, if dark { "1" } else { "0" }));
    }
    if !set_gsettings && ini_values.is_empty() {
        return Outcome::Unchanged(to.to_owned());
    }
    let from = gsettings.or(ini_theme).filter(|f| f != to);
    if !apply {
        return Outcome::WouldSet { from, to: to.to_owned() };
    }
    let mut errors = Vec::new();
    if set_gsettings && !setting.is_some_and(|s| s.set(to)) {
        errors.push(format!("could not set gsettings {GSETTINGS_KEY}"));
    }
    if !ini_values.is_empty() {
        if let Err(error) = write_ini_values(&ini_path, INI_SECTION, &ini_values) {
            errors.push(crate::pyerr::os_error_path(&error, &ini_path));
        }
    }
    let result = if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) };
    Outcome::Set { from, to: to.to_owned(), result }
}

/// [`follow`] for a `color-scheme` value; `None` for Automatic.
pub fn follow_scheme(setting: Option<&dyn ThemeSetting>, paths: &Gtk3Paths, scheme: &str, apply: bool) -> Option<Outcome> {
    scheme_is_dark(scheme).map(|dark| follow(setting, paths, dark, apply))
}

/// [`follow_scheme`] on the session's gsettings and files (after the
/// style was set there). Failures are logged; nothing is returned.
pub fn follow_scheme_in_session(scheme: &str) {
    if scheme_is_dark(scheme).is_none() {
        return;
    }
    let setting = GioThemeSetting::from_session();
    let outcome = follow_scheme(setting.as_ref().map(|s| s as &dyn ThemeSetting), &Gtk3Paths::from_session(), scheme, true);
    if let Some(Outcome::Set { to, result: Err(error), .. }) = outcome {
        eprintln!("GTK 3 theme: could not switch to {to}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suite-gtk3-theme-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn install(themes: &Path, name: &str) {
        std::fs::create_dir_all(themes.join(name).join("gtk-3.0")).unwrap();
        std::fs::write(themes.join(name).join("gtk-3.0/gtk.css"), "").unwrap();
    }

    #[derive(Default)]
    struct Fake {
        value: RefCell<Option<String>>,
        writes: RefCell<Vec<String>>,
        fail: bool,
    }

    impl ThemeSetting for Fake {
        fn get(&self) -> Option<String> { self.value.borrow().clone() }
        fn set(&self, theme: &str) -> bool {
            self.writes.borrow_mut().push(theme.into());
            if !self.fail {
                self.value.replace(Some(theme.into()));
            }
            !self.fail
        }
    }

    fn fake(value: &str) -> Fake {
        Fake { value: RefCell::new(Some(value.into())), ..Fake::default() }
    }

    /// A temp root with adw-gtk3, adw-gtk3-dark and `others` installed.
    fn paths(name: &str, others: &[&str]) -> Gtk3Paths {
        let root = scratch(name);
        let themes = root.join("usr/themes");
        for theme in [LIGHT, DARK].iter().chain(others) {
            install(&themes, theme);
        }
        Gtk3Paths { theme_dirs: vec![root.join("data/themes"), themes], config_home: root.join("config") }
    }

    fn ini(paths: &Gtk3Paths) -> String {
        std::fs::read_to_string(paths.ini()).unwrap_or_default()
    }

    #[test]
    fn installed_needs_a_gtk3_stylesheet_and_builtins_count() {
        let p = paths("installed", &["Mine"]);
        let themes = &p.theme_dirs[1];
        std::fs::create_dir_all(themes.join("Keys/gtk-3.0")).unwrap();
        std::fs::write(themes.join("Keys/gtk-3.0/gtk-keys.css"), "").unwrap();
        std::fs::create_dir_all(themes.join("Gtk2/gtk-2.0")).unwrap();
        std::fs::create_dir_all(themes.join("Minor/gtk-3.20")).unwrap();
        std::fs::write(themes.join("Minor/gtk-3.20/gtk.css"), "").unwrap();
        let dirs = &p.theme_dirs;
        assert!(is_installed(dirs, "Mine") && is_installed(dirs, "Minor") && is_installed(dirs, LIGHT));
        assert!(!is_installed(dirs, "Keys") && !is_installed(dirs, "Gtk2") && !is_installed(dirs, "Breeze"));
        assert!(is_installed(dirs, "Adwaita") && is_installed(dirs, "HighContrast"));
        assert!(!is_installed(dirs, "../usr") && !is_installed(dirs, ""));
    }

    #[test]
    fn replaceable_themes_are_adw_gtk3_adwaita_empty_and_missing_ones() {
        let p = paths("replaceable", &["Mine"]);
        let dirs = &p.theme_dirs;
        for name in [None, Some(""), Some("  "), Some("adw-gtk3"), Some("ADW-GTK3-dark"), Some("Adwaita"),
                     Some("adwaita-dark"), Some("Breeze"), Some("Nobara")] {
            assert!(replaceable(dirs, name), "{name:?}");
        }
        for name in ["Mine", "HighContrast"] {
            assert!(!replaceable(dirs, Some(name)), "{name}");
        }
    }

    #[test]
    fn search_dirs_follow_gtk3_order_without_duplicates() {
        let dirs = search_dirs_for(Path::new("/h/.local/share"), Path::new("/h"),
                                   &[PathBuf::from("/usr/share"), PathBuf::from("/usr/share"), PathBuf::from("/opt")]);
        assert_eq!(dirs, [PathBuf::from("/h/.local/share/themes"), PathBuf::from("/h/.themes"),
                          PathBuf::from("/usr/share/themes"), PathBuf::from("/opt/themes")]);
    }

    #[test]
    fn a_missing_breeze_becomes_adw_gtk3_dark_in_gsettings_and_settings_ini() {
        // #109: KDE left Breeze (breeze-gtk not installed), GTK 3 fell back to light Adwaita.
        let p = paths("breeze", &[]);
        std::fs::create_dir_all(p.config_home.join("gtk-3.0")).unwrap();
        std::fs::write(p.ini(), "[Settings]\n# mine\ngtk-theme-name=Breeze\ngtk-icon-theme-name=Papirus-Dark\n\n[Other]\nx=1\n").unwrap();
        let setting = fake("Breeze");
        let outcome = follow(Some(&setting), &p, true, true);
        assert_eq!(outcome, Outcome::Set { from: Some("Breeze".into()), to: DARK.into(), result: Ok(()) });
        assert_eq!(*setting.writes.borrow(), [DARK]);
        assert_eq!(ini(&p), "[Settings]\n# mine\ngtk-theme-name=adw-gtk3-dark\ngtk-icon-theme-name=Papirus-Dark\n\
                             gtk-application-prefer-dark-theme=1\n\n[Other]\nx=1\n");
        // Idempotent: a second run (the next login) writes nothing.
        let before = std::fs::metadata(p.ini()).unwrap().modified().unwrap();
        assert_eq!(follow(Some(&setting), &p, true, true), Outcome::Unchanged(DARK.into()));
        assert_eq!(setting.writes.borrow().len(), 1);
        assert_eq!(std::fs::metadata(p.ini()).unwrap().modified().unwrap(), before);
        // Light again.
        assert_eq!(follow(Some(&setting), &p, false, true),
                   Outcome::Set { from: Some(DARK.into()), to: LIGHT.into(), result: Ok(()) });
        assert!(ini(&p).contains("gtk-theme-name=adw-gtk3\n") && ini(&p).contains("gtk-application-prefer-dark-theme=0\n"));
    }

    #[test]
    fn a_missing_settings_ini_is_created_and_an_existing_prefer_dark_true_is_kept() {
        let p = paths("create", &[]);
        let setting = fake("Adwaita");
        assert!(matches!(follow(Some(&setting), &p, false, true), Outcome::Set { result: Ok(()), .. }));
        assert_eq!(ini(&p), "[Settings]\ngtk-theme-name=adw-gtk3\ngtk-application-prefer-dark-theme=0\n");

        let p = paths("keep-true", &[]);
        std::fs::create_dir_all(p.config_home.join("gtk-3.0")).unwrap();
        std::fs::write(p.ini(), "[Settings]\ngtk-application-prefer-dark-theme=true\ngtk-theme-name=adw-gtk3-dark\n").unwrap();
        assert_eq!(follow(Some(&fake(DARK)), &p, true, true), Outcome::Unchanged(DARK.into()));
        assert_eq!(ini(&p), "[Settings]\ngtk-application-prefer-dark-theme=true\ngtk-theme-name=adw-gtk3-dark\n");
    }

    #[test]
    fn a_theme_the_user_chose_is_left_alone_in_both_places() {
        let p = paths("user", &["Mine"]);
        std::fs::create_dir_all(p.config_home.join("gtk-3.0")).unwrap();
        std::fs::write(p.ini(), "[Settings]\ngtk-theme-name=Mine\n").unwrap();
        let setting = fake("Adwaita");
        assert_eq!(follow(Some(&setting), &p, true, true), Outcome::UserTheme("Mine".into()));
        assert!(setting.writes.borrow().is_empty());
        assert_eq!(ini(&p), "[Settings]\ngtk-theme-name=Mine\n");
        let setting = fake("Mine");
        std::fs::remove_file(p.ini()).unwrap();
        assert_eq!(follow(Some(&setting), &p, true, true), Outcome::UserTheme("Mine".into()));
        assert!(!p.ini().exists());
    }

    #[test]
    fn nothing_changes_when_adw_gtk3_is_not_installed() {
        let root = scratch("absent");
        let p = Gtk3Paths { theme_dirs: vec![root.join("themes")], config_home: root.join("config") };
        let setting = fake("Breeze");
        assert_eq!(follow(Some(&setting), &p, true, true), Outcome::NotInstalled(DARK.into()));
        assert!(setting.writes.borrow().is_empty() && !p.ini().exists());
    }

    #[test]
    fn automatic_changes_nothing_and_check_mode_only_reports() {
        let p = paths("auto", &[]);
        let setting = fake("Breeze");
        assert_eq!(follow_scheme(Some(&setting), &p, "default", true), None);
        assert_eq!(follow_scheme(Some(&setting), &p, "prefer-dark", false),
                   Some(Outcome::WouldSet { from: Some("Breeze".into()), to: DARK.into() }));
        assert!(setting.writes.borrow().is_empty() && !p.ini().exists());
    }

    #[test]
    fn without_gsettings_only_settings_ini_is_written_and_failures_are_reported() {
        let p = paths("no-gsettings", &[]);
        assert!(matches!(follow(None, &p, true, true), Outcome::Set { from: None, result: Ok(()), .. }));
        assert!(ini(&p).contains("gtk-theme-name=adw-gtk3-dark\n"));

        let p = paths("fail", &[]);
        let setting = Fake { value: RefCell::new(Some("Adwaita".into())), fail: true, ..Fake::default() };
        let Outcome::Set { result: Err(error), .. } = follow(Some(&setting), &p, true, true) else { panic!() };
        assert!(error.contains("gsettings gtk-theme"), "{error}");
        // settings.ini is still written.
        assert!(ini(&p).contains("gtk-theme-name=adw-gtk3-dark\n"));
    }
}
