//! Icon names a launcher can use, for the Change Icon dialog: the
//! application icons of an icon theme, the themes it inherits and hicolor,
//! plus the unthemed pixmaps folders. Plain folder reads, no GTK: run it off
//! the main thread, it lists tens of thousands of files for big themes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const EXTENSIONS: [&str; 3] = ["png", "svg", "xpm"];

/// Image files a launcher's `Icon=` may point to (the Browse… filter).
pub const IMAGE_SUFFIXES: [&str; 5] = ["png", "svg", "svgz", "xpm", "ico"];

/// `(group → key → value)` of an index.theme.
fn parse_index(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut groups: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            groups.push((name.to_owned(), Vec::new()));
        } else if let (Some((key, value)), Some(group)) = (line.split_once('='), groups.last_mut()) {
            group.1.push((key.trim().to_owned(), value.trim().to_owned()));
        }
    }
    groups
}

fn value<'a>(groups: &'a [(String, Vec<(String, String)>)], group: &str, key: &str) -> Option<&'a str> {
    groups.iter().filter(|(name, _)| name == group).flat_map(|(_, keys)| keys.iter()).filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).last()
}

fn list(value: Option<&str>) -> Vec<String> {
    value.unwrap_or("").split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// The theme, the themes it inherits (depth first, each once) and hicolor.
pub fn theme_chain(search_dirs: &[PathBuf], theme: &str) -> Vec<String> {
    let mut chain: Vec<String> = Vec::new();
    let mut pending = vec![theme.to_owned()];
    while let Some(id) = pending.pop() {
        if id.is_empty() || id.contains('/') || chain.contains(&id) {
            continue;
        }
        let index = search_dirs.iter().find_map(|d| std::fs::read_to_string(d.join(&id).join("index.theme")).ok());
        chain.push(id);
        if let Some(index) = index {
            let mut parents = list(value(&parse_index(&index), "Icon Theme", "Inherits"));
            parents.reverse();
            pending.extend(parents);
        }
    }
    if !chain.iter().any(|t| t == "hicolor") {
        chain.push("hicolor".into());
    }
    chain
}

/// Folders of a theme that hold application icons: `Context=Applications`
/// (or, without a Context, a folder named `apps`).
fn application_dirs(index: &str) -> Vec<String> {
    let groups = parse_index(index);
    let mut dirs = list(value(&groups, "Icon Theme", "Directories"));
    dirs.extend(list(value(&groups, "Icon Theme", "ScaledDirectories")));
    dirs.dedup();
    dirs.into_iter()
        .filter(|dir| match value(&groups, dir, "Context") {
            Some(context) => context == "Applications",
            None => dir.split('/').any(|part| part == "apps"),
        })
        .collect()
}

fn add_names(dir: &Path, names: &mut BTreeSet<String>, skip_symbolic: bool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let Some(file) = file.to_str() else { continue };
        let Some((stem, extension)) = file.rsplit_once('.') else { continue };
        if stem.is_empty() || stem.starts_with('.') || !EXTENSIONS.contains(&extension) {
            continue;
        }
        if skip_symbolic && stem.ends_with("-symbolic") {
            continue;
        }
        names.insert(stem.to_owned());
    }
}

/// Sorted application icon names of `theme` (and what it inherits, and
/// hicolor) in `search_dirs` (GTK's icon search path), plus the image files
/// of `pixmap_dirs`. Symbolic variants are left out.
pub fn application_icon_names(search_dirs: &[PathBuf], theme: &str, pixmap_dirs: &[PathBuf]) -> Vec<String> {
    let mut names = BTreeSet::new();
    for id in theme_chain(search_dirs, theme) {
        for root in search_dirs.iter().map(|d| d.join(&id)) {
            let Ok(index) = std::fs::read_to_string(root.join("index.theme")) else { continue };
            for dir in application_dirs(&index) {
                add_names(&root.join(dir), &mut names, true);
            }
        }
    }
    for dir in pixmap_dirs {
        add_names(dir, &mut names, true);
    }
    names.into_iter().collect()
}

/// Whether `path` names an image file a launcher icon may be (by suffix).
pub fn is_icon_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_SUFFIXES.contains(&e.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-launcher-icons-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: PathBuf) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn lists_application_icons_of_the_theme_chain() {
        let root = scratch("chain");
        let (user, system) = (root.join("user/icons"), root.join("usr/icons"));
        std::fs::create_dir_all(system.join("Fancy")).unwrap();
        std::fs::write(system.join("Fancy/index.theme"), "[Icon Theme]\nName=Fancy\nInherits=Base,hicolor\nDirectories=48x48/apps,48x48/places,symbolic/apps\n\n[48x48/apps]\nContext=Applications\nSize=48\n[48x48/places]\nContext=Places\n[symbolic/apps]\nContext=Applications\n").unwrap();
        touch(system.join("Fancy/48x48/apps/firefox.svg"));
        touch(system.join("Fancy/48x48/apps/terminal.png"));
        touch(system.join("Fancy/48x48/apps/readme.txt"));
        touch(system.join("Fancy/48x48/places/folder.svg"));
        touch(system.join("Fancy/symbolic/apps/firefox-symbolic.svg"));
        std::fs::create_dir_all(system.join("Base")).unwrap();
        std::fs::write(system.join("Base/index.theme"), "[Icon Theme]\nName=Base\nInherits=Fancy\nDirectories=apps/32\n").unwrap();
        touch(system.join("Base/apps/32/gimp.png"));
        std::fs::create_dir_all(user.join("hicolor")).unwrap();
        std::fs::write(user.join("hicolor/index.theme"), "[Icon Theme]\nName=Hicolor\nDirectories=256x256/apps\n[256x256/apps]\nContext=Applications\n").unwrap();
        touch(user.join("hicolor/256x256/apps/steam_icon_570.png"));
        touch(root.join("pixmaps/old-app.xpm"));
        let dirs = vec![user.clone(), system.clone()];
        assert_eq!(theme_chain(&dirs, "Fancy"), ["Fancy", "Base", "hicolor"]);
        assert_eq!(theme_chain(&dirs, "Missing"), ["Missing", "hicolor"]);
        let names = application_icon_names(&dirs, "Fancy", &[root.join("pixmaps")]);
        assert_eq!(names, ["firefox", "gimp", "old-app", "steam_icon_570", "terminal"]);
        assert!(is_icon_file(Path::new("/x/a.PNG")) && is_icon_file(Path::new("b.ico")) && !is_icon_file(Path::new("c.txt")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
