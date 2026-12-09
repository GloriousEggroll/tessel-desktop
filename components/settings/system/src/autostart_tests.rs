use super::*;
use crate::testutil::scratch;
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;

const GENERATOR: &str = "/usr/lib/systemd/user-generators/systemd-xdg-autostart-generator";

fn fake_exists(program: &str) -> bool {
    matches!(program, "true" | "sh" | "/usr/bin/true" | "/usr/bin/sh" | "/usr/bin/flatpak" | "/home/u/bin/tool" | "app")
}

fn context(root: &Path) -> Context {
    Context {
        user: root.join("home/.config/autostart"),
        system: vec![root.join("etc1/autostart"), root.join("etc2/autostart")],
        desktops: DESKTOPS.iter().map(|d| d.to_string()).collect(),
        languages: vec!["de_DE".into(), "de".into()],
        home: Some(PathBuf::from("/home/u")),
        exists: Arc::new(fake_exists),
    }
}

fn put(dir: &Path, name: &str, content: &[u8]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

fn app(name: &str, extra: &str) -> Vec<u8> {
    format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n{extra}").into_bytes()
}

fn status(scan: &Scan, id: &str) -> Status { scan.get(id).unwrap_or_else(|| panic!("{id} missing")).status.clone() }

fn ids(entries: &[&Entry]) -> Vec<String> { entries.iter().map(|e| e.id.clone()).collect() }

// ------------------------------------------------------------ reading

#[test]
fn earlier_directories_win_and_broken_links_hide_nothing() {
    let root = scratch("autostart-precedence");
    let c = context(&root);
    put(&c.system[0], "a.desktop", &app("A one", ""));
    put(&c.system[1], "a.desktop", &app("A two", ""));
    put(&c.system[1], "b.desktop", &app("B two", ""));
    // The first system directory's Hidden copy wins over the second one's.
    put(&c.system[0], "c.desktop", &app("C one", "Hidden=true\n"));
    put(&c.system[1], "c.desktop", &app("C two", ""));
    put(&c.user, "b.desktop", &app("B mine", ""));
    // A broken link and a directory do not hide a system file; an empty file does.
    put(&c.system[0], "d.desktop", &app("D", ""));
    std::os::unix::fs::symlink(root.join("nowhere"), c.user.join("d.desktop")).unwrap();
    put(&c.system[0], "e.desktop", &app("E", ""));
    std::fs::create_dir_all(c.user.join("e.desktop")).unwrap();
    put(&c.system[0], "f.desktop", &app("F", ""));
    put(&c.user, "f.desktop", b"");
    // Not desktop files, a dot file, a subdirectory's file.
    put(&c.user, "g.txt", &app("G", ""));
    put(&c.user, ".h.desktop", &app("H", ""));
    put(&c.user.join("sub"), "i.desktop", &app("I", ""));
    let scan = scan(&c);
    let a = scan.get("a.desktop").unwrap();
    assert_eq!((a.name.as_str(), a.origin, a.path.clone()), ("A one", Origin::System, c.system[0].join("a.desktop")));
    let b = scan.get("b.desktop").unwrap();
    assert_eq!((b.name.as_str(), b.origin, b.system_path.clone()), ("B mine", Origin::Override, Some(c.system[1].join("b.desktop"))));
    assert_eq!(b.group(), Group::Yours);
    assert_eq!(status(&scan, "c.desktop"), Status::Off);
    assert_eq!(scan.get("c.desktop").unwrap().group(), Group::Unlisted);
    assert_eq!(scan.get("d.desktop").unwrap().origin, Origin::System);
    assert_eq!(scan.get("e.desktop").unwrap().origin, Origin::System);
    let f = scan.get("f.desktop").unwrap();
    assert!(f.disable_override && f.group() == Group::System && !f.enabled(), "{f:?}");
    assert_eq!(f.name, "F");
    for id in ["g.txt", ".h.desktop", "i.desktop"] {
        assert!(scan.get(id).is_none(), "{id}");
    }
}

#[test]
fn hidden_and_skip_are_booleans_whose_last_value_wins() {
    for (extra, hidden) in [("Hidden=true\n", true), ("Hidden=True\n", true), ("Hidden=1\n", true), ("Hidden=yes\n", true),
                            ("Hidden=On\n", true), ("Hidden=y\n", true), ("Hidden=T\n", true), ("Hidden=true \n", true),
                            ("  Hidden =  true\n", true), ("Hidden=false\n", false), ("Hidden=true\nHidden=false\n", false),
                            ("Hidden=false\nHidden=true\n", true), ("hidden=true\n", false), ("Hidden\n", false),
                            ("[Other]\nHidden=true\n", false), ("[Other]\nX=1\n[Desktop Entry]\nHidden=true\n", true),
                            ("# Hidden=true\n", false), ("#c \\\nHidden=true\n", true), ("X-A=1 \\\nHidden=true\n", false)] {
        let f = fields(&app("x", extra)).unwrap_or_else(|| panic!("{extra:?}"));
        assert_eq!(f.hidden == Some(true), hidden, "{extra:?}");
    }
    for bad in ["Hidden=maybe\n", "Hidden=\n", "X-systemd-skip=sometimes\n"] {
        assert!(fields(&app("x", bad)).is_none(), "{bad:?}");
    }
    assert_eq!(fields(&app("x", "X-systemd-skip=yes\n")).unwrap().skip, Some(true));
}

#[test]
fn desktop_filters_follow_tessel_wlroots_in_order() {
    let tessel: Vec<String> = DESKTOPS.iter().map(|d| d.to_string()).collect();
    let v = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(shows_in(&[], &[], &tessel));
    assert!(shows_in(&v(&["Tessel"]), &[], &tessel));
    assert!(shows_in(&v(&["wlroots"]), &[], &tessel));
    assert!(!shows_in(&v(&["GNOME"]), &[], &tessel));
    assert!(!shows_in(&v(&["tessel"]), &[], &tessel));
    assert!(!shows_in(&[], &v(&["Tessel"]), &tessel));
    assert!(!shows_in(&[], &v(&["GNOME", "wlroots"]), &tessel));
    assert!(shows_in(&[], &v(&["KDE"]), &tessel));
    // The first desktop name decides.
    assert!(shows_in(&v(&["Tessel"]), &v(&["wlroots"]), &tessel));
    assert!(!shows_in(&v(&["wlroots"]), &v(&["Tessel"]), &tessel));
    let root = scratch("autostart-desktops");
    let c = context(&root);
    put(&c.user, "only-gnome.desktop", &app("1", "OnlyShowIn=GNOME;\n"));
    put(&c.user, "only-tessel.desktop", &app("2", "OnlyShowIn=GNOME;Tessel;\n"));
    put(&c.user, "not-tessel.desktop", &app("3", "NotShowIn=Tessel;\n"));
    put(&c.user, "empty-only.desktop", &app("4", "OnlyShowIn=\n"));
    // A GNOME autostart phase is NotShowIn=GNOME: it still starts here.
    put(&c.user, "phase.desktop", &app("5", "X-GNOME-Autostart-Phase=Applications\n"));
    put(&c.user, "phase-only.desktop", &app("6", "X-GNOME-Autostart-Phase=Initialization\nOnlyShowIn=GNOME;\n"));
    put(&c.user, "gnome-off.desktop", &app("7", "X-GNOME-Autostart-enabled=false\nAutostartCondition=GSettings a b\nX-KDE-autostart-condition=a:b:c:false\n"));
    let scan = scan(&c);
    assert_eq!(status(&scan, "only-gnome.desktop"), Status::OtherDesktops);
    assert_eq!(status(&scan, "only-tessel.desktop"), Status::Starts);
    assert_eq!(status(&scan, "not-tessel.desktop"), Status::OtherDesktops);
    assert_eq!(status(&scan, "empty-only.desktop"), Status::Starts);
    assert_eq!(status(&scan, "phase.desktop"), Status::Starts);
    assert_eq!(status(&scan, "phase-only.desktop"), Status::OtherDesktops);
    assert_eq!(status(&scan, "gnome-off.desktop"), Status::Starts);
    // Other desktops' entries are not listed, even switched off.
    for id in ["only-gnome.desktop", "not-tessel.desktop", "phase-only.desktop"] {
        assert_eq!(scan.get(id).unwrap().group(), Group::Unlisted, "{id}");
    }
}

#[test]
fn programs_try_exec_and_the_other_skip_rules() {
    let root = scratch("autostart-skips");
    let c = context(&root);
    let entry = |body: &str| format!("[Desktop Entry]\n{body}\n").into_bytes();
    put(&c.user, "missing.desktop", &entry("Type=Application\nExec=nope --x"));
    put(&c.user, "relative.desktop", &entry("Type=Application\nExec=bin/true"));
    put(&c.user, "tilde.desktop", &entry("Type=Application\nExec=~/bin/tool"));
    put(&c.user, "try-missing.desktop", &entry("Type=Application\nExec=true\nTryExec=nope"));
    put(&c.user, "try-first.desktop", &entry("Type=Application\nExec=true\nTryExec=nope\nTryExec=true"));
    put(&c.user, "try-empty.desktop", &entry("Type=Application\nExec=true\nTryExec="));
    put(&c.user, "try-ok.desktop", &entry("Type=Application\nExec=true\nTryExec=sh"));
    put(&c.user, "exec-first.desktop", &entry("Type=Application\nExec=nope\nExec=true"));
    put(&c.user, "no-exec.desktop", &entry("Type=Application\nName=x"));
    put(&c.user, "empty-exec.desktop", &entry("Type=Application\nExec=   "));
    put(&c.user, "code-exec.desktop", &entry("Type=Application\nExec=%U"));
    put(&c.user, "link.desktop", &entry("Type=Link\nExec=true"));
    put(&c.user, "no-type.desktop", &entry("Exec=true"));
    put(&c.user, "lower-type.desktop", &entry("Type=application\nExec=true"));
    put(&c.user, "skip.desktop", &entry("Type=Application\nExec=true\nX-systemd-skip=true"));
    put(&c.user, "bad-escape.desktop", &entry("Type=Application\nName=a\\qb\nExec=true"));
    put(&c.user, "comment-escape.desktop", &entry("Type=Application\nComment=a\\qb\nIcon=a\\qb\nExec=true"));
    put(&c.user, "exec-escape.desktop", &entry("Type=Application\nExec=true \"a\\\\\\\\qb\""));
    put(&c.user, "lone-backslash.desktop", &entry("Type=Application\nExec=true \"\\\\\\\\\""));
    put(&c.user, "two-backslashes.desktop", &entry("Type=Application\nExec=true \"\\\\\\\\\\\\\\\\\""));
    put(&c.user, "unterminated.desktop", &entry("Type=Application\nExec=true \"a b"));
    put(&c.user, "bad-group.desktop", &entry("Type=Application\nExec=true\n[Desktop Entry"));
    put(&c.user, "lower-group.desktop", b"[desktop entry]\nType=Application\nExec=true\n");
    put(&c.user, "no-group.desktop", b"Type=Application\nExec=true\n");
    put(&c.user, "before-group.desktop", b"X=1\n[Desktop Entry]\nType=Application\nExec=true\n");
    put(&c.user, "garbage.desktop", &entry("Type=Application\nExec=true\nthis is no key"));
    put(&c.user, "continued.desktop", &entry("Type=Application\nExec=true \\\n  --flag"));
    let scan = scan(&c);
    let expect = [
        ("missing.desktop", Status::Skip(Skip::ProgramMissing("nope".into()))),
        ("relative.desktop", Status::Skip(Skip::ProgramMissing("bin/true".into()))),
        ("tilde.desktop", Status::Skip(Skip::ProgramMissing("~/bin/tool".into()))),
        ("try-missing.desktop", Status::Skip(Skip::TryExecMissing("nope".into()))),
        ("try-first.desktop", Status::Skip(Skip::TryExecMissing("nope".into()))),
        ("try-empty.desktop", Status::Skip(Skip::TryExecMissing(String::new()))),
        ("try-ok.desktop", Status::Starts),
        ("exec-first.desktop", Status::Skip(Skip::ProgramMissing("nope".into()))),
        ("no-exec.desktop", Status::Skip(Skip::NoCommand)),
        ("empty-exec.desktop", Status::Skip(Skip::BadCommand)),
        ("code-exec.desktop", Status::Skip(Skip::ProgramMissing("%U".into()))),
        ("link.desktop", Status::Skip(Skip::NotApplication)),
        ("no-type.desktop", Status::Skip(Skip::NotApplication)),
        ("lower-type.desktop", Status::Skip(Skip::NotApplication)),
        ("skip.desktop", Status::Skip(Skip::Skipped)),
        ("bad-escape.desktop", Status::Skip(Skip::Invalid)),
        ("comment-escape.desktop", Status::Starts),
        ("exec-escape.desktop", Status::Skip(Skip::BadCommand)),
        ("lone-backslash.desktop", Status::Skip(Skip::BadCommand)),
        ("two-backslashes.desktop", Status::Starts),
        ("unterminated.desktop", Status::Starts),
        ("bad-group.desktop", Status::Skip(Skip::Invalid)),
        ("lower-group.desktop", Status::Skip(Skip::NotApplication)),
        ("no-group.desktop", Status::Skip(Skip::NotApplication)),
        ("before-group.desktop", Status::Starts),
        ("garbage.desktop", Status::Starts),
        ("continued.desktop", Status::Starts),
    ];
    for (id, wanted) in expect {
        assert_eq!(status(&scan, id), wanted, "{id}");
    }
    assert_eq!(scan.get("continued.desktop").unwrap().command, "true --flag");
    // The user's own files that would never start as an app are not listed; unreadable ones are, to be removed.
    assert_eq!(scan.get("link.desktop").unwrap().group(), Group::Unlisted);
    assert_eq!(scan.get("skip.desktop").unwrap().group(), Group::Unlisted);
    assert_eq!(scan.get("missing.desktop").unwrap().group(), Group::Yours);
    assert_eq!(scan.get("bad-escape.desktop").unwrap().group(), Group::Yours);
    assert!(!scan.get("bad-escape.desktop").unwrap().switchable());
}

#[test]
fn exec_words_follow_the_generator() {
    let w = |exec: &str| generator_words(exec);
    let v = |items: &[&str]| Some(items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(w("true --a \"b c\" %U"), v(&["true", "--a", "b c"]));
    assert_eq!(w("sh -c \"echo %%f 100%%\" %f %F %u %i %c %k"), v(&["sh", "-c", "echo %%f 100%%"]));
    assert_eq!(w("printf 'a b' c"), v(&["printf", "a b", "c"]));
    assert_eq!(w("printf \"a\\\\\"b\""), v(&["printf", "a\"b"]));
    assert_eq!(w("printf \"\\\\$x\" \"\\\\`x\""), v(&["printf", "$x", "`x"]));
    assert_eq!(w("printf a\\\\sb a\\\\tb"), v(&["printf", "asb", "atb"]));
    assert_eq!(w("printf \"a\\\\\\\\nb\""), v(&["printf", "a\nb"]));
    assert_eq!(w("printf \"\\\\\\\\x41\""), v(&["printf", "A"]));
    assert_eq!(w("printf \"a\\sb\" a\\;b"), v(&["printf", "a b", "a;b"]));
    assert_eq!(w("printf \"\" x"), v(&["printf", "", "x"]));
    assert_eq!(w("printf \"unterminated"), v(&["printf", "unterminated"]));
    assert_eq!(w("/usr/bin/flatpak run --file-forwarding org.x.Y @@u %U @@"), v(&["/usr/bin/flatpak", "run", "--file-forwarding", "org.x.Y", "@@u", "@@"]));
    assert_eq!(w("printf \"\\\\\\\\\""), None);
    assert_eq!(w("printf \"a\\\\\\\\qb\""), None);
    assert_eq!(w("true a\\qb"), None);
    assert_eq!(w("  "), None);
    // What people see: no field codes or Flatpak markers.
    assert_eq!(command_text("/usr/bin/flatpak run --branch=stable --command=x --file-forwarding org.x.Y @@u %U @@"),
               "/usr/bin/flatpak run --branch=stable --command=x --file-forwarding org.x.Y");
    assert_eq!(command_text("sh -c \"echo it's 100%%\""), "sh -c 'echo it'\\''s 100%'");
}

#[test]
fn localized_names_and_display_fields() {
    let root = scratch("autostart-names");
    let mut c = context(&root);
    put(&c.user, "n.desktop", b"[Desktop Entry]\nType=Application\nName=Clock\nName[de]=Uhr\nName[de_DE]=Wanduhr\nName[fr]=Horloge\nComment=Shows\\stime\nComment[de]=Zeigt\nIcon=clock\nExec=true\n");
    put(&c.user, "nameless.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n");
    put(&c.user, "escaped.desktop", b"[Desktop Entry]\nType=Application\nName=a\\;b\\sc\nExec=true\n");
    let found = scan(&c);
    let n = found.get("n.desktop").unwrap();
    assert_eq!((n.name.as_str(), n.comment.as_str(), n.icon.as_deref()), ("Wanduhr", "Zeigt", Some("clock")));
    assert_eq!(found.get("nameless.desktop").unwrap().name, "nameless");
    assert_eq!(found.get("escaped.desktop").unwrap().name, "a;b c");
    c.languages = vec!["fr_FR".into(), "fr".into()];
    assert_eq!(scan(&c).get("n.desktop").unwrap().name, "Horloge");
    c.languages.clear();
    let found = scan(&c);
    assert_eq!((found.get("n.desktop").unwrap().name.as_str(), found.get("n.desktop").unwrap().comment.as_str()), ("Clock", "Shows time"));
}

// ------------------------------------------------------------ edits

#[test]
fn switching_off_and_on_keeps_the_rest_of_the_file() {
    let samples: &[&[u8]] = &[
        b"# head\n[Desktop Entry]\nType=Application\n# note\nName=x\nExec=true\n\n[Desktop Action new]\nName=New\nExec=true --new\n",
        b"[Desktop Entry]\r\nType=Application\r\nName=x\r\nExec=true\r\n",
        b"\xEF\xBB\xBF[Desktop Entry]\nType=Application\nExec=true",
        b"[Other]\nHidden=true\n[Desktop Entry]\nExec=true\nType=Application\n[Desktop Entry]\nName=again\n",
    ];
    for original in samples {
        let off = set_hidden(original, true).unwrap();
        assert_eq!(fields(&off).unwrap().hidden, Some(true), "{:?}", String::from_utf8_lossy(&off));
        let on = set_hidden(&off, false).unwrap();
        assert_eq!(&on, original, "{:?}", String::from_utf8_lossy(&on));
        assert_eq!(set_hidden(original, false).unwrap(), *original);
    }
    let crlf = set_hidden(samples[1], true).unwrap();
    assert_eq!(crlf, b"[Desktop Entry]\r\nHidden=true\r\nType=Application\r\nName=x\r\nExec=true\r\n");
    // A header without a newline gets one.
    assert_eq!(set_hidden(b"[Desktop Entry]", true).unwrap(), b"[Desktop Entry]\nHidden=true\n");
    assert_eq!(set_hidden(b"[Desktop Entry]\nHidden=true\n", false).unwrap(), b"[Desktop Entry]\n");
    // Every Hidden line of [Desktop Entry] goes; another group's stays.
    let text = b"[Desktop Entry]\nHidden=false\nType=Application\nExec=true\nHidden=true\n[Other]\nHidden=true\n";
    assert_eq!(set_hidden(text, false).unwrap(), b"[Desktop Entry]\nType=Application\nExec=true\n[Other]\nHidden=true\n");
    assert_eq!(set_hidden(text, true).unwrap(), b"[Desktop Entry]\nHidden=true\nType=Application\nExec=true\n[Other]\nHidden=true\n");
    // A continued Hidden line goes as a whole.
    assert_eq!(set_hidden(b"[Desktop Entry]\nHidden=fa\\\nlse\nExec=true\n", true).ok(), None, "a bad boolean leaves the file alone");
}

#[test]
fn weird_files_are_never_rewritten() {
    for bad in [&b""[..], b"no group\n", b"[Desktop Entry]\nName=\xff\nExec=true\n", b"[Desktop Entry]\nHidden=maybe\n",
                b"[Desktop Entry\nExec=true\n", b"[Desktop Entry]\nName=a\\q\n", b"\xff\xfe\x00\x01"] {
        assert!(set_hidden(bad, true).is_err(), "{bad:?}");
        assert!(set_hidden(bad, false).is_err(), "{bad:?}");
        assert!(application_entry(bad).is_err());
        assert!(edit_command(bad, "x", &["true".into()]).is_err());
        let _ = fields(bad);
        let _ = command_text(&String::from_utf8_lossy(bad));
    }
    let root = scratch("autostart-weird");
    let c = context(&root);
    let invalid = b"[Desktop Entry]\nType=Application\nName=\xff\nExec=true\n";
    put(&c.user, "bad.desktop", invalid);
    put(&c.user, "empty.desktop", b"");
    put(&c.user, "nul.desktop", b"\x00\x00\x00");
    let found = scan(&c);
    assert_eq!(status(&found, "bad.desktop"), Status::Skip(Skip::Invalid));
    assert!(apply(&c, &Action::SetEnabled { id: "bad.desktop".into(), on: false }).is_err());
    assert_eq!(std::fs::read(c.user.join("bad.desktop")).unwrap(), invalid);
    assert!(apply(&c, &Action::SetEnabled { id: "empty.desktop".into(), on: false }).is_err());
    assert_eq!(std::fs::read(c.user.join("empty.desktop")).unwrap(), b"");
    // An unreadable file is listed (so it can be removed) and left alone.
    let locked = put(&c.user, "locked.desktop", &app("L", ""));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let found = scan(&c);
    if std::fs::read(&locked).is_err() {
        assert!(matches!(status(&found, "locked.desktop"), Status::Skip(Skip::Unreadable(_))));
        assert!(apply(&c, &Action::SetEnabled { id: "locked.desktop".into(), on: false }).is_err());
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn user_entries_switch_and_keep_their_mode() {
    let root = scratch("autostart-user-switch");
    let c = context(&root);
    let original = b"# mine\n[Desktop Entry]\nType=Application\nName=Mine\nExec=true\n[Desktop Action x]\nExec=true\n";
    let path = put(&c.user, "mine.desktop", original);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(apply(&c, &Action::SetEnabled { id: "mine.desktop".into(), on: false }).unwrap(), "mine.desktop");
    let off = std::fs::read(&path).unwrap();
    assert_eq!(off, b"# mine\n[Desktop Entry]\nHidden=true\nType=Application\nName=Mine\nExec=true\n[Desktop Action x]\nExec=true\n");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let entry = scan(&c).get("mine.desktop").cloned().unwrap();
    assert!(!entry.enabled() && entry.group() == Group::Yours && entry.status == Status::Off);
    apply(&c, &Action::SetEnabled { id: "mine.desktop".into(), on: true }).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original);
    // No temporary files are left behind.
    let names: Vec<String> = std::fs::read_dir(&c.user).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["mine.desktop"]);
}

#[test]
fn a_linked_user_entry_is_replaced_not_written_through() {
    let root = scratch("autostart-link");
    let c = context(&root);
    let target = put(&root.join("apps"), "linked.desktop", &app("Linked", ""));
    std::fs::create_dir_all(&c.user).unwrap();
    std::os::unix::fs::symlink(&target, c.user.join("linked.desktop")).unwrap();
    apply(&c, &Action::SetEnabled { id: "linked.desktop".into(), on: false }).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), app("Linked", ""));
    assert!(!std::fs::symlink_metadata(c.user.join("linked.desktop")).unwrap().file_type().is_symlink());
    assert_eq!(scan(&c).get("linked.desktop").unwrap().status, Status::Off);
}

#[test]
fn system_override_life_cycle() {
    let root = scratch("autostart-override");
    let c = context(&root);
    let system = b"[Desktop Entry]\nType=Application\nName=Applet\nIcon=applet\nExec=true --tray\nHidden=false\n";
    put(&c.system[1], "applet.desktop", system);
    let before = scan(&c);
    assert_eq!(ids(&before.group(Group::System)), ["applet.desktop"]);
    assert!(before.get("applet.desktop").unwrap().enabled());
    // Turning on what is on writes nothing.
    apply(&c, &Action::SetEnabled { id: "applet.desktop".into(), on: true }).unwrap();
    assert!(!c.user.exists());
    // Off: the user's directory is created and holds the system file plus Hidden.
    apply(&c, &Action::SetEnabled { id: "applet.desktop".into(), on: false }).unwrap();
    let user = std::fs::read(c.user.join("applet.desktop")).unwrap();
    assert_eq!(user, b"[Desktop Entry]\nHidden=true\nType=Application\nName=Applet\nIcon=applet\nExec=true --tray\n");
    assert_eq!(std::fs::read(c.system[1].join("applet.desktop")).unwrap(), system);
    let off = scan(&c);
    let entry = off.get("applet.desktop").unwrap();
    assert!(entry.disable_override && entry.group() == Group::System && !entry.enabled(), "{entry:?}");
    assert_eq!((entry.name.as_str(), entry.icon.as_deref(), entry.command.as_str()), ("Applet", Some("applet"), "true --tray"));
    // On again: the override goes.
    apply(&c, &Action::SetEnabled { id: "applet.desktop".into(), on: true }).unwrap();
    assert!(!c.user.join("applet.desktop").exists());
    // A hidden override that changed something else keeps the change and is the user's.
    put(&c.user, "applet.desktop", b"[Desktop Entry]\nHidden=true\nType=Application\nName=My applet\nExec=true --tray --quiet\n");
    let changed = scan(&c);
    let entry = changed.get("applet.desktop").unwrap();
    assert!(!entry.disable_override && entry.group() == Group::Yours && !entry.enabled());
    assert!(plan(&c, &changed, &Action::Remove { id: "applet.desktop".into() }).is_ok());
    apply(&c, &Action::SetEnabled { id: "applet.desktop".into(), on: true }).unwrap();
    assert_eq!(std::fs::read(c.user.join("applet.desktop")).unwrap(), b"[Desktop Entry]\nType=Application\nName=My applet\nExec=true --tray --quiet\n");
    // Remove brings the system entry back.
    apply(&c, &Action::Remove { id: "applet.desktop".into() }).unwrap();
    assert!(!c.user.join("applet.desktop").exists());
    assert_eq!(scan(&c).get("applet.desktop").unwrap().origin, Origin::System);
    // A stub that only says Hidden is a disabled system entry; on deletes it.
    put(&c.user, "applet.desktop", b"[Desktop Entry]\nHidden=true\n");
    let stub = scan(&c);
    assert!(stub.get("applet.desktop").unwrap().disable_override);
    assert_eq!(plan(&c, &stub, &Action::SetEnabled { id: "applet.desktop".into(), on: true }).unwrap(), Change::Delete { id: "applet.desktop".into() });
    // A system entry that does not start, and plumbing, are not listed.
    put(&c.system[0], "tessel-session.desktop", &app("Plumbing", ""));
    put(&c.system[0], "gnome-only.desktop", &app("G", "OnlyShowIn=GNOME;\n"));
    put(&c.system[0], "gone.desktop", &app("Gone", "TryExec=nope\n"));
    let found = scan(&c);
    for id in ["tessel-session.desktop", "gnome-only.desktop", "gone.desktop"] {
        assert_eq!(found.get(id).unwrap().group(), Group::Unlisted, "{id}");
    }
    // Neither can a system entry be removed.
    assert!(plan(&c, &scan(&c), &Action::Remove { id: "gnome-only.desktop".into() }).is_err());
}

#[test]
fn tessels_own_overrides_stay_out_of_the_list() {
    // session-startup writes nm-applet with NotShowIn=Tessel into the user's directory.
    let root = scratch("autostart-nm-applet");
    let c = context(&root);
    put(&c.system[0], "nm-applet.desktop", &app("Network", ""));
    put(&c.user, "nm-applet.desktop", &app("Network", "NotShowIn=Tessel;\n"));
    let found = scan(&c);
    assert_eq!(found.get("nm-applet.desktop").unwrap().group(), Group::Unlisted);
    // Adding the application again does not overwrite it.
    let launcher = put(&root.join("apps"), "nm-applet.desktop", &app("Network", ""));
    let id = apply(&c, &Action::AddApplication { id: "nm-applet.desktop".into(), name: "Network".into(), source: launcher }).unwrap();
    assert_eq!(id, "network.desktop");
    assert_eq!(std::fs::read(c.user.join("nm-applet.desktop")).unwrap(), app("Network", "NotShowIn=Tessel;\n"));
}

#[test]
fn applications_are_copied_without_what_keeps_them_from_starting() {
    let source = b"[Desktop Entry]\nVersion=1.0\nType=Application\nName=Chat\nName[de]=Plaudern\nGenericName=Messenger\nComment=Talk\\sto people\nComment[de]=Reden\nIcon=org.x.Chat\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=chat --file-forwarding org.x.Chat @@u %U @@\nTryExec=/usr/bin/flatpak\nPath=/tmp\nStartupWMClass=chat\nHidden=true\nNoDisplay=true\nOnlyShowIn=GNOME;\nNotShowIn=KDE;\nDBusActivatable=true\nX-Flatpak=org.x.Chat\nActions=new;\nMimeType=x-scheme-handler/chat;\nX-GNOME-Autostart-Phase=Applications\nX-systemd-skip=false\n\n[Desktop Action new]\nName=New\nExec=chat --new\n";
    let copy = application_entry(source).unwrap();
    assert_eq!(String::from_utf8(copy.clone()).unwrap(),
               "[Desktop Entry]\nType=Application\nName=Chat\nName[de]=Plaudern\nComment=Talk\\sto people\nComment[de]=Reden\nIcon=org.x.Chat\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=chat --file-forwarding org.x.Chat @@u %U @@\nTryExec=/usr/bin/flatpak\nPath=/tmp\nStartupWMClass=chat\nX-Tessel-Autostart=application\n");
    let f = fields(&copy).unwrap();
    assert_eq!(f.hidden, None);
    assert!(application_entry(b"[Desktop Entry]\nType=Application\nName=Top\nExec=htop\nTerminal=true\n") == Err(EditError::Terminal));
    assert!(application_entry(b"[Desktop Entry]\nType=Application\nName=D\nDBusActivatable=true\n") == Err(EditError::NoCommand));
    assert!(is_terminal(b"[Desktop Entry]\nTerminal=yes\n"));
    // Added, it starts; adding it again only turns it on.
    let root = scratch("autostart-add-app");
    let c = context(&root);
    let launcher = put(&root.join("apps"), "org.x.Chat.desktop", source);
    let add = Action::AddApplication { id: "org.x.Chat.desktop".into(), name: "Chat".into(), source: launcher };
    assert_eq!(apply(&c, &add).unwrap(), "org.x.Chat.desktop");
    let found = scan(&c);
    let entry = found.get("org.x.Chat.desktop").unwrap();
    assert_eq!((entry.status.clone(), entry.made, entry.group(), entry.name.as_str()), (Status::Starts, Made::Application, Group::Yours, "Plaudern"));
    apply(&c, &Action::SetEnabled { id: "org.x.Chat.desktop".into(), on: false }).unwrap();
    assert_eq!(apply(&c, &add).unwrap(), "org.x.Chat.desktop");
    assert_eq!(std::fs::read(c.user.join("org.x.Chat.desktop")).unwrap(), copy);
    // An application that already starts from the system is just turned on.
    put(&c.system[0], "sys.desktop", &app("Sys", ""));
    apply(&c, &Action::SetEnabled { id: "sys.desktop".into(), on: false }).unwrap();
    let launcher = put(&root.join("apps"), "sys.desktop", &app("Sys", ""));
    assert_eq!(apply(&c, &Action::AddApplication { id: "sys.desktop".into(), name: "Sys".into(), source: launcher }).unwrap(), "sys.desktop");
    assert!(!c.user.join("sys.desktop").exists());
}

#[test]
fn unique_ids_never_collide_or_look_like_tessels() {
    let taken = |id: &str| matches!(id, "backup.desktop" | "backup-2.desktop" | "sys-entry.desktop");
    assert_eq!(unique_id("Backup", &taken), "backup-3.desktop");
    assert_eq!(unique_id("  My Script!!  ", &taken), "my-script.desktop");
    assert_eq!(unique_id("Sys Entry", &taken), "sys-entry-2.desktop");
    assert_eq!(unique_id("Ünïcode ☃", &taken), "n-code.desktop");
    assert_eq!(unique_id("☃☃", &taken), "startup-command.desktop");
    assert_eq!(unique_id("Tessel Thing", &taken), "my-tessel-thing.desktop");
    assert_eq!(unique_id("../../etc/passwd", &taken), "etc-passwd.desktop");
    assert!(unique_id(&"x".repeat(200), &taken).len() <= 48 + ".desktop".len());
    // Taken in any directory, a system one included.
    let root = scratch("autostart-ids");
    let c = context(&root);
    put(&c.system[1], "backup.desktop", &app("Backup", ""));
    assert_eq!(apply(&c, &Action::AddCommand { name: "Backup".into(), argv: vec!["true".into()] }).unwrap(), "backup-2.desktop");
    assert_eq!(apply(&c, &Action::AddCommand { name: "Backup".into(), argv: vec!["true".into()] }).unwrap(), "backup-3.desktop");
}

#[test]
fn commands_are_quoted_for_the_exec_grammar() {
    let cases: &[&[&str]] = &[
        &["true"],
        &["sh", "-c", "echo \"it's\" $HOME 100% `date` | tee ~/x; (a && b) > <*?#"],
        &["/usr/bin/true", "", "two words", "tab=ok", "%f", "%%", "ü ß", "a=b", "--x=%U"],
    ];
    for argv in cases {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let exec = exec_value(&argv);
        let words: Vec<String> = generator_words(&exec).unwrap().iter().map(|w| w.replace("%%", "%")).collect();
        assert_eq!(words, argv, "{exec}");
        // The edit dialog reads back what it shows.
        assert_eq!(crate::compat::shlex_split(&command_text(&exec)).unwrap(), argv, "{exec}");
        let entry = command_entry("Name", &argv);
        assert_eq!(fields(&entry).unwrap().raw("Exec"), Some(exec.as_str()));
    }
    assert_eq!(exec_value(&["sh".into(), "-c".into(), "echo $X 5%".into()]), "sh -c \"echo \\\\$X 5%%\"");
    assert_eq!(String::from_utf8(command_entry("  My\nThing\\ ", &["true".into()])).unwrap(),
               "[Desktop Entry]\nType=Application\nName=My Thing\\\\\nExec=true\nX-Tessel-Autostart=command\n");
}

#[test]
fn command_validation() {
    let root = scratch("autostart-validate");
    let c = context(&root);
    let check = |name: &str, text: &str| parse_command(name, text, &c);
    assert_eq!(check(" ", "true"), Err(CommandError::EmptyName));
    assert_eq!(check("x", "   "), Err(CommandError::EmptyCommand));
    assert_eq!(check("x", "sh -c 'unclosed"), Err(CommandError::Quote));
    assert_eq!(check("x", "sh -c 'a\\b'"), Err(CommandError::Backslash));
    assert_eq!(check("x", "nope --flag"), Err(CommandError::NotFound("nope".into())));
    assert_eq!(check("x", "/usr/bin/nope"), Err(CommandError::NotFound("/usr/bin/nope".into())));
    assert_eq!(check("x", "bin/tool"), Err(CommandError::Relative("bin/tool".into())));
    assert_eq!(check("x", "./tool"), Err(CommandError::Relative("./tool".into())));
    assert_eq!(check("x", "sh -c \"echo\ttab\""), Err(CommandError::Control));
    assert_eq!(check("x", "~/bin/tool --a"), Ok(vec!["/home/u/bin/tool".into(), "--a".into()]));
    assert_eq!(check("x", "sh -c \"echo 'hi there'\""), Ok(vec!["sh".into(), "-c".into(), "echo 'hi there'".into()]));
    assert_eq!(check("x", "true a\\ b"), Ok(vec!["true".into(), "a b".into()]));
    for error in [CommandError::EmptyName, CommandError::NotFound("p".into()), CommandError::Relative("p".into())] {
        assert!(!error.message().is_empty());
    }
}

#[test]
fn commands_are_added_edited_and_removed() {
    let root = scratch("autostart-commands");
    let c = context(&root);
    let id = apply(&c, &Action::AddCommand { name: "Sync notes".into(), argv: vec!["sh".into(), "-c".into(), "echo hi".into()] }).unwrap();
    assert_eq!(id, "sync-notes.desktop");
    let found = scan(&c);
    let entry = found.get(&id).unwrap();
    assert_eq!((entry.made, entry.group(), entry.status.clone(), entry.command.as_str()), (Made::Command, Group::Yours, Status::Starts, "sh -c 'echo hi'"));
    // Edit keeps the file name, its Hidden state and anything else in it.
    apply(&c, &Action::SetEnabled { id: id.clone(), on: false }).unwrap();
    let path = c.user.join(&id);
    let mut text = std::fs::read(&path).unwrap();
    text.extend_from_slice(b"Name[de]=Notizen\nComment=kept\n");
    std::fs::write(&path, &text).unwrap();
    apply(&c, &Action::EditCommand { id: id.clone(), name: "Notes".into(), argv: vec!["true".into(), "--now".into()] }).unwrap();
    assert_eq!(String::from_utf8(std::fs::read(&path).unwrap()).unwrap(),
               "[Desktop Entry]\nHidden=true\nType=Application\nName=Notes\nExec=true --now\nX-Tessel-Autostart=command\nComment=kept\n");
    // Only command entries can be edited.
    put(&c.user, "other.desktop", &app("Other", ""));
    assert!(apply(&c, &Action::EditCommand { id: "other.desktop".into(), name: "x".into(), argv: vec!["true".into()] }).is_err());
    assert_eq!(std::fs::read(c.user.join("other.desktop")).unwrap(), app("Other", ""));
    apply(&c, &Action::Remove { id: id.clone() }).unwrap();
    assert!(!path.exists());
    assert!(apply(&c, &Action::Remove { id: id.clone() }).is_err());
    assert!(apply(&c, &Action::SetEnabled { id: "../etc1/x.desktop".into(), on: false }).is_err());
}

// ------------------------------------------------------------ oracle

/// A unit's ExecStart words, unquoted the way systemd writes them.
fn unit_words(line: &str) -> Vec<String> {
    let line = line.trim_start_matches(':');
    split_exec(line).into_iter().map(|w| w.replace("%%", "%")).collect()
}

fn condition_passes(line: &str) -> bool {
    // ExecCondition=/usr/lib/systemd/systemd-xdg-autostart-condition "Only" "Not"
    let parts: Vec<&str> = line.split('"').collect();
    let program = parts[0].trim();
    if !program.ends_with("systemd-xdg-autostart-condition") || parts.len() < 4 {
        return true;
    }
    std::process::Command::new(program).args([parts[1], parts[3]]).env_clear().env("XDG_CURRENT_DESKTOP", "Tessel:wlroots")
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
        .status().map(|s| s.success()).unwrap_or(false)
}

/// The real `systemd-xdg-autostart-generator` decides the same entries start
/// as the page says, for every rule above and the files the page writes.
#[test]
fn oracle_generator_agrees_on_what_starts() {
    if !Path::new(GENERATOR).exists() || !program_exists("true") || !program_exists("sh") {
        println!("skipped: {GENERATOR} (or true/sh) is not available");
        return;
    }
    let root = scratch("autostart-oracle");
    let mut c = context(&root);
    c.user = root.join("cfg/autostart");
    c.system = vec![root.join("etc1/autostart"), root.join("etc2/autostart")];
    c.exists = Arc::new(program_exists);
    let fixtures: &[(&str, &str, &[u8])] = &[
        ("user", "plain.desktop", b"[Desktop Entry]\nType=Application\nName=Plain\nExec=true --a \"b c\" %U\n"),
        ("user", "codes.desktop", b"[Desktop Entry]\nType=Application\nExec=sh -c \"echo %%f 100%%\" %f %F %u %i %c %k\nIcon=x\n"),
        ("user", "hidden.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nHidden=True\n"),
        ("user", "hidden-last.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nHidden=false\nHidden=1\n"),
        ("user", "hidden-false-last.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nHidden=yes\nHidden=off\n"),
        ("user", "hidden-other-group.desktop", b"[Other]\nHidden=true\n[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "hidden-second-group.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n[X]\nY=1\n[Desktop Entry]\nHidden=true\n"),
        ("user", "hidden-bad.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nHidden=maybe\n"),
        ("user", "skip.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nX-systemd-skip=yes\n"),
        ("user", "phase.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nX-GNOME-Autostart-Phase=Applications\n"),
        ("user", "phase-only.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nX-GNOME-Autostart-Phase=x\nOnlyShowIn=GNOME;\n"),
        ("user", "gnome-off.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nX-GNOME-Autostart-enabled=false\n"),
        ("user", "conditions.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nAutostartCondition=GSettings a b\nX-KDE-autostart-condition=a:b:c:false\n"),
        ("user", "only-gnome.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=GNOME;\n"),
        ("user", "only-tessel.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=Tessel;\n"),
        ("user", "only-wlroots.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=wlroots;\n"),
        ("user", "only-lowercase.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=tessel;\n"),
        ("user", "not-tessel.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nNotShowIn=Tessel;\n"),
        ("user", "not-wlroots.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nNotShowIn=GNOME;wlroots;\n"),
        ("user", "not-kde.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nNotShowIn=KDE;\n"),
        ("user", "order-a.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=Tessel;\nNotShowIn=wlroots;\n"),
        ("user", "order-b.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=wlroots;\nNotShowIn=Tessel;\n"),
        ("user", "only-empty.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nOnlyShowIn=\n"),
        ("user", "try-missing.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nTryExec=nonexistent-zz-prog\n"),
        ("user", "try-ok.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nTryExec=sh\n"),
        ("user", "try-empty.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nTryExec=\n"),
        ("user", "try-first.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nTryExec=nonexistent-zz-prog\nTryExec=sh\n"),
        ("user", "missing.desktop", b"[Desktop Entry]\nType=Application\nExec=nonexistent-zz-prog --x\n"),
        ("user", "relative.desktop", b"[Desktop Entry]\nType=Application\nExec=bin/true\n"),
        ("user", "tilde.desktop", b"[Desktop Entry]\nType=Application\nExec=~/bin/true\n"),
        ("user", "not-executable.desktop", b"[Desktop Entry]\nType=Application\nExec=/etc/hostname\n"),
        ("user", "no-exec.desktop", b"[Desktop Entry]\nType=Application\nName=x\n"),
        ("user", "empty-exec.desktop", b"[Desktop Entry]\nType=Application\nExec=  \n"),
        ("user", "code-exec.desktop", b"[Desktop Entry]\nType=Application\nExec=%U\n"),
        ("user", "link.desktop", b"[Desktop Entry]\nType=Link\nExec=true\nURL=x\n"),
        ("user", "no-type.desktop", b"[Desktop Entry]\nExec=true\n"),
        ("user", "lower-type.desktop", b"[Desktop Entry]\nType=application\nExec=true\n"),
        ("user", "first-type.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nType=Link\n"),
        ("user", "exec-first.desktop", b"[Desktop Entry]\nType=Application\nExec=nonexistent-zz-prog\nExec=true\n"),
        ("user", "no-group.desktop", b"Type=Application\nExec=true\n"),
        ("user", "lower-group.desktop", b"[desktop entry]\nType=Application\nExec=true\n"),
        ("user", "bad-group.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n[Desktop Entry\n"),
        ("user", "before-group.desktop", b"X=1\n[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "garbage.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nthis is no key\n;comment\n"),
        ("user", "crlf.desktop", b"[Desktop Entry]\r\nType=Application\r\nName=CR\r\nExec=true\r\n"),
        ("user", "bom.desktop", b"\xEF\xBB\xBF[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "spaces.desktop", b"  [Desktop Entry]  \n Type = Application \nExec =   true   \n  Hidden=false\n"),
        ("user", "bad-utf8.desktop", b"[Desktop Entry]\nType=Application\nName=\xff\nExec=true\n"),
        ("user", "bad-utf8-other.desktop", b"[Other]\nX=\xff\n[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "bad-utf8-comment.desktop", b"# \xff\n[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "empty.desktop", b""),
        ("user", "escape-name.desktop", b"[Desktop Entry]\nType=Application\nName=a\\qb\nExec=true\n"),
        ("user", "escape-comment.desktop", b"[Desktop Entry]\nType=Application\nComment=a\\qb\nName[de]=a\\qb\nExec=true\n"),
        ("user", "escape-semicolon.desktop", b"[Desktop Entry]\nType=Application\nName=a\\;b\nExec=true a\\;b \"a\\sb\"\n"),
        ("user", "exec-bad-escape.desktop", b"[Desktop Entry]\nType=Application\nExec=true \"a\\\\qb\"\n"),
        ("user", "exec-quote-escape.desktop", b"[Desktop Entry]\nType=Application\nExec=true \"\\\\\"\n"),
        ("user", "exec-backslash.desktop", b"[Desktop Entry]\nType=Application\nExec=true \"\\\\\\\\\"\n"),
        ("user", "exec-hex.desktop", b"[Desktop Entry]\nType=Application\nExec=true \"\\\\x41\"\n"),
        ("user", "exec-unterminated.desktop", b"[Desktop Entry]\nType=Application\nExec=true \"a b\n"),
        ("user", "exec-single.desktop", b"[Desktop Entry]\nType=Application\nExec=true 'a\\\\$b' 'x y'\n"),
        ("user", "continued.desktop", b"[Desktop Entry]\nType=Application\nExec=true \\\n --flag\n"),
        ("user", "continued-hidden.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nX-A=1 \\\nHidden=true\n"),
        ("user", "comment-backslash.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n# c \\\nHidden=true\n"),
        ("user", "flatpak-like.desktop", b"[Desktop Entry]\nType=Application\nExec=true run --branch=stable --file-forwarding org.x.Y @@u %U @@\n"),
        ("user", ".dot.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "Name With Spaces-and@x.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "ünï.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        // Precedence and overrides.
        ("etc1", "sys.desktop", b"[Desktop Entry]\nType=Application\nName=Sys\nExec=true\n"),
        ("etc1", "sys-hidden.desktop", b"[Desktop Entry]\nType=Application\nExec=true\nHidden=true\n"),
        ("etc2", "sys-hidden.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("etc2", "sys-second.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("etc1", "shadow-bad.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "shadow-bad.desktop", b"[Desktop Entry]\nType=Application\nName=\xff\nExec=true\n"),
        ("etc1", "shadow-empty.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "shadow-empty.desktop", b""),
        ("etc1", "shadow-stub.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "shadow-stub.desktop", b"[Desktop Entry]\nHidden=true\n"),
        ("etc1", "broken-link.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("etc1", "dir-shadow.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("etc1", "to-switch-off.desktop", b"[Desktop Entry]\nType=Application\nName=Off\nExec=true\nHidden=false\n"),
        ("etc1", "to-switch-on.desktop", b"[Desktop Entry]\nType=Application\nName=On\nExec=true\n"),
        ("etc1", "user-switched.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
        ("user", "user-switched.desktop", b"# mine\n[Desktop Entry]\nType=Application\nExec=true\n"),
        ("etc1", "tessel-plumbing.desktop", b"[Desktop Entry]\nType=Application\nExec=true\n"),
    ];
    for (dir, name, content) in fixtures {
        let dir = match *dir { "user" => c.user.clone(), "etc1" => c.system[0].clone(), _ => c.system[1].clone() };
        put(&dir, name, content);
    }
    std::os::unix::fs::symlink(root.join("nowhere"), c.user.join("broken-link.desktop")).unwrap();
    std::fs::create_dir_all(c.user.join("dir-shadow.desktop")).unwrap();
    // What the page itself writes.
    apply(&c, &Action::SetEnabled { id: "to-switch-off.desktop".into(), on: false }).unwrap();
    apply(&c, &Action::SetEnabled { id: "to-switch-on.desktop".into(), on: false }).unwrap();
    apply(&c, &Action::SetEnabled { id: "to-switch-on.desktop".into(), on: true }).unwrap();
    apply(&c, &Action::SetEnabled { id: "user-switched.desktop".into(), on: false }).unwrap();
    let launcher = put(&root.join("apps"), "org.x.Chat.desktop",
        b"[Desktop Entry]\nType=Application\nName=Chat\nExec=sh -c \"exit 0\" %U\nTryExec=sh\nNoDisplay=true\nOnlyShowIn=GNOME;\nHidden=true\nDBusActivatable=true\n");
    let chat = apply(&c, &Action::AddApplication { id: "org.x.Chat.desktop".into(), name: "Chat".into(), source: launcher }).unwrap();
    let tricky = vec!["sh".to_owned(), "-c".into(), "echo \"it's\" $HOME 100% `date` | cat; (true) && x=1 # done".into(), "".into(), "%f".into()];
    let command = apply(&c, &Action::AddCommand { name: "Tricky \"one\"".into(), argv: tricky.clone() }).unwrap();
    let off = apply(&c, &Action::AddCommand { name: "Off".into(), argv: vec!["true".into()] }).unwrap();
    apply(&c, &Action::SetEnabled { id: off.clone(), on: false }).unwrap();
    let edited = apply(&c, &Action::AddCommand { name: "Edited".into(), argv: vec!["true".into()] }).unwrap();
    apply(&c, &Action::EditCommand { id: edited.clone(), name: "Edited too".into(), argv: vec!["sh".into(), "-c".into(), "exit 0".into()] }).unwrap();

    let out = root.join("units");
    for sub in ["normal", "early", "late"] {
        std::fs::create_dir_all(out.join(sub)).unwrap();
    }
    let output = std::process::Command::new(GENERATOR)
        .args([out.join("normal"), out.join("early"), out.join("late")])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("XDG_CONFIG_DIRS", format!("{}:{}", root.join("etc1").display(), root.join("etc2").display()))
        .env("XDG_CURRENT_DESKTOP", "Tessel:wlroots")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    let mut started = BTreeSet::new();
    let mut exec_of = HashMap::new();
    let mut written = 0;
    for dir in ["normal", "early", "late"] {
        for item in std::fs::read_dir(out.join(dir)).unwrap() {
            let item = item.unwrap();
            let name = item.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("app-") && name.ends_with("@autostart.service")) {
                continue;
            }
            written += 1;
            let unit = std::fs::read_to_string(item.path()).unwrap();
            let source = unit.lines().find_map(|l| l.strip_prefix("SourcePath=")).unwrap();
            let id = Path::new(source).file_name().unwrap().to_string_lossy().into_owned();
            let exec = unit.lines().find_map(|l| l.strip_prefix("ExecStart=")).unwrap().to_owned();
            if unit.lines().filter_map(|l| l.strip_prefix("ExecCondition=")).all(condition_passes) {
                started.insert(id.clone());
            }
            exec_of.insert(id, exec);
        }
    }
    assert!(started.len() >= 25 && written > started.len(), "only {} of {written} units start: {log}", started.len());
    let found = scan(&c);
    let predicted: BTreeSet<String> = found.entries.iter().filter(|e| e.status == Status::Starts).map(|e| e.id.clone()).collect();
    assert_eq!(predicted, started, "\nunits written: {written}\ngenerator log:\n{log}");
    // The page's own files start, and run exactly what was asked.
    for id in [&chat, &command, &edited, &"to-switch-on.desktop".to_owned()] {
        assert!(started.contains(id), "{id}: {log}");
    }
    assert!(!started.contains(&off) && !started.contains("to-switch-off.desktop") && !started.contains("user-switched.desktop"));
    let words = unit_words(&exec_of[&command]);
    assert!(words[0].ends_with("/sh"), "{words:?}");
    assert_eq!(words[1..], tricky[1..], "{}", exec_of[&command]);
    let edited_words = unit_words(&exec_of[&edited]);
    assert_eq!(edited_words[1..], ["-c".to_owned(), "exit 0".into()]);
    // The lists the page shows.
    let yours = ids(&found.group(Group::Yours));
    let system = ids(&found.group(Group::System));
    for id in [chat.as_str(), command.as_str(), off.as_str(), edited.as_str(), "user-switched.desktop", "plain.desktop", "missing.desktop", "bad-utf8.desktop", "shadow-bad.desktop"] {
        assert!(yours.iter().any(|y| y == id), "{id} not in {yours:?}");
    }
    for id in ["sys.desktop", "sys-second.desktop", "to-switch-off.desktop", "to-switch-on.desktop", "shadow-empty.desktop", "shadow-stub.desktop",
               "broken-link.desktop", "dir-shadow.desktop"] {
        assert!(system.iter().any(|s| s == id), "{id} not in {system:?}");
    }
    for id in ["tessel-plumbing.desktop", "only-gnome.desktop", "not-tessel.desktop", "sys-hidden.desktop", "link.desktop", "skip.desktop"] {
        assert!(!yours.iter().chain(system.iter()).any(|s| s == id), "{id} listed");
    }
}

// ---- apps of the last session (issue #50) ------------------------------------

#[test]
fn restoring_apps_is_off_until_chosen_and_the_file_keeps_other_keys() {
    let root = scratch("autostart-restore");
    let ctx = context(&root);
    let path = ctx.restore_file();
    assert_eq!(path, root.join("home/.config/tessel/session-restore.json"));
    assert!(!restore_apps(&path), "no file: off");
    set_restore_apps(&path, true).unwrap();
    assert!(restore_apps(&path));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\n  \"restore\": \"apps\"\n}\n");
    std::fs::write(&path, "{\"restore\": \"apps\", \"later\": 1}").unwrap();
    set_restore_apps(&path, false).unwrap();
    assert!(!restore_apps(&path));
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(value, serde_json::json!({"restore": "none", "later": 1}));
    for damaged in ["", "[1]", "{\"restore\": true}"] {
        std::fs::write(&path, damaged).unwrap();
        assert!(!restore_apps(&path), "{damaged:?}");
    }
    // A damaged file is replaced by the choice.
    set_restore_apps(&path, true).unwrap();
    assert!(restore_apps(&path));
}
