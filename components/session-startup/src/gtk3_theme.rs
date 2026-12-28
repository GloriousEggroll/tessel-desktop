//! At login (with the icon theme check): make the GTK 3 theme match the
//! saved Light/Dark style, so a stale theme (e.g. KDE's Breeze without
//! breeze-gtk, which leaves GTK 3 apps light) is fixed without toggling the
//! style. The rules are [`tessel_core::gtk_theme`]'s; a run that finds
//! everything in place writes nothing.
use tessel_core::gtk_theme::{self as gtk3, GioThemeSetting, Gtk3Paths, Outcome, ThemeSetting};

pub struct Gtk3Environment {
    /// gsettings `color-scheme` (`None` without the schema).
    pub scheme: Option<String>,
    pub setting: Option<Box<dyn ThemeSetting>>,
    pub paths: Gtk3Paths,
}

impl Gtk3Environment {
    pub fn from_session() -> Self {
        use gio::prelude::*;
        let setting = GioThemeSetting::from_session();
        let scheme = setting.as_ref().and_then(|s| {
            s.0.settings_schema().filter(|schema| schema.has_key("color-scheme")).map(|_| s.0.string("color-scheme").to_string())
        });
        Self { scheme, setting: setting.map(|s| Box::new(s) as Box<dyn ThemeSetting>), paths: Gtk3Paths::from_session() }
    }
}

/// Exit status: 0 nothing to do, set or would set; 1 a write failed.
pub fn main(environment: &Gtk3Environment, apply: bool) -> i32 {
    let Some(scheme) = environment.scheme.as_deref() else { return 0 };
    let setting = environment.setting.as_deref();
    match gtk3::follow_scheme(setting, &environment.paths, scheme, apply) {
        None => 0,
        Some(Outcome::Unchanged(_)) => 0,
        Some(Outcome::UserTheme(theme)) => {
            println!("GTK 3 theme {theme} was chosen by the user; left alone.");
            0
        }
        Some(Outcome::NotInstalled(theme)) => {
            println!("GTK 3 theme {theme} is not installed; GTK 3 theme left alone.");
            0
        }
        Some(Outcome::WouldSet { from, to }) => {
            println!("GTK 3 theme {} does not match the style; would use {to}.", from.as_deref().unwrap_or("(none)"));
            0
        }
        Some(Outcome::Set { from, to, result: Ok(()) }) => {
            println!("GTK 3 theme {} did not match the style; now using {to}.", from.as_deref().unwrap_or("(none)"));
            0
        }
        Some(Outcome::Set { to, result: Err(error), .. }) => {
            eprintln!("GTK 3 theme: switching to {to} failed: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    struct Fake(Rc<RefCell<Vec<String>>>, RefCell<String>);

    impl ThemeSetting for Fake {
        fn get(&self) -> Option<String> { Some(self.1.borrow().clone()) }
        fn set(&self, theme: &str) -> bool {
            self.0.borrow_mut().push(theme.into());
            self.1.replace(theme.into());
            true
        }
    }

    fn environment(name: &str, scheme: Option<&str>, theme: &str) -> (Gtk3Environment, Rc<RefCell<Vec<String>>>, PathBuf) {
        let root = std::env::temp_dir().join(format!("session-gtk3-theme-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for installed in [gtk3::LIGHT, gtk3::DARK] {
            std::fs::create_dir_all(root.join("themes").join(installed).join("gtk-3.0")).unwrap();
            std::fs::write(root.join("themes").join(installed).join("gtk-3.0/gtk.css"), "").unwrap();
        }
        let writes = Rc::new(RefCell::new(Vec::new()));
        let paths = Gtk3Paths { theme_dirs: vec![root.join("themes")], config_home: root.join("config") };
        let environment = Gtk3Environment { scheme: scheme.map(str::to_owned),
                                            setting: Some(Box::new(Fake(writes.clone(), RefCell::new(theme.into())))), paths };
        (environment, writes, root)
    }

    #[test]
    fn login_fixes_a_stale_theme_once_and_then_does_nothing() {
        let (environment, writes, root) = environment("stale", Some("prefer-dark"), "Breeze");
        assert_eq!(main(&environment, false), 0);
        assert!(writes.borrow().is_empty());
        assert_eq!(main(&environment, true), 0);
        assert_eq!(*writes.borrow(), [gtk3::DARK]);
        let ini = std::fs::read_to_string(root.join("config/gtk-3.0/settings.ini")).unwrap();
        assert_eq!(ini, "[Settings]\ngtk-theme-name=adw-gtk3-dark\ngtk-application-prefer-dark-theme=1\n");
        assert_eq!(main(&environment, true), 0);
        assert_eq!(writes.borrow().len(), 1);
    }

    #[test]
    fn automatic_or_no_schema_changes_nothing() {
        for scheme in [Some("default"), None] {
            let (environment, writes, root) = environment("auto", scheme, "Breeze");
            assert_eq!(main(&environment, true), 0);
            assert!(writes.borrow().is_empty());
            assert!(!root.join("config/gtk-3.0/settings.ini").exists());
        }
    }
}
