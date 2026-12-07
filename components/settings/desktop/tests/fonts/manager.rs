//! Theme & Wallpaper → Fonts → Manage Fonts…: install a font from a zip into
//! a private font folder, find it in the list, remove it again. fontconfig
//! tools run with a private config (one system font folder, the private font
//! folder, a private cache), so nothing touches the real fonts or caches.
use super::*;
use gs_desktop::font_manager::ManagerOptions;

fn wait_long(mut predicate: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        settle(0.05);
        if predicate() {
            return true;
        }
    }
    false
}

fn family_of(file: &Path) -> Option<String> {
    let out = std::process::Command::new("fc-query").args(["--format", "%{family[0]}\\n"]).arg(file).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().next().map(str::to_owned).filter(|f| !f.is_empty())
}

fn ttf_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ttf")) && p.is_file()).collect();
    files.sort();
    files
}

/// A system font folder for the private config, and a small font from
/// another folder whose family that folder does not have.
fn test_fonts() -> Option<(PathBuf, PathBuf, String)> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir("/usr/share/fonts").ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let preferred = PathBuf::from("/usr/share/fonts/dejavu-sans-fonts");
    let system = if ttf_files(&preferred).is_empty() { dirs.iter().find(|d| !ttf_files(d).is_empty())?.clone() } else { preferred };
    let system_families: BTreeSet<String> = ttf_files(&system).iter().filter_map(|f| family_of(f)).collect();
    for dir in dirs.iter().filter(|d| **d != system) {
        for file in ttf_files(dir) {
            if std::fs::metadata(&file).map(|m| m.len()).unwrap_or(u64::MAX) > 3 << 20 {
                continue;
            }
            if let Some(family) = family_of(&file).filter(|f| !system_families.contains(f)) {
                return Some((system, file, family));
            }
        }
    }
    None
}

pub(crate) fn font_manager_tests(app: &gtk::Application) {
    run("font_manager_installs_a_zipped_font_lists_it_and_removes_it", || {
        let Some((system, font, family)) = test_fonts() else {
            println!("font_manager: no system fonts to test with, skipped");
            return;
        };
        let dir = scratch("font-manager");
        let fonts_dir = dir.join("fonts");
        let cache = dir.join("fc-cache");
        let conf = dir.join("fonts.conf");
        std::fs::write(&conf, format!("<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
            <fontconfig>\n  <dir>{}</dir>\n  <dir>{}</dir>\n  <cachedir>{}</cachedir>\n</fontconfig>\n",
            system.display(), fonts_dir.display(), cache.display())).unwrap();
        // The test zip: the font in a folder plus a license file.
        let src = dir.join("src/MyFonts");
        std::fs::create_dir_all(&src).unwrap();
        let name = font.file_name().unwrap().to_owned();
        std::fs::copy(&font, src.join(&name)).unwrap();
        std::fs::write(src.join("LICENSE.txt"), "OFL").unwrap();
        let zip = dir.join("MyFonts.zip");
        let status = std::process::Command::new("bsdtar").args(["-c", "--format", "zip", "-f"]).arg(&zip).arg("MyFonts")
            .current_dir(dir.join("src")).status().expect("bsdtar");
        assert!(status.success());

        let backend = FakeFonts::new(["Cantarell 11", "Noto Serif 11", "Source Code Pro 10", "sans 10"]);
        let (test_host, page, c) = font_page(app, backend);
        let chooser = c.fonts.clone();
        // The button sits on the Fonts card with the font choices and is a search target.
        assert!(chooser.manage.is_ancestor(&chooser.card));
        assert!(page.search_targets.borrow().get("font_manager").is_some_and(|w| w == chooser.manage.upcast_ref::<gtk::Widget>()));
        let mut options = ManagerOptions::with_dirs(fonts_dir.clone(), dir.join("work"));
        options.tools.fontconfig_file = Some(conf.clone());
        chooser.set_manager_options(options);
        chooser.manage.emit_clicked();
        let manager = chooser.manager().expect("the Manage Fonts window opens");
        assert!(manager.window.is_visible());
        assert!(manager.window.transient_for().is_some_and(|w| w == test_host.window.clone().upcast::<gtk::Window>()));
        assert!(wait_long(|| manager.loads() >= 1), "the fonts are listed");
        let families = manager.families();
        assert!(!families.is_empty(), "{}", manager.status.text());
        assert!(families.iter().all(|f| !f.removable()), "only system fonts so far");
        assert!(!families.iter().any(|f| f.name == family));
        // A system font cannot be removed and says why.
        assert!(manager.select(&families[0].name));
        assert!(!manager.remove.is_sensitive());
        assert!(manager.hint.is_visible());
        assert_eq!(manager.hint.text(), "System fonts are shared by every user and cannot be removed here.");
        // Clicking again raises the same window.
        chooser.manage.emit_clicked();
        assert!(Rc::ptr_eq(&chooser.manager().unwrap(), &manager));

        // Install the zip.
        let loads = manager.loads();
        manager.install(vec![zip.clone()]);
        assert!(manager.is_busy() && !manager.add_files.is_sensitive());
        assert!(wait_long(|| !manager.is_busy() && manager.loads() > loads), "installed and listed again");
        assert_eq!(manager.status.text(), "Fonts added: 1.");
        let installed = fonts_dir.join("MyFonts").join(&name);
        assert!(installed.is_file());
        assert_eq!(std::fs::read(&installed).unwrap(), std::fs::read(&font).unwrap());
        assert!(!fonts_dir.join("MyFonts/LICENSE.txt").exists());
        assert_eq!(std::fs::read_dir(dir.join("work")).unwrap().count(), 0, "the unpacked archive is gone");
        assert!(std::fs::read_dir(&cache).is_ok_and(|mut d| d.next().is_some()), "fc-cache ran");
        let entry = manager.families().into_iter().find(|f| f.name == family).expect("the new font is listed");
        assert!(entry.removable() && entry.other_files.is_empty(), "{entry:?}");
        assert_eq!(entry.user_files.iter().next().unwrap(), &installed);
        // Search and preview.
        manager.search.set_text(&family.to_uppercase());
        // The search applies after a short delay.
        let matching = |shown: Vec<String>| shown.contains(&family) && shown.iter().all(|n| n.to_lowercase().contains(&family.to_lowercase()));
        assert!(wait(|| matching(manager.shown())), "{:?}", manager.shown());
        manager.search.set_text("zz-no-such-font-zz");
        assert!(wait(|| manager.shown().is_empty()));
        manager.search.set_text(&family);
        assert!(wait(|| matching(manager.shown())));
        assert!(manager.select(&family));
        assert!(manager.remove.is_sensitive());
        assert!(!manager.hint.is_visible());
        manager.sample.set_text("Sphinx of black quartz");
        settle(0.05);
        assert_eq!(manager.preview.text(), "Sphinx of black quartz");
        let attributes = manager.preview.attributes().map(|a| a.to_str().to_string()).unwrap_or_default();
        assert!(attributes.contains(&family), "{attributes}");
        settle(0.3);
        let shot = screenshot("font-manager");
        println!("screenshot {}", shot.display());

        // The same zip again: nothing new.
        let loads = manager.loads();
        manager.install(vec![zip.clone()]);
        assert!(wait_long(|| !manager.is_busy()));
        assert_eq!(manager.status.text(), "Already installed, skipped: 1.");
        assert_eq!(manager.loads(), loads, "nothing changed, no reload");

        // Remove it: the file and its folder go, the font folder stays.
        manager.remove_selected();
        assert!(wait_long(|| !manager.is_busy() && manager.loads() > loads), "removed and listed again");
        assert_eq!(manager.status.text(), format!("Removed “{family}”."));
        assert!(!installed.exists() && !fonts_dir.join("MyFonts").exists() && fonts_dir.is_dir());
        assert!(!manager.families().iter().any(|f| f.name == family));
        assert!(font.is_file(), "the system font is untouched");

        finish(&test_host, &page);
        assert!(chooser.manager().is_none(), "closing the page closes the window");
    });
}
