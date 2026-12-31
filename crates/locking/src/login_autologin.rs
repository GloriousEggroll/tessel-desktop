//! Automatic sign-in for Tessel Login: greetd's `[initial_session]` section in
//! `/etc/greetd/tessel-config.toml` (Tessel's own greetd configuration; greetd's
//! `/etc/greetd/config.toml` is never read or written here).
//!
//! greetd runs the initial session once per boot (its runfile,
//! `/run/tessel-login.run`, marks it done), without asking for a password.
//! Signing out, or greetd restarting, shows the login screen as usual.
//!
//! Global Settings → Login Screen reads the section with [`read`] and turns it on
//! or off through `tessel-login-helper` (`{"autologin": …}`), which edits the
//! file with [`with_autologin`]: only the `[initial_session]` lines change,
//! every other line and comment stays as it is.
//!
//! The session command is the one the greeter sends greetd for the same session
//! ([`Session::request`]: `tessel-start-session` with the session's `Exec=`
//! words, shell-quoted), with the session's environment, which greetd's
//! configuration has no key for, set by `/usr/bin/env` in front of it.
//!
//! Only plain std + serde_json: the root helper compiles this file directly
//! (`#[path]`), without linking GTK.
use crate::login_model::{Session, User};

/// Tessel Login's greetd configuration (packaged `%config(noreplace)`).
pub const GREETD_CONFIG: &str = "/etc/greetd/tessel-config.toml";
/// Local accounts: only these may be signed in automatically.
pub const PASSWD: &str = "/etc/passwd";
/// The greetd section for automatic sign-in.
pub const SECTION: &str = "initial_session";
/// Sets the session's environment in front of `tessel-start-session`. An
/// absolute path: greetd starts the command with no `PATH`.
pub const ENV: &str = "/usr/bin/env";
/// Lowest uid of an account that may be signed in automatically.
pub const MIN_UID: u32 = 1000;
/// Largest configuration file the helper edits.
pub const MAX_BYTES: u64 = 65536;

/// The `[initial_session]` settings: who is signed in, and greetd's command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoLogin {
    pub user: String,
    pub command: String,
}

/// A user name safe to put in greetd's configuration and to look up: 1–32
/// characters of `A–Z a–z 0–9 _ . -`, not starting with `-` or `.`.
pub fn valid_username(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && !name.starts_with(['-', '.'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

fn login_shell(shell: &str) -> bool {
    !shell.is_empty() && shell.starts_with('/')
        && !["nologin", "false", "true", "sync", "shutdown", "halt"].iter().any(|name| shell.rsplit('/').next() == Some(name))
}

/// The accounts of a passwd file that may be signed in automatically: uid
/// [`MIN_UID`]–65533, a login shell (not nologin/false), a [`valid_username`].
/// Sorted by display name, like the greeter's list.
pub fn local_users(passwd: &str) -> Vec<User> {
    let mut users: Vec<User> = passwd.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() != 7 || !valid_username(fields[0]) {
            return None;
        }
        let uid: u32 = fields[2].parse().ok()?;
        if !(MIN_UID..65534).contains(&uid) || !login_shell(fields[6]) {
            return None;
        }
        let name = fields[4].split(',').next().unwrap_or_default().trim();
        Some(User { username: fields[0].to_owned(), name: if name.is_empty() { fields[0].to_owned() } else { name.to_owned() } })
    }).collect();
    let mut seen = Vec::new();
    users.retain(|user| if seen.contains(&user.username) { false } else { seen.push(user.username.clone()); true });
    users.sort_by_key(|user| tessel_core::pyjson::casefold(&user.name));
    users
}

/// greetd's command for signing in to `session` automatically: what the greeter
/// sends for it (`tessel-start-session …`, which reads /etc/profile and
/// ~/.profile and starts the session bus), with the greeter's session
/// environment set by `/usr/bin/env`. greetd runs it with `/bin/sh -c`.
pub fn session_command(session: &Session) -> String {
    let request = session.request();
    let mut words = vec![ENV.to_owned()];
    words.extend(request["env"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(str::to_owned));
    let command = request["cmd"][0].as_str().unwrap_or_default();
    format!("{} {command}", tessel_core::shell::shell_join(&words))
}

/// The installed session `command` starts, if it is one of `sessions`' commands.
pub fn session_for<'a>(command: &str, sessions: &'a [Session]) -> Option<&'a Session> {
    sessions.iter().find(|session| session_command(session) == command)
}

/// A TOML basic string: `"`, `\` and control characters escaped.
pub fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One TOML string value (basic or literal, single-line) at the start of
/// `text`, and what follows it.
fn parse_string(text: &str) -> Option<(String, &str)> {
    let mut chars = text.char_indices();
    match chars.next()? {
        (_, '\'') => {
            let end = text[1..].find('\'')? + 1;
            let value = &text[1..end];
            (!value.contains(['\n', '\r'])).then(|| (value.to_owned(), &text[end + 1..]))
        }
        (_, '"') => {
            let mut value = String::new();
            while let Some((at, c)) = chars.next() {
                match c {
                    '"' => return Some((value, &text[at + 1..])),
                    '\\' => match chars.next()?.1 {
                        '"' => value.push('"'),
                        '\\' => value.push('\\'),
                        'n' => value.push('\n'),
                        't' => value.push('\t'),
                        'r' => value.push('\r'),
                        'b' => value.push('\u{8}'),
                        'f' => value.push('\u{c}'),
                        e @ ('u' | 'U') => {
                            let digits: String = (0..if e == 'u' { 4 } else { 8 }).filter_map(|_| chars.next().map(|(_, c)| c)).collect();
                            value.push(char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?);
                        }
                        _ => return None,
                    },
                    '\n' | '\r' => return None,
                    c => value.push(c),
                }
            }
            None
        }
        _ => None,
    }
}

/// Blank or only a comment.
fn is_blank(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// The table name of a `[table]` or `[[table]]` header line (`(name, array)`).
fn header(line: &str) -> Option<(String, bool)> {
    let line = line.trim();
    if !line.starts_with('[') {
        return None;
    }
    let array = line.starts_with("[[");
    let inner = &line[if array { 2 } else { 1 }..];
    let close = inner.find(']')?;
    let name = inner[..close].trim();
    let name = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')).unwrap_or(name);
    Some((name.to_owned(), array))
}

/// The bare key of a `key = value` line, and the value text.
fn key_value(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    let key = key.strip_prefix('"').and_then(|k| k.strip_suffix('"')).unwrap_or(key);
    Some((key, value.trim()))
}

/// The file split into lines (with their line ends), and the `[initial_session]`
/// section: `(header line, end)`, where `end` is after its last key line
/// (blank and comment lines after it, before the next table, are not part of it).
struct Layout<'a> {
    lines: Vec<&'a str>,
    section: Option<(usize, usize)>,
}

fn layout(text: &str) -> Result<Layout<'_>, String> {
    if text.contains("\"\"\"") || text.contains("'''") {
        return Err("The login screen's greetd configuration uses multi-line strings; edit it by hand".into());
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut section: Option<(usize, usize)> = None;
    let mut table = String::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some((name, array)) = header(line) {
            if name == SECTION || name.starts_with("initial_session.") {
                if array || name != SECTION || section.is_some() {
                    return Err("The login screen's greetd configuration has more than one [initial_session]; edit it by hand".into());
                }
                section = Some((index, index + 1));
            }
            table = name;
            continue;
        }
        if is_blank(line) {
            continue;
        }
        if table.is_empty() && key_value(line).is_some_and(|(key, _)| key == SECTION || key.starts_with("initial_session.")) {
            return Err("The login screen's greetd configuration sets initial_session another way; edit it by hand".into());
        }
        if table == SECTION {
            if let Some((_, end)) = section.as_mut() {
                *end = index + 1;
            }
        }
    }
    Ok(Layout { lines, section })
}

/// The `[initial_session]` of a greetd configuration: `None` when there is none.
pub fn read(text: &str) -> Result<Option<AutoLogin>, String> {
    let layout = layout(text)?;
    let Some((start, end)) = layout.section else { return Ok(None) };
    let (mut user, mut command) = (None, None);
    for line in &layout.lines[start + 1..end] {
        if is_blank(line) {
            continue;
        }
        let Some((key, value)) = key_value(line) else { return Err("Invalid [initial_session] in the greetd configuration".into()) };
        let slot = match key {
            "user" => &mut user,
            "command" => &mut command,
            _ => continue,
        };
        let Some((value, rest)) = parse_string(value) else { return Err(format!("Invalid {key} in [initial_session]")) };
        if slot.is_some() || !is_blank(rest) {
            return Err(format!("Invalid {key} in [initial_session]"));
        }
        *slot = Some(value);
    }
    match (user, command) {
        (Some(user), Some(command)) => Ok(Some(AutoLogin { user, command })),
        _ => Err("Incomplete [initial_session] in the greetd configuration".into()),
    }
}

/// `text` with `[initial_session]` set to `value` (`None`: removed). Every
/// other line is kept byte for byte; in an existing section only the `command`
/// and `user` lines are replaced. Turning it on and off again gives back the
/// original text.
pub fn with_autologin(text: &str, value: Option<&AutoLogin>) -> Result<String, String> {
    read(text)?; // refuses what it cannot edit safely
    let layout = layout(text)?;
    let lines = &layout.lines;
    let keys = |value: &AutoLogin| format!("command = {}\nuser = {}\n", toml_string(&value.command), toml_string(&value.user));
    let mut out = String::with_capacity(text.len() + 256);
    match (layout.section, value) {
        (None, None) => return Ok(text.to_owned()),
        (None, Some(value)) => {
            out.push_str(text);
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                out.push('\n');
            }
            out.push_str("[initial_session]\n");
            out.push_str(&keys(value));
        }
        (Some((start, end)), None) => {
            // The blank line written before the section goes with it when nothing follows.
            let start = if end == lines.len() && start > 0 && lines[start - 1].trim().is_empty() { start - 1 } else { start };
            lines[..start].iter().for_each(|line| out.push_str(line));
            lines[end..].iter().for_each(|line| out.push_str(line));
        }
        (Some((start, end)), Some(value)) => {
            lines[..=start].iter().for_each(|line| out.push_str(line));
            if !lines[start].ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&keys(value));
            for line in &lines[start + 1..end] {
                if is_blank(line) || !key_value(line).is_some_and(|(key, _)| key == "command" || key == "user") {
                    out.push_str(line);
                    if !line.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            lines[end..].iter().for_each(|line| out.push_str(line));
        }
    }
    if read(&out)? != value.cloned() {
        return Err("Could not update the greetd configuration".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGED: &str = include_str!("../../../packaging/defaults/etc/greetd/tessel-config.toml");

    fn tessel() -> Session {
        Session { ident: "tessel".into(), name: "Tessel".into(), argv: vec!["/usr/lib/tessel/tessel-session-launch".into()],
                  desktops: "Tessel:wlroots".into() }
    }

    #[test]
    fn the_command_is_the_greeters_with_its_environment() {
        let start = crate::login_model::START_SESSION;
        let transition = crate::login_model::SESSION_TRANSITION;
        assert_eq!(session_command(&tessel()), format!("/usr/bin/env XDG_SESSION_TYPE=wayland XDG_SESSION_DESKTOP=tessel \
XDG_CURRENT_DESKTOP=Tessel:wlroots DESKTOP_SESSION=tessel {start} /usr/lib/tessel/tessel-session-launch --startup {transition}"));
        // Shell syntax in a session file stays words for greetd's sh -c.
        let odd = Session { ident: "odd;x".into(), name: "Odd".into(), argv: vec!["/opt/a b/run".into(), "$(id)".into(), "it's".into(), "a\nb".into()],
                            desktops: "K D E".into() };
        let command = session_command(&odd);
        let words = crate::login_model::shlex_split(&command).unwrap();
        assert_eq!(words, ["/usr/bin/env", "XDG_SESSION_TYPE=wayland", "XDG_SESSION_DESKTOP=odd;x", "XDG_CURRENT_DESKTOP=K D E",
                           "DESKTOP_SESSION=odd;x", start, "/opt/a b/run", "$(id)", "it's", "a\nb"]);
        assert_eq!(session_for(&command, &[tessel(), odd.clone()]), Some(&odd));
        assert_eq!(session_for("sway", &[tessel(), odd]), None);
    }

    #[test]
    fn on_and_off_keeps_every_other_line() {
        assert_eq!(read(PACKAGED).unwrap(), None);
        let value = AutoLogin { user: "anna".into(), command: session_command(&tessel()) };
        let on = with_autologin(PACKAGED, Some(&value)).unwrap();
        assert!(on.starts_with(PACKAGED));
        assert_eq!(&on[PACKAGED.len()..], format!("\n[initial_session]\ncommand = {}\nuser = \"anna\"\n", toml_string(&value.command)));
        assert_eq!(read(&on).unwrap(), Some(value.clone()));
        assert_eq!(with_autologin(&on, Some(&value)).unwrap(), on, "unchanged when set again");
        let off = with_autologin(&on, None).unwrap();
        assert_eq!(off, PACKAGED);
        assert_eq!(with_autologin(PACKAGED, None).unwrap(), PACKAGED);
        // No newline at the end, or an empty file.
        assert_eq!(with_autologin("[terminal]\nvt = 1", Some(&value)).unwrap(),
                   format!("[terminal]\nvt = 1\n\n[initial_session]\ncommand = {}\nuser = \"anna\"\n", toml_string(&value.command)));
        assert_eq!(with_autologin("", Some(&value)).unwrap(), format!("[initial_session]\ncommand = {}\nuser = \"anna\"\n", toml_string(&value.command)));
    }

    #[test]
    fn an_existing_section_is_edited_in_place() {
        let text = "# top\n[terminal]\nvt = 1\n\n[initial_session] # mine\n# who\nuser = 'zed'  # comment\nservice = \"tessel-login\"\ncommand = \"sway\"\n\n# about greeter\n[default_session]\ncommand = \"greeter\"\n";
        assert_eq!(read(text).unwrap(), Some(AutoLogin { user: "zed".into(), command: "sway".into() }));
        let value = AutoLogin { user: "anna".into(), command: "run \"x\" \\ y".into() };
        let on = with_autologin(text, Some(&value)).unwrap();
        assert_eq!(on, "# top\n[terminal]\nvt = 1\n\n[initial_session] # mine\ncommand = \"run \\\"x\\\" \\\\ y\"\nuser = \"anna\"\n# who\nservice = \"tessel-login\"\n\n# about greeter\n[default_session]\ncommand = \"greeter\"\n");
        assert_eq!(read(&on).unwrap(), Some(value));
        // Off: the section goes, the comment before the next table stays.
        assert_eq!(with_autologin(text, None).unwrap(), "# top\n[terminal]\nvt = 1\n\n\n# about greeter\n[default_session]\ncommand = \"greeter\"\n");
        // The default session's command is never mistaken for the initial one.
        assert_eq!(read("[default_session]\ncommand = \"x\"\nuser = \"greetd\"\n").unwrap(), None);
    }

    #[test]
    fn toml_strings_round_trip() {
        for text in ["plain", "quote \" and \\ backslash", "line\nbreak\ttab\r", "\u{1}\u{7f} control", "ü 😀 '$(id)'", ""] {
            let quoted = toml_string(text);
            assert!(!quoted[1..quoted.len() - 1].contains(['\n', '\r']));
            assert_eq!(parse_string(&quoted), Some((text.to_owned(), "")), "{quoted}");
        }
        assert_eq!(parse_string("'C:\\x' # c"), Some(("C:\\x".into(), " # c")));
        assert_eq!(parse_string("\"\\u00e9\\U0001F600\""), Some(("é😀".into(), "")));
        for bad in ["\"open", "'open", "\"\\q\"", "bare", "\"\\u12\""] {
            assert_eq!(parse_string(bad), None, "{bad}");
        }
        // A value that would end the string early and add a key is escaped.
        let value = AutoLogin { user: "anna".into(), command: "x\"\nuser = \"root".into() };
        let on = with_autologin(PACKAGED, Some(&value)).unwrap();
        assert_eq!(read(&on).unwrap(), Some(value));
        assert_eq!(on.lines().filter(|line| line.starts_with("user = ")).count(), 2, "greeter and initial session only");
        assert!(on.ends_with("command = \"x\\\"\\nuser = \\\"root\"\nuser = \"anna\"\n"), "{on}");
    }

    #[test]
    fn files_it_cannot_edit_safely_are_refused() {
        let value = AutoLogin { user: "anna".into(), command: "sway".into() };
        for text in ["[initial_session]\ncommand = \"a\"\nuser = \"b\"\n[initial_session]\ncommand = \"a\"\nuser = \"b\"\n",
                     "[[initial_session]]\ncommand = \"a\"\n", "initial_session.user = \"root\"\n", "[initial_session.x]\n",
                     "[initial_session]\ncommand = \"\"\"\nx\"\"\"\nuser = \"b\"\n", "[initial_session]\ncommand = \"a\"\n",
                     "[initial_session]\ncommand = \"a\"\nuser = \"b\"\nuser = \"c\"\n", "[initial_session]\ncommand = a\nuser = \"b\"\n",
                     "[initial_session]\ncommand = \"a\" junk\nuser = \"b\"\n", "[initial_session]\nnonsense\n"] {
            assert!(read(text).is_err(), "{text}");
            assert!(with_autologin(text, Some(&value)).is_err(), "{text}");
            assert!(with_autologin(text, None).is_err(), "{text}");
        }
    }

    #[test]
    fn only_local_login_accounts() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\nbin:x:1:1:bin:/bin:/sbin/nologin\nzed:x:1000:1000:Zed Last,,,:/home/zed:/bin/bash\n\
anna:x:1001:1001::/home/anna:/usr/bin/zsh\nsvc:x:1002:1002::/:/usr/sbin/nologin\nnf:x:1003:1003::/:/bin/false\nnobody:x:65534:65534::/:/bin/bash\n\
low:x:999:999::/:/bin/bash\nbad;name:x:1004:1004::/:/bin/bash\n-dash:x:1005:1005::/:/bin/bash\nshort:x:1006\n\
noshell:x:1007:1007::/:\nzed:x:1008:1008:Dup:/:/bin/bash\n+nis::::::\nrel:x:1009:1009::/:bash\n";
        let users: Vec<(String, String)> = local_users(passwd).into_iter().map(|u| (u.username, u.name)).collect();
        assert_eq!(users, [("anna".to_owned(), "anna".to_owned()), ("zed".to_owned(), "Zed Last".to_owned())]);
        for name in ["anna", "Bob", "a.b-c_d", "x1"] {
            assert!(valid_username(name), "{name}");
        }
        for name in ["", "-x", ".x", "a b", "a;b", "a\"b", "a\nb", "root$", &"a".repeat(33)] {
            assert!(!valid_username(name), "{name}");
        }
    }
}
