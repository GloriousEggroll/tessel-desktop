//! Port of test_dock_config.py.

use serde_json::{json, Value};

use super::config::*;
use super::ordered::OrderedMap;
use super::testutil::TempDir;

fn from(value: Value) -> DockConfig {
    DockConfig::from_value(&value).unwrap()
}

fn rejects(value: Value) {
    assert!(DockConfig::from_value(&value).is_err(), "accepted {value}");
}

fn store(dir: &TempDir) -> ConfigStore {
    ConfigStore::new(dir.join("config.json"))
}

fn s(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

struct FakeCatalog(Vec<&'static str>);

impl PinCatalog for FakeCatalog {
    fn get_id(&self, id: &str) -> Option<String> {
        self.0.iter().find(|x| **x == id).map(|x| x.to_string())
    }
    fn resolve_id(&self, value: &str) -> Option<String> {
        self.get_id(value).or_else(|| self.get_id(&format!("{value}.desktop")))
    }
}

#[test]
fn bar_border_defaults_validation_and_persistence() {
    let config = from(json!({}));
    assert!(!config.bar_border_enabled);
    assert_eq!(config.bar_border_sides, s(&["top", "bottom", "left", "right"]));
    let dir = TempDir::new();
    let mut store = ConfigStore::new(dir.join("dock.json"));
    store
        .save(&DockConfig {
            bar_border_enabled: true,
            bar_border_sides: s(&["right", "top", "right"]),
            bar_border_color: "#AaBbCc".into(),
            ..Default::default()
        })
        .unwrap();
    let saved = store.load(None, None);
    assert!(saved.bar_border_enabled);
    assert_eq!(saved.bar_border_sides, s(&["top", "right"]));
    assert_eq!(saved.bar_border_color, "#aabbcc");
    saved.for_monitor("DP-1").bar_border_sides.clear();
    assert_eq!(saved.bar_border_sides, s(&["top", "right"]));
    for (field, bad) in [
        ("bar_border_enabled", json!(1)),
        ("bar_border_sides", json!("top")),
        ("bar_border_sides", json!([null])),
        ("bar_border_sides", json!(["start"])),
        ("bar_border_sides", json!([{}])),
        ("bar_border_color", json!("red")),
        ("bar_border_color", json!(null)),
        ("bar_border_color", json!("#abcdef;")),
    ] {
        rejects(json!({ field: bad }));
    }
}

#[test]
fn default_app_visibility_defaults_empty_and_custom_round_trip() {
    let defaults = s(&["idle_inhibitor", "capslock", "network", "battery", "audio", "brightness", "showdesktop"]);
    assert_eq!(from(json!({})).always_visible_apps, defaults);
    for selection in [vec![], s(&["network", "screen_record"]), defaults.clone()] {
        let dir = TempDir::new();
        let mut store = store(&dir);
        store.save(&DockConfig { always_visible_apps: selection.clone(), ..Default::default() }).unwrap();
        let saved = store.load(None, None);
        assert_eq!(saved.always_visible_apps, selection);
        saved.for_monitor("DP-1").always_visible_apps.push("power".into());
        assert_eq!(saved.always_visible_apps, selection);
    }
    for selection in [json!(null), json!(true), json!("audio"), json!(["unknown"]), json!([null]), json!([42])] {
        rejects(json!({ "always_visible_apps": selection }));
    }
    // Media moved to its own group and is stripped on load.
    assert_eq!(from(json!({"always_visible_apps": ["media", "audio"]})).always_visible_apps, s(&["audio"]));
}

/// Printers is a system tray applet: it can be kept always visible, and a
/// saved config from before it existed loads unchanged (the applet then sits
/// behind More apps, as it does by default).
#[test]
fn printers_is_a_tray_applet_behind_more_apps_by_default() {
    let names: Vec<&str> = DEFAULT_APPS.iter().map(|(name, _)| *name).collect();
    let at = names.iter().position(|name| *name == "printers").unwrap();
    assert_eq!((names[at - 1], names[at + 1]), ("discovery", "audio"));
    assert_eq!(DEFAULT_APPS[at].1, "Printers");
    assert!(!ALWAYS_VISIBLE_APPS.contains(&"printers"));
    assert_eq!(from(json!({"always_visible_apps": ["printers", "audio"]})).always_visible_apps, s(&["printers", "audio"]));
    let old = from(json!({"version": 1, "always_visible_apps": ["idle_inhibitor", "bluetooth", "audio"]}));
    assert_eq!(old.always_visible_apps, s(&["idle_inhibitor", "bluetooth", "audio"]));
}

#[test]
fn always_show_tray_persists_and_monitor_choices_do_not_alias() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    store.save(&DockConfig { always_show_tray: s(&["id:Nextcloud", "id:Steam", "id:Nextcloud"]), ..Default::default() }).unwrap();
    let config = store.load(None, None);
    assert_eq!(config.always_show_tray, s(&["id:Nextcloud", "id:Steam"]));
    for value in [json!("app"), json!(null), json!(true), json!([null]), json!([""]), json!(["id:a\n"]), json!(["a".repeat(513)])] {
        rejects(json!({ "always_show_tray": value }));
    }
    rejects(json!({ "always_show_tray": vec!["x"; 513] }));
}

#[test]
fn application_display_defaults_and_preserves_pins_when_changed() {
    assert_eq!(from(json!({})).application_display, "icons");
    let dir = TempDir::new();
    let mut store = store(&dir);
    store.save(&DockConfig { pins: s(&["browser.desktop"]), application_display: "title".into(), ..Default::default() }).unwrap();
    let restored = store.load(None, None);
    assert_eq!(restored.application_display, "title");
    assert_eq!(restored.pins, s(&["browser.desktop"]));
    assert_eq!(restored.for_monitor("DP-1").application_display, "title");
    for value in [json!("windows"), json!("TITLE"), json!(""), json!(null), json!(1), json!(true), json!([]), json!({})] {
        rejects(json!({ "application_display": value }));
    }
}

#[test]
fn cairo_import_preserves_order_and_resolves_installed_origin_choices_only() {
    let catalog = FakeCatalog(vec!["net.example.mail.desktop", "browser.desktop"]);
    let dir = TempDir::new();
    let root = dir.join("launchers");
    std::fs::create_dir(&root).unwrap();
    let files = [
        ("mail.desktop", "Type=Application\nOrder=9\nOrigin=missing.desktop;mail.desktop\n"),
        ("browser.desktop", "Type=Application\nOrder=2\nOrigin=/usr/share/applications/browser.desktop\n"),
        ("duplicate.desktop", "Type=Application\nOrder=11\nOrigin=browser.desktop\n"),
        ("separator.desktop", "Type=Separator\nOrder=1\nOrigin=mail.desktop\n"),
        ("external.desktop", "Type=Application\nOrder=0\nExec=touch MUST_NOT_RUN\n"),
        ("subdock.desktop", "Type=Application\nOrder=0\nContainer=OtherDock\nOrigin=mail.desktop\n"),
    ];
    for (name, content) in files {
        std::fs::write(root.join(name), format!("[Desktop Entry]\n{content}")).unwrap();
    }
    // The Python test's catalog resolves "mail.desktop" through the basename index.
    struct Mail(FakeCatalog);
    impl PinCatalog for Mail {
        fn get_id(&self, id: &str) -> Option<String> {
            self.0.get_id(id)
        }
        fn resolve_id(&self, value: &str) -> Option<String> {
            (value == "mail.desktop").then(|| "net.example.mail.desktop".into()).or_else(|| self.0.resolve_id(value))
        }
    }
    assert_eq!(cairo_pins(&Mail(catalog), Some(dir.path())), s(&["browser.desktop", "net.example.mail.desktop"]));
    assert!(!dir.join("MUST_NOT_RUN").exists());
}

#[test]
fn cairo_parser_skips_broken_files_and_handles_numbered_names() {
    let catalog = FakeCatalog(vec!["app.desktop", "other.desktop", "third.desktop"]);
    let dir = TempDir::new();
    let root = dir.join("launchers");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("01app.desktop"), "[Desktop Entry]\nType = Application\nOrder: 3\n").unwrap();
    std::fs::write(root.join("bad.desktop"), "Type=Application\n").unwrap();
    std::fs::write(root.join("noval.desktop"), "[Desktop Entry]\nType=Application\nbroken line\nOrigin=other.desktop\n").unwrap();
    std::fs::write(root.join("third.desktop"), "[Desktop Entry]\n# c\nType=Application\nOrder=nan\n").unwrap();
    std::fs::write(root.join("x.desktop"), "[Desktop Entry]\nType=Application\nOrder=abc\nOrigin=other.desktop\n").unwrap();
    assert_eq!(cairo_pins(&catalog, Some(&root)), s(&["app.desktop", "third.desktop"]));
}

#[test]
fn round_trip_preserves_pin_order_and_all_monitor_edge_choices() {
    let dir = TempDir::new();
    let mut store = ConfigStore::new(dir.join("settings/config.json"));
    let config = DockConfig { pins: s(&["b.desktop", "a.desktop", "b.desktop"]), edge: "left".into(), monitor: "DP-2".into(), ..Default::default() };
    let saved = store.save(&config).unwrap();
    assert_eq!(saved.pins, s(&["b.desktop", "a.desktop"]));
    assert_eq!(store.load(None, None).to_value(), saved.to_value());
    let text = std::fs::read_to_string(&store.path).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["version"], json!(1));
    let names: Vec<_> = std::fs::read_dir(dir.join("settings")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(names, vec![store.path.clone()]);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&store.path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn existing_empty_pins_stay_empty_and_missing_load_never_writes() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let catalog = FakeCatalog(vec!["org.dnf.AppCenter.desktop"]);
    let first = store.load(Some(&catalog), Some(&dir.join("cairo")));
    assert_eq!(first.pins, s(&["org.dnf.AppCenter.desktop"]));
    let config = store.load(None, None);
    assert_eq!(config.monitor, "all");
    assert!(config.hide_on_fullscreen);
    assert_eq!(config.hover_scale, 1.0);
    assert!(!store.path.exists());
    store.save(&config).unwrap();
    assert_eq!(store.load(Some(&catalog), None).pins, Vec::<String>::new());
}

#[test]
fn bad_config_is_reported_and_preserved() {
    let dir = TempDir::new();
    let path = dir.join("config.json");
    std::fs::write(&path, "invalid JSON").unwrap();
    let mut store = ConfigStore::new(&path);
    assert_eq!(store.load(None, None), DockConfig::default());
    assert_eq!(store.error, "Expecting value: line 1 column 1 (char 0)");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid JSON");
    std::fs::write(&path, "{\"version\": 2}").unwrap();
    store.load(None, None);
    assert_eq!(store.error, "This dock settings version is not supported.");
    std::fs::write(&path, vec![b' '; 1024 * 1024 + 1]).unwrap();
    store.load(None, None);
    assert_eq!(store.error, "Dock settings file is too large.");
    std::fs::write(&path, b"{\"pins\": \"\xff\"}").unwrap();
    store.load(None, None);
    assert_eq!(store.error, "'utf-8' codec can't decode byte 0xff in position 10: invalid start byte");
    std::fs::write(&path, "{}").unwrap();
    store.load(None, None);
    assert_eq!(store.error, "");
}

#[test]
fn monitor_placements_and_inactive_hiding_persist() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let overrides: OrderedMap<OrderedMap<String>> = [
        ("DP-1", [("edge", "left".to_string()), ("alignment", "start".to_string())].into_iter().collect()),
        ("HDMI-A-1", [("alignment", "center".to_string())].into_iter().collect()),
    ]
    .into_iter()
    .collect();
    let config = DockConfig { edge: "bottom".into(), alignment: "end".into(), auto_hide: true, monitor_overrides: overrides, ..Default::default() };
    store.save(&config).unwrap();
    let restored = store.load(None, None);
    assert_eq!(restored.to_value(), config.to_value());
    let placement = |name: &str| {
        let view = restored.for_monitor(name);
        (view.edge, view.alignment)
    };
    assert_eq!(placement("DP-1"), ("left".into(), "start".into()));
    assert_eq!(placement("HDMI-A-1"), ("bottom".into(), "center".into()));
    assert_eq!(placement("new-output"), ("bottom".into(), "end".into()));
    assert!(restored.for_monitor("DP-1").auto_hide);
    assert!(restored.for_monitor("DP-1").hide_on_fullscreen);
}

#[test]
fn effective_monitor_config_does_not_mutate_or_alias_global_preferences() {
    let config = from(json!({"pins": ["app.desktop"], "monitor_overrides": {"DP-1": {"edge": "right"}}, "hot_corners": {"DP-1": ["top_left"]}}));
    let before = config.to_value();
    let mut effective = config.for_monitor("DP-1");
    assert_eq!(effective.edge, "right");
    effective.edge = "top".into();
    effective.pins.clear();
    effective.group_visibility.insert("weather", false);
    effective.hot_corners["DP-1"].push("bottom_right".into());
    effective.monitor_overrides["DP-1"].insert("edge", "left".into());
    assert_eq!(config.to_value(), before);
}

#[test]
fn legacy_config_defaults_fullscreen_menu_hotkey_off_and_all_groups_but_media_visible() {
    let config = from(json!({"version": 1, "pins": ["app.desktop"]}));
    assert!(!config.menu_hotkey_fullscreen);
    assert_eq!(config.group_visibility, GROUPS.iter().map(|(n, _)| (*n, !["media", "search", "notifications", "showdesktop"].contains(n))).collect());
    assert!(GROUPS.iter().all(|(name, _)| config.is_group_visible(name) == !["media", "search", "notifications", "showdesktop"].contains(name)));
    assert!(!config.media_enabled());
    assert_eq!(config.pins, s(&["app.desktop"]));
    // Python: True == 1 == 1.0.
    from(json!({"version": true}));
    from(json!({"version": 1.0}));
}

#[test]
fn group_visibility_and_fullscreen_hotkey_round_trip_in_both_modes() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let visibility: OrderedMap<bool> = GROUPS.iter().enumerate().map(|(i, (n, _))| (*n, i % 2 == 0)).collect();
    for mode in ["dock", "bar"] {
        for hotkey in [false, true] {
            let config = DockConfig { mode: mode.into(), menu_hotkey_fullscreen: hotkey, group_visibility: visibility.clone(), ..Default::default() };
            store.save(&config).unwrap();
            let loaded = store.load(None, None);
            assert_eq!(loaded.to_value(), config.to_value());
            for monitor in ["DP-1", "HDMI-A-1"] {
                let view = loaded.for_monitor(monitor);
                assert_eq!(view.menu_hotkey_fullscreen, hotkey);
                for (name, visible) in visibility.iter() {
                    assert_eq!(view.is_group_visible(name), *visible);
                }
            }
        }
    }
}

/// The old `system_tray` group merged into `service_apps`, the system tray: a
/// saved config (this shape is a real one) loads, keeps the tray where the
/// applets were, shows it if either old group was shown, and saves one id.
#[test]
fn the_old_tray_group_loads_into_the_system_tray() {
    let saved = json!({"version": 1, "mode": "bar", "edge": "top", "always_show_tray": ["id:dnf-app-center-updater", "id:steam"],
        "always_visible_apps": ["idle_inhibitor", "capslock", "bluetooth", "audio", "tiling", "showdesktop"],
        "group_layouts": {"bar": {"start": ["app_menu", "workspaces", "pinned", "running", "files"], "center": ["clock", "weather"],
                                  "end": ["media", "system_tray", "service_apps", "session", "activities", "focused_title"]}},
        "group_visibility": {"app_menu": true, "pinned": true, "running": true, "files": true, "workspaces": true, "media": true,
                             "system_tray": true, "service_apps": true, "weather": true, "clock": true, "session": true,
                             "activities": false, "focused_title": false}});
    let config = from(saved);
    assert_eq!(config.group_layouts["bar"]["end"], s(&["media", "service_apps", "session", "showdesktop", "activities", "focused_title"]));
    assert!(config.is_group_visible("service_apps") && config.is_group_visible("media"));
    assert!(!config.group_visibility.contains_key("system_tray"));
    assert_eq!(config.always_show_tray, s(&["id:dnf-app-center-updater", "id:steam"]));
    assert_eq!(config.always_visible_apps, s(&["idle_inhibitor", "capslock", "bluetooth", "audio", "tiling", "showdesktop"]));
    let bytes = save_bytes(&config);
    assert!(!bytes.contains("system_tray"), "{bytes}");
    assert_eq!(from(serde_json::from_str(&bytes).unwrap()), config);
    // Shown when either was shown; hidden only when both were.
    for (tray, applets, shown) in [(true, true, true), (true, false, true), (false, true, true), (false, false, false)] {
        let config = from(json!({"group_visibility": {"system_tray": tray, "service_apps": applets}}));
        assert_eq!(config.is_group_visible("service_apps"), shown, "{tray} {applets}");
    }
    // Without the old key, the saved value stands (new saves never write it).
    assert!(!from(json!({"group_visibility": {"service_apps": false}})).is_group_visible("service_apps"));
    assert!(from(json!({"group_visibility": {"system_tray": false}})).is_group_visible("service_apps"));
    assert!(DockConfig::from_value(&json!({"group_visibility": {"system_tray": 1}})).is_err());
}

#[test]
fn partial_group_settings_default_visible() {
    let config = from(json!({"group_visibility": {"weather": false, "clock": false}}));
    assert!(!config.is_group_visible("weather"));
    assert!(!config.is_group_visible("clock"));
    assert!(config.is_group_visible("app_menu"));
    assert!(!config.is_group_visible("media"), "media is off unless saved on");
    assert_eq!(config.group_visibility.len(), GROUPS.len());
    // Normalized into GROUPS order.
    assert_eq!(config.group_visibility.keys().collect::<Vec<_>>(), GROUPS.iter().map(|g| g.0).collect::<Vec<_>>());
    assert!(DockConfig::default().is_group_visible("unknown"));
}

#[test]
fn group_settings_reject_unknown_groups_and_non_boolean_values() {
    for value in [json!(null), json!([]), json!(true), json!("weather"), json!({"unknown": true})] {
        rejects(json!({ "group_visibility": value }));
    }
    for value in [json!(null), json!("true"), json!("false"), json!(0), json!(1), json!(0.0), json!([]), json!({})] {
        rejects(json!({"group_visibility": {"weather": value}}));
        rejects(json!({ "menu_hotkey_fullscreen": value }));
    }
}

#[test]
fn hot_corner_defaults_and_saved_fullscreen_preference() {
    let config = from(json!({}));
    assert!(config.hot_corners.is_empty());
    assert_eq!(config.hot_corner_delay_ms, 150);
    assert!(!config.menu_hotkey_fullscreen);
    assert!(from(json!({"menu_hotkey_fullscreen": true})).menu_hotkey_fullscreen);
}

#[test]
fn hot_corners_persist_each_monitor_and_delay_in_both_layouts() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let corners: OrderedMap<Vec<String>> = [
        ("DP-1", CORNERS.iter().map(|c| c.0.to_string()).collect()),
        ("HDMI-A-1", s(&["bottom_right"])),
        ("unplugged-monitor", s(&["top_left"])),
    ]
    .into_iter()
    .collect();
    for mode in ["dock", "bar"] {
        for delay in [100, 350, 2000] {
            let config = DockConfig { mode: mode.into(), hot_corners: corners.clone(), hot_corner_delay_ms: delay, ..Default::default() };
            let saved = store.save(&config).unwrap();
            let loaded = store.load(None, None);
            assert_eq!(loaded.to_value(), saved.to_value());
            assert_eq!(loaded.hot_corners, corners);
            assert_eq!(loaded.hot_corner_delay_ms, delay);
        }
    }
}

#[test]
fn loaded_hot_corners_deduplicate() {
    let config = from(json!({"hot_corners": {"DP-1": ["top_left", "bottom_right", "top_left"]}}));
    assert_eq!(config.hot_corners["DP-1"], s(&["top_left", "bottom_right"]));
}

#[test]
fn hot_corners_reject_unknown_names_and_invalid_value_types() {
    for value in [
        json!(null), json!([]), json!(true), json!("DP-1"), json!({"": []}), json!({"DP-1\n": []}),
        json!({"DP-1": "top_left"}), json!({"DP-1": {}}), json!({"DP-1": null}), json!({"DP-1": ["top"]}),
        json!({"DP-1": ["TOP_LEFT"]}), json!({"DP-1": [true]}), json!({"DP-1": [0]}), json!({"DP-1": [[]]}),
        json!({"DP-1": [{}]}),
    ] {
        rejects(json!({ "hot_corners": value }));
    }
    for value in [json!(null), json!(true), json!("350"), json!(350.0), json!(99), json!(2001), json!([]), json!({})] {
        rejects(json!({ "hot_corner_delay_ms": value }));
    }
}

#[test]
fn legacy_config_inherits_center_alignment_without_inactive_hiding() {
    let config = from(json!({"version": 1, "edge": "top", "monitor": "primary"}));
    assert_eq!(config.mode, "dock");
    assert_eq!(config.alignment, "center");
    assert!(!config.auto_hide);
    assert!(config.monitor_overrides.is_empty());
    assert!(config.hide_on_fullscreen);
    assert_eq!(config.transparency, 5);
    assert!(config.transparency_enabled);
    assert!(!config.frosted);
    assert_eq!(config.effective_transparency(), 5);
    assert_eq!(config.apps_transparency, 5);
    assert_eq!((config.frost_strength, config.apps_frost_strength), (50, 50));
    assert!(!config.apps_transparency_enabled);
    assert_eq!(config.effective_apps_transparency(), 0);
    assert!(!config.apps_frosted);
    assert!(config.apps_rounded_corners);
    assert!(!config.match_wallpaper);
    assert!(config.rounded_corners && config.float_mode);
    assert!(!config.bar_rounded_corners && !config.bar_float_mode);
    assert!(config.effective_rounded_corners() && config.effective_float_mode());
}

#[test]
fn background_preferences_round_trip_and_validate() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    for transparency in [0, 20, 100] {
        let config = from(json!({"transparency": transparency, "match_wallpaper": true, "pins": ["app.desktop"], "monitor_overrides": {"DP-1": {"edge": "left"}}}));
        store.save(&config).unwrap();
        assert_eq!(store.load(None, None).to_value(), config.to_value());
        assert_eq!(store.load(None, None).for_monitor("DP-1").transparency, transparency);
    }
    for invalid in [json!({"transparency": -1}), json!({"transparency": 101}), json!({"transparency": true}), json!({"transparency": 0.5}), json!({"match_wallpaper": "yes"}), json!({"match_wallpaper": 1})] {
        rejects(invalid);
    }
    assert_eq!(from(json!({"background_color": "#ABCDEF"})).background_color.as_deref(), Some("#abcdef"));
    assert_eq!(from(json!({"background_color": null})).background_color, None);
    assert_eq!(DockConfig::from_value(&json!({"app_dock_background_color": null})).unwrap_err(), "Choose a color in #RRGGBB format.");
}

#[test]
fn independent_transparency_toggles_retain_saved_levels() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    for dock_enabled in [false, true] {
        for apps_enabled in [false, true] {
            let config = DockConfig { transparency: 75, transparency_enabled: dock_enabled, apps_transparency: 30, apps_transparency_enabled: apps_enabled, ..Default::default() };
            store.save(&config).unwrap();
            let loaded = store.load(None, None).for_monitor("DP-1");
            assert_eq!((loaded.transparency, loaded.apps_transparency), (75, 30));
            assert_eq!(loaded.effective_transparency(), if dock_enabled { 75 } else { 0 });
            assert_eq!(loaded.effective_apps_transparency(), if apps_enabled { 30 } else { 0 });
        }
    }
    let cases: [(&str, Vec<Value>); 6] = [
        ("apps_transparency", vec![json!(-1), json!(101), json!(true), json!(20.5), json!("20")]),
        ("transparency_enabled", vec![json!(0), json!("true"), json!(null)]),
        ("frosted", vec![json!(0), json!("true"), json!(null)]),
        ("apps_transparency_enabled", vec![json!(1), json!("false"), json!(null)]),
        ("apps_frosted", vec![json!(1), json!("true"), json!(null)]),
        ("apps_rounded_corners", vec![json!(0), json!("false"), json!(null)]),
    ];
    for (key, values) in cases {
        for value in values {
            rejects(json!({ key: value }));
        }
    }
}

#[test]
fn frost_and_app_corners_persist_independently_of_dock() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let original = DockConfig { apps_frosted: true, apps_rounded_corners: false, apps_transparency_enabled: true, transparency: 83, ..Default::default() };
    store.save(&original).unwrap();
    let mut loaded = store.load(None, None).for_monitor("DP-1");
    assert_eq!(loaded.to_value(), original.to_value());
    assert!(loaded.effective_apps_frosted());
    loaded.apps_transparency_enabled = false;
    assert!(loaded.effective_apps_frosted());
    assert_eq!(loaded.transparency, 83);
    assert!(loaded.rounded_corners);
}

#[test]
fn frost_can_be_opaque_independent_from_transparency() {
    let mut config = from(json!({"frosted": true, "transparency_enabled": false, "apps_transparency_enabled": true, "apps_frosted": true}));
    assert!(config.effective_frosted());
    assert_eq!(config.effective_transparency(), 0);
    assert!(config.effective_apps_frosted());
    config.transparency_enabled = true;
    config.apps_transparency_enabled = false;
    assert!(config.effective_frosted() && config.effective_apps_frosted());
    assert_eq!(config.effective_apps_transparency(), 0);
}

#[test]
fn legacy_tint_migrates_to_strength_without_changing_transparency() {
    let loaded = from(json!({"frosted": true, "transparency": 15, "apps_frosted": true, "apps_transparency": 82}));
    assert_eq!((loaded.frost_strength, loaded.apps_frost_strength), (15, 82));
    assert_eq!((loaded.transparency, loaded.apps_transparency), (15, 82));
    assert_eq!(from(json!({})).frost_strength, 50);
    assert_eq!(from(json!({"frosted": true})).frost_strength, 20);
    let mut values = loaded.to_value();
    values["frost_strength"] = json!(70);
    values["apps_frost_strength"] = json!(25);
    let loaded = from(values);
    assert_eq!((loaded.frost_strength, loaded.apps_frost_strength), (70, 25));
    assert_eq!((loaded.transparency, loaded.apps_transparency), (15, 82));
    let dir = TempDir::new();
    let mut store = store(&dir);
    store.save(&loaded).unwrap();
    assert_eq!(store.load(None, None).to_value(), loaded.to_value());
    for field in ["frost_strength", "apps_frost_strength"] {
        for invalid in [json!(-1), json!(101), json!(true), json!(25.5), json!("50"), json!(null)] {
            rejects(json!({ field: invalid }));
        }
    }
}

#[test]
fn dock_and_bar_modes_preserve_independent_appearance() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let original = from(json!({"pins": ["browser.desktop", "terminal.desktop"], "gap": 19, "transparency": 37, "match_wallpaper": true, "alignment": "end", "monitor_overrides": {"DP-1": {"edge": "top", "alignment": "start"}}}));
    for mode in ["bar", "dock"] {
        for (floating, rounded) in [(true, true), (false, true), (true, false), (false, false)] {
            let mut config = DockConfig { mode: mode.into(), ..original.clone() };
            if mode == "dock" {
                (config.float_mode, config.rounded_corners, config.bar_float_mode, config.bar_rounded_corners) = (floating, rounded, !floating, !rounded);
            } else {
                (config.float_mode, config.rounded_corners, config.bar_float_mode, config.bar_rounded_corners) = (!floating, !rounded, floating, rounded);
            }
            store.save(&config).unwrap();
            let loaded = store.load(None, None);
            assert_eq!(loaded.to_value(), config.to_value());
            let effective = loaded.for_monitor("DP-1");
            assert_eq!(effective.mode, mode);
            assert_eq!(effective.gap, 19);
            assert_eq!(effective.effective_float_mode(), floating);
            assert_eq!(effective.effective_rounded_corners(), rounded);
            assert_eq!(effective.alignment, "start");
            let other = DockConfig { mode: if mode == "dock" { "bar" } else { "dock" }.into(), ..loaded };
            assert_eq!(other.effective_float_mode(), !floating);
            assert_eq!(other.effective_rounded_corners(), !rounded);
        }
    }
}

#[test]
fn bar_defaults_are_square_and_flush_without_overwriting_dock_choices() {
    let config = from(json!({"mode": "bar", "gap": 21, "rounded_corners": true, "float_mode": true}));
    assert!(!config.effective_rounded_corners() && !config.effective_float_mode());
    let dock = DockConfig { mode: "dock".into(), ..config };
    assert!(dock.effective_rounded_corners() && dock.effective_float_mode());
    assert_eq!(dock.gap, 21);
}

#[test]
fn invalid_layout_modes_are_rejected() {
    for value in [json!(null), json!(true), json!(false), json!(0), json!(1), json!([]), json!({}), json!(""), json!("panel"), json!("Dock"), json!("BAR")] {
        assert_eq!(DockConfig::from_value(&json!({ "mode": value })).unwrap_err(), "Choose Dock or Bar mode.");
    }
}

#[test]
fn rounded_and_float_preferences_require_real_booleans() {
    for name in ["rounded_corners", "float_mode", "bar_rounded_corners", "bar_float_mode"] {
        for value in [json!(null), json!("true"), json!("false"), json!(0), json!(1), json!(0.0), json!([]), json!({})] {
            rejects(json!({ name: value }));
        }
    }
}

#[test]
fn loading_legacy_preferences_keeps_file() {
    let dir = TempDir::new();
    let path = dir.join("config.json");
    let original = "{\"version\":1,\"pins\":[\"app.desktop\"],\"edge\":\"right\",\"gap\":19}\n";
    std::fs::write(&path, original).unwrap();
    let config = ConfigStore::new(&path).load(None, None);
    assert_eq!(config.mode, "dock");
    assert!(config.rounded_corners && config.float_mode);
    assert_eq!((config.gap, config.edge.as_str()), (19, "right"));
    assert_eq!(config.pins, s(&["app.desktop"]));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn invalid_nested_monitor_preferences_are_rejected() {
    for value in [
        json!({"alignment": "left"}), json!({"auto_hide": "yes"}), json!({"auto_hide": 1}),
        json!({"monitor_overrides": []}), json!({"monitor_overrides": {"": {}}}),
        json!({"monitor_overrides": {"DP-1\n": {}}}), json!({"monitor_overrides": {"DP-1": "left"}}),
        json!({"monitor_overrides": {"DP-1": {"edge": "center"}}}),
        json!({"monitor_overrides": {"DP-1": {"alignment": "bottom"}}}),
        json!({"monitor_overrides": {"DP-1": {"auto_hide": true}}}),
    ] {
        rejects(value);
    }
}

#[test]
fn invalid_paths_types_ranges_and_unknown_versions_are_rejected() {
    for value in [
        json!({"pins": ["/tmp/app.desktop"]}), json!({"pins": ["bad\n.desktop"]}), json!({"pins": "app.desktop"}),
        json!({"pins": [".desktop"]}), json!({"pins": ["a\\b.desktop"]}),
        json!({"icon_size": true}), json!({"icon_size": 9000}), json!({"hide_on_fullscreen": "yes"}),
        json!({"hover_scale": 2.5}), json!({"hover_scale": true}), json!({"hover_scale": "1"}),
        json!({"edge": "center"}), json!({"version": 2}), json!([]), json!(null),
    ] {
        rejects(value);
    }
}

#[test]
fn error_messages_match_python_text() {
    let cases = [
        (json!([]), "Dock settings must be an object."),
        (json!({"version": "1"}), "This dock settings version is not supported."),
        (json!({"bar_border_enabled": 0}), "Invalid bar border setting."),
        (json!({"bar_border_sides": ["x"]}), "Choose valid bar border sides: top, bottom, left or right."),
        (json!({"app_dock_edge": "top"}), "Choose Left, Right or Bottom for the separate app dock."),
        (json!({"app_dock_shine": 1}), "Invalid separate app dock setting: app_dock_shine."),
        (json!({"group_layouts": []}), "Group layouts must describe Dock or Bar mode."),
        (json!({"app_dock_group_layout": []}), "App dock group positions must be an object."),
        (json!({"edge": 1}), "Choose a screen edge for the dock."),
        (json!({"alignment": "left"}), "Choose a valid dock alignment."),
        (json!({"monitor": " "}), "Choose a valid monitor."),
        (json!({"monitor_overrides": 1}), "Monitor placement overrides must be an object."),
        (json!({"monitor_overrides": {"a": {"x": 1}}}), "Monitor overrides support only edge and alignment."),
        (json!({"hot_corners": 1}), "Hot corners must map monitor names to enabled corners."),
        (json!({"gap": 49}), "Invalid dock setting: gap."),
        (json!({"hide_delay_ms": 5001}), "Invalid dock setting: hide_delay_ms."),
        (json!({"hover_scale": 0.5}), "Invalid dock icon hover scale."),
        (json!({"hide_on_fullscreen": 1}), "Invalid window stacking setting."),
        (json!({"menu_hotkey_fullscreen": 1}), "Invalid fullscreen application menu hotkey setting."),
        (json!({"app_menu_style": "windows"}), "Invalid application menu style."),
        (json!({"app_menu_position": "left"}), "Invalid application menu position."),
        (json!({"middle_click": true}), "Invalid middle-click setting."),
        (json!({"group_visibility": 1}), "Dock group visibility must be an object."),
        (json!({"group_visibility": {"x": true}}), "Unknown dock group visibility setting."),
        (json!({"group_visibility": {"clock": 1}}), "Dock group visibility values must be true or false."),
        (json!({"auto_hide": 1}), "Invalid automatic hiding setting."),
        (json!({"match_wallpaper": 1}), "Invalid wallpaper color matching setting."),
        (json!({"apps_frosted": 1}), "Invalid transparency setting: apps_frosted."),
        (json!({"compact_bar": 1}), "Invalid appearance setting: compact_bar."),
        (json!({"bar_islands": "yes"}), "Invalid appearance setting: bar_islands."),
        (json!({"rounded_corners": 1}), "Invalid rounded corners setting."),
        (json!({"float_mode": 1}), "Invalid float mode setting."),
        (json!({"bar_rounded_corners": 1}), "Invalid Bar rounded corners setting."),
        (json!({"bar_float_mode": 1}), "Invalid Bar float mode setting."),
        (json!({"pins": [1]}), "Pinned applications must use desktop entry IDs."),
        (json!({"always_show_tray": [" "]}), "Always show tray applications must use valid application identifiers."),
        (json!({"always_visible_apps": ["x"]}), "Always visible apps must use supported applet names."),
        // Colours are checked before everything else.
        (json!({"mode": "x", "bar_border_color": "x"}), "Choose a color in #RRGGBB format."),
    ];
    for (value, message) in cases {
        assert_eq!(DockConfig::from_value(&value).unwrap_err(), message, "{value}");
    }
}

#[test]
fn hover_scale_keeps_python_int_or_float_form() {
    let int = from(json!({"hover_scale": 1}));
    assert_eq!(int.to_value()["hover_scale"].to_string(), "1");
    assert_eq!(int, DockConfig::default());
    let float = from(json!({"hover_scale": 1.25}));
    assert_eq!(float.to_value()["hover_scale"].to_string(), "1.25");
    assert!(save_bytes(&DockConfig::default()).contains("\"hover_scale\": 1.0,"));
}

#[test]
fn for_app_dock_uses_app_dock_appearance() {
    let config = from(json!({"mode": "bar", "edge": "top", "separate_app_dock": true, "app_dock_edge": "right", "app_dock_icon_size": 64, "app_dock_background_color": "#112233", "application_display": "title"}));
    assert!(config.uses_separate_app_dock());
    let dock = config.for_app_dock();
    assert_eq!((dock.mode.as_str(), dock.edge.as_str(), dock.alignment.as_str(), dock.application_display.as_str()), ("dock", "right", "center", "icons"));
    assert_eq!(dock.icon_size, 64);
    assert_eq!(dock.background_color.as_deref(), Some("#112233"));
    assert!(!dock.float_mode && !dock.rounded_corners);
    assert!(!DockConfig { edge: "bottom".into(), ..config.clone() }.uses_separate_app_dock());
}

#[test]
fn field_names_follow_dataclass_order() {
    let value = DockConfig::default().to_value();
    let keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, field_names());
    assert_eq!(field_names().len(), 82);
}

#[test]
fn bar_islands_is_off_by_default_and_only_splits_bars() {
    assert!(!DockConfig::default().bar_islands);
    // A configuration saved before the option existed keeps one solid bar.
    assert!(!from(json!({"mode": "bar"})).uses_bar_islands());
    assert!(from(json!({"mode": "bar", "bar_islands": true})).uses_bar_islands());
    assert!(!from(json!({"mode": "dock", "bar_islands": true})).uses_bar_islands());
    assert_eq!(from(json!({"mode": "bar", "bar_islands": true})).to_value()["bar_islands"], json!(true));
}

#[test]
fn media_is_off_by_default_and_a_saved_choice_is_kept() {
    let default = DockConfig::default();
    assert!(!default.media_enabled() && !default.group_visibility["media"]);
    assert!(GROUPS.iter().filter(|(n, _)| !["media", "search", "notifications", "showdesktop"].contains(n)).all(|(n, _)| default.is_group_visible(n)));
    let mut missing = DockConfig::default();
    missing.group_visibility.remove("media");
    assert!(!missing.is_group_visible("media"));
    assert!(from(json!({"group_visibility": {"media": true}})).media_enabled());
    assert!(!from(json!({"group_visibility": {"media": false}})).media_enabled());
    // Every saved config names every group, so a config saved before media was
    // off by default keeps media on.
    let saved = save_bytes(&DockConfig { group_visibility: GROUPS.iter().map(|(n, _)| (*n, true)).collect(), ..Default::default() });
    let value: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(value["group_visibility"]["media"], json!(true));
    assert!(from(value).media_enabled());
    // The old always-visible Media applet meant on, unless a saved switch says otherwise.
    assert!(from(json!({"always_visible_apps": ["media"]})).media_enabled());
    assert!(!from(json!({"always_visible_apps": ["media"], "group_visibility": {"media": false}})).media_enabled());
}

#[test]
fn new_users_start_with_media_off() {
    assert!(!new_user_config().media_enabled());
}

#[test]
fn search_is_off_by_default_and_goes_after_the_menu_in_older_layouts() {
    assert!(!DockConfig::default().is_group_visible("search") && !new_user_config().is_group_visible("search"));
    // Notifications as its own button is off too, and goes after the clock
    // in a layout saved before it existed.
    assert!(!DockConfig::default().is_group_visible("notifications") && !new_user_config().is_group_visible("notifications"));
    assert!(from(json!({"group_visibility": {"notifications": true}})).is_group_visible("notifications"));
    let saved = from(json!({"group_layouts": {"bar": {"start": ["app_menu"], "center": [], "end": ["service_apps", "clock", "session"]}}}));
    assert_eq!(saved.group_layouts["bar"]["end"], s(&["media", "service_apps", "clock", "notifications", "session", "showdesktop"]));
    // The application menu's session buttons are on unless switched off.
    assert!(DockConfig::default().app_menu_session && !from(json!({"app_menu_session": false})).app_menu_session);
    // Saved before the settings existed: the menu with categories, and a middle click does nothing.
    let old = from(json!({"mode": "bar"}));
    assert_eq!((old.app_menu_style.as_str(), old.middle_click.as_str()), ("categories", "none"));
    for (style, _) in APP_MENU_STYLES {
        assert_eq!(from(json!({"app_menu_style": style})).app_menu_style, style);
    }
    // Saved before the setting existed: the menu stays centred on the screen.
    assert_eq!(old.app_menu_position, "center");
    for (position, _) in APP_MENU_POSITIONS {
        assert_eq!(from(json!({"app_menu_position": position})).app_menu_position, position);
    }
    for (action, _) in MIDDLE_CLICKS {
        assert_eq!(from(json!({"middle_click": action})).middle_click, action);
    }
    assert!(from(json!({"group_visibility": {"search": true}})).is_group_visible("search"));
    let old = from(json!({"group_layouts": {"bar": {"start": ["workspaces"], "center": ["pinned", "app_menu", "running"], "end": ["clock"]}}}));
    assert_eq!(old.group_layouts["bar"]["center"][..4], s(&["pinned", "app_menu", "search", "running"]));
    let placed = from(json!({"group_layouts": {"bar": {"start": ["search"], "center": ["app_menu"], "end": []}}}));
    assert_eq!(placed.group_layouts["bar"]["start"][0], "search", "a saved place is kept");
    assert!(!placed.group_layouts["bar"]["center"].iter().any(|name| name == "search"));
}

#[test]
fn showdesktop_group_is_off_by_default_and_goes_after_the_session_button_once() {
    // Minimize / restore windows as its own button starts off; the applet
    // stays among the system tray's always-visible applets either way.
    let config = DockConfig::default();
    assert!(!config.is_group_visible("showdesktop") && config.is_group_visible("session"));
    assert!(config.always_visible_apps.iter().any(|name| name == "showdesktop"));
    // The Tessel layout a new user starts on ends the bar with it.
    assert!(new_user_config().is_group_visible("showdesktop") && new_user_config().is_group_visible("session"));
    let shown = from(json!({"group_visibility": {"showdesktop": true}}));
    assert!(shown.is_group_visible("showdesktop") && shown.always_visible_apps.iter().any(|name| name == "showdesktop"));
    // Defaults: the very end of the bar, after the session button.
    for display in ["icons", "title"] {
        let (bar, dock) = (super::group_layout::default_layout("bar", display), super::group_layout::default_layout("dock", display));
        assert_eq!(bar["end"][bar["end"].len() - 2..], s(&["session", "showdesktop"]), "{display}");
        assert_eq!(dock["center"][dock["center"].len() - 2..], s(&["session", "showdesktop"]), "{display}");
    }
    // A layout saved before the group existed gets it right after the
    // session button, wherever that is.
    let saved = from(json!({"group_layouts": {"bar": {"start": ["session", "app_menu"], "center": [], "end": ["service_apps", "clock"]}}}));
    assert_eq!(saved.group_layouts["bar"]["start"][..3], s(&["session", "showdesktop", "app_menu"]));
    assert!(!saved.group_layouts["bar"]["end"].iter().any(|name| name == "showdesktop"));
    // Without a session button both go to the end of their default zone.
    let bare = from(json!({"group_layouts": {"bar": {"start": ["app_menu"], "center": [], "end": ["service_apps", "clock"]}}}));
    assert_eq!(bare.group_layouts["bar"]["end"][bare.group_layouts["bar"]["end"].len() - 2..], s(&["session", "showdesktop"]));
    // Once placed, a saved place is kept (and saved again as it is).
    let placed = from(json!({"group_layouts": {"bar": {"start": ["showdesktop"], "center": ["app_menu"], "end": ["session"]}}}));
    assert_eq!(placed.group_layouts["bar"]["start"][0], "showdesktop");
    assert_eq!(placed.group_layouts["bar"]["end"].iter().filter(|name| *name == "showdesktop").count(), 0);
    let again = from(placed.to_value());
    assert_eq!(again.group_layouts, placed.group_layouts);
}

#[test]
fn utility_items_default_to_all_three_and_keep_their_own_order() {
    assert_eq!(DockConfig::default().utility_items, s(&["home", "settings", "trash"]));
    assert_eq!(from(json!({"mode": "bar"})).utility_items, s(&["home", "settings", "trash"]), "a config saved before the setting");
    assert_eq!(from(json!({"utility_items": ["trash", "home", "home"]})).utility_items, s(&["home", "trash"]));
    assert!(from(json!({"utility_items": []})).utility_items.is_empty());
    assert_eq!(from(json!({"utility_items": ["home"]})).to_value()["utility_items"], json!(["home"]));
    for bad in [json!(["files"]), json!("home"), json!([1])] {
        assert_eq!(DockConfig::from_value(&json!({"utility_items": bad})).unwrap_err(),
                   "Choose Home, Settings or Trash for the Home and Trash group.");
    }
}

#[test]
fn workspace_indicator_defaults_to_dots_and_takes_only_dots_or_names() {
    assert_eq!(DockConfig::default().workspace_indicator, "dots");
    assert_eq!(new_user_config().workspace_indicator, "dots");
    assert_eq!(from(json!({"mode": "bar", "icon_size": 32})).workspace_indicator, "dots", "a config saved before the setting");
    assert_eq!(from(json!({"workspace_indicator": "names"})).workspace_indicator, "names");
    assert_eq!(from(json!({"workspace_indicator": "names"})).to_value()["workspace_indicator"], json!("names"));
    for bad in [json!("numbers"), json!(1), json!(null)] {
        assert_eq!(DockConfig::from_value(&json!({"workspace_indicator": bad})).unwrap_err(),
                   "Choose Dots or Names for the workspace indicator.");
    }
}

#[test]
fn tray_icon_size_defaults_to_medium_and_old_configs_get_medium() {
    assert_eq!(DockConfig::default().tray_icon_size, "medium");
    assert_eq!(DEFAULT_TRAY_ICON_SIZE, "medium");
    assert_eq!(new_user_config().tray_icon_size, "medium");
    // A config saved before the setting existed has no key: it gets Medium.
    assert_eq!(from(json!({"mode": "bar", "icon_size": 32})).tray_icon_size, "medium");
    let mut old = DockConfig::default().to_saved_value();
    old.as_object_mut().unwrap().remove("tray_icon_size");
    assert_eq!(from(old).tray_icon_size, "medium");
    // Saved with the other keys, right after the always-visible applets.
    let saved: Value = serde_json::from_str(&save_bytes(&DockConfig::default())).unwrap();
    assert_eq!(saved["tray_icon_size"], json!("medium"));
    let keys: Vec<&str> = saved.as_object().unwrap().keys().map(String::as_str).collect();
    let at = keys.iter().position(|k| *k == "tray_icon_size").unwrap();
    assert_eq!(keys[at - 1], "always_visible_apps");
}

#[test]
fn tray_icon_size_round_trips_and_rejects_bad_values() {
    assert_eq!(TRAY_ICON_SIZES.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["small", "medium", "large"]);
    for size in ["small", "medium", "large"] {
        let config = from(json!({"tray_icon_size": size}));
        assert_eq!(config.tray_icon_size, size);
        assert_eq!(from(config.to_saved_value()), config);
    }
    for bad in [json!("huge"), json!("Medium"), json!(""), json!(24), json!(null), json!(true), json!(["small"])] {
        rejects(json!({"tray_icon_size": bad}));
        assert_eq!(DockConfig::from_value(&json!({"tray_icon_size": bad})).unwrap_err(),
                   "Choose a small, medium or large system tray icon size.");
    }
    let dir = TempDir::new();
    let mut store = store(&dir);
    let saved = store.save(&DockConfig { tray_icon_size: "large".into(), ..Default::default() }).unwrap();
    assert_eq!(saved.tray_icon_size, "large");
    assert_eq!(store.load(None, None).tray_icon_size, "large");
    assert!(store.save(&DockConfig { tray_icon_size: "xl".into(), ..Default::default() }).is_err());
}

#[test]
fn reveal_reservation_and_hover_choices_default_to_the_old_behaviour() {
    let config = DockConfig::default();
    assert!(!config.reveal_at_edge);
    assert!(config.reserve_space);
    assert_eq!(config.hover_style, "subtle");
    assert_eq!(config.magnification_spread, "wide");
    // A config saved before the settings existed gets the same.
    let old = from(json!({"mode": "dock", "icon_size": 40, "magnification": true}));
    assert!(!old.reveal_at_edge && old.reserve_space);
    assert_eq!((old.hover_style.as_str(), old.magnification_spread.as_str()), ("subtle", "wide"));
    assert_eq!(HOVER_STYLES.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["subtle", "strong", "outline", "pop"]);
    assert_eq!(MAGNIFICATION_SPREADS.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["wide", "narrow", "single"]);
}

#[test]
fn reveal_reservation_and_hover_choices_round_trip_and_reject_bad_values() {
    let config = from(json!({"reveal_at_edge": true, "reserve_space": false, "hover_style": "outline", "magnification_spread": "single"}));
    assert!(config.reveal_at_edge && !config.reserve_space);
    assert_eq!((config.hover_style.as_str(), config.magnification_spread.as_str()), ("outline", "single"));
    assert_eq!(from(config.to_saved_value()), config);
    for style in ["subtle", "strong", "outline", "pop"] {
        assert_eq!(from(json!({"hover_style": style})).hover_style, style);
    }
    for bad in [json!("Strong"), json!(""), json!(1), json!(null)] {
        assert_eq!(DockConfig::from_value(&json!({"hover_style": bad})).unwrap_err(),
                   "Choose Subtle, Strong, Outline or Icon pop for the hover style.");
        assert_eq!(DockConfig::from_value(&json!({"magnification_spread": bad})).unwrap_err(),
                   "Choose Wide, Narrow or Hovered icon only for the magnification spread.");
    }
    for name in ["reveal_at_edge", "reserve_space"] {
        assert_eq!(DockConfig::from_value(&json!({name: "yes"})).unwrap_err(), format!("Invalid dock setting: {name}."));
    }
}

#[test]
fn groups_from_a_newer_dock_are_left_out_instead_of_failing_the_file() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    std::fs::write(&store.path, serde_json::to_string(&json!({
        "pins": ["org.example.App.desktop"],
        "group_visibility": {"clock": false, "future_group": true},
        "group_layouts": {"bar": {"start": ["future_group", "session"], "center": ["clock"], "end": []}},
        "app_dock_group_layout": {"start": ["future_group", "pinned"], "center": [], "end": []},
    })).unwrap()).unwrap();
    let config = store.load(None, None);
    assert_eq!(store.error, "");
    assert_eq!(config.pins, s(&["org.example.App.desktop"]));
    assert!(!config.is_group_visible("clock"));
    assert!(!config.group_layouts["bar"].values().flatten().any(|n| n == "future_group"));
    assert_eq!(config.group_layouts["bar"]["start"][0], "session");
    // Settings requests still refuse names the dock does not know.
    assert!(DockConfig::from_value(&json!({"group_visibility": {"future_group": true}})).is_err());
}

#[test]
fn unreadable_settings_are_copied_aside_and_the_defaults_have_the_default_pins() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    std::fs::write(&store.path, "{\"version\": 2, \"pins\": [\"mine.desktop\"]}").unwrap();
    let catalog = FakeCatalog(vec!["org.dnf.AppCenter.desktop"]);
    let config = store.load(Some(&catalog), None);
    assert_eq!(config.pins, s(&["org.dnf.AppCenter.desktop"]));
    let copy = store.unreadable_copy_path();
    assert_eq!(copy, dir.join("config.json.unreadable"));
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "{\"version\": 2, \"pins\": [\"mine.desktop\"]}");
    assert_eq!(store.error, "This dock settings version is not supported.");
    // Saving the defaults replaces the file; the copy stays.
    store.save(&config).unwrap();
    assert!(copy.exists());
    assert_eq!(store.load(Some(&catalog), None).pins, s(&["org.dnf.AppCenter.desktop"]));
}

#[test]
fn the_applied_desktop_layout_is_remembered_and_new_users_start_on_tessel() {
    assert_eq!(DockConfig::default().layout_preset, "");
    assert_eq!(new_user_config().layout_preset, "tessel");
    assert_eq!(from(json!({"layout_preset": "gnome-ubuntu"})).layout_preset, "gnome-ubuntu");
    for bad in [json!("../x"), json!("Tessel"), json!(3), json!("a b")] {
        assert_eq!(DockConfig::from_value(&json!({"layout_preset": bad})).unwrap_err(), "Invalid desktop layout name.");
    }
    // Every built-in layout is known to the dock; anything else is Tessel's.
    for name in ["gnome", "gnome-ubuntu", "kde", "mac", "tessel", "win"] {
        assert!(preset_dock_settings(name).contains_key("group_layouts"), "{name}");
    }
    assert_eq!(preset_dock_settings("my-own"), preset_dock_settings("tessel"));
    assert_ne!(preset_dock_settings("kde"), preset_dock_settings("tessel"));
}

#[test]
fn bar_height_defaults_to_automatic_and_validates() {
    let config = DockConfig::default();
    assert_eq!((config.bar_height, config.icon_size_follows_bar), (0, false));
    assert_eq!(DockConfig { mode: "bar".into(), ..config.clone() }.sized_bar_height(), None, "automatic: today's bar");
    // Settings saved before the keys existed keep the automatic bar.
    let old = from(json!({"mode": "bar", "icon_size": 40}));
    assert_eq!((old.bar_height, old.icon_size_follows_bar, old.sized_bar_height()), (0, false, None));
    for height in [0, BAR_HEIGHT_MIN, 40, 48, BAR_HEIGHT_MAX] {
        assert_eq!(from(json!({"bar_height": height})).bar_height, height);
    }
    for bad in [json!(1), json!(BAR_HEIGHT_MIN - 1), json!(BAR_HEIGHT_MAX + 1), json!(-40), json!(40.5), json!("40"), json!(true)] {
        assert_eq!(DockConfig::from_value(&json!({"bar_height": bad})).unwrap_err(),
                   "Choose Automatic or a bar height from 28 to 128 pixels.", "{bad}");
    }
    assert_eq!(DockConfig::from_value(&json!({"icon_size_follows_bar": 1})).unwrap_err(),
               "Invalid appearance setting: icon_size_follows_bar.");
    let dir = TempDir::new();
    let mut store = store(&dir);
    let saved = DockConfig { mode: "bar".into(), bar_height: 48, icon_size: 24, ..DockConfig::default() };
    store.save(&saved).unwrap();
    let text = std::fs::read_to_string(dir.join("config.json")).unwrap();
    assert!(text.contains("\"bar_height\": 48,\n  \"icon_size_follows_bar\": false,"), "{text}");
    assert_eq!(store.load(None, None), saved);
}

#[test]
fn a_sized_bar_derives_its_icon_size_and_docks_are_unaffected() {
    // Scaling icons: the height less a 12 px margin, never below 16 px.
    assert_eq!(bar_icon_size(40, 40, true), 28);
    assert_eq!(bar_icon_size(48, 40, true), 36);
    assert_eq!(bar_icon_size(BAR_HEIGHT_MIN, 40, true), 16);
    assert_eq!(bar_icon_size(BAR_HEIGHT_MAX, 16, true), 116);
    // A fixed size is centred in the bar, and shrinks only where it would not fit.
    assert_eq!(bar_icon_size(48, 24, false), 24);
    assert_eq!(bar_icon_size(40, 40, false), 28);
    assert_eq!(bar_icon_size(128, 40, false), 40);
    let bar = DockConfig { mode: "bar".into(), bar_height: 40, icon_size_follows_bar: true, ..DockConfig::default() };
    assert_eq!(bar.sized_bar_height(), Some(40));
    assert_eq!(bar.for_sized_bar().icon_size, 28);
    assert_eq!(bar.for_sized_bar().bar_height, 40, "the surface copy keeps the height");
    // Scaling with an automatic height uses 40 px.
    let automatic = DockConfig { bar_height: 0, ..bar.clone() };
    assert_eq!((automatic.sized_bar_height(), automatic.for_sized_bar().icon_size), (Some(SCALED_BAR_DEFAULT_HEIGHT), 28));
    // A left or right bar is at least 48 px wide, so its clock fits.
    let side = DockConfig { edge: "left".into(), ..bar.clone() };
    assert_eq!((side.sized_bar_height(), side.for_sized_bar().icon_size), (Some(SIDE_BAR_MIN_WIDTH), 36));
    assert_eq!(DockConfig { bar_height: 64, ..side.clone() }.sized_bar_height(), Some(64));
    // Docks size to their icons; so does a top bar's separate app dock.
    let dock = DockConfig { mode: "dock".into(), ..bar.clone() };
    assert_eq!((dock.sized_bar_height(), dock.for_sized_bar()), (None, dock.clone()));
    let app_dock = DockConfig { separate_app_dock: true, edge: "top".into(), ..bar.clone() }.for_app_dock();
    assert_eq!((app_dock.bar_height, app_dock.icon_size_follows_bar, app_dock.sized_bar_height()), (0, false, None));
    assert_eq!(app_dock.icon_size, 40);
}

#[test]
fn new_users_get_the_40_px_tessel_bar_with_scaling_icons() {
    let config = new_user_config();
    assert_eq!((config.mode.as_str(), config.bar_height, config.icon_size_follows_bar), ("bar", 40, true));
    assert_eq!(config.for_sized_bar().icon_size, 28);
    let win = preset_dock_settings("win");
    assert_eq!((win["bar_height"].as_i64(), win["icon_size"].as_i64(), win["icon_size_follows_bar"].as_bool()),
               (Some(48), Some(24), Some(false)));
}

/// Settings written before `bar_height`: the Tessel and Win layouts' untouched
/// 40 px bar moves to the layouts' new size; any change of size is kept.
#[test]
fn untouched_tessel_and_win_bars_take_the_new_size_on_load() {
    let load = |saved: Value| {
        let dir = TempDir::new();
        std::fs::write(dir.join("config.json"), saved.to_string()).unwrap();
        let config = store(&dir).load(None, None);
        // Loading never writes.
        assert_eq!(std::fs::read_to_string(dir.join("config.json")).unwrap(), saved.to_string());
        (config.bar_height, config.icon_size_follows_bar, config.icon_size)
    };
    let tessel = json!({"version": 1, "mode": "bar", "icon_size": 40, "compact_bar": false, "layout_preset": "tessel"});
    assert_eq!(load(tessel.clone()), (40, true, 40));
    let win = json!({"version": 1, "mode": "bar", "icon_size": 40, "layout_preset": "win"});
    assert_eq!(load(win.clone()), (48, false, 24));
    // Missing size keys are the old defaults (40 px icons, not compact).
    assert_eq!(load(json!({"mode": "bar", "layout_preset": "win"})), (48, false, 24));
    // Kept: a changed icon size, the compact bar, a dock, other or no layouts.
    let changed = |key: &str, value: Value| {
        let mut saved = tessel.clone();
        saved[key] = value;
        load(saved)
    };
    assert_eq!(changed("icon_size", json!(48)), (0, false, 48));
    assert_eq!(changed("compact_bar", json!(true)), (0, false, 40));
    assert_eq!(changed("mode", json!("dock")), (0, false, 40));
    assert_eq!(changed("layout_preset", json!("kde")), (0, false, 40));
    assert_eq!(changed("layout_preset", json!("")), (0, false, 40));
    // Settings that already say a bar size are the user's.
    assert_eq!(changed("bar_height", json!(0)), (0, false, 40));
    assert_eq!(changed("icon_size_follows_bar", json!(false)), (0, false, 40));
    let mut chosen = win.clone();
    chosen["bar_height"] = json!(56);
    assert_eq!(load(chosen), (56, false, 40));
    // The migrated settings save the new keys, after which they are the user's.
    let dir = TempDir::new();
    std::fs::write(dir.join("config.json"), tessel.to_string()).unwrap();
    let mut store = store(&dir);
    let migrated = store.load(None, None);
    store.save(&migrated).unwrap();
    let text = std::fs::read_to_string(dir.join("config.json")).unwrap();
    assert!(text.contains("\"bar_height\": 40") && text.contains("\"icon_size_follows_bar\": true"), "{text}");
}

/// Issue #109: the NVIDIA card came up as card1 instead of card2, DP-2
/// became DP-1, and the second monitor's dock fell back from left to bottom.
#[test]
fn monitor_settings_follow_the_monitor_to_a_new_connector() {
    let saved = from(json!({"monitor": "DP-2", "monitor_overrides": {"DP-2": {"edge": "left"}, "HDMI-A-2": {"edge": "top"}},
                            "hot_corners": {"DP-2": ["top_left"]}}));
    // First run with identities known: entries of connected monitors are stamped.
    let before = vec![("DP-2".to_owned(), Some("iiyama PL2792Q 1144".to_owned())), ("HDMI-A-2".to_owned(), Some("DENON AVR".to_owned()))];
    let stamped = saved.follow_monitors(&before).unwrap();
    assert_eq!(stamped.monitor_displays.get("DP-2").map(String::as_str), Some("iiyama PL2792Q 1144"));
    assert_eq!(stamped.monitor_displays.get("HDMI-A-2").map(String::as_str), Some("DENON AVR"));
    assert_eq!(stamped.follow_monitors(&before), None, "nothing left to do");
    // Survives a save and load.
    let reloaded = from(stamped.to_saved_value());
    assert_eq!(reloaded.monitor_displays, stamped.monitor_displays);
    // The next boot names them DP-1 and HDMI-A-1.
    let after = vec![("DP-1".to_owned(), Some("iiyama PL2792Q 1144".to_owned())), ("HDMI-A-1".to_owned(), Some("DENON AVR".to_owned()))];
    let moved = reloaded.follow_monitors(&after).unwrap();
    assert_eq!(moved.monitor, "DP-1");
    assert_eq!(moved.for_monitor("DP-1").edge, "left");
    assert_eq!(moved.for_monitor("HDMI-A-1").edge, "top");
    assert_eq!(moved.hot_corners.get("DP-1"), Some(&vec!["top_left".to_owned()]));
    assert!(moved.monitor_overrides.get("DP-2").is_none() && moved.hot_corners.get("DP-2").is_none());
    assert_eq!(moved.monitor_displays.get("DP-1").map(String::as_str), Some("iiyama PL2792Q 1144"));
    assert_eq!(moved.follow_monitors(&after), None);
}

#[test]
fn monitor_settings_without_identities_stay_by_connector() {
    let saved = from(json!({"monitor_overrides": {"DP-1": {"edge": "left"}}}));
    // No descriptions yet (or no EDID): nothing moves, nothing is written.
    assert_eq!(saved.follow_monitors(&[("DP-1".into(), None), ("DP-2".into(), None)]), None);
    // Two identical monitors without serials: connectors decide.
    let twins = saved.follow_monitors(&[("DP-1".into(), Some("Twin".into())), ("DP-2".into(), Some("Twin".into()))]);
    assert_eq!(twins, None);
    // Unusable identities in the file are ignored, never an error.
    let odd = from(json!({"monitor_displays": {"DP-1": 5, "": "x", "DP-2": "Fine"}}));
    assert_eq!(odd.monitor_displays.len(), 1);
}

/// Issue #104: settings saved while Favorites were the pins start with a
/// copy of the pins, in their order; saving writes the list, and from then
/// on the two lists change independently.
#[test]
fn favorites_start_as_a_copy_of_saved_pins_then_change_on_their_own() {
    let dir = TempDir::new();
    let mut store = store(&dir);
    let original = "{\"version\": 1, \"pins\": [\"b.desktop\", \"a.desktop\"], \"edge\": \"left\"}\n";
    std::fs::write(&store.path, original).unwrap();
    let loaded = store.load(None, None);
    assert_eq!((loaded.pins.clone(), loaded.favorites.clone()), (s(&["b.desktop", "a.desktop"]), s(&["b.desktop", "a.desktop"])));
    // Loading alone never writes.
    assert_eq!(std::fs::read_to_string(&store.path).unwrap(), original);
    // Unpinning keeps the favorite; a new favorite is not pinned.
    let changed = DockConfig { pins: s(&["b.desktop"]), favorites: s(&["b.desktop", "a.desktop", "c.desktop"]), ..loaded };
    store.save(&changed).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&store.path).unwrap()).unwrap();
    assert_eq!((saved["pins"].clone(), saved["favorites"].clone()), (json!(["b.desktop"]), json!(["b.desktop", "a.desktop", "c.desktop"])));
    let reloaded = store.load(None, None);
    assert_eq!((reloaded.pins, reloaded.favorites), (s(&["b.desktop"]), s(&["b.desktop", "a.desktop", "c.desktop"])));
    // An empty saved list stays empty: it is not copied from the pins again.
    let config = from(json!({"pins": ["a.desktop"], "favorites": []}));
    assert!(config.favorites.is_empty() && config.pins == s(&["a.desktop"]));
    // No favorites never removes pins, and nothing saved means neither list.
    assert!(from(json!({})).favorites.is_empty());
    assert_eq!(from(json!({"favorites": ["x.desktop", "x.desktop"]})).favorites, s(&["x.desktop"]));
    assert!(from(json!({"favorites": ["x.desktop"]})).pins.is_empty());
}

#[test]
fn favorites_must_be_desktop_ids_and_first_runs_seed_them_with_the_first_pins() {
    for value in [json!({"favorites": "a.desktop"}), json!({"favorites": [1]}), json!({"favorites": ["/tmp/a.desktop"]}),
                  json!({"favorites": ["bad\n.desktop"]}), json!({"pins": [], "favorites": [".desktop"]})] {
        assert_eq!(DockConfig::from_value(&value).unwrap_err(), "Favorite applications must use desktop entry IDs.", "{value}");
    }
    let dir = TempDir::new();
    let mut store = store(&dir);
    let catalog = FakeCatalog(vec!["org.dnf.AppCenter.desktop"]);
    let first = store.load(Some(&catalog), None);
    assert_eq!((first.pins.clone(), first.favorites.clone()), (s(&["org.dnf.AppCenter.desktop"]), s(&["org.dnf.AppCenter.desktop"])));
    // Unreadable settings fall back to the same.
    std::fs::write(&store.path, "{\"version\": 2}").unwrap();
    let fallback = store.load(Some(&catalog), None);
    assert_eq!(fallback.favorites, s(&["org.dnf.AppCenter.desktop"]));
}
