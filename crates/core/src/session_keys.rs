//! The keybindings `tessel-configure-session` ships in rc.xml, as data, so the
//! session generator and Settings (reset to default) share one table. The
//! touchpad gestures it ships, and the gesture actions Settings offers, too,
//! and the window drag block Settings and tiling both keep last in `<mouse>`.

use crate::paths::PACKAGED;

pub const ACTION: &str = if PACKAGED { "/usr/bin/tessel-action" } else { "~/.local/bin/tessel-action" };
pub const LOCK: &str = if PACKAGED { "/usr/bin/tessel-shell-lock" } else { "~/.local/bin/tessel-shell-lock" };
pub const BLOCK_BEGIN: &str = "<!-- Tessel keybindings begin";
pub const BLOCK_END: &str = "<!-- Tessel keybindings end -->";

/// (key, action name, attribute name, attribute value) in block order; later
/// tiling bindings override them.
pub fn keybindings() -> Vec<(String, &'static str, &'static str, String)> {
    let execute = |key: &str, command: String| (key.to_owned(), "Execute", "command", command);
    let action = |key: &str, name: &str| execute(key, format!("{ACTION} {name}"));
    let desktop = |key: &str, name: &'static str, to: String| (key.to_owned(), name, "to", to);
    let mut rows = vec![
        execute("W-l", LOCK.to_owned()),
        action("C-A-Delete", "session-menu"),
        action("W-Return", "terminal"),
        action("W-slash", "shortcuts"),
        action("W-e", "files"),
        action("W-i", "settings"),
        action("XF86PowerOff", "power-button"),
        action("XF86AudioPlay", "play-pause"),
        action("XF86AudioPause", "pause"),
        action("XF86AudioNext", "next"),
        action("XF86AudioPrev", "previous"),
        action("XF86AudioStop", "stop"),
        action("XF86AudioLowerVolume", "volume-down"),
        action("XF86AudioRaiseVolume", "volume-up"),
        action("XF86AudioMute", "toggle-mute"),
        // Shift: 1 % steps instead of the configured step, as in KDE.
        action("S-XF86AudioLowerVolume", "fine-volume-down"),
        action("S-XF86AudioRaiseVolume", "fine-volume-up"),
        action("XF86MonBrightnessUp", "brightness-up"),
        action("XF86MonBrightnessDown", "brightness-down"),
        // Window tiling uses Super+Ctrl+Left/Right for window groups while it
        // is enabled; Ctrl+Alt+Left/Right always changes workspace.
        desktop("W-C-Left", "GoToDesktop", "left".into()),
        desktop("W-C-Right", "GoToDesktop", "right".into()),
        desktop("C-A-Left", "GoToDesktop", "left".into()),
        desktop("C-A-Right", "GoToDesktop", "right".into()),
    ];
    // tessel-wc resolves numeric names by position, so these follow renamed and
    // added workspaces; numbers beyond the configured count do nothing.
    for number in 1..=10 {
        rows.push(desktop(&format!("W-{}", number % 10), "GoToDesktop", number.to_string()));
    }
    for number in 1..=10 {
        rows.push(desktop(&format!("W-S-{}", number % 10), "SendToDesktop", number.to_string()));
    }
    // The window menu (move to a workspace, always on top, …) for any window,
    // also one that draws its own title bar (Steam, games): Alt+Space is
    // left to games.
    rows.push(("W-m".to_owned(), "ShowMenu", "menu", "client-menu".to_owned()));
    // Activities, every open window at once (issue #126; Super alone opens
    // the application menu). Super+Shift+W, so it works with window tiling
    // on too: tiling parks the window with Super+W.
    rows.push(execute("W-S-w", format!("{SHELL_CLI} show-activities")));
    // The next and previous monitor, by connector name and wrapping around
    // (issue #115). Window tiling, when on, swaps tiles with these keys: its
    // block comes later in rc.xml, and tessel-wc keeps the last keybind of a
    // key, so they work again as soon as tiling is turned off.
    rows.push(("W-S-Left".to_owned(), "MoveToOutput", "direction", "previous".to_owned()));
    rows.push(("W-S-Right".to_owned(), "MoveToOutput", "direction", "next".to_owned()));
    // The full-screen snap layout editor on the screen under the pointer (issue #114).
    rows.push(action("W-S-t", "snap-editor"));
    rows
}

pub const SHELL_CLI: &str = if PACKAGED { "/usr/bin/tessel-shell-cli" } else { "~/.local/bin/tessel-shell-cli" };
pub const DOCK: &str = if PACKAGED { "/usr/bin/tessel-dock" } else { "~/.local/bin/tessel-dock" };

/// The touchpad gestures Global Settings offers, as `(type, fingers, direction)`,
/// in the order the page shows them. tessel-wc reads them from rc.xml's `<touchpad>`.
pub const GESTURE_SLOTS: [(&str, u32, &str); 10] = [
    ("swipe", 3, "left"), ("swipe", 3, "right"), ("swipe", 3, "up"), ("swipe", 3, "down"),
    ("swipe", 4, "left"), ("swipe", 4, "right"), ("swipe", 4, "up"), ("swipe", 4, "down"),
    ("pinch", 4, "in"), ("pinch", 4, "out"),
];

/// The ids of the gesture actions Global Settings offers, besides "none"
/// (no `<gesture>` element: the gesture goes to the application).
pub const GESTURE_CHOICES: [&str; 10] = [
    "next-workspace", "previous-workspace", "overview", "app-menu", "show-desktop", "maximize", "minimize", "fullscreen",
    "close", "lock",
];

/// The tessel-wc action of a gesture choice: (action name, attributes in order).
pub fn gesture_action(id: &str) -> Option<(&'static str, Vec<(&'static str, String)>)> {
    let desktop = |to: &str| ("GoToDesktop", vec![("to", to.to_owned()), ("wrap", "no".to_owned())]);
    let execute = |command: String| ("Execute", vec![("command", command)]);
    Some(match id {
        // Fingers moving left bring in the workspace on the right, as on a phone.
        "next-workspace" => desktop("right"),
        "previous-workspace" => desktop("left"),
        "overview" => execute(format!("{SHELL_CLI} show-activities")),
        "app-menu" => execute(format!("{DOCK} --menu-hotkey")),
        "show-desktop" => ("ToggleShowDesktop", Vec::new()),
        "maximize" => ("ToggleMaximize", Vec::new()),
        "minimize" => ("Iconify", Vec::new()),
        "fullscreen" => ("ToggleFullscreen", Vec::new()),
        "close" => ("Close", Vec::new()),
        "lock" => execute(LOCK.to_owned()),
        _ => return None,
    })
}

/// The gestures `tessel-configure-session` writes into an rc.xml that has no
/// `<touchpad>` section yet: (type, fingers, direction, choice id). Three and
/// four fingers do the same; pinches are left to applications.
pub fn default_gestures() -> Vec<(&'static str, u32, &'static str, &'static str)> {
    let mut rows = Vec::new();
    for fingers in [3, 4] {
        for (direction, id) in [("left", "next-workspace"), ("right", "previous-workspace"), ("up", "overview"), ("down", "show-desktop")] {
            rows.push(("swipe", fingers, direction, id));
        }
    }
    rows
}

fn escape_attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// One `<gesture>` element of a choice, as rc.xml has it.
pub fn gesture_xml(kind: &str, fingers: u32, direction: &str, id: &str) -> Option<String> {
    let (name, attributes) = gesture_action(id)?;
    let attributes: String = attributes.iter().map(|(key, value)| format!(" {key}=\"{}\"", escape_attribute(value))).collect();
    Some(format!("<gesture type=\"{kind}\" fingers=\"{fingers}\" direction=\"{direction}\"><action name=\"{name}\"{attributes}/></gesture>"))
}

/// Which modifier moves (left drag) and resizes (right drag) windows, as Global
/// Settings offers it. "super" is tessel-wc's built-in default and needs no
/// block; "both" adds Alt to it and "alt" replaces it. Alt is not the default
/// because games use Alt+click.
pub const WINDOW_DRAG_MODES: [&str; 3] = ["super", "both", "alt"];
/// The mode of an rc.xml without a window drag block.
pub const WINDOW_DRAG_DEFAULT: &str = "super";
/// The managed block's markers in rc.xml's `<mouse>`; the begin marker carries
/// the mode: `<!-- Tessel window drag begin: alt -->`.
pub const WINDOW_DRAG_BEGIN: &str = "<!-- Tessel window drag begin";
pub const WINDOW_DRAG_END: &str = "<!-- Tessel window drag end -->";
const WINDOW_DRAG_BROKEN: &str = "The window drag block in rc.xml was edited; repair its markers first.";

/// The managed block for `mode` (None for "super", the default, which has no
/// block, and for an unknown mode). tessel-wc lets a later mousebind with the
/// same context, button and event replace an earlier one, and one without
/// actions remove it, so "alt" clears Super before binding Alt, and "both"
/// binds both. The block must stay the last thing in `<mouse>`. Rows are
/// indented for a `<mouse>` at two spaces. A "super" block written by older
/// versions (clear Alt, bind Super) is still read as "super".
pub fn window_drag_xml(mode: &str) -> Option<String> {
    let (keep, clear): (&[&str], &[&str]) = match mode {
        "both" => (&["W", "A"], &[]),
        "alt" => (&["A"], &["W"]),
        _ => return None,
    };
    let mut rows = vec![format!("{WINDOW_DRAG_BEGIN}: {mode} -->"), "    <context name=\"Frame\">".to_owned()];
    for modifier in clear {
        for button in ["Left", "Right"] {
            for event in ["Press", "Drag"] {
                rows.push(format!("      <mousebind button=\"{modifier}-{button}\" action=\"{event}\"/>"));
            }
        }
    }
    for modifier in keep {
        for (button, drag) in [("Left", "Move"), ("Right", "Resize")] {
            rows.push(format!("      <mousebind button=\"{modifier}-{button}\" action=\"Press\"><action name=\"Focus\"/><action name=\"Raise\"/></mousebind>"));
            rows.push(format!("      <mousebind button=\"{modifier}-{button}\" action=\"Drag\"><action name=\"{drag}\"/></mousebind>"));
        }
    }
    rows.push("    </context>".to_owned());
    rows.push(format!("    {WINDOW_DRAG_END}"));
    Some(rows.join("\n"))
}

/// Global Settings' block of shortcuts the user added (Keyboard Shortcuts →
/// Add Shortcut), the last thing in rc.xml's `<keyboard>`. Each keybind carries
/// its name in a `tesselName` attribute, which tessel-wc ignores.
pub const CUSTOM_BEGIN: &str = "<!-- Tessel custom shortcuts begin -->";
pub const CUSTOM_END: &str = "<!-- Tessel custom shortcuts end -->";
pub const CUSTOM_NAME: &str = "tesselName";

/// The window drag block in `text` (rc.xml's `<mouse>` section, or the whole
/// file): `(start, end, mode)` with `end` just past the end marker, or None when
/// there is none (the default mode, "super"). Unpaired, repeated or unknown markers are an error.
pub fn window_drag_block(text: &str) -> Result<Option<(usize, usize, &'static str)>, &'static str> {
    let begins: Vec<usize> = text.match_indices(WINDOW_DRAG_BEGIN).map(|(at, _)| at).collect();
    let ends: Vec<usize> = text.match_indices(WINDOW_DRAG_END).map(|(at, _)| at).collect();
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        ([begin], [end]) if begin < end => {
            let rest = &text[begin + WINDOW_DRAG_BEGIN.len()..];
            let mode = rest.strip_prefix(':').and_then(|r| r.split_once("-->")).map(|(m, _)| m.trim()).unwrap_or_default();
            let mode = WINDOW_DRAG_MODES.iter().copied().find(|m| *m == mode).ok_or(WINDOW_DRAG_BROKEN)?;
            Ok(Some((*begin, end + WINDOW_DRAG_END.len(), mode)))
        }
        _ => Err(WINDOW_DRAG_BROKEN),
    }
}

#[cfg(test)]
mod window_drag_tests {
    use super::*;

    #[test]
    fn blocks_clear_the_other_modifier_then_bind_the_chosen_one() {
        assert_eq!(WINDOW_DRAG_MODES[0], WINDOW_DRAG_DEFAULT);
        assert!(window_drag_xml(WINDOW_DRAG_DEFAULT).is_none() && window_drag_xml("ctrl").is_none());
        let alt = window_drag_xml("alt").unwrap();
        assert_eq!(alt, r#"<!-- Tessel window drag begin: alt -->
    <context name="Frame">
      <mousebind button="W-Left" action="Press"/>
      <mousebind button="W-Left" action="Drag"/>
      <mousebind button="W-Right" action="Press"/>
      <mousebind button="W-Right" action="Drag"/>
      <mousebind button="A-Left" action="Press"><action name="Focus"/><action name="Raise"/></mousebind>
      <mousebind button="A-Left" action="Drag"><action name="Move"/></mousebind>
      <mousebind button="A-Right" action="Press"><action name="Focus"/><action name="Raise"/></mousebind>
      <mousebind button="A-Right" action="Drag"><action name="Resize"/></mousebind>
    </context>
    <!-- Tessel window drag end -->"#);
        // Both: nothing is cleared, Super and Alt are bound.
        let both = window_drag_xml("both").unwrap();
        assert!(both.starts_with("<!-- Tessel window drag begin: both -->") && !both.contains("action=\"Press\"/>"), "{both}");
        for modifier in ["W", "A"] {
            assert!(both.contains(&format!(r#"<mousebind button="{modifier}-Left" action="Drag"><action name="Move"/></mousebind>"#)));
            assert!(both.contains(&format!(r#"<mousebind button="{modifier}-Right" action="Drag"><action name="Resize"/></mousebind>"#)));
        }
        assert!(alt.contains(r#"<mousebind button="W-Right" action="Drag"/>"#));
        assert!(alt.contains(r#"<mousebind button="A-Left" action="Drag"><action name="Move"/></mousebind>"#));
        assert!(alt.find(r#"button="W-Left" action="Press"/>"#).unwrap() < alt.find(r#"button="A-Left" action="Press">"#).unwrap());
    }

    #[test]
    fn blocks_are_found_with_their_mode() {
        for mode in ["both", "alt"] {
            let block = window_drag_xml(mode).unwrap();
            let text = format!("<mouse><default/>\n    {block}\n  </mouse>");
            let (start, end, found) = window_drag_block(&text).unwrap().unwrap();
            assert_eq!((&text[start..end], found), (block.as_str(), mode));
        }
        assert_eq!(window_drag_block("<mouse><default/></mouse>").unwrap(), None);
        assert_eq!(window_drag_block("<!-- Tessel window drag begin: both --><!-- Tessel window drag end -->").unwrap().unwrap().2, "both");
        // A Super block of older versions is still read.
        assert_eq!(window_drag_block("<!-- Tessel window drag begin: super --><!-- Tessel window drag end -->").unwrap().unwrap().2, "super");
        assert_eq!(window_drag_block("<!-- Tessel window drag begin:alt--><!-- Tessel window drag end -->").unwrap().unwrap().2, "alt");
        let block = window_drag_xml("alt").unwrap();
        for broken in [block.replace(WINDOW_DRAG_END, ""), block.replace("begin: alt", "begin: ctrl"),
                       format!("{block}{block}"), format!("{WINDOW_DRAG_END}{WINDOW_DRAG_BEGIN}: alt -->"),
                       block.replace("begin: alt -->", "begin -->")] {
            assert!(window_drag_block(&broken).is_err(), "{broken}");
        }
    }
}

#[cfg(test)]
mod gesture_tests {
    use super::*;

    #[test]
    fn every_choice_and_default_has_an_action() {
        for id in GESTURE_CHOICES {
            assert!(gesture_action(id).is_some(), "{id}");
        }
        assert!(gesture_action("none").is_none());
        for (kind, fingers, direction, id) in default_gestures() {
            assert!(GESTURE_SLOTS.contains(&(kind, fingers, direction)));
            assert!(GESTURE_CHOICES.contains(&id));
        }
        assert_eq!(default_gestures().len(), 8);
        assert_eq!(gesture_xml("swipe", 3, "left", "next-workspace").unwrap(),
                   r#"<gesture type="swipe" fingers="3" direction="left"><action name="GoToDesktop" to="right" wrap="no"/></gesture>"#);
        assert_eq!(gesture_xml("swipe", 4, "up", "overview").unwrap(),
                   format!(r#"<gesture type="swipe" fingers="4" direction="up"><action name="Execute" command="{SHELL_CLI} show-activities"/></gesture>"#));
        assert_eq!(gesture_xml("pinch", 4, "in", "show-desktop").unwrap(),
                   r#"<gesture type="pinch" fingers="4" direction="in"><action name="ToggleShowDesktop"/></gesture>"#);
    }
}

#[cfg(test)]
mod keybinding_tests {
    use super::*;

    fn row(key: &str) -> (String, &'static str, &'static str, String) {
        keybindings().into_iter().find(|row| row.0 == key).unwrap_or_else(|| panic!("{key} is not shipped"))
    }

    /// Issues #126, #115 and #114: Activities on Super+Shift+W, the next and
    /// previous monitor on Super+Shift+Right/Left, the snap layout editor on
    /// Super+Shift+T; Super+W is left to window tiling (park window).
    #[test]
    fn activities_monitors_and_the_snap_editor_have_their_keys() {
        assert_eq!(row("W-S-w"), ("W-S-w".into(), "Execute", "command", format!("{SHELL_CLI} show-activities")));
        assert_eq!(row("W-S-Left"), ("W-S-Left".into(), "MoveToOutput", "direction", "previous".into()));
        assert_eq!(row("W-S-Right"), ("W-S-Right".into(), "MoveToOutput", "direction", "next".into()));
        assert_eq!(row("W-S-t"), ("W-S-t".into(), "Execute", "command", format!("{ACTION} snap-editor")));
        let keys: Vec<String> = keybindings().into_iter().map(|row| row.0.to_lowercase()).collect();
        assert!(!keys.contains(&"w-w".to_owned()), "{keys:?}");
        let mut unique = keys.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "a key is shipped twice: {keys:?}");
    }
}
