//! `tessel-configure-session`: the generic tessel-wc session (keybindings, menu, autostart,
//! environment). Every rewrite keeps the user's bytes outside the managed parts. Units,
//! `tessel-action` and the failure notifier are installed by `tools/install.py` from `data/`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::{Captures, Regex};

use crate::cli::{Parsed, Parser};
use crate::fsops::{self, Snapshot};
use crate::pystr::{casefold, html_escape, html_unescape, py_strip, split_whitespace, splitlines};
use crate::xdg::{ENV_BEGIN, ENV_BLOCK, ENV_END, START_BEGIN, START_BLOCK, START_END};
use crate::xml;

pub use tessel_core::session_keys::{ACTION, BLOCK_BEGIN, BLOCK_END, CUSTOM_BEGIN, CUSTOM_END, LOCK};
/// The autostart's tiling command (the shell expands `$HOME`).
const TILING: &str = if tessel_core::paths::PACKAGED { "/usr/bin/tessel-tiling" } else { "\"$HOME/.local/bin/tessel-tiling\"" };
pub const TESSEL_TILING_BEGIN: &str = "<!-- Tessel Tiling keyboard begin -->";
pub const TESSEL_TILING_END: &str = "<!-- Tessel Tiling keyboard end -->";
/// Global Settings' block of changed tessel-wc default shortcuts (issue #53),
/// right after `<default/>`: an empty keybind turns a default key off, and a
/// row with a `tesselDefault` attribute is a default moved to another key.
/// The same text as `labwc_settings::TESSEL_DEFAULTS_BEGIN`/`_END` (a test there checks).
pub const CHANGED_DEFAULTS_BEGIN: &str = "<!-- Tessel changed defaults begin -->";
pub const CHANGED_DEFAULTS_END: &str = "<!-- Tessel changed defaults end -->";
/// The autostart's tessel-session command (the shell expands `$HOME`).
const SESSION_PROGRAM: &str = if tessel_core::paths::PACKAGED { "/usr/bin/tessel-session" } else { "\"$HOME/.local/bin/tessel-session\"" };
/// The unit that runs `tessel-session --session-apps` (issue #50); the shutdown script stops it first.
pub const SESSION_APPS_UNIT: &str = "tessel-session-apps.service";
pub const LOCAL_AUTOSTART: &str = "autostart.local";
/// tessel-wc's session target (components/wc/data): BindsTo graphical-session.target,
/// Wants and After graphical-session-pre.target (systemd.special(7)).
pub const SESSION_TARGET: &str = "tessel-wc-session.target";
/// The transient unit that holds graphical-session.target without [`SESSION_TARGET`].
pub const SESSION_ANCHOR: &str = "tessel-wc-graphical-session-anchor.service";
pub const LOCAL_ENVIRONMENT: &str = "environment.d/90-local.env";

pub type Error = String;
pub type FileEntry = (PathBuf, Vec<u8>, u32);

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

regex!(COMMENT, r"(?s)<!--.*?-->");
regex!(KEYBIND, r"(?s)<keybind\b[^>]*?(?:/>|>.*?</keybind\s*>)");
regex!(KEYBOARD_ANY, r"(?s)<keyboard\b[^>]*?(?:/>|>.*?</keyboard\s*>)");
regex!(KEYBOARD, r"(?s)<keyboard\b[^>]*?>.*?</keyboard\s*>");
regex!(DEFAULT, r"<default\s*/>");
regex!(ATTRIBUTE, r#"\s+([^\s=/>]+)\s*=\s*("[^"]*"|'[^']*')"#);
// tessel-wc matches element and attribute names without regard to case.
regex!(NUMLOCK_ELEMENT, r"(?i)<numlock[\s/>]");
regex!(NUMLOCK_ATTRIBUTE, r"(?i)\snumlock\s*=");
regex!(TOUCHPAD, r"(?i)<touchpad[\s/>]");
regex!(COMMAND_DQ, r#"(\bcommand\s*=\s*")([^"]*)(")"#);
regex!(COMMAND_SQ, r"(\bcommand\s*=\s*')([^']*)(')");
regex!(COMMAND_ELEMENT, r"(?s)(<command\s*>)(.*?)(</command\s*>)");
regex!(PROMPT, r"(?s)(<promptCommand\s*>)(.*?)(</promptCommand\s*>)");
regex!(ERROR_COMMAND, r"(?s)(<errorCommand\s*>)(.*?)(</errorCommand\s*>)");
regex!(THEME, r"(?s)<theme\b[^>]*?(?:/>|>.*?</theme\s*>)");
regex!(STATE_OPEN, r"<(active|inactive)\b[^>]*>");
regex!(ACTIVE_CLOSE, r"</active\s*>");
regex!(INACTIVE_CLOSE, r"</inactive\s*>");
regex!(RADIUS, r"<cornerRadius\b[^>]*>[^<]*</cornerRadius\s*>");
regex!(FONT, r#"(?s)<font\s+place="(ActiveWindow|InactiveWindow)"\s*>.*?</font\s*>"#);
// The Alt+left-drag mousebinds the rc.xml template had before Super became the
// only default window drag modifier (games use Alt+click), exactly as shipped.
regex!(TEMPLATE_ALT_DRAG, concat!(
    r#"<!-- Move any window, including fullscreen windows, with Alt\+left-drag\. -->\s*<context name="Frame">\s*"#,
    r#"<mousebind button="A-Left" action="Press">\s*<action name="Focus"/>\s*<action name="Raise"/>\s*</mousebind>\s*"#,
    r#"<mousebind button="A-Left" action="Drag">\s*<action name="Move"/>\s*</mousebind>\s*</context>"#));
regex!(QUOTED, r#"'[^']*'|"(?:[^"\\]|\\.)*""#);
regex!(SHELL_COMMENT, r"(?:^|\s)#.*");
regex!(SERVICE, r"\Asystemctl --user (?:start|restart) ([\w@.:-]+\.service)(?: .*)?\z");
regex!(NAME, r"\A[A-Za-z_][A-Za-z0-9_]*\z");
regex!(TEMPLATE_DESKTOP, r"(?m)^XDG_CURRENT_DESKTOP=.*\n");

fn execute(command: &str) -> String {
    format!("<action name=\"Execute\" command=\"{}\"/>", html_escape(command, true))
}

/// (key, action XML) pairs of `tessel_core::session_keys::keybindings()`, in block order.
pub fn keybindings() -> Vec<(String, String)> {
    tessel_core::session_keys::keybindings().into_iter().map(|(key, name, attribute, value)| {
        let action = if name == "Execute" && attribute == "command" {
            execute(&value)
        } else {
            format!("<action name=\"{name}\" {attribute}=\"{}\"/>", html_escape(&value, true))
        };
        (key, action)
    }).collect()
}

/// Existing bindings for these commands are earlier suite versions which the
/// block replaces; any other binding of a block key is the user's own.
pub const SUITE_COMMANDS: [&str; 14] = [
    "tessel-shell-lock", "tessel-wc-terminal", "tessel-action", "tessel-settings", "playerctl",
    // the desktop suite's names before Tessel
    "/audio_manager.py", "/brightness_manager.py", "/session_manager.py", "/power_manager.py",
    "wayshell-lock", "desktop-suite-action", "/global-settings", "global-settings ", "global-settings\"",
];

/// Block markers written before Tessel: (old, new). `edit_rc` takes over the old block.
pub const LEGACY_MARKERS: [(&str, &str); 4] = [
    ("<!-- Desktop suite keybindings begin", BLOCK_BEGIN),
    ("<!-- Desktop suite keybindings end -->", BLOCK_END),
    ("<!-- Waytile keyboard begin -->", TESSEL_TILING_BEGIN),
    ("<!-- Waytile keyboard end -->", TESSEL_TILING_END),
];
pub const TERMINALS: [&str; 14] = [
    "ghostty", "tessel-wc-terminal", "x-terminal-emulator", "xdg-terminal-exec", "ptyxis", "kgx",
    "gnome-terminal", "konsole", "foot", "alacritty", "kitty", "wezterm", "xterm", "$TERMINAL",
];

/// Comments blanked with spaces of the same length, so offsets stay valid.
pub fn mask_comments(text: &str) -> String {
    COMMENT.replace_all(text, |caps: &Captures| " ".repeat(caps[0].len())).into_owned()
}

fn span(text: &str, begin: &str, end: &str) -> Result<Option<(usize, usize)>, Error> {
    let (begins, ends) = (text.matches(begin).count(), text.matches(end).count());
    if begins != ends || begins > 1 {
        return Err(format!("Repair the markers of the tessel-wc keybinding block: {begin}"));
    }
    let Some(start) = text.find(begin) else { return Ok(None) };
    let finish = text.find(end).unwrap();
    if finish < start {
        return Err(format!("Reversed tessel-wc keybinding block: {begin}"));
    }
    Ok(Some((start, finish + end.len())))
}

struct Keybind {
    start: usize,
    end: usize,
    key: String,
    fragment: String,
}

/// Keybinds in `text[start..finish]`, skipping comments; each one parsed like `ET.fromstring`.
fn keybinds(text: &str, start: usize, finish: usize) -> Result<Vec<Keybind>, Error> {
    let masked = mask_comments(text);
    let mut result = Vec::new();
    for found in KEYBIND.find_iter(&masked[start..finish]) {
        let fragment = &text[start + found.start()..start + found.end()];
        let document = xml::parse(fragment)?;
        let key = py_strip(xml::get(document.root_element(), "key").unwrap_or("")).to_owned();
        result.push(Keybind { start: start + found.start(), end: start + found.end(), key, fragment: fragment.to_owned() });
    }
    Ok(result)
}

fn is_suite_binding(fragment: &str, home: &Path) -> Result<bool, Error> {
    let document = xml::parse(fragment)?;
    let actions: Vec<_> = xml::findall(document.root_element(), "action").collect();
    if actions.is_empty() {
        return Ok(false);
    }
    let home_prefix = format!("{}/", home.display());
    for action in actions {
        let name = casefold(xml::get(action, "name").unwrap_or(""));
        if name == "gotodesktop" || name == "sendtodesktop" {
            continue;
        }
        let command = match xml::get(action, "command") {
            Some(command) if !command.is_empty() => command.to_owned(),
            _ => xml::findtext(action, "command").unwrap_or_default(),
        };
        let command = command.replace(&home_prefix, "~/");
        if name != "execute" || !SUITE_COMMANDS.iter().any(|marker| command.contains(marker)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The attributes of a keybind's start tag other than `key`, as written, each
/// with a leading space ("" for none): `onRelease`, `overrideInhibition`,
/// `allowWhenLocked` and anything else a newer tessel-wc reads stay on a row.
fn other_attributes(fragment: &str) -> String {
    let mut at = fragment.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(fragment.len());
    let mut kept = String::new();
    while let Some(found) = ATTRIBUTE.captures_at(fragment, at).filter(|c| c.get(0).unwrap().start() == at) {
        let whole = found.get(0).unwrap();
        if &found[1] != "key" {
            kept.push_str(&format!(" {}={}", &found[1], &found[2]));
        }
        at = whole.end();
    }
    kept
}

/// Widen a removed element to its whole line when nothing else shares it.
fn line_span(text: &str, mut start: usize, mut finish: usize) -> (usize, usize) {
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    if py_strip(&text[line_start..start]).is_empty() {
        start = line_start;
        if let Some(offset) = text[finish..].find('\n') {
            let newline = finish + offset;
            if py_strip(&text[finish..newline]).is_empty() {
                finish = newline + 1;
            }
        }
    }
    (start, finish)
}

fn home_prefix(home: &Path) -> String {
    let home = home.display().to_string();
    format!("{}/", home.trim_end_matches('/'))
}

/// Replace the home directory in Execute commands with "~", which tessel-wc expands.
pub fn portable_commands(text: &str, home: &Path) -> String {
    let prefix = home_prefix(home);
    let escaped = html_escape(&prefix, true);
    let attribute = |caps: &Captures| format!("{}{}{}", &caps[1], caps[2].replace(&escaped, "~/").replace(&prefix, "~/"), &caps[3]);
    let text = COMMAND_DQ.replace_all(text, attribute);
    let text = COMMAND_SQ.replace_all(&text, attribute);
    COMMAND_ELEMENT.replace_all(&text, attribute).into_owned()
}

/// promptCommand runs through sh; errorCommand runs without a shell.
pub fn portable_prompts(text: &str, home: &Path) -> String {
    let prefix = home_prefix(home);
    let text = PROMPT.replace_all(text, |caps: &Captures| {
        let content = html_unescape(&caps[2]);
        if !content.contains(&prefix) {
            return caps[0].to_owned();
        }
        format!("{}{}{}", &caps[1], html_escape(&content.replace(&prefix, "\"$HOME\"/"), false), &caps[3])
    });
    ERROR_COMMAND
        .replace_all(&text, |caps: &Captures| {
            let unescaped = html_unescape(&caps[2]);
            let content = py_strip(&unescaped);
            if !content.contains(&prefix) {
                return caps[0].to_owned();
            }
            let wrapped = format!(
                "sh -c {}",
                tessel_core::shell::shell_quote(&format!("exec {}", content.replace(&prefix, "\"$HOME\"/")))
            );
            format!("{}{}{}", &caps[1], html_escape(&wrapped, false), &caps[3])
        })
        .into_owned()
}

type Canonical = (String, Vec<(String, String)>, String);

fn canonical_node(node: xml::Node) -> Canonical {
    (xml::tag(node), xml::sorted_attributes(node), py_strip(&xml::text(node).unwrap_or_default()).to_owned())
}

/// `_canonical(action)` of an action string.
fn canonical(action: &str) -> Result<Canonical, Error> {
    let document = xml::parse(action)?;
    Ok(canonical_node(document.root_element()))
}

/// `_canonical("".join(ET.tostring(child).strip() for child in keybind))`.
fn canonical_children(fragment: &str) -> Result<Canonical, Error> {
    let document = xml::parse(fragment)?;
    let children: Vec<_> = xml::elements(document.root_element()).collect();
    match children.as_slice() {
        [] => Err("no element found: line 1, column 0".into()),
        [child] => {
            if !py_strip(&xml::tail(*child).unwrap_or_default()).is_empty() {
                return Err("junk after document element: line 1".into());
            }
            Ok(canonical_node(*child))
        }
        _ => Err("junk after document element: line 1".into()),
    }
}

fn rindex(text: &str, needle: &str, start: usize, end: usize) -> Result<usize, Error> {
    text[start..end].rfind(needle).map(|index| start + index).ok_or_else(|| "substring not found".to_owned())
}

fn index_from(text: &str, needle: &str, start: usize) -> Result<usize, Error> {
    text[start..].find(needle).map(|index| start + index).ok_or_else(|| "substring not found".to_owned())
}

fn apply_edits(mut text: String, mut edits: Vec<(usize, usize, String)>) -> String {
    edits.sort();
    for (start, finish, replacement) in edits.into_iter().rev() {
        text.replace_range(start..finish, &replacement);
    }
    text
}

/// Drop the Alt+left-drag context older rc.xml templates shipped, so Alt+click
/// reaches applications. Only the unchanged template text goes, and only while
/// Global Settings' window drag block is absent: with a block, the user chose
/// a mode there (and "alt" or "both" binds Alt itself). Everything else stays
/// byte for byte.
pub fn drop_template_alt_drag(text: &str) -> String {
    if text.contains(tessel_core::session_keys::WINDOW_DRAG_BEGIN) {
        return text.to_owned();
    }
    let found: Vec<_> = TEMPLATE_ALT_DRAG.find_iter(text).collect();
    let [found] = found.as_slice() else { return text.to_owned() };
    // Not when the context sits inside a comment of the user's.
    if !mask_comments(text)[found.range()].contains("<context name=\"Frame\">") {
        return text.to_owned();
    }
    let (start, finish) = line_span(text, found.start(), found.end());
    let mut result = text.to_owned();
    result.replace_range(start..finish, "");
    result
}

/// Return (rc.xml text, skipped keys) with the suite block current and portable commands.
pub fn edit_rc(text: &str, home: &Path) -> Result<(String, Vec<String>), Error> {
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err("tessel-wc XML document types and entities are not supported.".into());
    }
    {
        let document = xml::parse(text)?;
        if xml::tag(document.root_element()) != "labwc_config" {
            return Err("Expected a labwc_config document.".into());
        }
    }
    let mut text = drop_template_alt_drag(text);
    for (old, new) in LEGACY_MARKERS {
        text = text.replace(old, new);
    }
    let masked = mask_comments(&text);
    let sections: Vec<_> = KEYBOARD_ANY.find_iter(&masked).map(|m| (m.start(), m.end())).collect();
    if sections.len() > 1 {
        return Err("Multiple tessel-wc keyboard sections are not supported.".into());
    }
    if sections.is_empty() {
        let end = rindex(&text, "</labwc_config>", 0, text.len())?;
        text.insert_str(end, "  <keyboard>\n    <default/>\n  </keyboard>\n");
    } else if masked[sections[0].0..sections[0].1].ends_with("/>") {
        text.replace_range(sections[0].0..sections[0].1, "<keyboard>\n    <default/>\n  </keyboard>");
    }
    let masked = mask_comments(&text);
    let section = KEYBOARD.find(&masked).ok_or("'NoneType' object has no attribute 'start'")?;
    let open_end = index_from(&masked, ">", section.start())? + 1;
    let close = rindex(&masked, "</keyboard", section.start(), section.end())?;
    let block = span(&text, BLOCK_BEGIN, BLOCK_END)?;
    let tiling = span(&text, TESSEL_TILING_BEGIN, TESSEL_TILING_END)?;
    let added = span(&text, CUSTOM_BEGIN, CUSTOM_END)?;
    let defaults = span(&text, CHANGED_DEFAULTS_BEGIN, CHANGED_DEFAULTS_END)?;
    for span in [block, tiling, added, defaults].into_iter().flatten() {
        if !(open_end <= span.0 && span.1 <= close) {
            return Err("A managed keybinding block is outside the keyboard section.".into());
        }
    }
    let after_default = DEFAULT.find_iter(&masked[open_end..close]).last().map_or(open_end, |m| open_end + m.end());
    // A new suite block goes after Global Settings' changed defaults, which
    // must stay first: their empty keybinds turn off tessel-wc defaults only.
    let insertion = defaults.map_or(after_default, |(_, finish)| finish.max(after_default));

    // Keep keys rebound in Global Settings, and attributes such as
    // overrideInhibition: match block rows by their action.
    let mut previous: HashMap<Canonical, VecDeque<(String, String)>> = HashMap::new();
    if let Some((start, finish)) = block {
        for keybind in keybinds(&text, start, finish)? {
            let attributes = other_attributes(&keybind.fragment);
            previous.entry(canonical_children(&keybind.fragment)?).or_default().push_back((keybind.key, attributes));
        }
    }
    let mut rows = Vec::new();
    for (key, action) in keybindings() {
        let (key, attributes) = previous.get_mut(&canonical(&action)?).and_then(VecDeque::pop_front).unwrap_or((key, String::new()));
        rows.push((key, attributes, action));
    }

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut custom: HashSet<String> = HashSet::new();
    let row_keys: HashSet<String> = rows.iter().map(|(key, _, _)| casefold(key)).collect();
    for keybind in keybinds(&text, open_end, close)? {
        // Shortcuts added in Global Settings are the user's own: never
        // removed, and the suite row on their key is left out. So are
        // tessel-wc defaults moved to another key there; the empty keybinds
        // of that block only turn tessel-wc defaults off.
        let moved = defaults.is_some_and(|(a, b)| a <= keybind.start && keybind.start < b);
        if moved || added.is_some_and(|(a, b)| a <= keybind.start && keybind.start < b) {
            let empty = moved && xml::elements(xml::parse(&keybind.fragment)?.root_element()).next().is_none();
            if !empty && row_keys.contains(&casefold(&keybind.key)) {
                custom.insert(casefold(&keybind.key));
            }
            continue;
        }
        let inside = [block, tiling].into_iter().flatten().any(|(a, b)| a <= keybind.start && keybind.start < b);
        if inside || keybind.start < insertion {
            continue;
        }
        if row_keys.contains(&casefold(&keybind.key)) {
            if is_suite_binding(&keybind.fragment, home)? {
                let (start, finish) = line_span(&text, keybind.start, keybind.end);
                edits.push((start, finish, String::new()));
            } else {
                custom.insert(casefold(&keybind.key));
            }
        }
    }
    let skipped: Vec<String> = rows.iter().filter(|(key, _, _)| custom.contains(&casefold(key))).map(|(key, _, _)| key.clone()).collect();
    let mut lines = vec![
        format!("{BLOCK_BEGIN}: generated by tessel-configure-session."),
        "     Keys changed in Global Settings are kept on reinstall. -->".to_owned(),
    ];
    for (key, attributes, action) in &rows {
        if !custom.contains(&casefold(key)) {
            lines.push(format!("<keybind key=\"{}\"{attributes}>{action}</keybind>", html_escape(key, true)));
        }
    }
    lines.push(BLOCK_END.to_owned());
    let content = lines.join("\n    ");
    match block {
        Some((start, finish)) => edits.push((start, finish, content)),
        None => edits.push((insertion, insertion, format!("\n    {content}"))),
    }
    let text = ensure_gestures(&ensure_numlock(&apply_edits(text, edits))?)?;
    let text = edit_theme(&portable_prompts(&portable_commands(&text, home), home))?;
    xml::parse(&text)?;
    Ok((text, skipped))
}

/// Num Lock on at sign-in for a keyboard section that does not say: an existing
/// `<numlock>` (on or off, set in Global Settings) is never changed.
pub fn ensure_numlock(text: &str) -> Result<String, Error> {
    let masked = mask_comments(text);
    let Some(section) = KEYBOARD.find(&masked) else { return Ok(text.to_owned()) };
    let open_end = index_from(&masked, ">", section.start())? + 1;
    let close = rindex(&masked, "</keyboard", section.start(), section.end())?;
    if NUMLOCK_ELEMENT.is_match(&masked[open_end..close]) || NUMLOCK_ATTRIBUTE.is_match(&masked[section.start()..open_end]) {
        return Ok(text.to_owned());
    }
    let insertion = DEFAULT.find_iter(&masked[open_end..close]).last().map_or(open_end, |m| open_end + m.end());
    let mut text = text.to_owned();
    text.insert_str(insertion, "\n    <numlock>on</numlock>");
    Ok(text)
}

/// Tessel's touchpad gestures for an rc.xml without a `<touchpad>` section. Any
/// section, also an empty `<touchpad/>` (Global Settings writes that when every
/// gesture is set to Do nothing), is the user's and is never changed.
pub fn ensure_gestures(text: &str) -> Result<String, Error> {
    let masked = mask_comments(text);
    if TOUCHPAD.is_match(&masked) {
        return Ok(text.to_owned());
    }
    let end = rindex(&masked, "</labwc_config", 0, masked.len())?;
    let mut lines = vec!["<touchpad>".to_owned()];
    for (kind, fingers, direction, id) in tessel_core::session_keys::default_gestures() {
        lines.push(format!("  {}", tessel_core::session_keys::gesture_xml(kind, fingers, direction, id).ok_or("unknown gesture action")?));
    }
    lines.push("</touchpad>".to_owned());
    let mut text = text.to_owned();
    text.insert_str(end, &format!("  {}\n", lines.join("\n  ")));
    Ok(text)
}

/// `tessel_core::look::CORNER_RADIUS`, as rc.xml has it (a test keeps them the same).
pub const CORNER_RADIUS: &str = "8";
// Both title fonts match GTK header bar titles (weight 600).
const TITLE_FONT: [(&str, &str); 3] = [("name", "Sans"), ("size", "10"), ("weight", "SemiBold")];
// tessel-wc ignores Openbox-style <active>/<inactive><titlebar color=…/> blocks;
// title bar colors come from the theme's themerc (tessel-dock/labwc_titlebar_theme.py).
const IGNORED_STATE_CHILDREN: [&str; 2] = ["titlebar", "border"];

/// (text, masked, open_end, close) for the one <theme> section, adding it if missing.
fn theme_section(text: &str) -> Result<(String, String, usize, usize), Error> {
    let mut text = text.to_owned();
    let masked = mask_comments(&text);
    match THEME.find(&masked) {
        Some(found) if found.as_str().ends_with("/>") => {
            text.replace_range(found.start()..found.end(), "<theme>\n  </theme>");
        }
        Some(_) => {}
        None => {
            let end = rindex(&text, "</labwc_config>", 0, text.len())?;
            text.insert_str(end, "  <theme>\n  </theme>\n");
        }
    }
    let masked = mask_comments(&text);
    let found = THEME.find(&masked).ok_or("'NoneType' object has no attribute 'start'")?;
    let open_end = index_from(&masked, ">", found.start())? + 1;
    let close = rindex(&masked, "</theme", found.start(), found.end())?;
    Ok((text, masked, open_end, close))
}

fn font_block(place: &str, font: &[(String, String)], indent: &str) -> String {
    let inner = format!("{indent}  ");
    let mut out = format!("<font place=\"{place}\">\n");
    for key in ["name", "size", "slant", "weight"] {
        let Some((_, value)) = font.iter().find(|(k, _)| k == key) else { continue };
        out.push_str(&format!("{inner}<{key}>{}</{key}>\n", html_escape(value, false)));
    }
    out.push_str(&format!("{indent}</font>"));
    out
}

/// `re.finditer(r"<(active|inactive)\b[^>]*>.*?</\1\s*>", text, re.S)` (regex has no backreferences).
fn state_blocks(text: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut position = 0;
    while position <= text.len() {
        let Some(caps) = STATE_OPEN.captures_at(text, position) else { break };
        let open = caps.get(0).unwrap();
        let closing = if &caps[1] == "active" { &*ACTIVE_CLOSE } else { &*INACTIVE_CLOSE };
        match closing.find_at(text, open.end()) {
            Some(close) => {
                found.push((open.start(), close.end()));
                position = close.end();
            }
            None => {
                position = open.start() + text[open.start()..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    found
}

/// Matching active/inactive title fonts, the desktop's corner radius, no dead Openbox title colors.
pub fn edit_theme(text: &str) -> Result<String, Error> {
    let (text, masked, open_end, close) = theme_section(text)?;
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (start, finish) in state_blocks(&masked[open_end..close]) {
        let (start, finish) = (open_end + start, open_end + finish);
        let document = xml::parse(&text[start..finish])?;
        if xml::elements(document.root_element()).all(|child| IGNORED_STATE_CHILDREN.contains(&xml::tag(child).as_str())) {
            let (start, finish) = line_span(&text, start, finish);
            edits.push((start, finish, String::new()));
        }
    }
    match RADIUS.find(&masked[open_end..close]) {
        Some(radius) => edits.push((open_end + radius.start(), open_end + radius.end(), format!("<cornerRadius>{CORNER_RADIUS}</cornerRadius>"))),
        None => edits.push((open_end, open_end, format!("\n    <cornerRadius>{CORNER_RADIUS}</cornerRadius>"))),
    }
    let mut active = None;
    let mut inactive = None;
    for caps in FONT.captures_iter(&masked) {
        let whole = caps.get(0).unwrap();
        if &caps[1] == "ActiveWindow" {
            active = Some((whole.start(), whole.end()));
        } else {
            inactive = Some((whole.start(), whole.end()));
        }
    }
    let mut font: Vec<(String, String)> = TITLE_FONT.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut indent = "    ".to_owned();
    if let Some((start, finish)) = active {
        let document = xml::parse(&text[start..finish])?;
        // Global Settings writes <slant> with the title font it saves; that
        // font's weight and slant are the user's choice and are kept.
        let slant = xml::findtext(document.root_element(), "slant").unwrap_or_default();
        let chosen = !py_strip(&slant).is_empty();
        for key in if chosen { &["name", "size", "weight"][..] } else { &["name", "size"][..] } {
            let value = xml::findtext(document.root_element(), key).unwrap_or_default();
            if !py_strip(&value).is_empty() {
                font.iter_mut().find(|(k, _)| k == key).unwrap().1 = py_strip(&value).to_owned();
            }
        }
        if chosen {
            font.insert(2, ("slant".to_owned(), py_strip(&slant).to_owned()));
        }
        let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
        let leading = &text[line_start..start];
        if py_strip(leading).is_empty() {
            indent = leading.to_owned();
        }
    }
    let pair = format!("{}\n{indent}{}", font_block("ActiveWindow", &font, &indent), font_block("InactiveWindow", &font, &indent));
    if let Some((start, finish)) = inactive {
        let (start, finish) = line_span(&text, start, finish);
        edits.push((start, finish, String::new()));
    }
    match active {
        Some((start, finish)) => edits.push((start, finish, pair)),
        None => edits.push((close, close, format!("  {pair}\n  "))),
    }
    Ok(apply_edits(text, edits))
}

/// Open the configured terminal from the desktop menu and use portable commands.
pub fn edit_menu(text: &str, home: &Path) -> Result<String, Error> {
    xml::parse(text)?;
    let terminal = html_escape(&format!("{ACTION} terminal"), true);
    let text = COMMAND_DQ.replace_all(text, |caps: &Captures| {
        if TERMINALS.contains(&py_strip(&html_unescape(&caps[2]))) {
            format!("{}{terminal}{}", &caps[1], &caps[3])
        } else {
            caps[0].to_owned()
        }
    });
    let text = portable_commands(&text, home);
    xml::parse(&text)?;
    Ok(text)
}

// ---- autostart ----------------------------------------------------------------

pub static AUTOSTART_TEMPLATE: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"# Tessel autostart for tessel-wc, generated by tessel-configure-session.
# Add personal startup commands to ~/.config/tessel-wc/autostart.local instead;
# it runs at the end of this script and is never overwritten by the installers.

# Import /etc/profile(.d) settings and the user's ~/.profile. As sh, bash ends
# the whole script when a profile sources a file that is gone (an old
# `. "$HOME/.cargo/env"`), and nothing of the desktop would start. `command .`
# only reports a broken line, and the rest of the session starts.
tessel_source_profile() {{
    [ -f "$1" ] || return 0
    command . "$1" || echo "tessel: $1 ended with status $?; the session goes on" >&2
    set +eu
}}
tessel_source_profile /etc/profile
tessel_source_profile "$HOME/.profile"

{ENV_BLOCK}

# Move settings from before Tessel into ~/.config/tessel (once; a no-op afterwards).
for tessel_lib in "$HOME/.local/lib/tessel" /usr/local/lib/tessel /usr/lib/tessel; do
    if [ -x "$tessel_lib/tessel-migrate" ]; then
        "$tessel_lib/tessel-migrate"
        break
    fi
done

# When the compositor ended without a clean sign-out (it crashed or was
# killed), this desktop's services kept restarting with nothing to connect
# to until systemd marked them failed. That mark would stop them starting
# below, leaving a screen with only a pointer.
systemctl --user reset-failed 'tessel-*.service' >/dev/null 2>&1

# Keep systemd's graphical session active for desktop portals. As
# systemd.special(7) describes: tessel-wc-session.target first starts
# graphical-session-pre.target (services that prepare the session, such as
# xdg-user-dirs.service and SSH agents) and then, bound to it,
# graphical-session.target, which the portals and session services need. The
# environment above is imported first; the shutdown script stops them again.
# Without the target (a tessel-wc built without systemd), a transient unit
# does the same.
if systemctl --user cat {SESSION_TARGET} >/dev/null 2>&1; then
    timeout 60 systemctl --user start {SESSION_TARGET} >/dev/null 2>&1
else
    timeout 60 systemd-run --user --quiet --collect \
      --unit={SESSION_ANCHOR} \
      --property=Type=oneshot \
      --property=RemainAfterExit=yes \
      --property=Wants=graphical-session-pre.target \
      --property=After=graphical-session-pre.target \
      --property=Requires=graphical-session.target \
      --property=Before=graphical-session.target \
      --property=PartOf=graphical-session.target \
      /usr/bin/true >/dev/null 2>&1
fi

# Saved passwords (org.freedesktop.secrets). Tessel's keyring is started here,
# before anything can ask for a password, so that it serves this session when
# gnome-keyring is installed as well: whichever starts first keeps the name,
# and the other steps aside. A gnome-keyring service another session left
# running is stopped first; it serves again in the next GNOME session.
if systemctl --user cat tessel-keyring.service >/dev/null 2>&1; then
    if ! systemctl --user --quiet is-active tessel-keyring.service; then
        systemctl --user stop gnome-keyring-daemon.service >/dev/null 2>&1
    fi
    timeout 10 systemctl --user start tessel-keyring.service >/dev/null 2>&1
fi

# A portal that was already running chose its backends for the desktop it was
# started in: another desktop's session, or none when an app started it before
# the environment above was imported. It then has no screen capture here.
# Nothing can be sharing this session's screen yet, so restart it.
for portal_unit in xdg-desktop-portal.service xdg-desktop-portal-tessel.service; do
    portal_pid=$(systemctl --user show --property=MainPID --value "$portal_unit" 2>/dev/null)
    case "$portal_pid" in ''|0) continue ;; esac
    for portal_variable in "XDG_CURRENT_DESKTOP=$XDG_CURRENT_DESKTOP" "WAYLAND_DISPLAY=$WAYLAND_DISPLAY"; do
        if ! tr '\0' '\n' < "/proc/$portal_pid/environ" 2>/dev/null | grep -qxF "$portal_variable"; then
            systemctl --user stop "$portal_unit" >/dev/null 2>&1
            break
        fi
    done
done

# Required for PipeWire screen/window capture (OBS, browsers, and similar).
systemctl --user start \
  xdg-desktop-portal-tessel.service \
  xdg-desktop-portal.service >/dev/null 2>&1

# Configure monitors
systemctl --user start tessel-displays.service >/dev/null 2>&1 &

# Network and Bluetooth managers
systemctl --user start tessel-network.service >/dev/null 2>&1 &

# Desktop notifications (org.freedesktop.Notifications)
systemctl --user start tessel-notifications.service >/dev/null 2>&1 &

# Power settings owns screen locking, display-off and automatic sleep timers.
systemctl --user start tessel-power.service >/dev/null 2>&1 &
systemctl --user start tessel-battery.service >/dev/null 2>&1 &
systemctl --user start tessel-brightness.service >/dev/null 2>&1 &

# Desktop shell
systemctl --user start tessel-shell.service >/dev/null 2>&1 &

# Authentication agent
systemctl --user restart tessel-auth.service >/dev/null 2>&1 &

# Audio manager
systemctl --user start tessel-audio-loopbacks.service >/dev/null 2>&1 &

# Manual session idle inhibitor
systemctl --user start tessel-keep-awake.service >/dev/null 2>&1 &

{START_BLOCK}

# Reopen the apps that were open when the last session ended, if Global
# Settings → Startup Apps says so, and keep the list of open apps for the next
# sign-in (tessel-session --session-apps). It ends with the session.
systemd-run --user --quiet --collect \
  --unit={SESSION_APPS_UNIT} \
  --property=PartOf=graphical-session.target \
  --property=After=graphical-session.target \
  {SESSION_PROGRAM} --session-apps >/dev/null 2>&1

# Restore optional window tiling only in the tessel-wc session.
{TILING} --restore >/dev/null 2>&1 &

# Start the automatic touch keyboard only in the tessel-wc session.
systemctl --user start tessel-keyboard.service >/dev/null 2>&1 &

# Personal startup commands, kept when the suite is reinstalled.
local_autostart="${{XDG_CONFIG_HOME:-$HOME/.config}}/tessel-wc/{LOCAL_AUTOSTART}"
if [ -f "$local_autostart" ]; then
    . "$local_autostart"
fi
"#
    )
});
pub const LOCAL_AUTOSTART_HEADER: &str = "# Personal tessel-wc startup commands. tessel-wc's autostart sources this file last;
# Tessel installers never overwrite it.
";

fn block_end(begin: &str) -> Option<&'static str> {
    match begin {
        ENV_BEGIN => Some(ENV_END),
        START_BEGIN => Some(START_END),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Blank,
    Comment,
    Code,
}

/// Split a startup script into (blank|comment|code, text) statements.
pub fn shell_statements(text: &str) -> Vec<(Kind, String)> {
    let lines = splitlines(text, true);
    let mut result = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let stripped = py_strip(line);
        if let Some(name) = stripped.strip_prefix("# Begin ").filter(|name| !name.is_empty()) {
            let end = block_end(stripped).map(str::to_owned).unwrap_or_else(|| format!("# End {name}"));
            if let Some(finish) = (index..lines.len()).find(|&i| py_strip(lines[i]) == end) {
                result.push((Kind::Code, lines[index..=finish].concat()));
                index = finish + 1;
                continue;
            }
        }
        if stripped.is_empty() {
            result.push((Kind::Blank, line.to_owned()));
            index += 1;
            continue;
        }
        if stripped.starts_with('#') {
            result.push((Kind::Comment, line.to_owned()));
            index += 1;
            continue;
        }
        let (start, mut depth) = (index, 0i64);
        while index < lines.len() {
            depth += nesting(lines[index]);
            let continued = crate::pystr::rstrip_chars(lines[index], "\r\n").ends_with('\\');
            index += 1;
            if !continued && depth <= 0 {
                break;
            }
        }
        result.push((Kind::Code, lines[start..index].concat()));
    }
    result
}

const COMPOUND: [&str; 8] = ["case", "if", "for", "while", "until", "esac", "fi", "done"];

/// Net shell compound-command depth opened by one line (quotes and comments ignored).
pub fn nesting(line: &str) -> i64 {
    let line = QUOTED.replace_all(line, "");
    let line = SHELL_COMMENT.replace_all(&line, "");
    let boundary = |c: char| crate::pystr::is_word(c) || c == '-';
    let mut depth = 0;
    let mut previous: Option<char> = None;
    let mut position = 0;
    while position < line.len() {
        let rest = &line[position..];
        let allowed = previous.is_none_or(|c| !(boundary(c) || c == '$'));
        let word = if allowed {
            COMPOUND.iter().find(|word| rest.starts_with(**word) && !rest[word.len()..].chars().next().is_some_and(boundary))
        } else {
            None
        };
        if let Some(word) = word {
            depth += if matches!(*word, "case" | "if" | "for" | "while" | "until") { 1 } else { -1 };
            previous = word.chars().last();
            position += word.len();
            continue;
        }
        let ch = rest.chars().next().unwrap();
        previous = Some(ch);
        position += ch.len_utf8();
    }
    depth
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Block(String),
    Service(String),
    Code(String),
}

pub fn statement_key(statement: &str) -> Key {
    let text = split_whitespace(statement).join(" ");
    let first = splitlines(py_strip(statement), false).first().copied().unwrap_or("").to_owned();
    if block_end(&first).is_some() {
        return Key::Block(first);
    }
    match SERVICE.captures(&text) {
        Some(caps) => Key::Service(caps[1].to_owned()),
        None => Key::Code(text),
    }
}

/// Units and programs the desktop suite started before Tessel. Their statements are
/// the suite's, never personal: the template starts the tessel-* replacements.
pub const LEGACY_UNITS: [&str; 19] = [
    "way-displays.service",
    "netman.service", "notifications.service", "power-manager.service", "power-manager-lock.service",
    "battery-manager.service", "brightness-manager.service", "wayshell.service", "polkitman.service",
    "audio-manager-loopbacks.service", "keep-awake.service", "on-screen-keyboard.service", "waydock.service",
    "dock.service", "clipboard-manager.service", "night-light.service", "waykeyring.service",
    "network-manager.service", "authentication-manager.service",
];
pub const LEGACY_PROGRAMS: [&str; 3] = ["/.local/bin/waytile", "/.local/bin/waydock", "/waybar/scripts/"];

/// How templates before the broken-profile fix read the profiles.
pub const OLD_PROFILE_LINES: [&str; 2] = ["test -f /etc/profile && . /etc/profile", "test -f \"$HOME/.profile\" && . \"$HOME/.profile\""];

pub fn is_legacy_statement(statement: &str) -> bool {
    match statement_key(statement) {
        Key::Service(name) => LEGACY_UNITS.contains(&name.as_str()),
        // A package's template runs tiling from /usr/bin: an earlier ~/.local install's line is not personal.
        // The graphical-session anchor of templates before tessel-wc-session.target was started (issue #43).
        Key::Code(text) => LEGACY_PROGRAMS.iter().any(|program| text.contains(program))
            // Earlier templates read the profiles directly, which a broken ~/.profile line ended.
            || OLD_PROFILE_LINES.contains(&text.as_str())
            || (text.starts_with("systemd-run ") && text.contains(&format!("--unit={SESSION_ANCHOR}")))
            || (tessel_core::paths::PACKAGED && text.contains("/.local/bin/tessel-tiling")),
        Key::Block(_) => false,
    }
}

/// `local` without the suite's pre-Tessel statements (and the comments directly above
/// them), which earlier installs copied there because they were not in the template.
pub fn clean_local_autostart(local: &str) -> String {
    let mut out = String::new();
    let mut comments = String::new();
    for (kind, text) in shell_statements(local) {
        match kind {
            Kind::Comment => {
                comments.push_str(&text);
                continue;
            }
            Kind::Code if is_legacy_statement(&text) => {}
            _ => {
                out.push_str(&comments);
                out.push_str(&text);
            }
        }
        comments.clear();
    }
    out.push_str(&comments);
    // A removed statement leaves its blank separator behind: collapse runs of blank lines.
    let mut cleaned = String::new();
    let mut blank = false;
    for line in out.split_inclusive('\n') {
        let is_blank = line.trim().is_empty();
        if !(is_blank && blank) {
            cleaned.push_str(line);
        }
        blank = is_blank;
    }
    cleaned.trim_end_matches(['\n', ' ', '\t']).to_owned() + if cleaned.is_empty() { "" } else { "\n" }
}

/// (generic autostart, text to append to autostart.local).
pub fn split_autostart(current: &str, local: &str) -> (String, String) {
    let template = AUTOSTART_TEMPLATE.as_str();
    let mut known: HashSet<Key> = shell_statements(template)
        .iter()
        .chain(shell_statements(local).iter())
        .filter(|(kind, _)| *kind == Kind::Code)
        .map(|(_, text)| statement_key(text))
        .collect();
    let mut personal: Vec<String> = Vec::new();
    let mut comments: Vec<String> = Vec::new();
    for (kind, text) in shell_statements(current) {
        match kind {
            Kind::Comment => {
                comments.push(text);
                continue;
            }
            Kind::Blank => {
                comments.clear();
                continue;
            }
            Kind::Code => {}
        }
        let key = statement_key(&text);
        if !known.contains(&key) && !is_legacy_statement(&text) {
            known.insert(key);
            personal.push(comments.concat() + &text);
        }
        comments.clear();
    }
    if personal.is_empty() {
        return (template.to_owned(), String::new());
    }
    let mut prefix = if local.is_empty() { LOCAL_AUTOSTART_HEADER } else { "" };
    if !local.is_empty() && !local.ends_with('\n') {
        prefix = "\n";
    }
    (template.to_owned(), format!("{prefix}\n{}", personal.join("\n")))
}

// ---- environment --------------------------------------------------------------

pub static ENVIRONMENT_TEMPLATE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "# Tessel environment for tessel-wc, generated by tessel-configure-session.
# Personal variables belong in ~/.config/tessel-wc/{LOCAL_ENVIRONMENT}; tessel-wc reads
# it after this file and Tessel installers never overwrite it.
# Global Settings and display tools also keep their own lines below.

# Desktop identity used for xdg-desktop-portal backend selection.
XDG_CURRENT_DESKTOP=Tessel:wlroots

# Prefer native Wayland in Firefox.
MOZ_ENABLE_WAYLAND=1

# Java applications such as JetBrains IDEs need this for correct menus.
_JAVA_AWT_WM_NONREPARENTING=1

# Qt 6 applications (KDE ones included) take the light or dark style from the
# settings portal, as GTK 4 applications do, when they start. Only this session
# sets it: the same applications in Plasma keep Plasma's colors.
QT_QPA_PLATFORMTHEME=xdgdesktopportal
"
    )
});
pub const LOCAL_ENVIRONMENT_HEADER: &str = "# Personal tessel-wc environment. tessel-wc reads this after ~/.config/tessel-wc/environment;
# Tessel installers never overwrite it.
";
/// Blocks and variables written into the environment file by suite tools.
pub const ENVIRONMENT_BLOCKS: [(&str, &str); 2] = [
    ("# tessel-displays primary output environment begin", "# tessel-displays primary output environment end"),
    ("# Tessel language — managed by Language Settings", "# End Tessel language"),
];
pub const SETTINGS_VARIABLES: [&str; 4] = ["XDG_CURRENT_DESKTOP", "XKB_DEFAULT_LAYOUT", "XKB_DEFAULT_VARIANT", "XKB_DEFAULT_OPTIONS"];

/// `_assignment(line)`: (name, value) of `NAME=value` / `export NAME=value`.
pub fn assignment(line: &str) -> Option<(String, String)> {
    let stripped = py_strip(line);
    if stripped.is_empty() || stripped.starts_with('#') || !stripped.contains('=') {
        return None;
    }
    let (name, value) = stripped.split_once('=').unwrap();
    let mut name = py_strip(name);
    if let Some(rest) = name.strip_prefix("export ") {
        name = py_strip(rest);
    }
    NAME.is_match(name).then(|| (name.to_owned(), py_strip(value).to_owned()))
}

/// `_environment_values(text)` in first-assignment order, last value wins.
pub fn environment_values(text: &str) -> Vec<(String, String)> {
    let mut values: Vec<(String, String)> = Vec::new();
    for line in splitlines(text, false) {
        if let Some((name, value)) = assignment(line) {
            match values.iter_mut().find(|(n, _)| *n == name) {
                Some(entry) => entry.1 = value,
                None => values.push((name, value)),
            }
        }
    }
    values
}

fn lookup<'a>(values: &'a [(String, String)], name: &str) -> Option<&'a str> {
    values.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// (generic environment, text to append to the local env file). Effective values are unchanged.
/// Environment block markers written before Tessel: (old, new).
pub const LEGACY_ENVIRONMENT_MARKERS: [(&str, &str); 4] = [
    ("# way-displays-gui primary output environment begin", "# tessel-displays primary output environment begin"),
    ("# way-displays-gui primary output environment end", "# tessel-displays primary output environment end"),
    ("# Desktop suite language — managed by Language Settings", "# Tessel language — managed by Language Settings"),
    ("# End desktop suite language", "# End Tessel language"),
];

pub fn split_environment(current: &str, local: &str) -> (String, String) {
    let mut current = current.to_owned();
    for (old, new) in LEGACY_ENVIRONMENT_MARKERS {
        current = current.replace(old, new);
    }
    let lines = splitlines(&current, true);
    let (mut blocks, mut outside) = (Vec::<String>::new(), Vec::<&str>::new());
    let mut index = 0;
    while index < lines.len() {
        let stripped = py_strip(lines[index]);
        let pair = ENVIRONMENT_BLOCKS.iter().find(|pair| pair.0 == stripped);
        let finish = pair.and_then(|pair| (index..lines.len()).find(|&i| py_strip(lines[i]) == pair.1));
        if let Some(finish) = finish {
            blocks.push(lines[index..=finish].concat());
            index = finish + 1;
            continue;
        }
        outside.push(lines[index]);
        index += 1;
    }
    let managed: HashSet<String> = blocks.iter().flat_map(|block| environment_values(block)).map(|(n, _)| n).collect();
    let template = environment_values(&ENVIRONMENT_TEMPLATE);
    let mut last: HashMap<String, usize> = HashMap::new();
    for (number, line) in outside.iter().enumerate() {
        if let Some((name, _)) = assignment(line) {
            last.insert(name, number);
        }
    }
    let (mut kept, mut personal, mut comments) = (Vec::<String>::new(), Vec::<String>::new(), Vec::<&str>::new());
    let local_values = environment_values(local);
    for (number, line) in outside.iter().enumerate() {
        let Some((name, value)) = assignment(line) else {
            if py_strip(line).is_empty() {
                comments.clear();
            } else {
                comments.push(line);
            }
            continue;
        };
        // Another desktop's name is neither kept nor moved to the personal file.
        let foreign_desktop = name == "XDG_CURRENT_DESKTOP" && crate::xdg::session_desktop(&value) != value;
        if last[&name] == number && !managed.contains(&name) && !foreign_desktop {
            if SETTINGS_VARIABLES.contains(&name.as_str()) && lookup(&template, &name) != Some(value.as_str()) {
                kept.push(format!("{name}={value}\n"));
            } else if lookup(&template, &name) != Some(value.as_str()) && lookup(&local_values, &name) != Some(value.as_str()) {
                personal.push(format!("{}{name}={value}\n", comments.concat()));
            }
        }
        comments.clear();
    }
    let mut text = ENVIRONMENT_TEMPLATE.clone();
    if kept.iter().any(|line| assignment(line).is_some_and(|(name, _)| name == "XDG_CURRENT_DESKTOP")) {
        text = TEMPLATE_DESKTOP.replace_all(&text, "").into_owned();
    }
    if !kept.is_empty() {
        text.push_str("\n# Settings written by Global Settings\n");
        text.push_str(&kept.concat());
    }
    for block in &blocks {
        if block.ends_with('\n') {
            text.push_str(&format!("\n{block}"));
        } else {
            text.push_str(&format!("\n{block}\n"));
        }
    }
    if personal.is_empty() {
        return (text, String::new());
    }
    let mut prefix = if local.is_empty() { LOCAL_ENVIRONMENT_HEADER } else { "" };
    if !local.is_empty() && !local.ends_with('\n') {
        prefix = "\n";
    }
    (text, format!("{prefix}\n{}", personal.concat()))
}

/// Complete tessel-wc files for a user who has none. An existing file is never
/// replaced by these; it only gets the managed changes above.
const DEFAULT_RC: &str = include_str!("../../../packaging/defaults/tessel-wc/rc.xml");
const DEFAULT_MENU: &str = include_str!("../../../packaging/defaults/tessel-wc/menu.xml");
/// What the Tessel layout, which a new user starts on, sets outside the dock:
/// a gap between windows (the default rc.xml has it too) and the clock.
const NEW_USER_TILING: &str = "{\"gapless\": false, \"gapped_spacing\": 10}\n";
const NEW_USER_CLOCK: &str = r#"{
  "date_first": false,
  "date_order": "mdy",
  "date_separator": "/",
  "month_name": true,
  "short_names": true,
  "show_date": true,
  "show_weekday": true,
  "show_year": false,
  "stacked": true,
  "use_24_hour": false,
  "version": 1
}
"#;

/// Program paths for a default file: `(tessel-wc expands "~", a shell expands "$HOME")`.
const DEFAULT_PATHS: (&str, &str) = if tessel_core::paths::PACKAGED {
    ("/usr/bin", "/usr/bin")
} else {
    ("~/.local/bin", "\"$HOME\"/.local/bin")
};

pub fn default_file(template: &str, (bin, shell_bin): (&str, &str)) -> String {
    template.replace("@SHELL_BIN@", shell_bin).replace("@BIN@", bin)
}

/// The existing file, or the default for a user who has none. `None`: something
/// else is at that path, which is left alone.
fn labwc_file(path: &Path, template: &str) -> Result<Option<String>, Error> {
    if path.is_file() {
        return fsops::read_text(path).map(Some);
    }
    Ok((std::fs::symlink_metadata(path).is_err()).then(|| default_file(template, DEFAULT_PATHS)))
}

/// The system keyboard layout: localed's `X11Layout`, `X11Variant` and
/// `X11Options`, which the installer (Calamares) and `localectl
/// set-x11-keymap` set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemKeyboard {
    pub layout: String,
    pub variant: String,
    pub options: String,
}

/// Where [`plan_with`] gets the system keyboard; asked only for a user whose
/// tessel-wc environment sets no layout.
pub type KeyboardSource<'a> = &'a dyn Fn() -> Option<SystemKeyboard>;

/// No system keyboard (what [`plan`] uses).
pub fn no_system_keyboard() -> Option<SystemKeyboard> { None }

/// The files the system keyboard is in, read when localed's answer is not enough.
const KEYBOARD_FILES: [&str; 4] = [
    "/etc/X11/xorg.conf.d/00-keyboard.conf",
    "/etc/vconsole.conf",
    "/usr/share/systemd/kbd-model-map",
    "/usr/share/X11/xkb/rules/evdev.lst",
];

/// The system keyboard from localed and the files it keeps (read only).
pub fn query_system_keyboard() -> Option<SystemKeyboard> {
    let [xorg, vconsole, model_map, rules] = KEYBOARD_FILES.map(|path| std::fs::read_to_string(path).unwrap_or_default());
    resolve_system_keyboard(query_localed(), &xorg, &vconsole, &model_map, &rules)
}

/// Asks localed on the system bus (it is D-Bus activated).
fn query_localed() -> Option<SystemKeyboard> {
    let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
    let reply = bus
        .call_sync(
            Some("org.freedesktop.locale1"),
            "/org/freedesktop/locale1",
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&("org.freedesktop.locale1",).into()),
            Some(glib::VariantTy::new("(a{sv})").unwrap()),
            gio::DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
        )
        .ok()?;
    let properties = glib::VariantDict::new(Some(&reply.child_value(0)));
    let text = |name: &str| -> String { properties.lookup::<String>(name).ok().flatten().unwrap_or_default() };
    Some(SystemKeyboard { layout: text("X11Layout"), variant: text("X11Variant"), options: text("X11Options") })
}

impl SystemKeyboard {
    /// No layout, or the `us` every image starts with.
    fn is_default(&self) -> bool {
        self.layout.is_empty() || (self.layout == "us" && self.variant.is_empty())
    }
}

/// The layout somebody chose, from the first of:
/// 1. localed's X11 layout.
/// 2. The X11 file. localed prefers `XKBLAYOUT` in vconsole.conf to it, but
///    Calamares writes only this file and `KEYMAP`: an `XKBLAYOUT=us` the image
///    came with would hide the layout chosen in the installer.
/// 3. The console keymap, when there is no X11 layout at all.
///
/// `data/login/tessel-start-greeter` does the same for the login screen.
pub fn resolve_system_keyboard(localed: Option<SystemKeyboard>, xorg: &str, vconsole: &str, model_map: &str, rules: &str) -> Option<SystemKeyboard> {
    let localed = localed.unwrap_or_default();
    if !localed.is_default() {
        return Some(localed);
    }
    let xorg = xorg_keyboard(xorg);
    if !xorg.is_default() {
        return Some(xorg);
    }
    if let Some(named) = [localed, xorg].into_iter().find(|keyboard| !keyboard.layout.is_empty()) {
        return Some(named);
    }
    let keymap = environment_values(vconsole).into_iter().find(|(name, _)| name == "KEYMAP")?.1;
    console_keyboard(keymap.trim_matches(['"', '\'']), model_map, rules)
}

/// `Option "XkbLayout" "fr"` and the like in an xorg.conf.d file.
fn xorg_keyboard(text: &str) -> SystemKeyboard {
    let option = |name: &str| -> String {
        splitlines(text, false).into_iter().filter(|line| !py_strip(line).starts_with('#')).find_map(|line| {
            let quoted: Vec<&str> = line.split('"').collect();
            (quoted.len() >= 4 && py_strip(quoted[0]).eq_ignore_ascii_case("option") && quoted[1].eq_ignore_ascii_case(name))
                .then(|| quoted[3].to_owned())
        }).unwrap_or_default()
    };
    let (layout, mut variant) = (option("XkbLayout"), option("XkbVariant"));
    // Calamares leaves out the empty variant of the `us` it puts before a
    // layout without Latin letters: "us,ru" with "phonetic" means ",phonetic".
    if !variant.is_empty() {
        let missing = layout.matches(',').count().saturating_sub(variant.matches(',').count());
        variant.insert_str(0, &",".repeat(missing));
    }
    SystemKeyboard { layout, variant, options: option("XkbOptions") }
}

/// The X11 layout of a console keymap: systemd's table, else the name itself
/// (`br`, `fr-oss`), as the keymaps converted from X11 layouts are called.
fn console_keyboard(keymap: &str, model_map: &str, rules: &str) -> Option<SystemKeyboard> {
    let row = model_map.lines().filter(|line| !line.starts_with('#')).map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|row| row.len() >= 5 && row[0] == keymap);
    if let Some(row) = row {
        let value = |text: &str| if text == "-" { String::new() } else { text.to_owned() };
        // Ctrl+Alt+Backspace ends only an X server.
        let options = value(row[4]).split(',').filter(|option| !option.starts_with("terminate:")).collect::<Vec<_>>().join(",");
        return Some(SystemKeyboard { layout: value(row[1]), variant: value(row[3]), options });
    }
    let (layout, variant) = keymap.split_once('-').unwrap_or((keymap, ""));
    let listed = |section: &str, name: &str, of: Option<&str>| {
        rules.lines().skip_while(|line| *line != section).skip(1).take_while(|line| !line.starts_with('!')).any(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some(name) && of.is_none_or(|layout| words.next().and_then(|word| word.strip_suffix(':')) == Some(layout))
        })
    };
    (listed("! layout", layout, None) && (variant.is_empty() || listed("! variant", variant, Some(layout))))
        .then(|| SystemKeyboard { layout: layout.to_owned(), variant: variant.to_owned(), options: String::new() })
}

/// The environment lines for the system keyboard a user's environment lacks.
/// `None`: nothing to add, because the environment (or its local file) already
/// names a layout, the system has none or only plain `us` (what tessel-wc uses
/// anyway), or a value is not a plain XKB name list.
pub fn system_keyboard_lines(keyboard: &SystemKeyboard, environment: &str, local: &str) -> Option<String> {
    let names: HashSet<String> =
        environment_values(environment).into_iter().chain(environment_values(local)).map(|(name, _)| name).collect();
    if names.contains("XKB_DEFAULT_LAYOUT") {
        return None;
    }
    let plain = |value: &str| value.chars().all(|c| c.is_ascii_alphanumeric() || "_,:+().-".contains(c));
    let SystemKeyboard { layout, variant, options } = keyboard;
    if layout.is_empty() || !plain(layout) || !plain(variant) || !plain(options) {
        return None;
    }
    if layout == "us" && variant.is_empty() && options.is_empty() {
        return None;
    }
    let mut lines = format!("XKB_DEFAULT_LAYOUT={layout}\n");
    for (name, value) in [("XKB_DEFAULT_VARIANT", variant), ("XKB_DEFAULT_OPTIONS", options)] {
        if !value.is_empty() && !names.contains(name) {
            lines.push_str(&format!("{name}={value}\n"));
        }
    }
    Some(lines)
}

/// ([(path, bytes, mode)], notes) for every file this installer manages,
/// without asking for the system keyboard (see [`plan_with`]).
pub fn plan(home: &Path) -> Result<(Vec<FileEntry>, Vec<String>), Error> { plan_with(home, &no_system_keyboard) }

/// [`plan`], and a user whose tessel-wc environment names no keyboard layout
/// gets the system's (`keyboard`) in the part Global Settings keeps, so the
/// layout chosen at installation is the session's and Settings shows it.
pub fn plan_with(home: &Path, keyboard: KeyboardSource) -> Result<(Vec<FileEntry>, Vec<String>), Error> {
    let labwc = home.join(".config/tessel-wc");
    let mut files = Vec::new();
    let mut notes = Vec::new();

    let rc = labwc.join("rc.xml");
    // A new user starts on the Tessel layout. The dock takes its part of the
    // layout by itself; the window gap and the clock are set here. Anyone with
    // an rc.xml keeps what they have.
    if std::fs::symlink_metadata(&rc).is_err() {
        for (path, text) in [(".config/tessel/tiling/config.json", NEW_USER_TILING), (".config/tessel/clock.json", NEW_USER_CLOCK)] {
            let path = home.join(path);
            if std::fs::symlink_metadata(&path).is_err() {
                files.push((path, text.as_bytes().to_vec(), 0o600));
            }
        }
    }
    if let Some(current) = labwc_file(&rc, DEFAULT_RC)? {
        let (text, skipped) = edit_rc(&current, home)?;
        files.push((rc.clone(), text.into_bytes(), fsops::mode_or(&rc, 0o644)?));
        notes.extend(skipped.iter().map(|key| format!("Kept your own binding for {key}; the suite shortcut for it is not installed.")));
    }
    let menu = labwc.join("menu.xml");
    if let Some(current) = labwc_file(&menu, DEFAULT_MENU)? {
        files.push((menu.clone(), edit_menu(&current, home)?.into_bytes(), fsops::mode_or(&menu, 0o644)?));
    }
    let read_if_exists = |path: &Path| -> Result<String, Error> {
        if path.exists() {
            fsops::read_text(path)
        } else {
            Ok(String::new())
        }
    };
    let (startup, startup_local) = (labwc.join("autostart"), labwc.join(LOCAL_AUTOSTART));
    let original_local = read_if_exists(&startup_local)?;
    let local = clean_local_autostart(&original_local);
    let (template, additions) = split_autostart(&read_if_exists(&startup)?, &local);
    files.push((startup.clone(), template.into_bytes(), fsops::mode_or(&startup, 0o755)?));
    if !additions.is_empty() || local != original_local {
        files.push((startup_local.clone(), (local + &additions).into_bytes(), fsops::mode_or(&startup_local, 0o644)?));
    }
    let (environment, environment_local) = (labwc.join("environment"), labwc.join(LOCAL_ENVIRONMENT));
    let local = read_if_exists(&environment_local)?;
    let mut current = read_if_exists(&environment)?;
    if let Some(lines) = keyboard().and_then(|system| system_keyboard_lines(&system, &current, &local)) {
        if !current.is_empty() && !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(&lines);
    }
    let (template, additions) = split_environment(&current, &local);
    files.push((environment.clone(), template.into_bytes(), fsops::mode_or(&environment, 0o644)?));
    if !additions.is_empty() {
        files.push((environment_local.clone(), (local + &additions).into_bytes(), fsops::mode_or(&environment_local, 0o644)?));
    }
    Ok((files, notes))
}

pub struct Change {
    pub path: PathBuf,
    pub data: Vec<u8>,
    pub mode: u32,
    pub original: Snapshot,
}

pub fn changes_for(home: &Path) -> Result<(Vec<Change>, Vec<String>), Error> { changes_with(home, &no_system_keyboard) }

/// [`changes_for`] with the system keyboard from `keyboard` (see [`plan_with`]).
pub fn changes_with(home: &Path, keyboard: KeyboardSource) -> Result<(Vec<Change>, Vec<String>), Error> {
    let (files, notes) = plan_with(home, keyboard)?;
    let mut changes = Vec::new();
    for (path, data, mode) in files {
        let original = fsops::snapshot(&path)?;
        if original.as_ref() != Some(&(data.clone(), mode)) {
            changes.push(Change { path, data, mode, original });
        }
    }
    Ok((changes, notes))
}

/// Preview text of one change (`difflib.unified_diff` of the decoded contents).
pub fn change_diff(change: &Change) -> Result<String, Error> {
    let old = match &change.original {
        Some((data, _)) => crate::pystr::decode(data)?,
        None => String::new(),
    };
    let new = crate::pystr::decode(&change.data)?;
    let path = change.path.display().to_string();
    Ok(crate::difflib::file_diff(&old, &new, &path))
}

pub const DESCRIPTION: &str = "Preview/apply Tessel's generic tessel-wc session: keys, menu, startup and environment.

The shipped autostart and environment are generic. Lines that are not part of
them move once into files the installers preserve and never overwrite:
  ~/.config/tessel-wc/autostart.local            sourced at the end of autostart
  ~/.config/tessel-wc/environment.d/90-local.env read by tessel-wc after environment
Keybindings live in one marked rc.xml block after <default/>. Keys rebound in
Global Settings are kept; a user's own binding for a key is never replaced.
Nothing is started, stopped or restarted.
";

pub fn parser(prog: &str) -> Parser {
    let usage = format!("usage: {prog} [-h] [--check | --apply]");
    let help = format!(
        "{usage}\n\n{DESCRIPTION}\noptions:\n  -h, --help  show this help message and exit\n  --check     preview only (the default)\n  --apply     write the previewed files and back up the originals\n"
    );
    Parser { usage, help, flags: &["--check", "--apply"], exclusive: true }
}

/// External commands run after `--apply` (tests inject fakes through `PATH`).
pub struct Options {
    pub home: PathBuf,
    pub daemon_reload_timeout: Duration,
    pub reconfigure_timeout: Duration,
    /// The system keyboard for a user whose environment names no layout.
    pub keyboard: fn() -> Option<SystemKeyboard>,
}

impl Options {
    pub fn from_environment() -> Self {
        Self {
            home: fsops::home(),
            daemon_reload_timeout: Duration::from_secs(30),
            reconfigure_timeout: Duration::from_secs(10),
            keyboard: query_system_keyboard,
        }
    }
}

fn rollback(written: &[(PathBuf, Snapshot)]) -> Result<(), Error> {
    for (path, original) in written.iter().rev() {
        match original {
            Some((data, mode)) => fsops::atomic_write(path, data, *mode)?,
            None => fsops::unlink_missing_ok(path)?,
        }
    }
    Ok(())
}

/// `main()`: preview (default) or apply. Errors are the text Python passes to `sys.exit`.
pub fn main(args: &[String], prog: &str, options: &Options) -> Result<i32, Error> {
    let apply = match parser(prog).parse(prog, args) {
        Parsed::Exit(code) => return Ok(code),
        Parsed::Flags(flags) => flags.contains("--apply"),
    };
    let home = &options.home;
    let (changes, notes) = changes_with(home, &options.keyboard)?;
    for change in &changes {
        print!("{}", change_diff(change)?);
    }
    for note in &notes {
        println!("{note}");
    }
    println!(
        "{} files prepared. Keybindings apply after tessel-wc --reconfigure; startup and environment changes apply at the next tessel-wc login.",
        changes.len()
    );
    if !apply || changes.is_empty() {
        return Ok(0);
    }
    let backup = home.join(".local/state/tessel/backups").join(fsops::timestamp("session-"));
    let mut written: Vec<(PathBuf, Snapshot)> = Vec::new();
    let result = (|| -> Result<(), Error> {
        for change in &changes {
            if fsops::snapshot(&change.path)? != change.original {
                return Err(format!("File changed during installation: {}", change.path.display()));
            }
            if let Some((data, mode)) = &change.original {
                fsops::atomic_write(&backup.join(fsops::relative_to(&change.path, home)?), data, *mode)?;
            }
            fsops::atomic_write(&change.path, &change.data, change.mode)?;
            written.push((change.path.clone(), change.original.clone()));
        }
        let labwc = home.join(".config/tessel-wc");
        for name in ["autostart", LOCAL_AUTOSTART] {
            let script = labwc.join(name);
            if script.exists() {
                fsops::run(&["sh", "-n", &script.display().to_string()], true, None)?;
            }
        }
        for name in ["rc.xml", "menu.xml"] {
            let path = labwc.join(name);
            if path.exists() {
                let text = fsops::read_bytes(&path)?;
                xml::parse(&crate::pystr::decode(&text)?)?;
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        rollback(&written)?;
        return Err(error);
    }
    // Loads the changed unit definitions; running services are not restarted.
    fsops::run(&["systemctl", "--user", "daemon-reload"], false, Some(options.daemon_reload_timeout))?;
    let labwc_pid = std::env::var("TESSEL_WC_PID").unwrap_or_default();
    if !labwc_pid.is_empty()
        && written.iter().any(|(path, _)| path.file_name().is_some_and(|n| n == "rc.xml" || n == "menu.xml"))
    {
        fsops::run(&["tessel-wc", "--reconfigure"], false, Some(options.reconfigure_timeout))?;
    }
    println!("Installed. No applications or services were started, stopped or restarted.");
    println!("Backup: {}", backup.display());
    Ok(0)
}

#[cfg(test)]
mod new_user_tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("tessel-new-user-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn file(files: &[FileEntry], name: &str) -> String {
        let (_, data, _) = files.iter().find(|(path, _, _)| path.file_name().is_some_and(|n| n == name)).unwrap();
        String::from_utf8(data.clone()).unwrap()
    }

    #[test]
    fn qt_applications_follow_the_style_unless_the_user_chose_a_platform_theme() {
        let (generic, local) = split_environment("", "");
        assert!(generic.contains("\nQT_QPA_PLATFORMTHEME=xdgdesktopportal\n"), "{generic}");
        assert_eq!(local, "");
        // An older file gets the line; it is not moved to the personal file.
        let old = "XDG_CURRENT_DESKTOP=Tessel:wlroots\nMOZ_ENABLE_WAYLAND=1\n_JAVA_AWT_WM_NONREPARENTING=1\n";
        let (generic, local) = split_environment(old, "");
        assert!(generic.contains("\nQT_QPA_PLATFORMTHEME=xdgdesktopportal\n") && local.is_empty(), "{generic}{local}");
        assert_eq!(split_environment(&generic, ""), (generic.clone(), String::new()));
        // The user's own choice moves to the personal file, which tessel-wc reads last: it still wins.
        let (generic, local) = split_environment(&format!("{old}QT_QPA_PLATFORMTHEME=qt6ct\n"), "");
        assert!(generic.contains("\nQT_QPA_PLATFORMTHEME=xdgdesktopportal\n"), "{generic}");
        assert!(local.ends_with("\nQT_QPA_PLATFORMTHEME=qt6ct\n"), "{local}");
        let effective = environment_values(&format!("{generic}{local}"));
        assert_eq!(lookup(&effective, "QT_QPA_PLATFORMTHEME"), Some("qt6ct"));
        // Already personal: left there, not repeated.
        let (_, again) = split_environment(&format!("{old}QT_QPA_PLATFORMTHEME=qt6ct\n"), "QT_QPA_PLATFORMTHEME=qt6ct\n");
        assert_eq!(again, "");
    }

    #[test]
    fn a_new_user_gets_complete_labwc_files() {
        let home = home("complete");
        let (files, _) = plan(&home).unwrap();
        let rc = file(&files, "rc.xml");
        let menu = file(&files, "menu.xml");
        std::fs::remove_dir_all(&home).unwrap();
        for wanted in ["key=\"A-Tab\"", "tessel-shell-cli switch-window --reverse", "key=\"Super_L\" onRelease=\"yes\"", "tessel-dock --menu-hotkey",
                       "key=\"Print\"", "tessel-capture --toggle-recording", "tessel-prompt --message-stdin", "tessel-prompt --error",
                       "menu=\"right-click-menu\"", "<cornerRadius>8</cornerRadius>", "tessel-action terminal", "key=\"W-l\"", "<name>4</name>",
                       "<keybind key=\"W-e\"><action name=\"Execute\" command=\"/usr/bin/tessel-action files\"/></keybind>",
                       "<keybind key=\"W-i\"><action name=\"Execute\" command=\"/usr/bin/tessel-action settings\"/></keybind>"] {
            let wanted = if tessel_core::paths::PACKAGED { wanted.to_owned() } else { wanted.replace("/usr/bin/", "~/.local/bin/") };
            assert!(rc.contains(&wanted), "{wanted} missing:\n{rc}");
        }
        // Alt+click goes to applications: tessel-wc's Super drag is the only default.
        assert!(!rc.contains("button=\"A-Left\"") && !rc.contains("\"A-Space\"") && !rc.contains("window drag"), "{rc}");
        for text in [&rc, &menu] {
            assert!(!text.contains('@'), "an unfilled path:\n{text}");
            xml::parse(text).unwrap();
        }
        assert!(menu.contains("id=\"client-menu\"") && menu.contains("id=\"right-click-menu\"") && menu.contains("tessel-dock --menu"));
    }

    fn german() -> Option<SystemKeyboard> {
        Some(SystemKeyboard { layout: "de".into(), variant: "nodeadkeys".into(), options: String::new() })
    }

    #[test]
    fn a_new_user_starts_on_the_system_keyboard_layout() {
        let home = home("keyboard");
        let (files, _) = plan_with(&home, &german).unwrap();
        let environment = file(&files, "environment");
        assert!(environment.ends_with("\n# Settings written by Global Settings\nXKB_DEFAULT_LAYOUT=de\nXKB_DEFAULT_VARIANT=nodeadkeys\n"),
                "{environment}");
        // Written once, the file stays as it is; the system is not asked again.
        let path = home.join(".config/tessel-wc/environment");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &environment).unwrap();
        let asked = std::cell::Cell::new(false);
        let french = || {
            asked.set(true);
            Some(SystemKeyboard { layout: "fr".into(), ..Default::default() })
        };
        let (files, _) = plan_with(&home, &french).unwrap();
        assert_eq!(file(&files, "environment"), environment);
        assert!(asked.get());
        // A layout picked in Global Settings, or set in the local file, is the user's.
        std::fs::write(&path, "XKB_DEFAULT_LAYOUT=us\n").unwrap();
        let (files, _) = plan_with(&home, &german).unwrap();
        assert!(file(&files, "environment").ends_with("# Settings written by Global Settings\nXKB_DEFAULT_LAYOUT=us\n"));
        std::fs::write(&path, "").unwrap();
        std::fs::create_dir_all(home.join(".config/tessel-wc/environment.d")).unwrap();
        std::fs::write(home.join(".config/tessel-wc").join(LOCAL_ENVIRONMENT), "XKB_DEFAULT_LAYOUT=fr\n").unwrap();
        let (files, _) = plan_with(&home, &german).unwrap();
        assert!(!file(&files, "environment").contains("XKB_"));
        std::fs::remove_dir_all(&home).unwrap();
        // Without a system layout (or with plain us) nothing is added.
        let home = self::home("keyboard-us");
        for source in [no_system_keyboard as fn() -> Option<SystemKeyboard>, || Some(SystemKeyboard { layout: "us".into(), ..Default::default() })] {
            let (files, _) = plan_with(&home, &source).unwrap();
            assert!(!file(&files, "environment").contains("XKB_"));
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    const XORG_FR: &str = "# Read and parsed by systemd-localed. It's probably wise not to edit this file\n# manually too freely.\nSection \"InputClass\"\n        Identifier \"system-keyboard\"\n        MatchIsKeyboard \"on\"\n        Option \"XkbLayout\" \"fr\"\n        Option \"XkbVariant\" \"\"\nEndSection\n";
    const MODEL_MAP: &str = "# consolelayout\t\txlayout\txmodel\t\txvariant\txoptions\nfr\t\t\tfr\tpc105\t\t-\t\tterminate:ctrl_alt_bksp\nus\t\t\tus\tpc105+inet\t-\t\tterminate:ctrl_alt_bksp\nus-acentos\t\tus\tpc105\t\tintl\t\tterminate:ctrl_alt_bksp\nru\t\t\tru,us\tpc105\t\t-\t\tterminate:ctrl_alt_bksp,grp:shifts_toggle,grp_led:scroll\n";
    const RULES: &str = "! model\n  br              Not a layout\n\n! layout\n  br              Portuguese (Brazil)\n  fr              French\n\n! variant\n  oss             fr: French (alt.)\n  thinkpad        br: Portuguese (Brazil, IBM/Lenovo ThinkPad)\n\n! option\n  grp:shifts_toggle Both Shifts\n";

    fn keyboard(layout: &str, variant: &str, options: &str) -> SystemKeyboard {
        SystemKeyboard { layout: layout.into(), variant: variant.into(), options: options.into() }
    }

    #[test]
    fn the_installers_layout_is_found_behind_the_images_us() {
        let resolve = |localed: Option<SystemKeyboard>, xorg: &str, vconsole: &str| resolve_system_keyboard(localed, xorg, vconsole, MODEL_MAP, RULES);
        // What Calamares leaves when the image's vconsole.conf names a layout.
        let vconsole = "KEYMAP=fr\nFONT=\"eurlatgr\"\nXKBLAYOUT=us\n";
        assert_eq!(resolve(Some(keyboard("us", "", "")), XORG_FR, vconsole), Some(keyboard("fr", "", "")));
        // localed not running.
        assert_eq!(resolve(None, XORG_FR, "KEYMAP=us\n"), Some(keyboard("fr", "", "")));
        // A layout localed names wins, and so does us with a variant.
        assert_eq!(resolve(Some(keyboard("de", "", "")), XORG_FR, vconsole), Some(keyboard("de", "", "")));
        assert_eq!(resolve(Some(keyboard("us", "intl", "")), XORG_FR, vconsole), Some(keyboard("us", "intl", "")));
        // us everywhere but on the console stays us, with its options.
        let us = XORG_FR.replace("\"fr\"", "\"us\"");
        assert_eq!(resolve(Some(keyboard("us", "", "compose:ralt")), &us, "KEYMAP=fr\n"), Some(keyboard("us", "", "compose:ralt")));
        assert_eq!(resolve(Some(keyboard("us", "", "")), "", "KEYMAP=fr\n"), Some(keyboard("us", "", "")));
        // A comment is not an option, and Calamares' short variant list is completed.
        assert_eq!(resolve(None, "#  Option \"XkbLayout\" \"de\"\n", ""), None);
        let russian = "\tOption \"XkbLayout\" \"us,ru\"\n\tOption \"XkbVariant\" \"phonetic\"\n\tOption \"XkbOptions\" \"grp:alt_shift_toggle\"\n";
        assert_eq!(resolve(None, russian, ""), Some(keyboard("us,ru", ",phonetic", "grp:alt_shift_toggle")));
    }

    #[test]
    fn a_console_keymap_gives_the_layout_when_there_is_no_x11_one() {
        let resolve = |vconsole: &str| resolve_system_keyboard(Some(SystemKeyboard::default()), "", vconsole, MODEL_MAP, RULES);
        assert_eq!(resolve("KEYMAP=fr\n"), Some(keyboard("fr", "", "")));
        assert_eq!(resolve("KEYMAP=\"us-acentos\"\nFONT=\"eurlatgr\"\n"), Some(keyboard("us", "intl", "")));
        assert_eq!(resolve("KEYMAP=ru\n"), Some(keyboard("ru,us", "", "grp:shifts_toggle,grp_led:scroll")));
        // Not in the table: named after the X11 layout and variant.
        assert_eq!(resolve("KEYMAP=br\n"), Some(keyboard("br", "", "")));
        assert_eq!(resolve("KEYMAP='fr-oss'\n"), Some(keyboard("fr", "oss", "")));
        for unknown in ["KEYMAP=oss\n", "KEYMAP=br-oss\n", "KEYMAP=defkeymap\n", "KEYMAP=\n", "FONT=eurlatgr\n", ""] {
            assert_eq!(resolve(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn system_keyboard_lines_fill_only_what_is_missing() {
        let keyboard = |layout: &str, variant: &str, options: &str| SystemKeyboard { layout: layout.into(), variant: variant.into(), options: options.into() };
        assert_eq!(system_keyboard_lines(&keyboard("us,de", ",nodeadkeys", "grp:alt_shift_toggle"), "", "").as_deref(),
                   Some("XKB_DEFAULT_LAYOUT=us,de\nXKB_DEFAULT_VARIANT=,nodeadkeys\nXKB_DEFAULT_OPTIONS=grp:alt_shift_toggle\n"));
        assert_eq!(system_keyboard_lines(&keyboard("us", "intl", ""), "", "").as_deref(), Some("XKB_DEFAULT_LAYOUT=us\nXKB_DEFAULT_VARIANT=intl\n"));
        // Options of the user's own stay; only the layout and variant come in.
        assert_eq!(system_keyboard_lines(&keyboard("de", "", "caps:none"), "XKB_DEFAULT_OPTIONS=compose:ralt\n", "").as_deref(),
                   Some("XKB_DEFAULT_LAYOUT=de\n"));
        assert_eq!(system_keyboard_lines(&keyboard("de", "", ""), "export XKB_DEFAULT_LAYOUT=us\n", ""), None);
        assert_eq!(system_keyboard_lines(&keyboard("", "nodeadkeys", ""), "", ""), None);
        assert_eq!(system_keyboard_lines(&keyboard("us", "", ""), "", ""), None);
        assert_eq!(system_keyboard_lines(&keyboard("de\nLD_PRELOAD=x", "", ""), "", ""), None);
        assert_eq!(system_keyboard_lines(&keyboard("de", "no dead", ""), "", ""), None);
    }

    /// Issue #126: Super+Shift+W opens Activities, for new and existing
    /// users; a Super+Shift+W of the user's own wins. Super+W stays free for
    /// window tiling's "park window".
    #[test]
    fn super_shift_w_opens_activities_unless_the_user_bound_it() {
        let cli = tessel_core::session_keys::SHELL_CLI;
        let row = format!("<keybind key=\"W-S-w\"><action name=\"Execute\" command=\"{cli} show-activities\"/></keybind>");
        let home = home("activities");
        let (files, _) = plan(&home).unwrap();
        let rc = file(&files, "rc.xml");
        assert_eq!(rc.matches(&row).count(), 1, "{rc}");
        // Nothing else of the block, the template or tessel-wc's own defaults uses the key, nor Super+W.
        assert_eq!(rc.matches("key=\"W-S-w\"").count(), 1, "{rc}");
        assert_eq!(rc.to_lowercase().matches("key=\"w-w\"").count(), 0, "{rc}");
        let shipped = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../wc/docs/rc.xml.all")).unwrap().to_lowercase();
        assert!(!shipped.contains("key=\"w-s-w\"") && !shipped.contains("key=\"s-w-w\""));
        let (existing, skipped) = edit_rc("<labwc_config><keyboard><default/></keyboard></labwc_config>", &home).unwrap();
        assert!(existing.contains(&row) && skipped.is_empty(), "{existing}");
        let own = "<labwc_config><keyboard><default/>\n    <keybind key=\"W-S-w\"><action name=\"Execute\" command=\"my-browser\"/></keybind>\n  </keyboard></labwc_config>";
        let (kept, skipped) = edit_rc(own, &home).unwrap();
        assert!(kept.contains("command=\"my-browser\"") && !kept.contains(&row) && kept.matches("key=\"W-S-w\"").count() == 1, "{kept}");
        assert_eq!(skipped, vec!["W-S-w".to_owned()]);
        // A Super+W of the user's own is left alone, and Activities is still written on Super+Shift+W.
        let browser = own.replace("W-S-w", "W-w");
        let (kept, skipped) = edit_rc(&browser, &home).unwrap();
        assert!(kept.contains("<keybind key=\"W-w\"><action name=\"Execute\" command=\"my-browser\"/>") && kept.contains(&row), "{kept}");
        assert!(skipped.is_empty());
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// Issues #115 and #114: Super+Shift+Left/Right move the window to the
    /// previous/next monitor and Super+Shift+T opens the snap layout editor,
    /// for new and existing users. Window tiling's block, written after the
    /// suite block, keeps Super+Shift+Left/Right (swap tiles) while it is on;
    /// keys of the user's own win.
    #[test]
    fn monitor_and_snap_editor_keys_are_shipped_before_the_tiling_block() {
        let action = tessel_core::session_keys::ACTION;
        let previous = "<keybind key=\"W-S-Left\"><action name=\"MoveToOutput\" direction=\"previous\"/></keybind>";
        let next = "<keybind key=\"W-S-Right\"><action name=\"MoveToOutput\" direction=\"next\"/></keybind>";
        let editor = format!("<keybind key=\"W-S-t\"><action name=\"Execute\" command=\"{action} snap-editor\"/></keybind>");
        let home = home("monitors");
        let (files, _) = plan(&home).unwrap();
        let rc = file(&files, "rc.xml");
        for row in [previous, next, editor.as_str()] {
            assert_eq!(rc.matches(row).count(), 1, "{row}\n{rc}");
        }
        // With tiling's block (as tessel-tiling writes it), the suite rows stay and come first.
        let tiling = format!("<labwc_config><keyboard><default/>\n    {TESSEL_TILING_BEGIN}\n    <keybind key=\"W-S-Left\"><action name=\"Tiling\" command=\"swap l\"/></keybind>\n    \
                              <keybind key=\"W-S-Right\"><action name=\"Tiling\" command=\"swap r\"/></keybind>\n    {TESSEL_TILING_END}\n  </keyboard></labwc_config>");
        let (text, skipped) = edit_rc(&tiling, &home).unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let swap = text.find("command=\"swap l\"").unwrap();
        assert!(text.find(previous).unwrap() < swap && text.find(next).unwrap() < swap, "{text}");
        // Keys of the user's own outside the blocks win.
        let own = "<labwc_config><keyboard><default/>\n    <keybind key=\"W-S-Left\"><action name=\"Execute\" command=\"mine\"/></keybind>\n    \
                   <keybind key=\"W-S-t\"><action name=\"Execute\" command=\"terminal\"/></keybind>\n  </keyboard></labwc_config>";
        let (kept, skipped) = edit_rc(own, &home).unwrap();
        assert_eq!(skipped, vec!["W-S-Left".to_owned(), "W-S-t".to_owned()]);
        assert!(kept.contains(next) && !kept.contains(previous) && !kept.contains(&editor), "{kept}");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn defaults_use_the_paths_of_the_install_type() {
        let local = default_file(DEFAULT_RC, ("~/.local/bin", "\"$HOME\"/.local/bin"));
        assert!(local.contains("command=\"~/.local/bin/tessel-dock --menu-hotkey\""));
        assert!(local.contains("exec \"$HOME\"/.local/bin/tessel-prompt --message-stdin"));
        let packaged = default_file(DEFAULT_RC, ("/usr/bin", "/usr/bin"));
        assert!(packaged.contains("command=\"/usr/bin/tessel-dock --menu-hotkey\""));
        assert!(packaged.contains("<command>/usr/bin/tessel-capture --capture screen</command>"));
        assert!(!packaged.contains(".local") && !packaged.contains("$HOME"));
    }

    #[test]
    fn only_a_new_user_gets_the_tessel_layouts_window_gap_and_clock() {
        let home = home("layout");
        let tiling = home.join(".config/tessel/tiling/config.json");
        let clock = home.join(".config/tessel/clock.json");
        let (files, _) = plan(&home).unwrap();
        assert_eq!(file(&files, "config.json"), NEW_USER_TILING);
        assert_eq!(file(&files, "clock.json"), NEW_USER_CLOCK);
        assert!(file(&files, "rc.xml").contains("<gap>10</gap>"), "the default rc.xml has the gap the tiling switch reports");
        for (path, data, mode) in &files {
            fsops::atomic_write(path, data, *mode).unwrap();
        }
        std::fs::remove_file(&tiling).unwrap();
        std::fs::remove_file(&clock).unwrap();
        let (again, _) = plan(&home).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert!(!again.iter().any(|(path, _, _)| *path == tiling || *path == clock), "someone with an rc.xml keeps their gaps and clock");
    }

    #[test]
    fn labwc_rounds_window_corners_as_the_rest_of_the_desktop_does() {
        assert_eq!(CORNER_RADIUS, tessel_core::look::CORNER_RADIUS.to_string());
    }

    #[test]
    fn the_new_user_values_are_the_tessel_layouts() {
        let layout = include_str!("../../settings/desktop/layouts/tessel.layout");
        let compact: String = layout.split_whitespace().collect();
        assert!(compact.contains("\"gapless\":false"), "the Tessel layout has window gaps");
        let pair = Regex::new(r#"(?m)^  ("[a-z_0-9]+"): (.+?),?$"#).unwrap();
        let mut seen = 0;
        for found in pair.captures_iter(NEW_USER_CLOCK).filter(|found| &found[1] != "\"version\"") {
            let wanted = format!("{}:{}", &found[1], &found[2]);
            assert!(compact.contains(&wanted), "the Tessel layout's clock has no {wanted}");
            seen += 1;
        }
        assert_eq!(seen, 10, "every clock preference is set");
    }

    #[test]
    fn setting_up_twice_changes_nothing() {
        let home = home("twice");
        let (files, _) = plan(&home).unwrap();
        for (path, data, mode) in &files {
            fsops::atomic_write(path, data, *mode).unwrap();
        }
        let (again, _) = plan(&home).unwrap();
        let unchanged = |name: &str| file(&files, name) == file(&again, name);
        let same = unchanged("rc.xml") && unchanged("menu.xml");
        std::fs::remove_dir_all(&home).unwrap();
        assert!(same);
    }

    #[test]
    fn an_existing_config_keeps_its_own_choices() {
        let home = home("existing");
        let labwc = home.join(".config/tessel-wc");
        std::fs::create_dir_all(&labwc).unwrap();
        std::fs::write(labwc.join("rc.xml"), "<labwc_config><keyboard><default/><keybind key=\"Print\"><action name=\"Execute\" command=\"my-shot\"/></keybind></keyboard></labwc_config>").unwrap();
        let (files, _) = plan(&home).unwrap();
        let rc = file(&files, "rc.xml");
        std::fs::remove_dir_all(&home).unwrap();
        assert!(rc.contains("my-shot") && rc.contains("key=\"W-l\""), "{rc}");
        assert!(!rc.contains("tessel-capture") && !rc.contains("A-Tab") && !rc.contains("promptCommand"), "defaults must not be merged in:\n{rc}");
    }
}

#[cfg(test)]
mod numlock_tests {
    use super::*;

    fn edit(text: &str) -> String {
        edit_rc(text, Path::new("/home/example")).unwrap().0
    }

    #[test]
    fn a_keyboard_section_without_numlock_gets_it_on_once() {
        let text = edit("<labwc_config>\n  <keyboard>\n    <default/>\n  </keyboard>\n</labwc_config>\n");
        assert_eq!(text.matches("<numlock>").count(), 1, "{text}");
        let after_default = text.find("<default/>").unwrap() + "<default/>".len();
        assert!(text[after_default..].starts_with("\n    <numlock>on</numlock>\n    <!-- Tessel keybindings begin"), "{text}");
        assert_eq!(edit(&text), text, "a second sign-in changes nothing");
        for missing in ["<labwc_config>\n</labwc_config>\n", "<labwc_config><keyboard/></labwc_config>"] {
            let text = edit(missing);
            assert_eq!(text.matches("<numlock>on</numlock>").count(), 1, "{text}");
            xml::parse(&text).unwrap();
        }
    }

    #[test]
    fn an_existing_numlock_is_kept_as_it_is() {
        for element in ["<numlock>off</numlock>", "<numlock>on</numlock>", "<NumLock> No </NumLock>", "<numlock/>", "<numlock >yes</numlock >"] {
            let rc = format!("<labwc_config>\n  <keyboard>\n    {element}\n    <default/>\n  </keyboard>\n</labwc_config>\n");
            let text = edit(&rc);
            assert!(text.contains(element), "{text}");
            assert_eq!(text.to_lowercase().matches("numlock").count(), rc.to_lowercase().matches("numlock").count(), "{text}");
            assert_eq!(edit(&text), text);
        }
        let attribute = "<labwc_config><keyboard numlock=\"off\"><default/></keyboard></labwc_config>";
        assert!(!edit(attribute).contains("<numlock>"));
    }

    #[test]
    fn a_commented_numlock_does_not_count() {
        let text = edit("<labwc_config><keyboard><!-- <numlock>off</numlock> --><default/></keyboard></labwc_config>");
        assert!(text.contains("<!-- <numlock>off</numlock> -->") && text.contains("<default/>\n    <numlock>on</numlock>"), "{text}");
    }

    #[test]
    fn the_default_rc_has_numlock_on() {
        assert_eq!(DEFAULT_RC.matches("<numlock>on</numlock>").count(), 1);
        assert_eq!(edit(&default_file(DEFAULT_RC, DEFAULT_PATHS)).matches("numlock").count(), 2);
    }
}

#[cfg(test)]
mod title_font_tests {
    use super::*;

    fn fonts(text: &str) -> Vec<Vec<String>> {
        let document = xml::parse(text).unwrap();
        let theme = xml::findall(document.root_element(), "theme").next().unwrap();
        xml::findall(theme, "font")
            .map(|f| ["name", "size", "slant", "weight"].iter().map(|k| xml::findtext(f, k).unwrap_or_default()).collect())
            .collect()
    }

    #[test]
    fn a_title_font_chosen_in_global_settings_keeps_its_weight_and_slant() {
        let chosen = "<labwc_config>\n  <theme>\n    <font place=\"ActiveWindow\">\n      <name>DejaVu Serif</name>\n      <size>12</size>\n      \
                      <slant>italic</slant>\n      <weight>bold</weight>\n    </font>\n    <font place=\"InactiveWindow\">\n      \
                      <name>DejaVu Serif</name>\n      <size>12</size>\n      <slant>italic</slant>\n      <weight>bold</weight>\n    </font>\n  \
                      </theme>\n</labwc_config>\n";
        let result = edit_theme(chosen).unwrap();
        assert_eq!(fonts(&result), vec![vec!["DejaVu Serif", "12", "italic", "bold"]; 2]);
        assert_eq!(edit_theme(&result).unwrap(), result);
    }

    #[test]
    fn a_title_font_without_a_slant_gets_the_desktop_weight() {
        let old = "<labwc_config>\n  <theme>\n    <font place=\"ActiveWindow\">\n      <name>Noto Sans</name>\n      <size>11</size>\n      \
                   <weight>bold</weight>\n    </font>\n  </theme>\n</labwc_config>\n";
        let result = edit_theme(old).unwrap();
        assert_eq!(fonts(&result), vec![vec!["Noto Sans", "11", "", "SemiBold"]; 2]);
    }
}

#[cfg(test)]
mod keybinding_table_tests {
    use super::*;

    /// The rows as they were rendered before the table moved to tessel-core.
    #[test]
    fn keybinding_rows_are_rendered_unchanged() {
        let rows = keybindings();
        assert_eq!(rows.len(), 48);
        let row = |i: usize| (rows[i].0.as_str(), rows[i].1.as_str());
        assert_eq!(row(0), ("W-l", format!(r#"<action name="Execute" command="{LOCK}"/>"#).as_str()));
        assert_eq!(row(1), ("C-A-Delete", format!(r#"<action name="Execute" command="{ACTION} session-menu"/>"#).as_str()));
        assert_eq!(row(2), ("W-Return", format!(r#"<action name="Execute" command="{ACTION} terminal"/>"#).as_str()));
        assert_eq!(row(4), ("W-e", format!(r#"<action name="Execute" command="{ACTION} files"/>"#).as_str()));
        assert_eq!(row(5), ("W-i", format!(r#"<action name="Execute" command="{ACTION} settings"/>"#).as_str()));
        // Shift+volume keys: 1 % steps (issue #72).
        assert_eq!(row(15), ("S-XF86AudioLowerVolume", format!(r#"<action name="Execute" command="{ACTION} fine-volume-down"/>"#).as_str()));
        assert_eq!(row(16), ("S-XF86AudioRaiseVolume", format!(r#"<action name="Execute" command="{ACTION} fine-volume-up"/>"#).as_str()));
        assert_eq!(row(18), ("XF86MonBrightnessDown", format!(r#"<action name="Execute" command="{ACTION} brightness-down"/>"#).as_str()));
        assert_eq!(row(19), ("W-C-Left", r#"<action name="GoToDesktop" to="left"/>"#));
        assert_eq!(row(22), ("C-A-Right", r#"<action name="GoToDesktop" to="right"/>"#));
        assert_eq!(row(23), ("W-1", r#"<action name="GoToDesktop" to="1"/>"#));
        assert_eq!(row(32), ("W-0", r#"<action name="GoToDesktop" to="10"/>"#));
        assert_eq!(row(33), ("W-S-1", r#"<action name="SendToDesktop" to="1"/>"#));
        assert_eq!(row(42), ("W-S-0", r#"<action name="SendToDesktop" to="10"/>"#));
        // Activities (issue #126), after the window menu.
        assert_eq!(row(44), ("W-S-w", format!(r#"<action name="Execute" command="{}"/>"#,
                                               format!("{} show-activities", tessel_core::session_keys::SHELL_CLI)).as_str()));
        // The previous and next monitor (issue #115), the snap layout editor (issue #114).
        assert_eq!(row(45), ("W-S-Left", r#"<action name="MoveToOutput" direction="previous"/>"#));
        assert_eq!(row(46), ("W-S-Right", r#"<action name="MoveToOutput" direction="next"/>"#));
        assert_eq!(row(47), ("W-S-t", format!(r#"<action name="Execute" command="{ACTION} snap-editor"/>"#).as_str()));
        let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys[..19], ["W-l", "C-A-Delete", "W-Return", "W-slash", "W-e", "W-i", "XF86PowerOff", "XF86AudioPlay", "XF86AudioPause",
                                "XF86AudioNext", "XF86AudioPrev", "XF86AudioStop", "XF86AudioLowerVolume", "XF86AudioRaiseVolume",
                                "XF86AudioMute", "S-XF86AudioLowerVolume", "S-XF86AudioRaiseVolume", "XF86MonBrightnessUp",
                                "XF86MonBrightnessDown"]);
        assert_eq!((BLOCK_BEGIN, BLOCK_END), ("<!-- Tessel keybindings begin", "<!-- Tessel keybindings end -->"));
    }
}

#[cfg(test)]
mod window_drag_migration_tests {
    use super::*;

    /// The `<mouse>` section of the rc.xml template before Super became the only default.
    const OLD_MOUSE: &str = r#"  <mouse>
    <default />
    <!-- Move any window, including fullscreen windows, with Alt+left-drag. -->
    <context name="Frame">
      <mousebind button="A-Left" action="Press">
        <action name="Focus"/>
        <action name="Raise"/>
      </mousebind>
      <mousebind button="A-Left" action="Drag">
        <action name="Move"/>
      </mousebind>
    </context>
    <!-- A desktop right click outside Tessel's desktop surface. -->
    <context name="Root">
      <mousebind button="Right" action="Press">
        <action name="ShowMenu" menu="right-click-menu"/>
      </mousebind>
    </context>
  </mouse>
"#;

    const NEW_MOUSE: &str = r#"  <mouse>
    <default />
    <!-- A desktop right click outside Tessel's desktop surface. -->
    <context name="Root">
      <mousebind button="Right" action="Press">
        <action name="ShowMenu" menu="right-click-menu"/>
      </mousebind>
    </context>
  </mouse>
"#;

    fn rc(mouse: &str) -> String {
        format!("<?xml version=\"1.0\"?>\n<!-- mine -->\n<labwc_config>\n  <core><gap>4</gap></core>\n{mouse}  <libinput/>\n</labwc_config>\n")
    }

    #[test]
    fn the_old_template_alt_drag_is_removed_and_nothing_else() {
        assert_eq!(drop_template_alt_drag(&rc(OLD_MOUSE)), rc(NEW_MOUSE));
        assert_eq!(drop_template_alt_drag(&rc(NEW_MOUSE)), rc(NEW_MOUSE));
        // The shipped template no longer has it.
        assert!(!DEFAULT_RC.contains("A-Left") && DEFAULT_RC.contains(NEW_MOUSE), "{DEFAULT_RC}");
        // Other indentation and line breaks of the same elements.
        let compact = OLD_MOUSE.replace("\n      ", "").replace("\n        ", "");
        assert!(compact.contains("<context name=\"Frame\"><mousebind"), "{compact}");
        assert_eq!(drop_template_alt_drag(&rc(&compact)), rc(&NEW_MOUSE.replace("\n      ", "").replace("\n        ", "")));
    }

    #[test]
    fn anything_the_user_changed_or_chose_stays() {
        // A window drag block: the mode was chosen in Global Settings.
        let block = tessel_core::session_keys::window_drag_xml("alt").unwrap();
        let chosen = rc(&OLD_MOUSE.replace("  </mouse>", &format!("    {block}\n  </mouse>")));
        assert_eq!(drop_template_alt_drag(&chosen), chosen);
        // Edited: another action, another button, an extra binding, commented out.
        for edited in [OLD_MOUSE.replace("<action name=\"Raise\"/>", "<action name=\"Lower\"/>"),
                       OLD_MOUSE.replacen("A-Left", "W-A-Left", 1),
                       OLD_MOUSE.replace("        <action name=\"Move\"/>\n", "        <action name=\"Move\"/>\n        <action name=\"Raise\"/>\n"),
                       OLD_MOUSE.replace("    <context name=\"Frame\">", "    <!-- <context name=\"Frame\">").replacen("    </context>", "    </context> -->", 1)
                           .replace("<!-- Move any window, including fullscreen windows, with Alt+left-drag. -->", "")] {
            assert_eq!(drop_template_alt_drag(&rc(&edited)), rc(&edited), "{edited}");
        }
        // Twice (copied by hand): which one is the template's is unknown.
        let twice = OLD_MOUSE.replace("  </mouse>", &OLD_MOUSE[OLD_MOUSE.find("    <!-- Move").unwrap()..OLD_MOUSE.find("    <!-- A desktop").unwrap()]) + "  </mouse>\n";
        assert_eq!(drop_template_alt_drag(&rc(&twice)), rc(&twice));
    }

    #[test]
    fn configure_session_removes_it_from_an_existing_rc() {
        let home = Path::new("/home/example");
        let old = rc(&format!("  <keyboard>\n    <default/>\n  </keyboard>\n{OLD_MOUSE}"));
        let (text, _) = edit_rc(&old, home).unwrap();
        assert!(!text.contains("button=\"A-Left\"") && text.contains("<context name=\"Root\">"), "{text}");
        let (again, _) = edit_rc(&text, home).unwrap();
        assert_eq!(again, text);
        let (fresh, _) = edit_rc(&rc(&format!("  <keyboard>\n    <default/>\n  </keyboard>\n{NEW_MOUSE}")), home).unwrap();
        assert_eq!(text, fresh);
    }

    /// Issue #53: reinstalling keeps the keys and the keybind attributes of the suite rows.
    #[test]
    fn suite_row_keys_and_attributes_survive_a_reinstall() {
        let home = Path::new("/home/example");
        let (text, _) = edit_rc(&keyboard(""), home).unwrap();
        let rebound = text.replacen("<keybind key=\"W-l\">", "<keybind key=\"W-C-l\" overrideInhibition=\"yes\" allowWhenLocked='yes'>", 1)
            .replacen("<keybind key=\"W-e\">", "<keybind onRelease=\"yes\"  key=\"W-S-e\">", 1);
        let (again, _) = edit_rc(&rebound, home).unwrap();
        assert!(again.contains("<keybind key=\"W-C-l\" overrideInhibition=\"yes\" allowWhenLocked='yes'><action"), "{again}");
        assert!(again.contains("<keybind key=\"W-S-e\" onRelease=\"yes\"><action"), "{again}");
        assert_eq!(edit_rc(&again, home).unwrap().0, again, "a second run changes nothing");
        assert_eq!(other_attributes("<keybind key=\"a\"/>"), "");
        assert_eq!(other_attributes("<keybind\n  key=\"a\" layoutDependent=\"no\"><action name=\"Close\"/></keybind>"), " layoutDependent=\"no\"");
    }

    /// Issue #53: the changed-defaults block of Global Settings stays first and is never rewritten.
    #[test]
    fn changed_defaults_stay_first_and_win_their_key() {
        let home = Path::new("/home/example");
        let block = format!("{CHANGED_DEFAULTS_BEGIN}\n    <keybind key=\"A-F4\"/>\n    <keybind key=\"W-Return\"/>\n    \
                             <keybind key=\"W-e\" tesselDefault=\"A-F4\" overrideInhibition=\"yes\"><action name=\"Close\"/></keybind>\n    {CHANGED_DEFAULTS_END}");
        let rc = format!("<labwc_config>\n  <keyboard>\n    <default/>\n    {block}\n  </keyboard>\n</labwc_config>\n");
        let (text, skipped) = edit_rc(&rc, home).unwrap();
        // The moved default on W-e wins its key; the empty keybinds skip nothing.
        assert_eq!(skipped, ["W-e"]);
        assert!(text.contains(&format!("<default/>\n    <numlock>on</numlock>\n    {block}\n    {BLOCK_BEGIN}")), "{text}");
        let suite = &text[text.find(BLOCK_BEGIN).unwrap()..text.find(BLOCK_END).unwrap()];
        assert!(suite.contains("key=\"W-Return\"") && !suite.contains("key=\"W-e\""), "{suite}");
        assert_eq!(edit_rc(&text, home).unwrap().0, text);
        assert!(edit_rc(&rc.replace(CHANGED_DEFAULTS_END, ""), home).is_err());
    }

    fn keyboard(custom: &str) -> String {
        format!("<labwc_config>\n  <keyboard>\n    <default/>\n    {CUSTOM_BEGIN}\n    {custom}\n    {CUSTOM_END}\n  </keyboard>\n</labwc_config>\n")
    }

    #[test]
    fn shortcuts_added_in_settings_are_kept_and_win_their_key() {
        let home = Path::new("/home/example");
        // On a suite key, with a command that looks like a suite one: kept, the suite row skipped.
        let custom = format!("<keybind key=\"W-e\" tesselName=\"My &amp; files\"><action name=\"Execute\" command=\"{ACTION} files\"/></keybind>\n    \
                              <keybind key=\"W-b\" tesselName=\"Browser\"><action name=\"Execute\" command=\"gtk4-launch firefox.desktop\"/></keybind>");
        let (text, skipped) = edit_rc(&keyboard(&custom), home).unwrap();
        assert_eq!(skipped, ["W-e"]);
        assert!(text.contains(&format!("    {CUSTOM_BEGIN}\n    {custom}\n    {CUSTOM_END}\n")), "{text}");
        let block = &text[text.find(BLOCK_BEGIN).unwrap()..text.find(BLOCK_END).unwrap()];
        assert!(!block.contains("key=\"W-e\"") && block.contains("key=\"W-i\""), "{block}");
        assert_eq!(edit_rc(&text, home).unwrap().0, text);
        // Broken markers are reported, not repaired.
        assert!(edit_rc(&keyboard("").replace(CUSTOM_END, ""), home).is_err());
    }
}
