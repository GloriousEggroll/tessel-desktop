//! The keyboard shortcuts of Settings' info buttons (issue #127,
//! `gs_base::info`), read from the same rc.xml and tiling keys as the
//! Keyboard Shortcuts page, so a key changed there shows at once.
use std::rc::Rc;

use gs_base::info::{InfoKey, InfoShortcut, KeyState};

use crate::shortcuts_model::{default_keybinds, describe, display_key_with, normalize, Keybinds, Shortcut, ShortcutStore, Shortcuts};

fn translate(text: &str) -> String { tessel_core::i18n::translate(text) }

/// Whether `shortcut` is one asked for as `id`: its English description
/// ("Switch to workspace {value1}" takes every number) or that description
/// with its values ("Switch to workspace 1").
pub fn matches(shortcut: &Shortcut, id: &str) -> bool {
    shortcut.name.is_empty() && (shortcut.description == id || shortcut.formatted() == id)
}

pub fn state(shortcut: &Shortcut) -> KeyState {
    if shortcut.active {
        KeyState::On
    } else if shortcut.shadowed {
        KeyState::OffWhileTiling
    } else if shortcut.source == "tiling" {
        KeyState::WithTiling
    } else {
        KeyState::Off
    }
}

/// The shortcuts for `ids`, in that order: each with its keys as Keyboard
/// Shortcuts lists them, a key that works first. A key listed twice for the
/// same thing (the workspace keys of the suite and of tiling) shows once,
/// with the state that works.
pub fn lookup(shortcuts: &[Shortcut], ids: &[&str]) -> Vec<InfoShortcut> { lookup_with(shortcuts, ids, &[]) }

/// [`lookup`] that also lists a tessel-wc default (`defaults`, e.g. Super+Left
/// snapping left) whose key a window tiling shortcut has taken: tessel-wc
/// drops such a default, so the list of shortcuts no longer has it.
pub fn lookup_with(shortcuts: &[Shortcut], ids: &[&str], defaults: &[(String, Vec<crate::labwc_settings::Action>)]) -> Vec<InfoShortcut> {
    let tiling_now: Vec<String> = shortcuts.iter().filter(|s| s.source == "tiling" && s.active).map(|s| normalize(&s.key)).collect();
    let taken: Vec<Shortcut> = defaults.iter().filter_map(|(key, actions)| {
        let first = actions.first()?;
        tiling_now.contains(&normalize(key)).then_some(())?;
        let (_group, description, values) = describe(&first.name, &first.attributes, &[]);
        Some(Shortcut { key: key.clone(), description, values, source: "default".into(), active: false, shadowed: true, ..Default::default() })
    }).collect();
    ids.iter().map(|id| {
        let found: Vec<&Shortcut> = shortcuts.iter().chain(&taken).filter(|s| matches(s, id)).collect();
        let label = found.first().map(|s| s.translated()).unwrap_or_else(|| translate(id));
        let mut keys: Vec<(String, InfoKey)> = Vec::new();
        for shortcut in found {
            let normal = normalize(&shortcut.key);
            let key = InfoKey { key: display_key_with(&shortcut.key, &translate), state: state(shortcut) };
            match keys.iter_mut().find(|(n, _)| *n == normal) {
                Some(slot) => {
                    if key.state == KeyState::On {
                        slot.1 = key;
                    }
                }
                None => keys.push((normal, key)),
            }
        }
        // Stable: keys that work first, the rest in the page's order.
        keys.sort_by_key(|(_, key)| key.state != KeyState::On);
        InfoShortcut { id: id.to_string(), label, keys: keys.into_iter().map(|(_, key)| key).collect() }
    }).collect()
}

/// The shortcuts for `ids` from `store` now.
pub fn current(store: &dyn Shortcuts, ids: &[&str], defaults: &Keybinds) -> Result<Vec<InfoShortcut>, String> {
    store.load().map(|shortcuts| lookup_with(&shortcuts, ids, defaults)).map_err(|error| error.to_string())
}

/// Let the info buttons read the session's shortcuts (rc.xml and the tiling
/// preferences, as the Keyboard Shortcuts page does).
pub fn install() {
    install_store(Rc::new(|| Box::new(ShortcutStore::new(None, None)) as Box<dyn Shortcuts>), Rc::new(default_keybinds));
}

/// [`install`] unless a source is set already (pages call this; tests set their own first).
pub fn ensure_installed() {
    if !gs_base::info::has_shortcut_source() {
        install();
    }
}

/// [`install`] with the store and tessel-wc defaults made by `store` and
/// `defaults` each time (tests).
pub fn install_store(store: Rc<dyn Fn() -> Box<dyn Shortcuts>>, defaults: Rc<dyn Fn() -> Keybinds>) {
    gs_base::info::set_shortcut_source(Rc::new(move |ids: &[&str]| current(store().as_ref(), ids, &defaults())));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts_model::{collect, collect_with, tests::suite_block, tiling_bindings, FALLBACK_DEFAULTS};
    use crate::labwc_settings::Action;
    use gs_base::info::FEATURES;

    fn fallback() -> Keybinds {
        crate::shortcuts_model::default_keybinds_from(std::path::Path::new("/nonexistent/rc.xml.all"))
    }

    /// The keyboard part of the rc.xml Tessel ships (packaging/defaults), with
    /// tessel-configure-session's block, and `tiling` when tiling is on.
    fn shipped_rc(tiling: Option<&str>) -> String {
        let packaged = include_str!("../../../../packaging/defaults/tessel-wc/rc.xml");
        let start = packaged.find("<keyboard>").unwrap() + "<keyboard>".len();
        let end = packaged.find("</keyboard>").unwrap();
        let keys = packaged[start..end].replace("@BIN@", "/usr/bin");
        format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <keyboard>{keys}\n    {}\n{}  </keyboard>\n</labwc_config>\n",
                suite_block(), tiling.unwrap_or(""))
    }

    /// The tiling block as tessel-tiling writes it (shipped keys).
    fn tiling_block() -> String {
        let launcher = tessel_core::paths::program("tessel-tiling");
        format!("    <!-- Tessel Tiling keyboard begin -->\n{}\n    <!-- Tessel Tiling keyboard end -->\n",
                tessel_tiling::bindings::keyboard_xml(&launcher))
    }

    fn info(rc: &str, ids: &[&str]) -> Vec<InfoShortcut> {
        lookup_with(&collect(rc.as_bytes(), &tiling_bindings(), Some(&fallback())).unwrap(), ids, &fallback())
    }

    fn keys(item: &InfoShortcut) -> Vec<(String, KeyState)> {
        item.keys.iter().map(|k| (k.key.clone(), k.state)).collect()
    }

    #[test]
    fn every_feature_shortcut_has_a_shipped_key() {
        assert!(FALLBACK_DEFAULTS.len() > 10);
        for rc in [shipped_rc(None), shipped_rc(Some(&tiling_block()))] {
            for (_, feature) in FEATURES {
                for item in info(&rc, feature.ids) {
                    assert!(!item.keys.is_empty(), "{}: no key for {:?}", feature.key, item.id);
                }
            }
        }
    }

    #[test]
    fn capture_keys_come_from_rc_xml_and_follow_a_rebind() {
        let ids = ["Take a screenshot", "Capture an area", "Capture a window", "Start or stop screen recording"];
        let rc = shipped_rc(None);
        let found = info(&rc, &ids);
        assert_eq!(found.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
                   ["Take a screenshot", "Capture an area", "Capture a window", "Start or stop screen recording"]);
        assert_eq!(keys(&found[1]), [("Ctrl + Print Screen".to_string(), KeyState::On)]);
        assert_eq!(keys(&found[3]), [("Alt + F9".to_string(), KeyState::On)]);
        // Rebound on Keyboard Shortcuts: the new key, not the shipped one.
        let rebound = rc.replace("<keybind key=\"C-Print\">", "<keybind key=\"W-S-s\">");
        assert_eq!(keys(&info(&rebound, &["Capture an area"])[0]), [("Super + Shift + S".to_string(), KeyState::On)]);
        // Removed: listed without a key.
        let removed = rc.replace("<keybind key=\"C-Print\"><action name=\"Execute\"><command>/usr/bin/tessel-capture --capture area</command></action></keybind>", "");
        assert_ne!(removed, rc);
        let item = &info(&removed, &["Capture an area"])[0];
        assert!(item.keys.is_empty());
        assert_eq!(item.label, "Capture an area");
    }

    #[test]
    fn a_key_shadowed_by_tiling_says_so() {
        // Super+Shift+Left moves the window to the previous monitor; tiling swaps tiles with it while it is on.
        let ids = ["Move window to the previous monitor", "Swap window left"];
        let off = info(&shipped_rc(None), &ids);
        assert_eq!(keys(&off[0]), [("Super + Shift + Left".to_string(), KeyState::On)]);
        assert_eq!(keys(&off[1]), [("Super + Shift + Left".to_string(), KeyState::WithTiling)]);
        let on = info(&shipped_rc(Some(&tiling_block())), &ids);
        assert_eq!(keys(&on[0]), [("Super + Shift + Left".to_string(), KeyState::OffWhileTiling)]);
        assert_eq!(keys(&on[1]), [("Super + Shift + Left".to_string(), KeyState::On)]);
    }

    /// Issue #126: Activities is on Super+Shift+W, which tiling leaves alone:
    /// it works with tiling on or off, and Super+W parks the window with tiling on.
    #[test]
    fn activities_works_with_tiling_on_or_off() {
        let ids = ["Show all open windows (Activities)", "Park window (keep the application running)"];
        for (rc, park) in [(shipped_rc(None), KeyState::WithTiling), (shipped_rc(Some(&tiling_block())), KeyState::On)] {
            let found = info(&rc, &ids);
            assert_eq!(keys(&found[0]), [("Super + Shift + W".to_string(), KeyState::On)]);
            assert_eq!(keys(&found[1]), [("Super + W".to_string(), park)]);
        }
    }

    /// Issue #114: the snap layouts info lists the editor's key.
    #[test]
    fn snap_layouts_list_the_editor_key() {
        let snap = gs_base::info::feature("snap").unwrap();
        assert!(snap.ids.contains(&"Open the snap layout editor"));
        for rc in [shipped_rc(None), shipped_rc(Some(&tiling_block()))] {
            let found = info(&rc, &["Open the snap layout editor"]);
            assert_eq!(keys(&found[0]), [("Super + Shift + T".to_string(), KeyState::On)]);
        }
    }

    #[test]
    fn a_default_that_tiling_takes_over_is_off_while_tiling_is_on() {
        let off = info(&shipped_rc(None), &["Snap window to the left"]);
        assert_eq!(keys(&off[0]), [("Super + Left".to_string(), KeyState::On)]);
        let on = info(&shipped_rc(Some(&tiling_block())), &["Snap window to the left", "Focus window left"]);
        assert_eq!(keys(&on[0]), [("Super + Left".to_string(), KeyState::OffWhileTiling)]);
        assert_eq!(keys(&on[1]), [("Super + Left".to_string(), KeyState::On)]);
        // Without the defaults it is simply not there.
        let items = collect(shipped_rc(Some(&tiling_block())).as_bytes(), &tiling_bindings(), Some(&fallback())).unwrap();
        assert!(lookup(&items, &["Snap window to the left"])[0].keys.is_empty());
    }

    #[test]
    fn a_key_both_lists_have_shows_once_with_the_state_that_works() {
        for rc in [shipped_rc(None), shipped_rc(Some(&tiling_block()))] {
            let found = info(&rc, &["Switch to workspace 1", "Switch to the next workspace"]);
            assert_eq!(keys(&found[0]), [("Super + 1".to_string(), KeyState::On)]);
            assert_eq!(found[0].label, "Switch to workspace 1");
            // Super+Ctrl+Right is the window group's while tiling is on; Ctrl+Alt+Right always works.
            let next = keys(&found[1]);
            assert_eq!(next[0].1, KeyState::On, "{next:?}");
            assert!(next.contains(&("Ctrl + Alt + Right".to_string(), KeyState::On)), "{next:?}");
        }
        let on = keys(&info(&shipped_rc(Some(&tiling_block())), &["Switch to the next workspace"])[0]);
        assert!(on.contains(&("Super + Ctrl + Right".to_string(), KeyState::OffWhileTiling)), "{on:?}");
    }

    #[test]
    fn tiling_keys_chosen_while_tiling_is_off_are_shown() {
        let mut chosen = tessel_tiling::bindings::KeyMap::new();
        chosen.insert("W-t".into(), "W-y".into());
        let items = collect_with(shipped_rc(None).as_bytes(), &tiling_bindings(), Some(&fallback()), &chosen).unwrap();
        let found = lookup(&items, &["Toggle this window between tiled and floating"]);
        assert_eq!(keys(&found[0]), [("Super + Y".to_string(), KeyState::WithTiling)]);
    }

    #[test]
    fn a_template_id_takes_every_value_and_custom_names_never_match() {
        let rc = shipped_rc(None);
        let all = info(&rc, &["Switch to workspace {value1}"]);
        assert_eq!(all[0].keys.len(), 10);
        assert_eq!(all[0].keys[0].key, "Super + 1");
        let mut custom = Shortcut { description: "Take a screenshot".into(), name: "My screenshot".into(), key: "W-p".into(), active: true,
                                    ..Default::default() };
        assert!(!matches(&custom, "Take a screenshot"));
        custom.name.clear();
        assert!(matches(&custom, "Take a screenshot"));
        let unknown = lookup(&[], &["Lock screen"]);
        assert_eq!((unknown[0].label.as_str(), unknown[0].keys.len()), ("Lock screen", 0));
    }

    #[test]
    fn the_store_is_read_each_time() {
        struct Fake(std::cell::RefCell<String>);
        impl Shortcuts for Fake {
            fn load(&self) -> crate::compat::Result<Vec<Shortcut>> { collect(self.0.borrow().as_bytes(), &[], Some(&Vec::new())) }
            fn rebind(&self, _: &Shortcut, _: &str, _: Option<crate::labwc_settings::Done>) -> crate::compat::Result<()> { Ok(()) }
            fn reset(&self, _: &Shortcut, _: Option<crate::labwc_settings::Done>) -> crate::compat::Result<Option<Shortcut>> { Ok(None) }
            fn reset_all(&self, _: Option<crate::shortcuts_model::ResetDone>) -> crate::compat::Result<()> { Ok(()) }
            fn add(&self, _: &str, _: &str, _: &str, _: Option<crate::labwc_settings::Done>) -> crate::compat::Result<()> { Ok(()) }
            fn add_actions(&self, _: &[Action], _: &str, _: Option<crate::labwc_settings::Done>) -> crate::compat::Result<()> { Ok(()) }
            fn remove(&self, _: &Shortcut, _: Option<crate::labwc_settings::Done>) -> crate::compat::Result<()> { Ok(()) }
        }
        let fake = Fake(std::cell::RefCell::new(
            r#"<labwc_config><keyboard><keybind key="W-l"><action name="Execute" command="/usr/bin/tessel-shell-lock"/></keybind></keyboard></labwc_config>"#.into()));
        // The tiling block's own lock key is listed for when tiling is on.
        assert_eq!(keys(&current(&fake, &["Lock screen"], &Vec::new()).unwrap()[0]),
                   [("Super + L".to_string(), KeyState::On), ("Super + Ctrl + L".to_string(), KeyState::WithTiling)]);
        let rebound = fake.0.borrow().replace("W-l", "C-A-l");
        fake.0.replace(rebound);
        assert_eq!(keys(&current(&fake, &["Lock screen"], &Vec::new()).unwrap()[0])[0], ("Ctrl + Alt + L".to_string(), KeyState::On));
        fake.0.replace("<labwc_config><keyboard><bad".into());
        assert!(current(&fake, &["Lock screen"], &Vec::new()).is_err());
    }
}
