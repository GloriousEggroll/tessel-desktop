use super::*;
use std::fs;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tessel-app-identity-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn manifest(id: u64, name: &str) -> String {
    format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"Universe\"\t\t\"1\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"4\"\n}}\n")
}

/// A binary shortcuts.vdf as Steam writes it.
fn shortcuts_vdf(entries: &[(u32, &str, &str, &str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    let string = |out: &mut Vec<u8>, key: &str, value: &str| {
        out.push(0x01);
        out.extend(key.as_bytes());
        out.push(0);
        out.extend(value.as_bytes());
        out.push(0);
    };
    out.push(0x00);
    out.extend(b"shortcuts\0");
    for (index, (appid, name, exe, options, icon)) in entries.iter().enumerate() {
        out.push(0x00);
        out.extend(index.to_string().as_bytes());
        out.push(0);
        out.push(0x02);
        out.extend(b"appid\0");
        out.extend(appid.to_le_bytes());
        string(&mut out, "AppName", name);
        string(&mut out, "Exe", exe);
        string(&mut out, "StartDir", "\"/games\"");
        string(&mut out, "icon", icon);
        string(&mut out, "LaunchOptions", options);
        out.push(0x02);
        out.extend(b"IsHidden\0");
        out.extend(0u32.to_le_bytes());
        out.push(0x07);
        out.extend(b"LastPlayTime\0");
        out.extend(1_700_000_000u64.to_le_bytes());
        out.push(0x00);
        out.extend(b"tags\0");
        out.push(0x01);
        out.extend(b"0\0favorite\0");
        out.push(0x08);
        out.push(0x08);
    }
    out.push(0x08);
    out.push(0x08);
    out
}

#[test]
fn app_id_kinds() {
    assert_eq!(steam_app_id("steam_app_1942280"), Some(1942280));
    assert_eq!(steam_app_id(" Steam_App_42 "), Some(42));
    assert_eq!(steam_app_id("steam_app_0"), None);
    assert_eq!(steam_app_id("steam_app_"), None);
    assert_eq!(steam_app_id("steam_app_12x"), None);
    assert_eq!(steam_app_id("steam"), None);
    assert_eq!(steam_app_id("steam_appé"), None);
    assert_eq!(windows_executable("wow.exe"), Some("wow.exe"));
    assert_eq!(windows_executable("Game.EXE"), Some("Game.EXE"));
    assert_eq!(windows_executable(".exe"), None);
    assert_eq!(windows_executable("C:\\x\\wow.exe"), None);
    assert_eq!(windows_executable("firefox"), None);
}

#[test]
fn commands_that_start_a_game() {
    for exec in ["steam steam://rungameid/1942280", "flatpak run com.valvesoftware.Steam steam://rungameid/1942280",
                 "/usr/bin/flatpak run --branch=stable org.anatase.Steam \"steam://rungameid/1942280\"", "steam steam://run/1942280//"] {
        assert!(command_launches("steam_app_1942280", exec), "{exec}");
    }
    assert!(!command_launches("steam_app_1942280", "steam steam://rungameid/19422801"));
    assert!(!command_launches("steam_app_194228", "steam steam://rungameid/1942280"));
    assert!(!command_launches("steam_app_1942280", "steam"));
    // Wine's own entries name the program in Windows or Unix notation.
    assert!(command_launches("wow.exe", "env WINEPREFIX=\"/home/u/.wine\" wine C:\\\\Games\\\\WoW\\\\Wow.exe"));
    assert!(command_launches("wow.exe", "wine /home/u/Games/wow.exe %U"));
    assert!(!command_launches("wow.exe", "wine /home/u/Games/wowx.exe"));
    assert!(!command_launches("firefox", "firefox %u"));
}

#[test]
fn readable_fallbacks() {
    assert_eq!(fallback_name("steam_app_3431300", "Slow Roads"), "Slow Roads");
    assert_eq!(fallback_name("steam_app_3431300", ""), "Steam App 3431300");
    assert_eq!(fallback_name("wow.exe", "World of Warcraft"), "World of Warcraft");
    assert_eq!(fallback_name("wow.exe", " "), "Wow");
    assert_eq!(fallback_name("pro.tuxcore.Lightforge", "Lightforge 2.1"), "Lightforge");
    assert_eq!(fallback_name("gnome-mines", ""), "Gnome Mines");
    assert_eq!(fallback_name("my_tool.desktop", ""), "My Tool");
    assert_eq!(fallback_name("---", ""), "---");
    assert_eq!(fallback_icon("pro.tuxcore.Lightforge"),
               IconSource::themed(&["pro.tuxcore.Lightforge", "pro.tuxcore.lightforge", "lightforge", "application-x-executable"]));
    assert_eq!(fallback_icon("steam_app_7"), IconSource::themed(&["steam_icon_7", "steam", "application-x-executable"]));
    assert_eq!(fallback_icon("wow.exe"), IconSource::themed(&["wine", "application-x-executable"]));
}

#[test]
fn text_vdf_parsing() {
    let text = "// comment\n\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"/a \\\"b\\\"\"\n\t\t\"apps\" { \"10\" \"5\" }\n\t}\n\
                \tkey value [$WIN32]\n\t\"1\"\t\"/old/style\"\n}\n";
    let vdf = parse_text_vdf(text);
    let folders = vdf.get("LibraryFolders").unwrap();
    assert_eq!(folders.get("0").unwrap().text("path"), Some("/a \"b\""));
    assert_eq!(folders.get("0").unwrap().get("apps").unwrap().int("10"), Some(5));
    assert_eq!(folders.text("key"), Some("value"));
    assert_eq!(folders.text("1"), Some("/old/style"));
    // Broken files yield what they have.
    assert_eq!(parse_text_vdf("\"AppState\" { \"name\" \"X\"").get("AppState").unwrap().text("name"), Some("X"));
    assert_eq!(parse_text_vdf(""), Vdf::Map(Vec::new()));
}

#[test]
fn binary_vdf_parsing() {
    let bytes = shortcuts_vdf(&[(3_000_000_001, "World of Warcraft: Forever", "\"/games/wow/Wow.exe\"", "", "")]);
    let vdf = parse_binary_vdf(&bytes).unwrap();
    let entry = vdf.get("shortcuts").unwrap().get("0").unwrap();
    assert_eq!(entry.int("appid"), Some(3_000_000_001));
    assert_eq!(entry.text("appname"), Some("World of Warcraft: Forever"));
    assert_eq!(entry.int("LastPlayTime"), Some(1_700_000_000));
    assert_eq!(entry.get("tags").unwrap().text("0"), Some("favorite"));
    // Truncated or unknown data is refused, never read past the end.
    assert!(parse_binary_vdf(&bytes[..bytes.len() / 2]).is_none());
    assert!(parse_binary_vdf(&[0x00, b's', 0, 0x09, b'k', 0, 1, 2]).is_none());
    assert_eq!(parse_binary_vdf(&[]), Some(Vdf::Map(Vec::new())));
}

/// Native Steam with a second library, a Flatpak Steam with its own game
/// and a non-Steam shortcut.
fn fixture(name: &str) -> (PathBuf, PathBuf) {
    let home = scratch(name);
    let native = home.join(".local/share/Steam");
    let extra = home.join("Games/SteamLibrary");
    write(&native.join("steamapps/libraryfolders.vdf"), format!(
        "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"2\"\n\t{{\n\t\t\"path\"\t\t\"/nonexistent/lib\"\n\t}}\n}}\n",
        native.display(), extra.display()));
    write(&native.join("steamapps/appmanifest_1942280.acf"), manifest(1942280, "Brotato"));
    write(&extra.join("steamapps/appmanifest_3431300.acf"), manifest(3431300, "Slow Roads"));
    write(&native.join("appcache/librarycache/3431300/0123456789abcdef0123456789abcdef01234567.jpg"), b"jpg");
    write(&native.join("appcache/librarycache/3431300/header.jpg"), b"jpg");
    write(&native.join("appcache/librarycache/1942280_icon.jpg"), b"jpg");
    let icon = home.join("icons/wow.png");
    write(&icon, b"png");
    write(&native.join("userdata/123/config/shortcuts.vdf"), shortcuts_vdf(&[
        (2_222_222_222, "Lightforge", "\"/home/u/Apps/Lightforge.AppImage\"", "", ""),
        (3_000_000_001, "World of Warcraft: Forever", "\"/games/wow/Wow.exe\"", "", &icon.display().to_string()),
        (3_000_000_002, "Launched Game", "\"/usr/bin/umu-run\"", "\"/games/other/Other.exe\" -windowed", ""),
    ]));
    write(&native.join("userdata/123/config/grid/2222222222_icon.png"), b"png");
    let flatpak = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
    write(&flatpak.join("steamapps/appmanifest_570.acf"), manifest(570, "Dota 2"));
    // Not a Steam Flatpak: never read.
    write(&home.join(".var/app/org.example.Other/.local/share/Steam/steamapps/appmanifest_1.acf"), manifest(1, "Nope"));
    // ~/.steam/steam links to the native install: read once.
    fs::create_dir_all(home.join(".steam")).unwrap();
    std::os::unix::fs::symlink(&native, home.join(".steam/steam")).unwrap();
    let icons = home.join("share/icons");
    write(&icons.join("hicolor/32x32/apps/steam_icon_1942280.png"), b"png");
    (home, icons)
}

#[test]
fn scans_native_flatpak_and_extra_libraries() {
    let (home, _) = fixture("scan");
    let install = SteamInstall::scan(&home);
    let native = home.join(".local/share/Steam").canonicalize().unwrap();
    let flatpak = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam").canonicalize().unwrap();
    assert_eq!(install.roots, vec![native.clone(), flatpak.clone()]);
    assert_eq!(install.libraries, vec![native.clone(), home.join("Games/SteamLibrary").canonicalize().unwrap(), flatpak]);
    assert_eq!(install.game_name(1942280).as_deref(), Some("Brotato"));
    assert_eq!(install.game_name(3431300).as_deref(), Some("Slow Roads"));
    assert_eq!(install.game_name(570).as_deref(), Some("Dota 2"));
    assert_eq!(install.game_name(1), None);
    assert_eq!(install.shortcuts.len(), 3);
    assert_eq!(install.cached_icon(3431300), Some(native.join("appcache/librarycache/3431300/0123456789abcdef0123456789abcdef01234567.jpg")));
    assert_eq!(install.cached_icon(1942280), Some(native.join("appcache/librarycache/1942280_icon.jpg")));
    assert_eq!(install.cached_icon(570), None);
    assert_eq!(install.shortcut_for_exe("WOW.exe").map(|s| s.name.as_str()), Some("World of Warcraft: Forever"));
    assert_eq!(install.shortcut_for_exe("other.exe").map(|s| s.name.as_str()), Some("Launched Game"));
    assert!(install.shortcut_for_exe("umu.exe").is_none());
    assert_eq!(install.shortcut_by_id(2_222_222_222).map(|s| s.name.as_str()), Some("Lightforge"));
    let game_id = (2_222_222_222u64 << 32) | 0x0200_0000;
    assert_eq!(install.shortcut_by_id(game_id).map(|s| s.name.as_str()), Some("Lightforge"));
    assert!(SteamInstall::scan(&home.join("missing")).roots.is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn identities_name_games_and_shortcuts() {
    let (home, icons) = fixture("identities");
    let identities = Identities::with_paths(home.clone(), vec![icons]);
    let native = home.join(".local/share/Steam").canonicalize().unwrap();
    // The theme icon Steam installed wins over its cache.
    assert_eq!(identities.lookup("steam_app_1942280"),
               Some(Identity { name: "Brotato".into(), icon: IconSource::themed(&["steam_icon_1942280", "steam", "application-x-executable"]) }));
    assert_eq!(identities.lookup("steam_app_3431300"), Some(Identity {
        name: "Slow Roads".into(),
        icon: IconSource::File(native.join("appcache/librarycache/3431300/0123456789abcdef0123456789abcdef01234567.jpg")),
    }));
    assert_eq!(identities.lookup("wow.exe"),
               Some(Identity { name: "World of Warcraft: Forever".into(), icon: IconSource::File(home.join("icons/wow.png")) }));
    assert_eq!(identities.lookup("Other.exe").map(|i| (i.name, i.icon)),
               Some(("Launched Game".into(), IconSource::window_or(IconSource::themed(&["wine", "application-x-executable"])))));
    assert_eq!(identities.lookup("steam_app_2222222222"),
               Some(Identity { name: "Lightforge".into(), icon: IconSource::File(native.join("userdata/123/config/grid/2222222222_icon.png")) }));
    assert_eq!(identities.lookup("pro.tuxcore.Lightforge"), None);
    assert_eq!(identities.lookup("steam_app_99"), None);
    // Unknown ids still get a readable name.
    assert_eq!(identities.describe("steam_app_99", "Some Game").name, "Some Game");
    assert_eq!(identities.describe("pro.tuxcore.Lightforge", "").name, "Lightforge");
    assert_eq!(identities.describe("steam_app_570", "").name, "Dota 2");

    // A miss is remembered for a while; a game installed later shows up after
    // RETRY or at once after clear() (desktop entries changed).
    write(&native.join("steamapps/appmanifest_99.acf"), manifest(99, "New Game"));
    assert_eq!(identities.lookup("steam_app_99"), None);
    identities.clear();
    assert_eq!(identities.lookup("steam_app_99").map(|i| i.name), Some("New Game".into()));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn theme_icon_search() {
    let (home, icons) = fixture("theme");
    assert!(theme_has_icon(std::slice::from_ref(&icons), "steam_icon_1942280"));
    assert!(!theme_has_icon(std::slice::from_ref(&icons), "steam_icon_1"));
    assert!(!theme_has_icon(&[icons], "../x"));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn binary_vdf_round_trip() {
    let entry = Vdf::Map(vec![
        ("appid".into(), Vdf::Int(3_000_000_001)),
        ("AppName".into(), Vdf::Str("World of Warcraft: Forever".into())),
        ("LastPlayTime".into(), Vdf::Int(u64::MAX)),
        ("tags".into(), Vdf::Map(vec![("0".into(), Vdf::Str("favorite".into()))])),
    ]);
    let value = Vdf::Map(vec![("shortcuts".into(), Vdf::Map(vec![("0".into(), entry)]))]);
    let bytes = binary_vdf(&value);
    assert_eq!(parse_binary_vdf(&bytes), Some(value));
}

#[test]
fn guessed_icons_ask_for_the_window_icon() {
    let (home, icons) = fixture("guess");
    let identities = Identities::with_paths(home.clone(), vec![icons]);
    let wine = IconSource::themed(&["wine", "application-x-executable"]);
    assert_eq!(identities.describe("unknown.exe", "Some Program"),
               Identity { name: "Some Program".into(), icon: IconSource::window_or(wine.clone()) });
    let reverse = identities.describe("pro.tuxcore.Lightforge", "").icon;
    assert_eq!(reverse, IconSource::window_or(fallback_icon("pro.tuxcore.Lightforge")));
    // Steam's theme icon or library cache are real icons; a game with neither is a guess.
    assert!(matches!(identities.describe("steam_app_1942280", "").icon, IconSource::Themed(_)));
    assert!(matches!(identities.describe("steam_app_3431300", "").icon, IconSource::File(_)));
    assert!(matches!(identities.describe("steam_app_570", "").icon, IconSource::WindowOr(_)));
    assert!(matches!(identities.describe("steam_app_99", "").icon, IconSource::WindowOr(_)));
    // A guess shows its fallback where no window icon is asked for.
    assert!(gio::prelude::IconExt::equal(&IconSource::window_or(wine.clone()).gicon(), Some(&wine.gicon())));
    assert_eq!(IconSource::window_or(IconSource::window_or(wine.clone())), IconSource::window_or(wine));
    let image = |key: &str, bytes: &[u8]| IconSource::Image(WindowImage { key: key.into(), bytes: bytes.into() });
    assert_eq!(image("a", b"png"), image("a", b"PNG"), "compared by key and length");
    assert_ne!(image("a", b"png"), image("b", b"png"));
    assert_eq!(format!("{:?}", image("ab", b"png")), "Image(WindowImage(ab, 3 bytes))");
    fs::remove_dir_all(home).unwrap();
}
