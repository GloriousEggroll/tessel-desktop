use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gs-font-manager-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A file that starts like a TrueType font; `seed` makes the contents differ.
fn fake_font(path: &Path, seed: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = vec![0u8, 1, 0, 0];
    bytes.extend_from_slice(seed.as_bytes());
    std::fs::write(path, bytes).unwrap();
}

fn options(dir: &Path) -> ManagerOptions {
    let mut options = ManagerOptions::with_dirs(dir.join("fonts"), dir.join("work"));
    // No family lookups: loose files go into a folder named after the file.
    options.tools.fc_query = "/nonexistent/fc-query".into();
    options.runner = Runner::Inline;
    options
}

fn have_bsdtar() -> bool {
    Command::new("bsdtar").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn bsdtar(args: &[&str], cwd: &Path) {
    let status = Command::new("bsdtar").args(args).current_dir(cwd).status().unwrap();
    assert!(status.success(), "bsdtar {args:?}");
}

fn files_below(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path.clone());
            }
            found.push(path.strip_prefix(dir).unwrap().display().to_string());
        }
    }
    found.sort();
    found
}

#[test]
fn names_suffixes_and_folder_names() {
    for name in ["a.ttf", "B.OTF", "c.ttc", "d.otc", "e.woff", "f.Woff2", "dir/x.TTF"] {
        assert!(is_font_name(Path::new(name)), "{name}");
    }
    for name in ["a.pfb", "ttf", "a.ttf.txt", "readme", "a.zip"] {
        assert!(!is_font_name(Path::new(name)), "{name}");
    }
    assert_eq!(archive_suffix(Path::new("Fira.ZIP")), Some(".zip"));
    assert_eq!(archive_suffix(Path::new("/x/Fira Code v6.tar.gz")), Some(".tar.gz"));
    assert_eq!(archive_suffix(Path::new("a.tar.zst")), Some(".tar.zst"));
    assert_eq!(archive_suffix(Path::new("a.7z")), Some(".7z"));
    assert_eq!(archive_suffix(Path::new(".zip")), None);
    assert_eq!(archive_suffix(Path::new("a.ttf")), None);
    assert_eq!(archive_stem(Path::new("/x/Fira Code v6.TAR.GZ")), "Fira Code v6");
    assert_eq!(archive_stem(Path::new("Inter.zip")), "Inter");
    assert_eq!(folder_name("Fira Code"), "Fira Code");
    assert_eq!(folder_name("../../etc"), "etc");
    assert_eq!(folder_name(".."), "Fonts");
    assert_eq!(folder_name("a/b\\c\n"), "abc");
    assert_eq!(folder_name("  "), "Fonts");
    assert_eq!(folder_name(&"x".repeat(200)).len(), 80);
    for name in ["/etc/passwd", "../x.ttf", "a/../../x.ttf", "a\\..\\x.ttf", "C:/x.ttf", "\\x.ttf"] {
        assert!(unsafe_entry_name(name), "{name}");
    }
    for name in ["./a.ttf", "a/b/c.otf", "..a.ttf", "a..b/c.ttf"] {
        assert!(!unsafe_entry_name(name), "{name}");
    }
    let dir = scratch("magic");
    for (name, bytes) in [("t.ttf", &b"\0\x01\0\0rest"[..]), ("o.otf", b"OTTOrest"), ("c.ttc", b"ttcf"), ("w.woff", b"wOFF"),
                          ("w2.woff2", b"wOF2..")] {
        std::fs::write(dir.join(name), bytes).unwrap();
        assert!(looks_like_font(&dir.join(name)), "{name}");
    }
    for (name, bytes) in [("html.ttf", &b"<html>"[..]), ("short.ttf", b"\0\x01"), ("zip.ttf", b"PK\x03\x04")] {
        std::fs::write(dir.join(name), bytes).unwrap();
        assert!(!looks_like_font(&dir.join(name)), "{name}");
    }
    assert!(!looks_like_font(&dir.join("missing.ttf")));
    let _ = std::fs::remove_dir_all(&dir);
}

const NAMES: &str = "./\n./evil.ttf\n./readme.txt\n./sub/\n./sub/A.TTF\n./sub/b.otf\n./sub/hard.ttf\n";
const VERBOSE: &str = "\
drwxr-xr-x  0 1000   1001        0 Dec  7 18:01 ./
lrwxrwxrwx  0 1000   1001        0 Dec  7 18:01 ./evil.ttf -> /etc/passwd
-rw-r--r--  0 1000   1001        3 Dec  7 18:01 ./readme.txt
drwxr-xr-x  0 1000   1001        0 Dec  7 18:01 ./sub/
-rw-r--r--  0 1000   1001   759280 Dec  7 18:01 ./sub/A.TTF
-rw-r--r--  0 0      0        1000 Jan  1  2020 ./sub/b.otf
-rw-r--r--  0 0      0           0 Jan  1  2020 ./sub/hard.ttf link to ./sub/b.otf
";

#[test]
fn archive_listings_are_parsed_and_checked() {
    let entries = parse_listing(NAMES, VERBOSE).unwrap();
    assert_eq!(entries.len(), 7);
    assert_eq!(entries[1], ArchiveEntry { name: "./evil.ttf".into(), size: 0, kind: 'l' });
    assert_eq!(entries[4], ArchiveEntry { name: "./sub/A.TTF".into(), size: 759280, kind: '-' });
    assert_eq!(entries[6].kind, 'h');
    // One pattern per extension spelling that is present.
    assert_eq!(check_entries(&entries, &Limits::default()).unwrap(), ["*.TTF", "*.otf", "*.ttf"]);
    // Names and lines must match one to one; sizes must be numbers.
    assert!(parse_listing("./a.ttf\n", "").is_err());
    assert!(parse_listing("./a.ttf\n", "-rw-r--r--  0 0 0 big Jan 1 2020 ./a.ttf\n").is_err());
    assert!(parse_listing("./a.ttf\n", "garbage\n").is_err());
    assert_eq!(parse_listing("", "").unwrap(), []);

    let entry = |name: &str, size: u64| ArchiveEntry { name: name.into(), size, kind: '-' };
    // Traversal anywhere rejects the whole archive.
    for bad in ["../x.ttf", "/usr/share/fonts/x.ttf", "fonts/../../x.txt"] {
        let error = check_entries(&[entry("a.ttf", 1), entry(bad, 1)], &Limits::default()).unwrap_err();
        assert_eq!(error, "It contains files that would be unpacked outside its folder.", "{bad}");
    }
    // Absurd counts and sizes.
    let limits = Limits { max_entries: 3, max_files: 2, max_file_size: 100, max_total_size: 150, ..Limits::default() };
    let many: Vec<ArchiveEntry> = (0..4).map(|i| entry(&format!("{i}.txt"), 1)).collect();
    assert_eq!(check_entries(&many, &limits).unwrap_err(), "It has more than 3 entries.");
    let fonts: Vec<ArchiveEntry> = (0..3).map(|i| entry(&format!("{i}.ttf"), 1)).collect();
    assert_eq!(check_entries(&fonts, &limits).unwrap_err(), "It has more than 2 font files.");
    assert!(check_entries(&[entry("a.ttf", 101)], &limits).unwrap_err().starts_with("Its fonts are larger than "));
    assert!(check_entries(&[entry("a.ttf", 80), entry("b.ttf", 80)], &limits).is_err());
    // A "hard link" or "link" named like a font still counts against the limits.
    let sneaky = [ArchiveEntry { name: "a.ttf".into(), size: 101, kind: 'h' }];
    assert!(check_entries(&sneaky, &limits).is_err());
    // Large non-font files are not extracted, so they do not count.
    assert_eq!(check_entries(&[entry("a.ttf", 80), entry("specimen.pdf", 10_000)], &limits).unwrap(), ["*.ttf"]);
    assert_eq!(check_entries(&[entry("readme.txt", 3)], &limits).unwrap(), Vec::<String>::new());
}

#[test]
fn folders_are_scanned_recursively_without_following_links() {
    let dir = scratch("scan");
    let root = dir.join("Family");
    fake_font(&root.join("Regular.ttf"), "r");
    fake_font(&root.join("static/Bold.OTF"), "b");
    fake_font(&root.join("a/b/c/Deep.woff2"), "d");
    std::fs::write(root.join("OFL.txt"), "license").unwrap();
    fake_font(&dir.join("outside/Secret.ttf"), "s");
    std::os::unix::fs::symlink(dir.join("outside/Secret.ttf"), root.join("Link.ttf")).unwrap();
    std::os::unix::fs::symlink(dir.join("outside"), root.join("linked-folder")).unwrap();
    std::fs::write(root.join("Huge.ttf"), vec![0u8; 2048]).unwrap();
    let limits = Limits { max_file_size: 1024, ..Limits::default() };
    let mut rejected = Vec::new();
    let found = scan_folder(&root, &limits, &mut rejected).unwrap();
    let names: Vec<String> = found.iter().map(|p| p.strip_prefix(&root).unwrap().display().to_string()).collect();
    assert_eq!(names, ["Regular.ttf", "a/b/c/Deep.woff2", "static/Bold.OTF"]);
    rejected.sort();
    assert_eq!(rejected, ["Huge.ttf", "Link.ttf"]);
    // Depth and count limits.
    let shallow = Limits { max_depth: 1, ..limits.clone() };
    let found = scan_folder(&root, &shallow, &mut Vec::new()).unwrap();
    assert_eq!(found.len(), 2);
    let few = Limits { max_files: 2, ..limits.clone() };
    assert_eq!(scan_folder(&root, &few, &mut Vec::new()).unwrap_err(), "It has more than 2 font files.");
    let small = Limits { max_total_size: 8, ..limits };
    assert!(scan_folder(&root, &small, &mut Vec::new()).unwrap_err().starts_with("Its fonts are larger than "));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folders_and_files_install_once_and_report_what_was_skipped() {
    let dir = scratch("install");
    let options = options(&dir);
    let source = dir.join("Fira Code");
    fake_font(&source.join("FiraCode-Regular.ttf"), "regular");
    fake_font(&source.join("variable/FiraCode-VF.ttf"), "variable");
    std::fs::write(source.join("not-a-font.ttf"), "<html>").unwrap();
    std::fs::write(source.join("README.md"), "hi").unwrap();
    let report = install(&[source.clone()], &options);
    assert_eq!(report.added, [options.font_dir.join("Fira Code/FiraCode-Regular.ttf"), options.font_dir.join("Fira Code/FiraCode-VF.ttf")]);
    assert_eq!(report.rejected, ["not-a-font.ttf"]);
    assert!(report.duplicates.is_empty() && report.errors.is_empty(), "{report:?}");
    assert_eq!(report.summary(), "Fonts added: 2. Not usable, skipped: not-a-font.ttf.");
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&report.added[0]).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o644);
    // The same fonts again (folder or a copy elsewhere) are duplicates.
    let again = install(&[source.clone()], &options);
    assert!(again.added.is_empty());
    assert_eq!(again.duplicates, ["FiraCode-Regular.ttf", "FiraCode-VF.ttf"]);
    assert_eq!(again.summary(), "Already installed, skipped: 2. Not usable, skipped: not-a-font.ttf.");
    let copy = dir.join("Downloads/FiraCode-Regular.ttf");
    fake_font(&copy, "regular");
    assert_eq!(install(&[copy], &options).duplicates, ["FiraCode-Regular.ttf"]);
    // A different font with a taken name gets a new name; a loose file goes into a folder named after it.
    let other = dir.join("Downloads/FiraCode-VF.ttf");
    fake_font(&other, "another");
    let report = install(&[other.clone(), other.clone()], &options);
    assert_eq!(report.added, [options.font_dir.join("FiraCode-VF/FiraCode-VF.ttf")]);
    assert_eq!(report.duplicates, ["FiraCode-VF.ttf"], "the second copy in one go is a duplicate too");
    let same_folder = dir.join("x/Fira Code/FiraCode-Regular.ttf");
    fake_font(&same_folder, "changed");
    let report = install(&[same_folder.parent().unwrap().to_path_buf()], &options);
    assert_eq!(report.added, [options.font_dir.join("Fira Code/FiraCode-Regular-1.ttf")]);
    // Things that are neither fonts nor archives, empty folders and missing files.
    std::fs::write(dir.join("notes.txt"), "x").unwrap();
    std::fs::create_dir_all(dir.join("empty")).unwrap();
    let report = install(&[dir.join("notes.txt"), dir.join("empty"), dir.join("missing.ttf")], &options);
    assert!(report.added.is_empty());
    assert_eq!(report.rejected, ["notes.txt", "missing.ttf"]);
    assert_eq!(report.errors, ["empty: no fonts were found."]);
    assert_eq!(InstallReport::default().summary(), "No fonts were found.");
    // Nothing was written outside the font folder; no temporary files left.
    assert!(files_below(&options.font_dir).iter().all(|f| !f.contains(".part")), "{:?}", files_below(&options.font_dir));
    assert!(!options.work_dir.exists(), "folders need no work folder");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn archives_install_only_their_fonts() {
    if !have_bsdtar() {
        eprintln!("bsdtar missing: archive test skipped");
        return;
    }
    let dir = scratch("archive");
    let options = options(&dir);
    let src = dir.join("src");
    fake_font(&src.join("Inter/Inter-Regular.ttf"), "inter regular");
    fake_font(&src.join("Inter/static/Inter-Bold.OTF"), "inter bold");
    std::fs::write(src.join("Inter/LICENSE.txt"), "OFL").unwrap();
    std::fs::write(src.join("Inter/fake.ttf"), "MZ not a font").unwrap();
    fake_font(&dir.join("secret/Secret.ttf"), "secret");
    std::os::unix::fs::symlink(dir.join("secret/Secret.ttf"), src.join("Inter/evil.ttf")).unwrap();
    std::os::unix::fs::symlink("/etc", src.join("Inter/etc")).unwrap();
    bsdtar(&["-c", "--format", "zip", "-f", "../Inter-4.0.zip", "."], &src);
    bsdtar(&["-c", "-J", "-f", "../Inter-4.0.tar.xz", "."], &src);
    for archive in ["Inter-4.0.zip", "Inter-4.0.tar.xz"] {
        let _ = std::fs::remove_dir_all(&options.font_dir);
        let report = install(&[dir.join(archive)], &options);
        assert!(report.errors.is_empty(), "{archive}: {report:?}");
        assert_eq!(report.added, [options.font_dir.join("Inter-4.0/Inter-Regular.ttf"), options.font_dir.join("Inter-4.0/Inter-Bold.OTF")],
                   "{archive}");
        let mut rejected = report.rejected.clone();
        rejected.sort();
        assert_eq!(rejected, ["evil.ttf", "fake.ttf"], "{archive}");
        assert_eq!(files_below(&options.font_dir), ["Inter-4.0", "Inter-4.0/Inter-Bold.OTF", "Inter-4.0/Inter-Regular.ttf"]);
        // The private work folder is gone again.
        assert_eq!(std::fs::read_dir(&options.work_dir).unwrap().count(), 0, "{archive}");
    }
    // Installed again: everything is a duplicate.
    let again = install(&[dir.join("Inter-4.0.zip")], &options);
    assert!(again.added.is_empty());
    assert_eq!(again.duplicates.len(), 2);

    // An archive without fonts.
    let plain = dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("readme.txt"), "x").unwrap();
    bsdtar(&["-c", "--format", "zip", "-f", "../plain.zip", "readme.txt"], &plain);
    assert_eq!(install(&[dir.join("plain.zip")], &options).errors, ["plain.zip: no fonts were found."]);
    // A broken archive.
    std::fs::write(dir.join("broken.zip"), "PK\x03\x04 nope").unwrap();
    let report = install(&[dir.join("broken.zip")], &options);
    assert!(report.added.is_empty() && report.errors.len() == 1 && report.errors[0].starts_with("broken.zip: "), "{report:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn archives_that_reach_outside_or_are_too_big_are_refused() {
    if !have_bsdtar() {
        eprintln!("bsdtar missing: archive test skipped");
        return;
    }
    let dir = scratch("traversal");
    let mut options = options(&dir);
    let src = dir.join("src");
    fake_font(&src.join("Good.ttf"), "good");
    fake_font(&src.join("Evil.ttf"), "evil");
    // "Evil.ttf" is stored as "../../Evil.ttf", and also with an absolute name.
    bsdtar(&["-c", "-P", "-f", "../dotdot.tar", "-s", ",^Evil,../../Evil,", "Good.ttf", "Evil.ttf"], &src);
    bsdtar(&["-c", "-P", "-f", "../absolute.tar", "-s", &format!(",^Evil,{}/escaped/Evil,", dir.display()), "Good.ttf", "Evil.ttf"], &src);
    for archive in ["dotdot.tar", "absolute.tar"] {
        let report = install(&[dir.join(archive)], &options);
        assert_eq!(report.errors, [format!("{archive}: It contains files that would be unpacked outside its folder.")]);
        assert!(report.added.is_empty());
    }
    assert!(!dir.join("Evil.ttf").exists() && !dir.join("escaped").exists() && !dir.parent().unwrap().join("Evil.ttf").exists());
    assert!(!options.font_dir.exists(), "nothing was installed");
    // Too many entries, too large fonts.
    bsdtar(&["-c", "-f", "../two.tar", "Good.ttf", "Evil.ttf"], &src);
    options.limits.max_entries = 1;
    assert_eq!(install(&[dir.join("two.tar")], &options).errors, ["two.tar: It has more than 1 entries."]);
    options.limits = Limits { max_file_size: 4, ..Limits::default() };
    assert!(install(&[dir.join("two.tar")], &options).errors[0].starts_with("two.tar: Its fonts are larger than "));
    assert_eq!(std::fs::read_dir(&options.work_dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_files_inside_the_font_folder_are_removed() {
    let dir = scratch("remove");
    let fonts = dir.join("fonts");
    fake_font(&fonts.join("Inter/static/Inter-Bold.ttf"), "b");
    fake_font(&fonts.join("Inter/Inter-Regular.ttf"), "r");
    fake_font(&fonts.join("Keep/Keep.ttf"), "k");
    fake_font(&dir.join("system/System.ttf"), "s");
    std::os::unix::fs::symlink(dir.join("system/System.ttf"), fonts.join("Linked.ttf")).unwrap();
    // A file outside: nothing is removed, not even the ones inside.
    let error = remove_files(&[fonts.join("Inter/Inter-Regular.ttf"), dir.join("system/System.ttf")], &fonts).unwrap_err();
    assert!(error.ends_with("System.ttf is not in your font folder."), "{error}");
    assert!(fonts.join("Inter/Inter-Regular.ttf").exists());
    // `..` cannot leave it either, and folders are not removed as files.
    assert!(remove_files(&[fonts.join("Inter/../../system/System.ttf")], &fonts).is_err());
    assert!(remove_files(&[fonts.join("Keep")], &fonts).is_err());
    assert!(dir.join("system/System.ttf").exists() && fonts.join("Keep/Keep.ttf").exists());
    // Inside: removed, the emptied folders go, the font folder and other folders stay.
    let removed = remove_files(&[fonts.join("Inter/Inter-Regular.ttf"), fonts.join("Inter/static/Inter-Bold.ttf")], &fonts).unwrap();
    assert_eq!(removed.len(), 2);
    assert_eq!(files_below(&fonts), ["Keep", "Keep/Keep.ttf", "Linked.ttf"]);
    // A link in the font folder: the link goes, its target stays.
    remove_files(&[fonts.join("Linked.ttf")], &fonts).unwrap();
    assert!(dir.join("system/System.ttf").exists());
    remove_files(&[fonts.join("Keep/Keep.ttf")], &fonts).unwrap();
    assert!(fonts.is_dir() && files_below(&fonts).is_empty());
    // Already gone: nothing to do.
    assert_eq!(remove_files(&[fonts.join("Keep/Keep.ttf")], &fonts).unwrap(), Vec::<PathBuf>::new());
    assert!(in_font_dir(&fonts.join("x/y.ttf"), &fonts));
    assert!(!in_font_dir(&dir.join("system/System.ttf"), &fonts));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fc_list_output_is_grouped_by_family() {
    let fonts = Path::new("/home/u/.local/share/fonts");
    let text = "\
Noto Sans\tRegular\t/usr/share/fonts/noto/NotoSans-Regular.ttf
Noto Sans\tBold\t/usr/share/fonts/noto/NotoSans-Bold.ttf
noto sans\tBold\t/usr/share/fonts/noto/NotoSans-Bold2.ttf
Inter\tRegular\t/home/u/.local/share/fonts/Inter/Inter.ttc
Inter\tItalic\t/home/u/.local/share/fonts/Inter/Inter.ttc
DejaVu Sans\tBook\t/usr/share/fonts/dejavu/DejaVuSans.ttf
DejaVu Sans\tBook\t/home/u/.local/share/fonts/DejaVuSans.ttf
\tRegular\t/usr/share/fonts/nameless.ttf
broken line
";
    let families = parse_fc_list(text, fonts);
    let names: Vec<&str> = families.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["DejaVu Sans", "Inter", "Noto Sans"]);
    let (dejavu, inter, noto) = (&families[0], &families[1], &families[2]);
    assert_eq!(noto.styles.len(), 2);
    assert_eq!(noto.other_files.len(), 3);
    assert!(!noto.removable());
    assert_eq!(noto.subtitle(), "2 styles · System font");
    assert!(inter.removable() && inter.other_files.is_empty());
    assert_eq!(inter.user_files.len(), 1);
    assert_eq!(inter.subtitle(), "2 styles · Installed by you");
    assert!(dejavu.removable());
    assert_eq!(dejavu.subtitle(), "1 style · Installed by you and the system");
    assert!(parse_fc_list("", fonts).is_empty());
}

#[test]
fn listing_and_cache_tools_are_reported_when_missing() {
    let tools = Tools { fc_list: "/nonexistent/fc-list".into(), fc_cache: "/nonexistent/fc-cache".into(), ..Tools::default() };
    let error = list_fonts(&tools, Path::new("/nonexistent")).unwrap_err();
    assert!(error.starts_with("/nonexistent/fc-list could not be started: "), "{error}");
    assert!(refresh_cache(&tools, Path::new("/nonexistent")).is_err());
    // A failing tool reports its first error line; a slow one is stopped.
    let mut command = Command::new("sh");
    command.args(["-c", "echo first >&2; echo second >&2; exit 3"]);
    assert_eq!(run_limited(command, Duration::from_secs(10), None).unwrap_err(), "first");
    let mut command = Command::new("sh");
    command.args(["-c", "sleep 5"]);
    let started = Instant::now();
    assert_eq!(run_limited(command, Duration::from_millis(200), None).unwrap_err(), "sh took too long.");
    assert!(started.elapsed() < Duration::from_secs(4));
    // The per-file size limit stops a writer.
    let dir = scratch("rlimit");
    let mut command = Command::new("sh");
    command.args(["-c", "head -c 100000 /dev/zero > big"]).current_dir(&dir);
    assert!(run_limited(command, Duration::from_secs(10), Some(1000)).is_err());
    assert!(std::fs::metadata(dir.join("big")).map(|m| m.len()).unwrap_or(0) <= 1000);
    let _ = std::fs::remove_dir_all(&dir);
}
