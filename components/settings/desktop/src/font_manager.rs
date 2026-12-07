//! Theme & Wallpaper → Fonts → Manage Fonts…: the installed font families
//! (fontconfig's `fc-list`), adding fonts from font files, folders and
//! archives into the user's font folder (`$XDG_DATA_HOME/fonts`), removing the
//! fonts found there and refreshing fontconfig (`fc-cache`) afterwards.
//!
//! Archives are unpacked by `bsdtar` into a private folder under the user's
//! cache folder after their listing was checked: no absolute or `..` names, a
//! limited number of entries and size; only font names are extracted, every
//! file is written under a per-file size limit (`RLIMIT_FSIZE`) and links are
//! never followed or installed. The font folder, the work folder and the tools
//! are injected so tests never touch the real `~/.local/share/fonts`.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::pango;
use gtk::prelude::*;
use tessel_core::tr;

use crate::util::{accessible_label, label, Runner};

/// The font formats fontconfig (FreeType) loads.
pub const FONT_EXTENSIONS: [&str; 6] = ["ttf", "otf", "ttc", "otc", "woff", "woff2"];
/// The archives `bsdtar` unpacks, longest suffix first where they overlap.
pub const ARCHIVE_SUFFIXES: [&str; 16] = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz", ".tar.lzma", ".tgz", ".tbz2",
    ".tbz", ".txz", ".tzst", ".tar", ".zip", ".7z", ".rar", ".cab"];
/// What `fc-list` prints for each face: family, style, file.
pub const FC_LIST_FORMAT: &str = "%{family[0]}\\t%{style[0]}\\t%{file}\\n";

/// Limits for one source (a folder or an archive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Font files taken from one source.
    pub max_files: usize,
    /// Bytes of one font file.
    pub max_file_size: u64,
    /// Bytes of all font files of one source.
    pub max_total_size: u64,
    /// Entries listed in one archive.
    pub max_entries: usize,
    /// Folder levels below the chosen folder.
    pub max_depth: usize,
    /// How long one archive may take to unpack.
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_files: 2000, max_file_size: 256 << 20, max_total_size: 1 << 30, max_entries: 20_000, max_depth: 24,
               timeout: Duration::from_secs(300) }
    }
}

/// The programs used (tests point `FONTCONFIG_FILE` at a private config).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tools {
    pub fc_list: String,
    pub fc_cache: String,
    pub fc_query: String,
    pub bsdtar: String,
    pub fontconfig_file: Option<PathBuf>,
}

impl Default for Tools {
    fn default() -> Self {
        Self { fc_list: "fc-list".into(), fc_cache: "fc-cache".into(), fc_query: "fc-query".into(), bsdtar: "bsdtar".into(),
               fontconfig_file: None }
    }
}

impl Tools {
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.stdin(Stdio::null());
        if let Some(file) = &self.fontconfig_file {
            command.env("FONTCONFIG_FILE", file);
        }
        command
    }
}

/// Where fonts go and how the work runs.
#[derive(Clone, Debug)]
pub struct ManagerOptions {
    /// The user's font folder; only fonts inside it can be removed.
    pub font_dir: PathBuf,
    /// Archives are unpacked in private folders made inside this one.
    pub work_dir: PathBuf,
    pub tools: Tools,
    pub limits: Limits,
    pub runner: Runner,
}

impl ManagerOptions {
    /// `$XDG_DATA_HOME/fonts` (fontconfig's `<dir prefix="xdg">fonts</dir>`)
    /// and a work folder in the user's cache folder.
    pub fn from_session() -> Self {
        Self::with_dirs(glib::user_data_dir().join("fonts"), glib::user_cache_dir().join("tessel-settings").join("font-import"))
    }

    pub fn with_dirs(font_dir: PathBuf, work_dir: PathBuf) -> Self {
        Self { font_dir, work_dir, tools: Tools::default(), limits: Limits::default(), runner: Runner::Thread }
    }
}

// ------------------------------------------------------------ names

fn lower_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Whether the name ends in a font extension fontconfig loads.
pub fn is_font_name(path: &Path) -> bool {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).is_some_and(|e| FONT_EXTENSIONS.contains(&e.as_str()))
}

/// The archive suffix of a name (lowercase), if it is one.
pub fn archive_suffix(path: &Path) -> Option<&'static str> {
    let name = lower_name(path);
    ARCHIVE_SUFFIXES.into_iter().find(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
}

/// Whether a file starts like a TrueType, OpenType, collection or WOFF font.
pub fn looks_like_font(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    let ok = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok();
    ok && matches!(&magic, [0, 1, 0, 0] | b"true" | b"typ1" | b"OTTO" | b"ttcf" | b"wOFF" | b"wOF2")
}

/// A folder name made from a family, folder or archive name: no separators,
/// control characters or leading dots, at most 80 characters.
pub fn folder_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    let short: String = cleaned.chars().take(80).collect();
    let short = short.trim().to_owned();
    if short.is_empty() { "Fonts".into() } else { short }
}

/// An archive's name without its suffix.
pub fn archive_stem(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let cut = archive_suffix(path).map(|s| name.len() - s.len()).unwrap_or(name.len());
    name.get(..cut).unwrap_or(&name).to_owned()
}

fn display_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

// ------------------------------------------------------------ scanning

/// Font files below `root` (recursive). Links are neither followed nor
/// taken; with `single_links` false, files with more than one hard link are
/// skipped too (archives: a hard link may point outside). Files that are
/// too large go to `rejected`; too many files or bytes are an error.
fn scan(root: &Path, limits: &Limits, single_links: bool, rejected: &mut Vec<String>) -> Result<Vec<PathBuf>, String> {
    use std::os::unix::fs::MetadataExt;
    let mut found = Vec::new();
    let mut total = 0u64;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| tessel_core::pyerr::os_error_path(&e, &dir))?;
        let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_dir() {
                if depth < limits.max_depth {
                    stack.push((path, depth + 1));
                }
            } else if is_font_name(&path) {
                if !meta.file_type().is_file() || (!single_links && meta.nlink() > 1) || meta.len() > limits.max_file_size {
                    rejected.push(display_name(&path));
                    continue;
                }
                total += meta.len();
                found.push(path);
                if found.len() > limits.max_files {
                    return Err(tr!("It has more than {count} font files.", count = limits.max_files as i64));
                }
                if total > limits.max_total_size {
                    return Err(tr!("Its fonts are larger than {size}.", size = glib::format_size(limits.max_total_size).as_str()));
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Font files in a chosen folder.
pub fn scan_folder(root: &Path, limits: &Limits, rejected: &mut Vec<String>) -> Result<Vec<PathBuf>, String> {
    scan(root, limits, true, rejected)
}

/// One entry of an archive listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub name: String,
    pub size: u64,
    /// `ls -l` type: `-` file, `d` folder, `l` link, `h` hard link, …
    pub kind: char,
}

/// `bsdtar -tf` names and `bsdtar -tv --numeric-owner` lines, one per entry.
pub fn parse_listing(names: &str, verbose: &str) -> Result<Vec<ArchiveEntry>, String> {
    let names: Vec<&str> = names.lines().collect();
    let lines: Vec<&str> = verbose.lines().collect();
    if names.len() != lines.len() {
        return Err(tr!("The archive could not be read."));
    }
    names.iter().zip(lines).map(|(name, line)| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let size = fields.get(4).and_then(|s| s.parse::<u64>().ok());
        let kind = line.chars().next();
        match (fields.len() >= 9, size, kind) {
            (true, Some(size), Some(kind)) => {
                let kind = if line.contains(" link to ") { 'h' } else { kind };
                Ok(ArchiveEntry { name: (*name).to_owned(), size, kind })
            }
            _ => Err(tr!("The archive could not be read.")),
        }
    }).collect()
}

/// Whether an archive name could leave the folder it is unpacked into.
pub fn unsafe_entry_name(name: &str) -> bool {
    name.starts_with('/') || name.starts_with('\\') || name.split(['/', '\\']).any(|part| part == "..")
        || name.as_bytes().get(1) == Some(&b':')
}

/// Check a listing against the limits; the `--include` patterns for its
/// font entries (empty: no fonts in it).
pub fn check_entries(entries: &[ArchiveEntry], limits: &Limits) -> Result<Vec<String>, String> {
    if entries.len() > limits.max_entries {
        return Err(tr!("It has more than {count} entries.", count = limits.max_entries as i64));
    }
    if entries.iter().any(|e| unsafe_entry_name(&e.name)) {
        return Err(tr!("It contains files that would be unpacked outside its folder."));
    }
    // Every entry with a font name counts, whatever its type claims to be.
    let fonts: Vec<&ArchiveEntry> = entries.iter().filter(|e| e.kind != 'd' && is_font_name(Path::new(&e.name))).collect();
    if fonts.len() > limits.max_files {
        return Err(tr!("It has more than {count} font files.", count = limits.max_files as i64));
    }
    if fonts.iter().any(|e| e.size > limits.max_file_size)
        || fonts.iter().map(|e| e.size).sum::<u64>() > limits.max_total_size {
        return Err(tr!("Its fonts are larger than {size}.", size = glib::format_size(limits.max_total_size).as_str()));
    }
    // One pattern per extension spelling used, so each one matches.
    let patterns: BTreeSet<String> = fonts.iter()
        .filter_map(|e| Path::new(&e.name).extension().map(|x| format!("*.{}", x.to_string_lossy())))
        .collect();
    Ok(patterns.into_iter().collect())
}

/// Run a command with a time limit; its stdout, or the first line of
/// stderr as the error.
fn run_limited(mut command: Command, timeout: Duration, file_limit: Option<u64>) -> Result<String, String> {
    use std::os::unix::process::CommandExt;
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(limit) = file_limit {
        // SAFETY: only async-signal-safe setrlimit between fork and exec.
        unsafe {
            command.pre_exec(move || {
                let value = libc::rlimit { rlim_cur: limit as libc::rlim_t, rlim_max: limit as libc::rlim_t };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &value) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command.spawn().map_err(|e| tr!("{program} could not be started: {error}", program = program.as_str(),
                                                     error = e.to_string().as_str()))?;
    // Read both pipes on threads so a chatty tool cannot block.
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            let _ = pipe.read_to_end(&mut text);
        }
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(pipe) = stderr.as_mut() {
            let _ = pipe.take(64 << 10).read_to_end(&mut text);
        }
        text
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!("{program} took too long.", program = program.as_str()));
            }
        }
    };
    let out = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    let err = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
    if status.success() {
        Ok(out)
    } else {
        let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_owned();
        Err(if line.is_empty() { tr!("{program} failed.", program = program.as_str()) } else { line })
    }
}

/// Unpack the fonts of an archive into `dest` (an empty private folder).
pub fn extract_archive(archive: &Path, dest: &Path, tools: &Tools, limits: &Limits) -> Result<(), String> {
    let list = |verbose: bool| {
        let mut command = tools.command(&tools.bsdtar);
        command.arg(if verbose { "-tv" } else { "-t" });
        if verbose {
            command.arg("--numeric-owner");
        }
        command.arg("-f").arg(archive);
        run_limited(command, limits.timeout, None)
    };
    let entries = parse_listing(&list(false)?, &list(true)?)?;
    let patterns = check_entries(&entries, limits)?;
    if patterns.is_empty() {
        return Ok(());
    }
    let mut command = tools.command(&tools.bsdtar);
    // No -P: bsdtar refuses absolute and `..` names and writing through links.
    command.args(["-x", "--no-same-owner", "--no-same-permissions", "--no-xattrs", "--no-acls", "--no-fflags", "-f"])
        .arg(archive).arg("-C").arg(dest);
    for pattern in &patterns {
        command.arg("--include").arg(pattern);
    }
    run_limited(command, limits.timeout, Some(limits.max_file_size.max(1))).map(|_| ())
}

/// SHA-256 of a file.
pub fn file_hash(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut checksum = glib::Checksum::new(glib::ChecksumType::Sha256).expect("sha256");
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        checksum.update(&buffer[..read]);
    }
    Ok(checksum.string().map(|s| s.to_string()).unwrap_or_default())
}

/// Hashes of every font file already in the font folder.
pub fn installed_hashes(font_dir: &Path) -> HashSet<String> {
    let limits = Limits { max_files: usize::MAX, max_total_size: u64::MAX, max_file_size: u64::MAX, ..Limits::default() };
    let files = scan(font_dir, &limits, true, &mut Vec::new()).unwrap_or_default();
    files.iter().filter_map(|f| file_hash(f).ok()).collect()
}

// ------------------------------------------------------------ installing

/// What one install did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallReport {
    /// The new files in the font folder.
    pub added: Vec<PathBuf>,
    /// Font files already installed (same contents).
    pub duplicates: Vec<String>,
    /// Files that are not usable fonts, links or too large.
    pub rejected: Vec<String>,
    /// Sources that could not be read, with the reason.
    pub errors: Vec<String>,
}

impl InstallReport {
    /// The summary shown under the list.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.added.is_empty() {
            parts.push(tr!("Fonts added: {count}.", count = self.added.len() as i64));
        }
        if !self.duplicates.is_empty() {
            parts.push(tr!("Already installed, skipped: {count}.", count = self.duplicates.len() as i64));
        }
        if !self.rejected.is_empty() {
            let mut names: Vec<String> = self.rejected.iter().take(5).cloned().collect();
            if self.rejected.len() > 5 {
                names.push("…".into());
            }
            parts.push(tr!("Not usable, skipped: {names}.", names = names.join(", ").as_str()));
        }
        parts.extend(self.errors.iter().cloned());
        if parts.is_empty() {
            return tr!("No fonts were found.");
        }
        parts.join(" ")
    }
}

/// The family of a font file (`fc-query`), for its folder name.
pub fn font_family(path: &Path, tools: &Tools) -> Option<String> {
    let mut command = tools.command(&tools.fc_query);
    command.arg("--format").arg("%{family[0]}\\n").arg(path);
    let out = run_limited(command, Duration::from_secs(30), None).ok()?;
    out.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned)
}

/// A new private folder for one archive.
fn work_folder(work_dir: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::create_dir_all(work_dir).map_err(|e| tessel_core::pyerr::os_error_path(&e, work_dir))?;
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    for _ in 0..100 {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = work_dir.join(format!("import-{}-{n}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(tessel_core::pyerr::os_error_path(&e, &dir)),
        }
    }
    Err(tr!("The archive could not be read."))
}

struct Installer<'a> {
    options: &'a ManagerOptions,
    hashes: HashSet<String>,
    report: InstallReport,
}

impl Installer<'_> {
    /// Copy one font file into `<font folder>/<group>/`.
    fn copy(&mut self, file: &Path, group: &str) {
        use std::os::unix::fs::OpenOptionsExt;
        let name = display_name(file);
        let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(u64::MAX);
        if !looks_like_font(file) || size > self.options.limits.max_file_size {
            self.report.rejected.push(name);
            return;
        }
        let hash = match file_hash(file) {
            Ok(hash) => hash,
            Err(e) => {
                self.report.errors.push(tessel_core::pyerr::os_error_path(&e, file));
                return;
            }
        };
        if self.hashes.contains(&hash) {
            self.report.duplicates.push(name);
            return;
        }
        let dir = self.options.font_dir.join(folder_name(group));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.report.errors.push(tessel_core::pyerr::os_error_path(&e, &dir));
            return;
        }
        let path = Path::new(&name);
        let stem = folder_name(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
        let extension = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let mut target = dir.join(format!("{stem}.{extension}"));
        let mut n = 1;
        while std::fs::symlink_metadata(&target).is_ok() {
            target = dir.join(format!("{stem}-{n}.{extension}"));
            n += 1;
        }
        let temporary = dir.join(format!(".{stem}.{}.part", std::process::id()));
        let result = (|| -> std::io::Result<()> {
            let mut source = std::fs::File::open(file)?;
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&temporary)?;
            std::io::copy(&mut source, &mut out)?;
            out.sync_all()?;
            std::fs::rename(&temporary, &target)
        })();
        match result {
            Ok(()) => {
                self.hashes.insert(hash);
                self.report.added.push(target);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&temporary);
                self.report.errors.push(tessel_core::pyerr::os_error_path(&e, &target));
            }
        }
    }

    fn source(&mut self, source: &Path) {
        let name = display_name(source);
        let limits = self.options.limits.clone();
        if source.is_dir() {
            match scan_folder(source, &limits, &mut self.report.rejected) {
                Ok(files) if files.is_empty() => self.report.errors.push(tr!("{name}: no fonts were found.", name = name.as_str())),
                Ok(files) => files.iter().for_each(|f| self.copy(f, &name)),
                Err(error) => self.report.errors.push(format!("{name}: {error}")),
            }
        } else if archive_suffix(source).is_some() {
            let work = match work_folder(&self.options.work_dir) {
                Ok(work) => work,
                Err(error) => return self.report.errors.push(format!("{name}: {error}")),
            };
            let result = extract_archive(source, &work, &self.options.tools, &limits)
                .and_then(|()| scan(&work, &limits, false, &mut self.report.rejected));
            match result {
                Ok(files) if files.is_empty() => self.report.errors.push(tr!("{name}: no fonts were found.", name = name.as_str())),
                Ok(files) => {
                    let group = archive_stem(source);
                    files.iter().for_each(|f| self.copy(f, &group));
                }
                Err(error) => self.report.errors.push(format!("{name}: {error}")),
            }
            // remove_dir_all does not follow links.
            let _ = std::fs::remove_dir_all(&work);
        } else if is_font_name(source) && source.is_file() {
            let group = font_family(source, &self.options.tools)
                .unwrap_or_else(|| source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            self.copy(source, &group);
        } else {
            self.report.rejected.push(name);
        }
    }
}

/// Install fonts from font files, folders and archives into the font folder.
pub fn install(sources: &[PathBuf], options: &ManagerOptions) -> InstallReport {
    let mut installer = Installer { options, hashes: installed_hashes(&options.font_dir), report: InstallReport::default() };
    for source in sources {
        installer.source(source);
    }
    installer.report
}

// ------------------------------------------------------------ removing

/// Whether a font file is in the user's font folder.
pub fn in_font_dir(file: &Path, font_dir: &Path) -> bool {
    if file.starts_with(font_dir) {
        return true;
    }
    let canonical = std::fs::canonicalize(font_dir).unwrap_or_else(|_| font_dir.to_path_buf());
    file.parent().and_then(|p| std::fs::canonicalize(p).ok()).is_some_and(|p| p.starts_with(&canonical))
}

/// Delete font files from the font folder (nothing outside it, no folders),
/// then the folders left empty inside it. Nothing is deleted when any file
/// is outside the font folder.
pub fn remove_files(files: &[PathBuf], font_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let root = std::fs::canonicalize(font_dir).map_err(|e| tessel_core::pyerr::os_error_path(&e, font_dir))?;
    let mut targets = Vec::new();
    for file in files {
        // Already gone: nothing to delete.
        if std::fs::symlink_metadata(file).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            continue;
        }
        let parent = file.parent().and_then(|p| std::fs::canonicalize(p).ok());
        let name = file.file_name();
        let (Some(parent), Some(name)) = (parent, name) else {
            return Err(tr!("{name} is not in your font folder.", name = file.display().to_string().as_str()));
        };
        let target = parent.join(name);
        let kind = std::fs::symlink_metadata(&target).map(|m| m.file_type());
        if !parent.starts_with(&root) || kind.as_ref().is_ok_and(|k| k.is_dir()) {
            return Err(tr!("{name} is not in your font folder.", name = file.display().to_string().as_str()));
        }
        if kind.is_ok() {
            targets.push(target);
        }
    }
    let mut removed = Vec::new();
    for target in targets {
        std::fs::remove_file(&target).map_err(|e| tessel_core::pyerr::os_error_path(&e, &target))?;
        let mut dir = target.parent().map(Path::to_path_buf);
        while let Some(current) = dir {
            if current == root || !current.starts_with(&root) || std::fs::remove_dir(&current).is_err() {
                break;
            }
            dir = current.parent().map(Path::to_path_buf);
        }
        removed.push(target);
    }
    Ok(removed)
}

// ------------------------------------------------------------ listing

/// One installed font family.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontFamily {
    pub name: String,
    pub styles: BTreeSet<String>,
    /// Files in the user's font folder.
    pub user_files: BTreeSet<PathBuf>,
    /// Files anywhere else (the system's).
    pub other_files: BTreeSet<PathBuf>,
}

impl FontFamily {
    pub fn removable(&self) -> bool {
        !self.user_files.is_empty()
    }

    pub fn location(&self) -> String {
        match (self.user_files.is_empty(), self.other_files.is_empty()) {
            (false, true) => tr!("Installed by you"),
            (false, false) => tr!("Installed by you and the system"),
            _ => tr!("System font"),
        }
    }

    pub fn subtitle(&self) -> String {
        let styles = match self.styles.len() {
            1 => tr!("1 style"),
            count => tr!("{count} styles", count = count as i64),
        };
        format!("{styles} · {}", self.location())
    }
}

/// `fc-list --format FC_LIST_FORMAT` grouped by family, sorted by name.
pub fn parse_fc_list(text: &str, font_dir: &Path) -> Vec<FontFamily> {
    let mut families: BTreeMap<String, FontFamily> = BTreeMap::new();
    let canonical = std::fs::canonicalize(font_dir).unwrap_or_else(|_| font_dir.to_path_buf());
    for line in text.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(family), Some(style), Some(file)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let family = family.trim();
        if family.is_empty() || file.is_empty() {
            continue;
        }
        let entry = families.entry(family.to_lowercase()).or_insert_with(|| FontFamily { name: family.to_owned(), ..Default::default() });
        if !style.trim().is_empty() {
            entry.styles.insert(style.trim().to_owned());
        }
        let file = PathBuf::from(file);
        if file.starts_with(font_dir) || file.starts_with(&canonical) {
            entry.user_files.insert(file);
        } else {
            entry.other_files.insert(file);
        }
    }
    let mut list: Vec<FontFamily> = families.into_values().collect();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    list
}

pub fn list_fonts(tools: &Tools, font_dir: &Path) -> Result<Vec<FontFamily>, String> {
    let mut command = tools.command(&tools.fc_list);
    command.arg("--format").arg(FC_LIST_FORMAT);
    Ok(parse_fc_list(&run_limited(command, Duration::from_secs(60), None)?, font_dir))
}

/// `fc-cache -f <font folder>`.
pub fn refresh_cache(tools: &Tools, font_dir: &Path) -> Result<(), String> {
    let mut command = tools.command(&tools.fc_cache);
    command.arg("-f").arg(font_dir);
    run_limited(command, Duration::from_secs(300), None).map(|_| ())
}

/// Make this process' fontconfig and GTK see the changed fonts (GTK reloads
/// fontconfig when `gtk-fontconfig-timestamp` changes).
pub fn reload_fontconfig() {
    let Some(settings) = gtk::Settings::default() else { return };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(1);
    let current = settings.gtk_fontconfig_timestamp();
    settings.set_gtk_fontconfig_timestamp(if now <= current { current + 1 } else { now });
}

// ------------------------------------------------------------ the window

fn family_attributes(family: &str, points: i32) -> pango::AttrList {
    let mut desc = pango::FontDescription::new();
    desc.set_family(family);
    desc.set_size(points * pango::SCALE);
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrFontDesc::new(&desc));
    attributes
}

/// The Manage Fonts window.
pub struct FontManager {
    pub window: gtk::Window,
    pub search: gtk::SearchEntry,
    pub list: gtk::ListView,
    pub selection: gtk::SingleSelection,
    pub add_files: gtk::Button,
    pub add_folder: gtk::Button,
    pub sample: gtk::Entry,
    pub preview: gtk::Label,
    pub details: gtk::Label,
    pub remove: gtk::Button,
    pub hint: gtk::Label,
    pub status: gtk::Label,
    pub spinner: gtk::Spinner,
    store: gio::ListStore,
    filter: gtk::CustomFilter,
    query: Rc<RefCell<String>>,
    options: ManagerOptions,
    busy: Cell<bool>,
    loads: Cell<u32>,
    closed: Cell<bool>,
    on_changed: Rc<dyn Fn()>,
}

impl FontManager {
    /// `on_changed` runs after fonts were added or removed.
    pub fn new(parent: Option<&gtk::Window>, options: ManagerOptions, on_changed: Rc<dyn Fn()>) -> Rc<Self> {
        let window = gtk::Window::builder().title(tr!("Manage Fonts")).default_width(760).default_height(640)
            .modal(true).destroy_with_parent(true).build();
        window.set_transient_for(parent);
        window.add_css_class("font-manager");
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10)
            .margin_top(16).margin_bottom(16).margin_start(16).margin_end(16).build();
        let intro = label(&tr!("Add font files (TTF, OTF, WOFF), folders or archives (ZIP, TAR, 7Z). Fonts you add are installed for you only. You can also drop them on this window."),
                          Some("subtitle"));
        content.append(&intro);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let search = gtk::SearchEntry::builder().hexpand(true).placeholder_text(tr!("Search fonts")).build();
        accessible_label(&search, &tr!("Search fonts"));
        bar.append(&search);
        let add_files = gtk::Button::with_label(&tr!("Add Fonts…"));
        let add_folder = gtk::Button::with_label(&tr!("Add Folder…"));
        bar.append(&add_files);
        bar.append(&add_folder);
        content.append(&bar);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let query = Rc::new(RefCell::new(String::new()));
        let filter_query = query.clone();
        let filter = gtk::CustomFilter::new(move |item| {
            let query = filter_query.borrow();
            query.is_empty() || item.downcast_ref::<glib::BoxedAnyObject>()
                .is_some_and(|o| o.borrow::<FontFamily>().name.to_lowercase().contains(query.as_str()))
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::new(Some(filtered));
        selection.set_autoselect(true);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let row = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2)
                .margin_top(6).margin_bottom(6).margin_start(8).margin_end(8).build();
            let name = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
            let subtitle = label("", Some("subtitle"));
            subtitle.set_wrap(false);
            subtitle.set_ellipsize(pango::EllipsizeMode::End);
            row.append(&name);
            row.append(&subtitle);
            item.set_child(Some(&row));
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let (Some(row), Some(object)) = (item.child(), item.item().and_downcast::<glib::BoxedAnyObject>()) else { return };
            let family = object.borrow::<FontFamily>();
            if let Some(name) = row.first_child().and_downcast::<gtk::Label>() {
                name.set_text(&family.name);
                name.set_attributes(Some(&family_attributes(&family.name, 13)));
                if let Some(subtitle) = name.next_sibling().and_downcast::<gtk::Label>() {
                    subtitle.set_text(&family.subtitle());
                }
            }
        });
        let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
        list.add_css_class("font-list");
        accessible_label(&list, &tr!("Installed fonts"));
        let scrolled = gtk::ScrolledWindow::builder().vexpand(true).hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(220).child(&list).build();
        scrolled.add_css_class("gs-card");
        content.append(&scrolled);

        let details_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        details_box.add_css_class("gs-card");
        let preview = gtk::Label::builder().xalign(0.0).wrap(true).selectable(false).build();
        preview.add_css_class("font-preview");
        details_box.append(&preview);
        let sample = gtk::Entry::builder().text(tr!("The quick brown fox jumps over the lazy dog.")).build();
        accessible_label(&sample, &tr!("Preview text"));
        details_box.append(&sample);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let details = label("", Some("subtitle"));
        details.set_hexpand(true);
        row.append(&details);
        let remove = gtk::Button::with_label(&tr!("Remove…"));
        remove.add_css_class("destructive-action");
        remove.set_valign(gtk::Align::Center);
        row.append(&remove);
        details_box.append(&row);
        let hint = label("", Some("subtitle"));
        hint.set_visible(false);
        details_box.append(&hint);
        content.append(&details_box);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        footer.append(&spinner);
        let status = label("", Some("subtitle"));
        status.set_hexpand(true);
        status.set_visible(false);
        footer.append(&status);
        content.append(&footer);
        window.set_child(Some(&content));

        let manager = Rc::new(Self {
            window, search, list, selection, add_files, add_folder, sample, preview, details, remove, hint, status, spinner,
            store, filter, query, options, busy: Cell::new(false), loads: Cell::new(0), closed: Cell::new(false), on_changed,
        });
        manager.connect();
        manager.update_details();
        manager.refresh();
        manager
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |entry| {
            if let Some(manager) = weak.upgrade() {
                *manager.query.borrow_mut() = entry.text().trim().to_lowercase();
                manager.filter.changed(gtk::FilterChange::Different);
                manager.update_details();
            }
        });
        let weak = Rc::downgrade(self);
        self.selection.connect_selected_item_notify(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.update_details();
            }
        });
        let weak = Rc::downgrade(self);
        self.sample.connect_changed(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.update_preview();
            }
        });
        let weak = Rc::downgrade(self);
        self.add_files.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.choose_files();
            }
        });
        let weak = Rc::downgrade(self);
        self.add_folder.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.choose_folders();
            }
        });
        let weak = Rc::downgrade(self);
        self.remove.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.ask_remove();
            }
        });
        let drop = gtk::DropTarget::new(gtk::gdk::FileList::static_type(), gtk::gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let Some(manager) = weak.upgrade() else { return false };
            let Ok(files) = value.get::<gtk::gdk::FileList>() else { return false };
            let paths: Vec<PathBuf> = files.files().iter().filter_map(|f| f.path()).collect();
            if paths.is_empty() || manager.busy.get() {
                return false;
            }
            manager.install(paths);
            true
        });
        self.window.add_controller(drop);
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.closed.set(true);
            }
            glib::Propagation::Proceed
        });
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.window.destroy();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.get()
    }

    /// How many times the list was loaded.
    pub fn loads(&self) -> u32 {
        self.loads.get()
    }

    pub fn options(&self) -> &ManagerOptions {
        &self.options
    }

    /// Every family listed (before the search filter).
    pub fn families(&self) -> Vec<FontFamily> {
        (0..self.store.n_items()).filter_map(|i| self.store.item(i).and_downcast::<glib::BoxedAnyObject>())
            .map(|o| o.borrow::<FontFamily>().clone()).collect()
    }

    /// The families the search shows.
    pub fn shown(&self) -> Vec<String> {
        (0..self.selection.n_items()).filter_map(|i| self.selection.item(i).and_downcast::<glib::BoxedAnyObject>())
            .map(|o| o.borrow::<FontFamily>().name.clone()).collect()
    }

    pub fn selected(&self) -> Option<FontFamily> {
        self.selection.selected_item().and_downcast::<glib::BoxedAnyObject>().map(|o| o.borrow::<FontFamily>().clone())
    }

    /// Select a shown family by name.
    pub fn select(&self, name: &str) -> bool {
        match self.shown().iter().position(|n| n == name) {
            Some(index) => {
                self.selection.set_selected(index as u32);
                self.update_details();
                true
            }
            None => false,
        }
    }

    fn set_busy(&self, busy: bool, message: Option<String>) {
        self.busy.set(busy);
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
        self.add_files.set_sensitive(!busy);
        self.add_folder.set_sensitive(!busy);
        if let Some(message) = message {
            self.status.set_text(&message);
            self.status.set_visible(!message.is_empty());
        }
        self.update_details();
    }

    fn update_preview(&self) {
        match self.selected() {
            Some(family) => {
                self.preview.set_text(&self.sample.text());
                self.preview.set_attributes(Some(&family_attributes(&family.name, 20)));
            }
            None => {
                self.preview.set_text("");
                self.preview.set_attributes(None);
            }
        }
    }

    fn update_details(&self) {
        self.update_preview();
        let family = self.selected();
        let Some(family) = family else {
            self.details.set_text(&tr!("Choose a font to preview it."));
            self.remove.set_sensitive(false);
            self.hint.set_visible(false);
            return;
        };
        let styles: Vec<&str> = family.styles.iter().map(String::as_str).collect();
        self.details.set_text(&format!("{} — {}", family.subtitle(), styles.join(", ")));
        self.remove.set_sensitive(family.removable() && !self.busy.get());
        let hint = if !family.removable() {
            Some(tr!("System fonts are shared by every user and cannot be removed here."))
        } else if !family.other_files.is_empty() {
            Some(tr!("Only the copy you installed is removed; the system copy stays."))
        } else {
            None
        };
        self.hint.set_visible(hint.is_some());
        self.hint.set_text(&hint.unwrap_or_default());
    }

    /// Load the installed fonts again, keeping the selection.
    pub fn refresh(self: &Rc<Self>) {
        let options = self.options.clone();
        let weak = Rc::downgrade(self);
        self.options.runner.run(move || list_fonts(&options.tools, &options.font_dir), move |result| {
            let Some(manager) = weak.upgrade() else { return };
            let keep = manager.selected().map(|f| f.name);
            match result {
                Some(Ok(families)) => {
                    let items: Vec<glib::BoxedAnyObject> = families.into_iter().map(glib::BoxedAnyObject::new).collect();
                    manager.store.splice(0, manager.store.n_items(), &items);
                }
                Some(Err(error)) => {
                    manager.status.set_text(&tr!("The installed fonts could not be listed: {error}", error = error.as_str()));
                    manager.status.set_visible(true);
                }
                None => {}
            }
            if let Some(name) = keep {
                manager.select(&name);
            }
            manager.update_details();
            manager.loads.set(manager.loads.get() + 1);
        });
    }

    /// After a change: fontconfig's cache, this process' fonts, the list.
    fn changed(self: &Rc<Self>) {
        reload_fontconfig();
        (self.on_changed)();
        self.refresh();
    }

    /// Install fonts from files, folders and archives (in the background).
    pub fn install(self: &Rc<Self>, sources: Vec<PathBuf>) {
        if self.busy.get() || sources.is_empty() {
            return;
        }
        self.set_busy(true, Some(tr!("Adding fonts…")));
        let options = self.options.clone();
        let weak = Rc::downgrade(self);
        self.options.runner.run(move || {
            let mut report = install(&sources, &options);
            if !report.added.is_empty() {
                if let Err(error) = refresh_cache(&options.tools, &options.font_dir) {
                    report.errors.push(tr!("The font cache could not be updated: {error}", error = error.as_str()));
                }
            }
            report
        }, move |report| {
            let Some(manager) = weak.upgrade() else { return };
            let report = report.unwrap_or_else(|| InstallReport { errors: vec![tr!("The fonts could not be added.")], ..Default::default() });
            manager.set_busy(false, Some(report.summary()));
            if !report.added.is_empty() {
                manager.changed();
            }
        });
    }

    /// Remove the selected family's files from the font folder (no question).
    pub fn remove_selected(self: &Rc<Self>) {
        let Some(family) = self.selected().filter(FontFamily::removable) else { return };
        if self.busy.get() {
            return;
        }
        self.set_busy(true, Some(tr!("Removing fonts…")));
        let options = self.options.clone();
        let files: Vec<PathBuf> = family.user_files.iter().cloned().collect();
        let weak = Rc::downgrade(self);
        self.options.runner.run(move || {
            let result = remove_files(&files, &options.font_dir);
            if result.is_ok() {
                let _ = refresh_cache(&options.tools, &options.font_dir);
            }
            result
        }, move |result| {
            let Some(manager) = weak.upgrade() else { return };
            let message = match result {
                Some(Ok(_)) => tr!("Removed “{family}”.", family = family.name.as_str()),
                Some(Err(error)) => tr!("The font could not be removed: {error}", error = error.as_str()),
                None => tr!("The font could not be removed: {error}", error = ""),
            };
            manager.set_busy(false, Some(message));
            manager.changed();
        });
    }

    fn ask_remove(self: &Rc<Self>) {
        let Some(family) = self.selected().filter(FontFamily::removable) else { return };
        let dialog = gtk::AlertDialog::builder()
            .message(tr!("Remove “{family}”?", family = family.name.as_str()))
            .detail(tr!("Its font files are deleted from your font folder. Applications that use it switch to another font."))
            .buttons(vec![tr!("Cancel"), tr!("Remove")]).cancel_button(0).default_button(0).modal(true).build();
        let weak = Rc::downgrade(self);
        dialog.choose(Some(&self.window), gio::Cancellable::NONE, move |answer| {
            if let (Ok(1), Some(manager)) = (answer, weak.upgrade()) {
                manager.remove_selected();
            }
        });
    }

    fn choose_files(self: &Rc<Self>) {
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        let fonts = gtk::FileFilter::new();
        fonts.set_name(Some(&tr!("Fonts and archives")));
        for suffix in FONT_EXTENSIONS.iter().copied().chain(ARCHIVE_SUFFIXES.iter().map(|s| &s[1..])) {
            fonts.add_suffix(suffix);
        }
        filters.append(&fonts);
        let all = gtk::FileFilter::new();
        all.set_name(Some(&tr!("All files")));
        all.add_pattern("*");
        filters.append(&all);
        let dialog = gtk::FileDialog::builder().title(tr!("Add Fonts")).modal(true).filters(&filters).default_filter(&fonts).build();
        let weak = Rc::downgrade(self);
        dialog.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let (Ok(files), Some(manager)) = (result, weak.upgrade()) else { return };
            let paths: Vec<PathBuf> = (0..files.n_items()).filter_map(|i| files.item(i).and_downcast::<gio::File>())
                .filter_map(|f| f.path()).collect();
            manager.install(paths);
        });
    }

    fn choose_folders(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title(tr!("Add Font Folders")).modal(true).build();
        let weak = Rc::downgrade(self);
        dialog.select_multiple_folders(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let (Ok(files), Some(manager)) = (result, weak.upgrade()) else { return };
            let paths: Vec<PathBuf> = (0..files.n_items()).filter_map(|i| files.item(i).and_downcast::<gio::File>())
                .filter_map(|f| f.path()).collect();
            manager.install(paths);
        });
    }
}

#[cfg(test)]
mod tests;
