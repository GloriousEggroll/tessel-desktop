//! XWayland / application primary output: the tessel-wc `environment` block, the
//! tessel-wc `xinitrc` block, the `CALLBACK_CMD` managed block and `xrandr`
//! (tessel-displays:44-182, 368-539).

use crate::compat::fsx::{self, Replace};
use crate::compat::shlex;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;
use tessel_core::shell::shell_quote;
use tessel_core::tr;

pub const PRIMARY_CALLBACK_BEGIN: &str = "# tessel-displays primary output begin";
pub const PRIMARY_CALLBACK_END: &str = "# tessel-displays primary output end";
pub const PRIMARY_CALLBACK_OUTPUT: &str = "# output: ";
/// The monitor on that output when it was chosen (issue #109): its identity
/// as in `tessel_core::display_identity`, so the primary follows the monitor
/// to another connector. In all three blocks; readers that do not know it
/// skip it as a comment.
pub const PRIMARY_DISPLAY: &str = "# display: ";
pub const LABWC_PRIMARY_ENV_BEGIN: &str = "# tessel-displays primary output environment begin";
pub const LABWC_PRIMARY_ENV_END: &str = "# tessel-displays primary output environment end";
/// The markers written before the Tessel rename; read as the current ones.
const LEGACY_MARKERS: [(&str, &str); 4] = [
    ("# way-displays-gui primary output environment begin", LABWC_PRIMARY_ENV_BEGIN),
    ("# way-displays-gui primary output environment end", LABWC_PRIMARY_ENV_END),
    ("# way-displays-gui primary output begin", PRIMARY_CALLBACK_BEGIN),
    ("# way-displays-gui primary output end", PRIMARY_CALLBACK_END),
];

fn upgrade(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains("# way-displays-gui primary output") {
        crate::color_config::upgrade_markers(text.to_owned(), &LEGACY_MARKERS).into()
    } else {
        text.into()
    }
}

fn read_managed(path: &Path) -> std::io::Result<String> {
    fsx::read_text(path).map(|text| upgrade(&text).into_owned())
}

pub const LABWC_PRIMARY_ENV_VARS: [&str; 3] = ["SDL_VIDEO_DISPLAY_PRIORITY", "WAYLANDDRV_PRIMARY_MONITOR", "PROTON_WAYLAND_MONITOR"];

/// `(?m)^BEGIN\r?\n.*?^END[ \t]*(?:\r?\n|$)` with DOTALL.
fn managed_block(begin: &str, end: &str) -> Regex {
    Regex::new(&format!(r"(?ms)^{}\r?\n.*?^{}[ \t]*(?:\r?\n|$)", regex::escape(begin), regex::escape(end))).unwrap()
}

static ENV_PATTERN: LazyLock<Regex> = LazyLock::new(|| managed_block(LABWC_PRIMARY_ENV_BEGIN, LABWC_PRIMARY_ENV_END));
static XINITRC_PATTERN: LazyLock<Regex> = LazyLock::new(|| managed_block(PRIMARY_CALLBACK_BEGIN, PRIMARY_CALLBACK_END));
static CALLBACK_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?s)(?:^|\n){}\n(?P<body>.*?)\n{}(?:\n|$)",
                        regex::escape(PRIMARY_CALLBACK_BEGIN), regex::escape(PRIMARY_CALLBACK_END))).unwrap()
});
static XRANDR_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^[ \t]*(?:xrandr|/usr/bin/xrandr)[ \t]+[^\n]*(?:\n|$)").unwrap());
static XRANDR_PRIMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\S+)\s+connected\s+primary(?:\s|$)").unwrap());

/// `(ok, error, changed)` of the Python writers.
pub type WriteResult = (bool, Option<String>, bool);

/// `$XDG_CONFIG_HOME/tessel-wc/environment` (absolute).
pub fn labwc_environment_path() -> PathBuf {
    let config = tessel_core::paths::config_home();
    std::path::absolute(&config).unwrap_or(config).join("tessel-wc").join("environment")
}

/// The XWayland primary as saved: the connector, and the monitor that was on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Primary {
    pub output: String,
    pub identity: Option<String>,
}

/// The identity in a `# display: ` line of a managed block's lines.
fn identity_line<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<String> {
    lines.into_iter().find_map(|line| line.trim().strip_prefix(PRIMARY_DISPLAY.trim_end()).map(|rest| rest.trim().to_owned()))
        .filter(|identity| !identity.is_empty())
}

/// What a writer does with the identity of the managed block it rewrites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity<'a> {
    /// Keep the identity already saved, when the output stays the same
    /// (the Displays window: the daemon stamps a newly chosen primary).
    Keep,
    /// Save this one (the daemon).
    Set(Option<&'a str>),
}

impl<'a> Identity<'a> {
    fn resolve(self, output: Option<&str>, saved: Option<&'a Primary>) -> Option<&'a str> {
        match self {
            Identity::Set(identity) => identity.filter(|identity| !identity.trim().is_empty()),
            Identity::Keep => saved.filter(|saved| Some(saved.output.as_str()) == output.map(clean_output).as_deref())
                .and_then(|saved| saved.identity.as_deref()),
        }
    }
}

/// The primary output and its identity in our managed environment block.
pub fn parse_labwc_primary_environment_identity(text: &str) -> Option<Primary> {
    let output = parse_labwc_primary_environment(text)?;
    let text = upgrade(text);
    let found = ENV_PATTERN.find(&text)?;
    Some(Primary { output, identity: identity_line(fsx::splitlines(found.as_str()).iter().copied()) })
}

/// The primary output stored in our managed environment block.
pub fn parse_labwc_primary_environment(text: &str) -> Option<String> {
    let text = upgrade(text);
    let found = ENV_PATTERN.find(&text)?;
    let mut values = std::collections::HashMap::new();
    for line in fsx::splitlines(found.as_str()) {
        let Some((name, value)) = line.split_once('=') else { continue };
        let name = name.trim();
        if LABWC_PRIMARY_ENV_VARS.contains(&name) {
            values.insert(name.to_owned(), value.trim().to_owned());
        }
    }
    LABWC_PRIMARY_ENV_VARS.iter().find_map(|name| values.get(*name).filter(|v| !v.is_empty()).cloned())
}

pub fn read_labwc_primary_environment(path: &Path) -> Option<String> {
    fsx::read_text(path).ok().and_then(|text| parse_labwc_primary_environment(&text))
}

fn clean_output(output: &str) -> String {
    output.replace(['\r', '\n'], "").trim().to_owned()
}

/// The tessel-wc environment block for Wayland-aware applications.
pub fn compose_labwc_primary_environment(primary_output: Option<&str>) -> String {
    compose_labwc_primary_environment_with(primary_output, None)
}

/// [`compose_labwc_primary_environment`] with the monitor's identity.
pub fn compose_labwc_primary_environment_with(primary_output: Option<&str>, identity: Option<&str>) -> String {
    let output = clean_output(primary_output.unwrap_or(""));
    if output.is_empty() {
        return String::new();
    }
    let mut lines = vec![LABWC_PRIMARY_ENV_BEGIN.to_owned()];
    if let Some(identity) = identity.map(clean_output).filter(|identity| !identity.is_empty()) {
        lines.push(format!("{PRIMARY_DISPLAY}{identity}"));
    }
    lines.extend(LABWC_PRIMARY_ENV_VARS.iter().map(|name| format!("{name}={output}")));
    lines.push(LABWC_PRIMARY_ENV_END.to_owned());
    lines.join("\n")
}

/// Atomically add, update or remove our managed tessel-wc environment block.
pub fn write_labwc_primary_environment(path: &Path, primary_output: Option<&str>) -> WriteResult {
    write_labwc_primary_environment_with(path, primary_output, &fsx::os_replace)
}

pub fn write_labwc_primary_environment_with(path: &Path, primary_output: Option<&str>, replace: Replace) -> WriteResult {
    write_labwc_primary_environment_identity(path, primary_output, Identity::Keep, replace)
}

/// [`write_labwc_primary_environment`] with what to do with the monitor's identity.
pub fn write_labwc_primary_environment_identity(path: &Path, primary_output: Option<&str>, identity: Identity, replace: Replace) -> WriteResult {
    let (text, mode) = match read_managed(path) {
        Ok(text) => match fsx::mode_of(path) {
            Ok(mode) => (text, mode),
            Err(error) => return (false, Some(fsx::read_error(&error, path)), false),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), 0o600),
        Err(error) => return (false, Some(fsx::read_error(&error, path)), false),
    };
    let saved = parse_labwc_primary_environment_identity(&text);
    let block = compose_labwc_primary_environment_with(primary_output, identity.resolve(primary_output, saved.as_ref()));
    let updated = if ENV_PATTERN.is_match(&text) {
        let replacement = if block.is_empty() { String::new() } else { format!("{block}\n") };
        let updated = ENV_PATTERN.replacen(&text, 1, regex::NoExpand(&replacement)).into_owned();
        if block.is_empty() { ENV_PATTERN.replace_all(&updated, "").into_owned() } else { updated }
    } else if !block.is_empty() {
        let mut updated = text.clone();
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        if !updated.is_empty() && !updated.ends_with("\n\n") {
            updated.push('\n');
        }
        updated + &block + "\n"
    } else {
        text.clone()
    };
    if updated == text {
        return (true, None, false);
    }
    match fsx::atomic_write_with(path, updated.as_bytes(), mode, ".environment.", replace) {
        Ok(()) => (true, None, true),
        Err(error) => (false, Some(error), false),
    }
}

/// `(user command, persisted primary output)` of a `CALLBACK_CMD`.
pub fn split_primary_callback(command: &str) -> (String, Option<String>) {
    let (user, primary) = parse_primary_callback(command);
    (user, primary.map(|primary| primary.output))
}

/// The primary saved in the body of one managed block.
fn primary_in_block(body: &str) -> Option<Primary> {
    let lines = fsx::splitlines(body);
    let output = lines.iter().find_map(|line| line.trim().strip_prefix(PRIMARY_CALLBACK_OUTPUT).map(|rest| rest.trim().to_owned()))?;
    (!output.is_empty()).then(|| Primary { output, identity: identity_line(lines.iter().copied()) })
}

/// `(user command, persisted primary output with its identity)` of a `CALLBACK_CMD`.
pub fn parse_primary_callback(command: &str) -> (String, Option<Primary>) {
    let command = &*upgrade(command);
    let mut primary = None;
    for found in CALLBACK_PATTERN.captures_iter(command) {
        // The first `# output:` line of each block counts; the last block wins.
        if fsx::splitlines(&found["body"]).iter().any(|line| line.trim().starts_with(PRIMARY_CALLBACK_OUTPUT)) {
            primary = primary_in_block(&found["body"]);
        }
    }
    let user = CALLBACK_PATTERN.replace_all(command, "\n").trim().to_owned();
    (user, primary)
}

/// Combine a user callback with the managed XWayland primary command.
pub fn compose_primary_callback(user_command: &str, primary_output: Option<&str>) -> String {
    compose_primary_callback_with(user_command, primary_output, None)
}

/// [`compose_primary_callback`] with the identity of the monitor on the output.
pub fn compose_primary_callback_with(user_command: &str, primary_output: Option<&str>, identity: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(output) = primary_output.filter(|o| !o.is_empty()) {
        let output = clean_output(output);
        let quoted = shell_quote(&output);
        let display = identity.map(clean_output).filter(|identity| !identity.is_empty())
            .map(|identity| format!("{PRIMARY_DISPLAY}{identity}\n")).unwrap_or_default();
        parts.push(format!(
            "{PRIMARY_CALLBACK_BEGIN}\n{PRIMARY_CALLBACK_OUTPUT}{output}\n{display}if command -v xrandr >/dev/null 2>&1; then\n  xrandr --output {quoted} --primary >/dev/null 2>&1 || true\nfi\n{PRIMARY_CALLBACK_END}"));
    }
    let user = user_command.trim();
    if !user.is_empty() {
        parts.push(user.to_owned());
    }
    parts.join("\n")
}

/// Persist the selected primary whenever tessel-wc starts/restarts XWayland.
pub fn write_labwc_primary_xinitrc(path: &Path, primary_output: Option<&str>) -> WriteResult {
    write_labwc_primary_xinitrc_with(path, primary_output, &fsx::os_replace)
}

pub fn write_labwc_primary_xinitrc_with(path: &Path, primary_output: Option<&str>, replace: Replace) -> WriteResult {
    write_labwc_primary_xinitrc_identity(path, primary_output, Identity::Keep, replace)
}

/// [`write_labwc_primary_xinitrc`] with what to do with the monitor's identity.
pub fn write_labwc_primary_xinitrc_identity(path: &Path, primary_output: Option<&str>, identity: Identity, replace: Replace) -> WriteResult {
    let primary_output = primary_output.filter(|o| !o.is_empty());
    let (text, mode) = match read_managed(path) {
        Ok(text) => match fsx::mode_of(path) {
            Ok(mode) => (text, mode),
            Err(error) => return (false, Some(fsx::read_error(&error, path)), false),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if primary_output.is_none() {
                return (true, None, false);
            }
            ("#!/bin/sh\n".to_owned(), 0o700)
        }
        Err(error) => return (false, Some(fsx::read_error(&error, path)), false),
    };
    let saved = XINITRC_PATTERN.find(&text).and_then(|found| primary_in_block(found.as_str()));
    let block = compose_primary_callback_with("", primary_output, identity.resolve(primary_output, saved.as_ref()));
    let mut spans: Vec<(usize, usize)> = XINITRC_PATTERN.find_iter(&text).map(|m| (m.start(), m.end())).collect();
    // Adopt an existing standalone command too. Do not touch compound
    // commands, other XRandR settings, or examples in comments.
    let managed = spans.clone();
    for found in XRANDR_LINE.find_iter(&text) {
        if managed.iter().any(|(start, end)| *start <= found.start() && found.start() < *end) {
            continue;
        }
        let Ok(args) = shlex::split_comments(found.as_str()) else { continue };
        let tail: Vec<&str> = args.iter().skip(4).map(String::as_str).collect();
        let allowed: [&[&str]; 4] = [&[], &["&"], &[">/dev/null", "2>&1"], &[">/dev/null", "2>&1", "||", "true"]];
        if args.len() >= 4 && args[1] == "--output" && args[3] == "--primary" && allowed.contains(&tail.as_slice()) {
            spans.push((found.start(), found.end()));
        }
    }
    let updated = if !spans.is_empty() {
        spans.sort();
        let mut updated = String::new();
        let mut offset = 0;
        for (index, (start, end)) in spans.iter().enumerate() {
            updated.push_str(&text[offset.min(*start)..*start]);
            if index == 0 && !block.is_empty() {
                updated.push_str(&block);
                updated.push('\n');
            }
            offset = *end;
        }
        updated.push_str(&text[offset..]);
        updated
    } else if !block.is_empty() {
        format!("{text}{}\n{block}\n", if text.ends_with('\n') { "" } else { "\n" })
    } else {
        text.clone()
    };
    if updated == text {
        return (true, None, false);
    }
    match fsx::atomic_write_with(path, updated.as_bytes(), mode, ".xinitrc.", replace) {
        Ok(()) => (true, None, true),
        Err(error) => (false, Some(error), false),
    }
}

/// `subprocess.run(..., capture_output=True, text=True, timeout=…)`.
pub struct Run {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `Err(None)` = FileNotFoundError, `Err(Some(text))` = SubprocessError text.
pub fn run(argv: &[&str], timeout: Duration) -> Result<Run, Option<String>> {
    let mut child = match Command::new(argv[0]).args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(None),
        Err(error) => return Err(Some(tessel_core::pyerr::os_error_text(&error))),
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read = |stream: Option<std::process::ChildStdout>| std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(mut stream) = stream {
            let _ = std::io::Read::read_to_end(&mut stream, &mut text);
        }
        String::from_utf8_lossy(&text).into_owned()
    });
    let out = read(stdout);
    let err = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(mut stream) = stderr {
            let _ = std::io::Read::read_to_end(&mut stream, &mut text);
        }
        String::from_utf8_lossy(&text).into_owned()
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            // The displays daemon ignores SIGCHLD: the kernel reaped the child
            // when it exited, so its status is unknown. Callers verify by output.
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => break None,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let quoted: Vec<String> = argv.iter().map(|a| format!("'{a}'")).collect();
                return Err(Some(format!("Command '[{}]' timed out after {} seconds", quoted.join(", "), timeout.as_secs())));
            }
            Err(error) => return Err(Some(tessel_core::pyerr::os_error_text(&error))),
        }
    };
    use std::os::unix::process::ExitStatusExt;
    let code = status.map_or(0, |status| status.code().unwrap_or_else(|| -status.signal().unwrap_or(0)));
    Ok(Run { status: code, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// XRandR's primary output, or None when XWayland has none.
pub fn get_xwayland_primary_output() -> Option<String> {
    get_xwayland_primary_output_with("xrandr")
}

/// [`get_xwayland_primary_output`] with this `xrandr` program.
pub fn get_xwayland_primary_output_with(program: &str) -> Option<String> {
    let result = run(&[program, "--query", "--current"], Duration::from_secs(2)).ok()?;
    if result.status != 0 {
        return None;
    }
    fsx::splitlines(&result.stdout).iter().find_map(|line| XRANDR_PRIMARY.captures(line).map(|c| c[1].to_owned()))
}

/// Apply the selected primary output to the current XWayland session.
pub fn apply_xwayland_primary_output(primary_output: Option<&str>) -> (bool, Option<String>) {
    apply_xwayland_primary_output_with("xrandr", primary_output)
}

/// [`apply_xwayland_primary_output`] with this `xrandr` program.
pub fn apply_xwayland_primary_output_with(program: &str, primary_output: Option<&str>) -> (bool, Option<String>) {
    let current = get_xwayland_primary_output_with(program);
    let primary = primary_output.map(|o| o.replace('\n', "").trim().to_owned()).filter(|o| !o.is_empty());
    if primary == current {
        return (true, None);
    }
    let command: Vec<&str> = match (&primary, &current) {
        (Some(output), _) => vec![program, "--output", output, "--primary"],
        (None, Some(current)) => vec![program, "--output", current, "--noprimary"],
        (None, None) => return (true, None),
    };
    let result = match run(&command, Duration::from_secs(2)) {
        Ok(result) => result,
        Err(None) => return (false, Some("xrandr is not installed".into())),
        Err(Some(error)) => return (false, Some(error)),
    };
    if result.status != 0 {
        let detail = [result.stderr.trim(), result.stdout.trim()].into_iter().find(|s| !s.is_empty())
            .map(String::from).unwrap_or_else(|| format!("xrandr exited with status {}", result.status));
        return (false, Some(detail));
    }
    let actual = get_xwayland_primary_output_with(program);
    if actual != primary {
        return (false, Some(tr!("XRandR reports {value1} after applying {value2}",
            value1 = actual.unwrap_or_else(|| "no primary output".into()),
            value2 = primary.unwrap_or_else(|| "no primary output".into()))));
    }
    (true, None)
}

// ------------------------------------------------- following the monitor

/// Where the saved primary's monitor is now (issue #109): `(connector,
/// identity to save)`, or `None` while it is not connected.
///
/// - Saved with an identity: the screen with that identity, wherever it is.
///   Two connected screens with the same identity (identical monitors
///   without serials): the one on the saved connector, if it is one of them.
///   Nobody else takes it over while the monitor is away, even on its old
///   connector.
/// - Saved without one (written before tessel-displays recorded it): the
///   screen on the saved connector, whose identity is saved from then on
///   (when no other connected screen shares it).
pub fn locate(saved: &Primary, screens: &[tessel_core::display_identity::Screen]) -> Option<(String, Option<String>)> {
    use tessel_core::display_identity::unique_identity;
    match saved.identity.as_deref().filter(|identity| !identity.trim().is_empty()) {
        Some(identity) => {
            let matching: Vec<_> = screens.iter().filter(|screen| screen.identity == Some(identity)).collect();
            let screen = match matching.as_slice() {
                [only] => Some(*only),
                [] => None,
                twins => twins.iter().copied().find(|screen| screen.connector == saved.output),
            }?;
            Some((screen.connector.to_owned(), Some(identity.to_owned())))
        }
        None => {
            let screen = screens.iter().find(|screen| screen.connector == saved.output)?;
            Some((screen.connector.to_owned(), unique_identity(screen, screens).map(str::to_owned)))
        }
    }
}

/// How long XWayland gets to show a new output in RandR before the next try.
pub const XWAYLAND_RETRY_DELAY: Duration = Duration::from_millis(500);
/// Tries in all: about five seconds.
pub const XWAYLAND_ATTEMPTS: u32 = 10;

/// What one try at making XWayland's primary output right came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// XRandR reports the output as primary.
    Done,
    /// Not yet (XWayland may not know the output yet): try again after [`XWAYLAND_RETRY_DELAY`].
    Retry(String),
    /// Still not after [`XWAYLAND_ATTEMPTS`] tries.
    GaveUp(String),
}

/// Makes `output` XWayland's primary output, verified by `xrandr --query`,
/// over several tries while XWayland catches up with a monitor that was just
/// plugged in (its RandR output appears some time after the Wayland output).
#[derive(Clone, Debug)]
pub struct XwaylandPrimary {
    pub output: String,
    pub tries: u32,
}

impl XwaylandPrimary {
    pub fn new(output: &str) -> Self {
        Self { output: output.to_owned(), tries: 0 }
    }

    /// One try with this `xrandr` program.
    pub fn attempt(&mut self, program: &str) -> Attempt {
        self.tries += 1;
        match apply_xwayland_primary_output_with(program, Some(&self.output)) {
            (true, _) => Attempt::Done,
            (false, error) => {
                let error = error.unwrap_or_default();
                let missing = error == "xrandr is not installed";
                if missing || self.tries >= XWAYLAND_ATTEMPTS { Attempt::GaveUp(error) } else { Attempt::Retry(error) }
            }
        }
    }
}
