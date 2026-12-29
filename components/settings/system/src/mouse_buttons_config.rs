//! Extra mouse buttons (issue #117): what the side and other extra buttons of
//! every mouse do. A managed block in rc.xml's `<mouse>` holds tessel-wc
//! mousebinds (context All, on press, so the application does not get the
//! button) and `<buttonMap>` entries (the button becomes another button). The
//! window drag block stays last; the rest of the file is kept byte for byte.
//!
//! ```xml
//! <mouse>
//!   <default/>
//!   <!-- Tessel mouse buttons begin -->
//!   <buttonMap button="Task" to="Middle"/>
//!   <context name="All">
//!     <mousebind button="Side" action="Press"><action name="SendKeys" keys="C-c"/></mousebind>
//!   </context>
//!   <!-- Tessel mouse buttons end -->
//!   <!-- Tessel window drag begin: alt --> … <!-- Tessel window drag end -->
//! </mouse>
//! ```
use tessel_core::session_keys::{gesture_action, WINDOW_DRAG_BEGIN};
use tessel_tiling::xml::{Element, Node};

use crate::compat::{self, local_lower, tag_end, value, Result};
use crate::workspace_config::{parse_section, Parsed};

pub const BEGIN: &str = "<!-- Tessel mouse buttons begin -->";
pub const END: &str = "<!-- Tessel mouse buttons end -->";
const BROKEN: &str = "The mouse buttons block in rc.xml was edited by hand; repair or remove it first.";

/// Linux codes of the buttons the page always lists (BTN_SIDE, BTN_EXTRA):
/// the back and forward thumb buttons of most mice.
pub const COMMON: [u32; 2] = [0x113, 0x114];
/// The lowest and highest code a button may have: BTN_SIDE and KEY_MAX.
/// Left, right and middle (0x110–0x112) cannot be changed here.
pub const FIRST: u32 = 0x113;
pub const LAST: u32 = 0x2ff;
const NAMES: [(u32, &str); 5] = [(0x113, "Side"), (0x114, "Extra"), (0x115, "Forward"), (0x116, "Back"), (0x117, "Task")];

/// What a button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    /// A middle click (`<buttonMap to="Middle">`).
    Middle,
    /// A key combination in tessel-wc's notation (`W-S-e`); a desktop
    /// shortcut runs, anything else goes to the focused window.
    Keys(String),
    /// A program and its arguments.
    Command(String),
    /// One of [`ACTIONS`] by id.
    Action(String),
}

/// The buttons rc.xml sets, by button code; a button not listed goes to the application.
pub type ButtonState = Vec<(u32, Binding)>;

/// The page's choices: id → label (translated by the page), in page order.
/// "default" removes the button's binding.
pub const KINDS: [(&str, &str); 4] = [
    ("default", "Default (the application decides)"), ("middle", "Middle click"), ("keys", "Keyboard shortcut"),
    ("command", "Run a command or application"),
];

/// Desktop actions a button can run: the touchpad gesture actions and the
/// next or previous monitor (issue #115).
pub const ACTIONS: [(&str, &str); 12] = [
    ("next-workspace", "Next workspace"), ("previous-workspace", "Previous workspace"), ("overview", "Window overview"),
    ("app-menu", "Application menu"), ("show-desktop", "Show the desktop"), ("maximize", "Maximize or restore window"),
    ("minimize", "Minimize window"), ("fullscreen", "Toggle fullscreen"), ("close", "Close window"), ("lock", "Lock screen"),
    ("next-monitor", "Move window to the next monitor"), ("previous-monitor", "Move window to the previous monitor"),
];

/// The tessel-wc action of a binding: (action name, attributes in order).
/// None for a middle click, an empty key or command, or an unknown action.
pub fn action_of(binding: &Binding) -> Option<(&'static str, Vec<(&'static str, String)>)> {
    match binding {
        Binding::Middle => None,
        Binding::Keys(keys) => (!compat::strip(keys).is_empty()).then(|| ("SendKeys", vec![("keys", compat::strip(keys).to_owned())])),
        Binding::Command(command) => {
            (!compat::strip(command).is_empty()).then(|| ("Execute", vec![("command", compat::strip(command).to_owned())]))
        }
        Binding::Action(id) => match id.as_str() {
            "next-monitor" => Some(("MoveToOutput", vec![("direction", "next".to_owned())])),
            "previous-monitor" => Some(("MoveToOutput", vec![("direction", "previous".to_owned())])),
            id => gesture_action(id),
        },
    }
}

/// The name rc.xml uses for a button: tessel-wc's word for it, or its code.
pub fn button_name(code: u32) -> String {
    NAMES.iter().find(|(c, _)| *c == code).map_or_else(|| code.to_string(), |(_, name)| (*name).to_owned())
}

/// A button name or code (decimal or 0x…) as tessel-wc reads it.
pub fn parse_button(name: &str) -> Option<u32> {
    let name = compat::strip(name);
    if let Some((code, _)) = NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)) {
        return Some(*code);
    }
    let code = match name.strip_prefix("0x").or_else(|| name.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => name.parse().ok()?,
    };
    (FIRST..=LAST).contains(&code).then_some(code)
}

/// The page's name of a button (translated by the page): `(text, number)`
/// where `{value1}` in the text is the number GTK and xev give the button.
pub fn button_label(code: u32) -> (&'static str, u32) {
    let text = match code {
        0x113 => "Back side button",
        0x114 => "Forward side button",
        0x115 => "Forward button",
        0x116 => "Back button",
        0x117 => "Task button",
        _ => "Button {value1}",
    };
    (text, code.saturating_sub(267))
}

fn parse(data: &[u8]) -> Result<Parsed> {
    parse_section(data, "mouse", "XML document types are not supported in mouse button settings.",
                  "Expected one labwc_config with at most one mouse section.")
}

/// `(start, end)` of the block (end just past the end marker) in the whole file.
fn block(data: &[u8], parsed: &Parsed) -> Result<Option<(usize, usize)>> {
    let Some((begin, end)) = parsed.span else { return Ok(None) };
    let Ok(text) = std::str::from_utf8(&data[begin..end]) else { return value("The mouse section of rc.xml is not valid UTF-8.") };
    let begins: Vec<usize> = text.match_indices(BEGIN).map(|(at, _)| at).collect();
    let ends: Vec<usize> = text.match_indices(END).map(|(at, _)| at).collect();
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        ([b], [e]) if b < e => Ok(Some((begin + b, begin + e + END.len()))),
        _ => value(BROKEN),
    }
}

fn elements(element: &Element) -> impl Iterator<Item = &Element> {
    element.children.iter().filter_map(|n| match n {
        Node::Element(e) => Some(e),
        _ => None,
    })
}

fn attribute<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element.attributes.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// One mousebind of the block as a binding.
fn read_mousebind(bind: &Element) -> Option<(u32, Binding)> {
    let button = parse_button(attribute(bind, "button")?)?;
    if !attribute(bind, "action")?.eq_ignore_ascii_case("Press") {
        return None;
    }
    let actions: Vec<&Element> = elements(bind).collect();
    let [action] = actions.as_slice() else { return None };
    if local_lower(&action.name) != "action" || elements(action).next().is_some() {
        return None;
    }
    let name = attribute(action, "name")?;
    let others: Vec<(String, String)> = action.attributes.iter().filter(|(n, _)| !n.eq_ignore_ascii_case("name"))
        .map(|(n, v)| (n.to_ascii_lowercase(), v.clone())).collect();
    // A desktop action first: some of them are Execute commands.
    for (id, _) in ACTIONS {
        let Some((wanted, attributes)) = action_of(&Binding::Action(id.to_owned())) else { continue };
        let attributes: Vec<(String, String)> = attributes.into_iter().map(|(n, v)| (n.to_owned(), v)).collect();
        if wanted.eq_ignore_ascii_case(name) && attributes == others {
            return Some((button, Binding::Action(id.to_owned())));
        }
    }
    match (name.to_ascii_lowercase().as_str(), others.as_slice()) {
        ("sendkeys", [(key, keys)]) if key == "keys" && !compat::strip(keys).is_empty() => Some((button, Binding::Keys(keys.clone()))),
        ("execute", [(key, command)]) if key == "command" && !compat::strip(command).is_empty() => {
            Some((button, Binding::Command(command.clone())))
        }
        _ => None,
    }
}

/// The block's bindings, and whether it holds `<default/>`.
fn read_block(data: &[u8], parsed: &Parsed) -> Result<(ButtonState, bool)> {
    let Some((start, end)) = block(data, parsed)? else { return Ok((Vec::new(), false)) };
    let mouse = compat::child_element(&parsed.doc.root, parsed.section.unwrap());
    let mut state: ButtonState = Vec::new();
    let mut has_default = false;
    let add = |state: &mut ButtonState, button: u32, binding: Binding| -> Result<()> {
        if state.iter().any(|(b, _)| *b == button) {
            return value(BROKEN);
        }
        state.push((button, binding));
        Ok(())
    };
    for child in elements(mouse).filter(|e| e.start > start && e.end < end) {
        match local_lower(&child.name).as_str() {
            "default" => has_default = true,
            "buttonmap" => {
                let button = attribute(child, "button").and_then(parse_button);
                let to = attribute(child, "to").unwrap_or_default();
                match button {
                    Some(button) if to.eq_ignore_ascii_case("Middle") && child.children.is_empty() => add(&mut state, button, Binding::Middle)?,
                    _ => return value(BROKEN),
                }
            }
            "context" if attribute(child, "name").is_some_and(|n| n.eq_ignore_ascii_case("All")) => {
                for bind in elements(child) {
                    if local_lower(&bind.name) != "mousebind" {
                        return value(BROKEN);
                    }
                    let (button, binding) = read_mousebind(bind).ok_or(compat::Error::Value(BROKEN.into()))?;
                    add(&mut state, button, binding)?;
                }
            }
            _ => return value(BROKEN),
        }
    }
    state.sort_by_key(|(button, _)| *button);
    Ok((state, has_default))
}

/// The buttons rc.xml sets (none without a block).
pub fn read_state(data: &[u8]) -> Result<ButtonState> {
    if compat::bytes_strip(data).is_empty() {
        return Ok(Vec::new());
    }
    let parsed = parse(data)?;
    Ok(read_block(data, &parsed)?.0)
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Refuse bindings that cannot be written: a button twice, a code out of
/// range, an empty key or command, an unknown action.
pub fn validate(state: &ButtonState) -> Result<()> {
    for (index, (button, binding)) in state.iter().enumerate() {
        if !(FIRST..=LAST).contains(button) {
            return value(format!("Mouse button {button} cannot be changed."));
        }
        if state[..index].iter().any(|(b, _)| b == button) {
            return value(format!("Mouse button {button} is listed twice."));
        }
        if *binding != Binding::Middle && action_of(binding).is_none() {
            return match binding {
                Binding::Keys(_) => value("Choose a key combination for each button set to a keyboard shortcut."),
                Binding::Command(_) => value("Enter a command for each button set to run a command or application."),
                _ => value("Unknown mouse button action."),
            };
        }
        if let Binding::Keys(keys) = binding {
            if keys.contains(['<', '>', '&', '"', '\'']) {
                return value("This is not a valid shortcut.");
            }
        }
    }
    Ok(())
}

/// The block for `state` (None when it is empty), indented for a top-level `<mouse>`.
pub fn block_xml(state: &ButtonState, with_default: bool) -> Option<String> {
    if state.is_empty() {
        return None;
    }
    let mut lines = vec![BEGIN.to_owned()];
    if with_default {
        lines.push("<default/>".into());
    }
    for (button, binding) in state {
        if *binding == Binding::Middle {
            lines.push(format!("<buttonMap button=\"{}\" to=\"Middle\"/>", button_name(*button)));
        }
    }
    let binds: Vec<String> = state.iter().filter_map(|(button, binding)| {
        let (name, attributes) = action_of(binding)?;
        let attributes: String = attributes.iter().map(|(key, value)| format!(" {key}=\"{}\"", escape(value))).collect();
        Some(format!("  <mousebind button=\"{}\" action=\"Press\"><action name=\"{name}\"{attributes}/></mousebind>", button_name(*button)))
    }).collect();
    if !binds.is_empty() {
        lines.push("<context name=\"All\">".into());
        lines.extend(binds);
        lines.push("</context>".into());
    }
    lines.push(END.into());
    Some(lines.join("\n    "))
}

fn is_space(byte: u8) -> bool { matches!(byte, b' ' | b'\t' | b'\r' | b'\n') }

/// Offset just after the last non-space byte before `at`.
fn content_end(data: &[u8], at: usize) -> usize { data[..at].iter().rposition(|b| !is_space(*b)).map_or(0, |i| i + 1) }

/// rc.xml with `state`. Only the block (and the whitespace before it) changes;
/// it goes before the window drag block, else last in `<mouse>`. A missing or
/// self-closing `<mouse>` becomes one with tessel-wc's default mousebinds, and
/// so does one without any mousebinds of its own (tessel-wc loads the
/// defaults only when rc.xml has no mousebinds). Buttons changed elsewhere
/// since `expected` was read are a conflict.
pub fn with_state(data: &[u8], state: &ButtonState, expected: &ButtonState) -> Result<Vec<u8>> {
    validate(state)?;
    let sorted = |state: &ButtonState| {
        let mut state = state.clone();
        state.sort_by_key(|(button, _)| *button);
        state
    };
    let (state, expected) = (&sorted(state), &sorted(expected));
    if compat::bytes_strip(data).is_empty() {
        if !expected.is_empty() {
            return compat::runtime("The mouse buttons changed elsewhere. Reload before applying.");
        }
        let Some(block) = block_xml(state, false) else { return Ok(data.to_vec()) };
        return Ok(format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <mouse>\n    <default/>\n    {block}\n  </mouse>\n</labwc_config>\n")
            .into_bytes());
    }
    let parsed = parse(data)?;
    let found = block(data, &parsed)?;
    let (current, had_default) = read_block(data, &parsed)?;
    if current != *expected {
        return compat::runtime("The mouse buttons changed elsewhere. Reload before applying.");
    }
    let Some(index) = parsed.section else {
        let Some(block) = block_xml(state, false) else { return Ok(data.to_vec()) };
        let mouse = format!("<mouse>\n    <default/>\n    {block}\n  </mouse>").into_bytes();
        let opening = tag_end(data, parsed.doc.root.start)?;
        if compat::bytes_rstrip(&data[..opening]).ends_with(b"/>") {
            let name = parsed.doc.root.name.as_bytes();
            return Ok([&data[..opening - 2], b">\n  ", &mouse[..], b"\n</", name, b">", &data[opening..]].concat());
        }
        let end = parsed.root_end;
        return Ok([&data[..end], b"  ", &mouse[..], b"\n", &data[end..]].concat());
    };
    let mouse = compat::child_element(&parsed.doc.root, index);
    if mouse.self_closing {
        let Some(block) = block_xml(state, false) else { return Ok(data.to_vec()) };
        let text = format!("<mouse>\n    <default/>\n    {block}\n  </mouse>").into_bytes();
        let (begin, end) = parsed.span.unwrap();
        return Ok([&data[..begin], &text[..], &data[end..]].concat());
    }
    // `<default/>` or mousebinds outside the block: the block needs no `<default/>`.
    let outside = |e: &&Element| found.is_none_or(|(start, end)| e.end <= start || e.start >= end);
    let others = elements(mouse).filter(outside).any(|e| ["default", "context"].contains(&local_lower(&e.name).as_str()));
    let with_default = !others;
    if found.is_some() && current == *state && had_default == with_default {
        return Ok(data.to_vec());
    }
    let mut text = data.to_vec();
    // Where the block goes: where it was, else before the window drag block,
    // else after the section's last content.
    let at = if let Some((start, end)) = found {
        let from = content_end(data, start);
        text = [&data[..from], &data[end..]].concat();
        from
    } else {
        let section = std::str::from_utf8(&data[mouse.start..mouse.end]).unwrap_or_default();
        match section.find(WINDOW_DRAG_BEGIN) {
            Some(drag) => content_end(data, mouse.start + drag),
            None => content_end(data, mouse.close_start).max(mouse.start_end),
        }
    };
    if let Some(block) = block_xml(state, with_default) {
        text = [&text[..at], format!("\n    {block}").as_bytes(), &text[at..]].concat();
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"<?xml version="1.0"?>
<!-- Keep the rest of this file byte for byte. -->
<labwc_config>
  <mouse>
    <default />
    <context name="Root">
      <mousebind button="Right" action="Press"><action name="ShowMenu" menu="root-menu"/></mousebind>
    </context>
    <!-- Tessel window drag begin: alt -->
    <context name="Frame">
      <mousebind button="A-Left" action="Drag"><action name="Move"/></mousebind>
    </context>
    <!-- Tessel window drag end -->
  </mouse>
  <hdrOutputs><output name="DP-2"/></hdrOutputs>
</labwc_config>
"#;

    fn apply(data: &str, state: &ButtonState) -> String {
        let data = data.as_bytes();
        String::from_utf8(with_state(data, state, &read_state(data).unwrap()).unwrap()).unwrap()
    }

    fn every_kind() -> ButtonState {
        vec![
            (0x113, Binding::Keys("C-c".into())),
            (0x114, Binding::Middle),
            (0x115, Binding::Command("firefox --private-window \"a&b\"".into())),
            (0x116, Binding::Action("overview".into())),
            (0x118, Binding::Action("next-monitor".into())),
            (0x2ff, Binding::Action("close".into())),
        ]
    }

    #[test]
    fn every_kind_round_trips_before_the_window_drag_block() {
        assert_eq!(read_state(CONFIG.as_bytes()).unwrap(), Vec::new());
        let text = apply(CONFIG, &every_kind());
        assert_eq!(read_state(text.as_bytes()).unwrap(), every_kind());
        let block = block_xml(&every_kind(), false).unwrap();
        assert!(text.contains(&format!("    </context>\n    {block}\n    <!-- Tessel window drag begin: alt -->")), "{text}");
        assert!(block.contains("<buttonMap button=\"Extra\" to=\"Middle\"/>"), "{block}");
        assert!(block.contains("<mousebind button=\"Side\" action=\"Press\"><action name=\"SendKeys\" keys=\"C-c\"/></mousebind>"));
        assert!(block.contains("<action name=\"Execute\" command=\"firefox --private-window &quot;a&amp;b&quot;\"/>"), "{block}");
        assert!(block.contains("<mousebind button=\"280\" action=\"Press\"><action name=\"MoveToOutput\" direction=\"next\"/>"));
        assert!(block.contains("<mousebind button=\"767\" action=\"Press\"><action name=\"Close\"/>"));
        assert!(block.contains("tessel-shell-cli show-activities"));
        // The window drag block keeps working.
        assert_eq!(crate::window_drag_config::read_mode(text.as_bytes()).unwrap(), "alt");
        // Changing one button changes only the block; none removes it.
        let fewer = apply(&text, &vec![(0x113, Binding::Keys("W-Tab".into()))]);
        assert_eq!(read_state(fewer.as_bytes()).unwrap(), vec![(0x113, Binding::Keys("W-Tab".into()))]);
        assert_eq!(apply(&fewer, &Vec::new()), CONFIG);
        assert_eq!(apply(&text, &every_kind()), text);
        // The window drag block moved to the end by its own editor still works.
        let drag = crate::window_drag_config::with_mode(text.as_bytes(), "both", "alt").unwrap();
        assert_eq!(read_state(&drag).unwrap(), every_kind());
    }

    #[test]
    fn mouse_sections_without_mousebinds_keep_the_defaults() {
        let state = vec![(0x113, Binding::Middle)];
        let block = block_xml(&state, false).unwrap();
        // No <mouse>, an empty one and one without mousebinds.
        assert_eq!(apply("<labwc_config>\n</labwc_config>\n", &state),
                   format!("<labwc_config>\n  <mouse>\n    <default/>\n    {block}\n  </mouse>\n</labwc_config>\n"));
        assert_eq!(apply("<labwc_config><mouse/></labwc_config>", &state),
                   format!("<labwc_config><mouse>\n    <default/>\n    {block}\n  </mouse></labwc_config>"));
        assert_eq!(apply("<labwc_config/>", &state), format!("<labwc_config>\n  <mouse>\n    <default/>\n    {block}\n  </mouse>\n</labwc_config>"));
        let bare = "<labwc_config>\n  <mouse>\n    <doubleClickTime>400</doubleClickTime>\n  </mouse>\n</labwc_config>\n";
        let text = apply(bare, &state);
        assert!(text.contains(&format!("400</doubleClickTime>\n    {}", block_xml(&state, true).unwrap())), "{text}");
        assert_eq!(read_state(text.as_bytes()).unwrap(), state);
        assert_eq!(apply(&text, &Vec::new()), bare);
        // Mousebinds of the user's own without <default/> stay that way.
        let own = "<labwc_config><mouse><context name=\"Root\"/></mouse></labwc_config>";
        assert_eq!(apply(own, &state), format!("<labwc_config><mouse><context name=\"Root\"/>\n    {block}</mouse></labwc_config>"));
        assert_eq!(apply("", &state), format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <mouse>\n    <default/>\n    {block}\n  </mouse>\n</labwc_config>\n"));
        assert_eq!(apply("", &Vec::new()), "");
    }

    #[test]
    fn edited_blocks_conflicts_and_bad_bindings_are_refused() {
        let text = apply(CONFIG, &every_kind());
        assert!(with_state(text.as_bytes(), &Vec::new(), &Vec::new()).is_err());
        let hand = text.replace("action=\"Press\"><action name=\"Close\"/>", "action=\"Click\"><action name=\"Close\"/>");
        assert!(read_state(hand.as_bytes()).is_err());
        let two = text.replace("<action name=\"Close\"/>", "<action name=\"Close\"/><action name=\"Raise\"/>");
        assert!(read_state(two.as_bytes()).is_err());
        let unpaired = CONFIG.replace("<default />", &format!("<default />{BEGIN}"));
        assert!(read_state(unpaired.as_bytes()).is_err());
        let data = CONFIG.as_bytes();
        for bad in [vec![(0x110, Binding::Middle)], vec![(0x113, Binding::Middle), (0x113, Binding::Middle)],
                    vec![(0x113, Binding::Keys(" ".into()))], vec![(0x113, Binding::Command(String::new()))],
                    vec![(0x113, Binding::Action("dance".into()))], vec![(0x113, Binding::Keys("C-<".into()))]] {
            assert!(with_state(data, &bad, &Vec::new()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn button_names_and_labels() {
        assert_eq!(button_name(0x113), "Side");
        assert_eq!(button_name(0x117), "Task");
        assert_eq!(button_name(0x118), "280");
        for name in ["side", "Extra", "FORWARD", "Back", "task"] {
            assert!(parse_button(name).is_some());
        }
        assert_eq!(parse_button("0x118"), Some(0x118));
        assert_eq!(parse_button("280"), Some(280));
        assert_eq!(parse_button("Left"), None);
        assert_eq!(parse_button("272"), None);
        assert_eq!(parse_button("0x300"), None);
        assert_eq!(button_label(0x113), ("Back side button", 8));
        assert_eq!(button_label(0x11a), ("Button {value1}", 15));
    }
}
