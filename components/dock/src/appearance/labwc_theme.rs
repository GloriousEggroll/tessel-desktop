//! tessel-wc title bars, menus and OSD in the suite's palette
//! (labwc_titlebar_theme.py, library part).
//!
//! `button_files` renders the same window-control glyphs GTK windows use as
//! tessel-wc SVG buttons; `updated_themerc` rewrites only the managed themerc
//! keys. Colours follow GTK's header bar (`titlebar_colors`). The Python
//! `--apply` CLI stays installed for tessel-session-startup (not ported here).

use super::{fsx, rc_xml};
use std::path::{Path, PathBuf};
use tessel_gtk::palette::{color_palette, contrast, mix, Palette, Rgb};
use tessel_gtk::theme::{on_accent, validate_palette, vivid_accent, window_glyph_svg, window_light_svg, CLOSE_HOVER, LIGHTS};

/// Rest, hover and unfocused glyph colours (dark-mode defaults).
pub const ACTIVE: Rgb = [190, 191, 194];
pub const HOVER: Rgb = [238, 238, 238];
pub const INACTIVE: Rgb = [112, 114, 118];
pub const BUTTONS: [(&str, &str); 4] = [("iconify", "minimize"), ("max", "maximize"), ("max_toggled", "restore"), ("close", "close")];
/// Buttons off by default (`window_buttons::EXTRA_BUTTONS`) that have a glyph
/// here: name, glyph, dot color of the colored style, color of its glyph.
/// `<name>_toggled` is drawn while keep above or pin is on.
pub const EXTRA_GLYPHS: [(&str, &str, Rgb, Rgb); 2] = [
    ("above", concat!(r#"<rect x="4" y="3.25" width="8" height="1.5" rx=".75"/>"#,
                      r#"<path d="M8 6.2l4 4-1.06 1.06L8 8.32l-2.94 2.94L4 10.2z"/>"#), [64, 156, 255], [0, 40, 92]),
    ("desk", concat!(r#"<path d="M5.5 2.75h5a.75.75 0 0 1 0 1.5H10V7l1.8 1.7a.75.75 0 0 1-.5 1.3H4.7a.75.75 0 0 1-.5-1.3L6 7V4.25h-.5a.75.75 0 0 1 0-1.5z"/>"#,
                     r#"<rect x="7.25" y="9.5" width="1.5" height="4" rx=".75"/>"#), [191, 120, 242], [66, 12, 100]),
];
/// The theme tessel-wc uses when rc.xml names none (components/wc/src/config/rcxml.c).
pub const DEFAULT_THEME: &str = "Tessel";
/// Contrast a button needs with its title bar (WCAG 2.1, 1.4.11 non-text contrast).
pub const BUTTON_CONTRAST: f64 = 3.0;
pub const THEMERC: [(&str, &str); 13] = [
    // The buttons sit as far from the side of the window as from its top:
    // tessel-wc centers them in a title bar of button height + twice the padding
    // height, and starts them at the padding width from the side.
    ("window.titlebar.padding.width", "4"),
    ("window.titlebar.padding.height", "4"),
    ("window.button.width", "26"),
    ("window.button.height", "26"),
    ("window.button.spacing", "6"),
    ("window.button.hover.bg.color", "#00000000"),
    ("window.label.text.justify", "center"),
    // Soft drop-shadows lit from above, and a faint shine on the title bar.
    ("window.active.shadow.size", "40"),
    ("window.inactive.shadow.size", "26"),
    ("window.active.shadow.color", "#000000a0"),
    ("window.inactive.shadow.color", "#00000060"),
    ("window.active.shadow.offset.y", "14"),
    ("window.inactive.shadow.offset.y", "8"),
];

/// `color` moved toward `target` only as far as `BUTTON_CONTRAST` on every one
/// of `backgrounds` needs.
fn visible_on(color: Rgb, target: Rgb, backgrounds: &[Rgb]) -> Rgb {
    (0..=20).map(|step| mix(color, target, step as f64 / 20.0))
        .find(|c| backgrounds.iter().all(|b| contrast(*c, *b) >= BUTTON_CONTRAST)).unwrap_or(target)
}

/// `titlebar_colors()` result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitlebarColors {
    pub title: Rgb,
    pub inactive_title: Rgb,
    pub label: Rgb,
    pub inactive_label: Rgb,
    pub button: Rgb,
    pub button_hover: Rgb,
    pub inactive_button: Rgb,
    pub border: Rgb,
    pub inactive_border: Rgb,
    pub highlight: [u8; 4],
    pub inactive_highlight: [u8; 4],
    pub menu: Rgb,
    pub menu_text: Rgb,
    pub menu_line: Rgb,
    pub menu_active: Rgb,
    pub menu_active_text: Rgb,
    pub menu_disabled_text: Rgb,
}

fn hex(color: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

fn hex_alpha(color: [u8; 4]) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", color[0], color[1], color[2], color[3])
}

/// Title bar, label, button, border, menu and OSD colours for one appearance.
/// `None` uses `color_palette(is_dark)`.
pub fn titlebar_colors(is_dark: bool, palette: Option<&Palette>) -> TitlebarColors {
    let palette = palette.copied().unwrap_or_else(|| color_palette(is_dark, None));
    let (background, foreground) = (palette.background, palette.foreground);
    let accent = vivid_accent(palette.accent, is_dark);
    let title = mix(background, foreground, 0.045);
    let popup = mix(background, foreground, 0.07);
    let line = mix(background, foreground, 0.16);
    let on = tessel_gtk::palette::parse_hex(on_accent(accent)).unwrap();
    let inactive_title = mix(title, [0, 0, 0], if is_dark { 0.30 } else { 0.035 });
    TitlebarColors {
        title, inactive_title,
        label: foreground, inactive_label: mix(background, foreground, 0.55),
        button: mix(title, foreground, 0.75), button_hover: foreground,
        inactive_button: visible_on(mix(title, foreground, 0.45), foreground, &[inactive_title]),
        border: mix(background, foreground, 0.12), inactive_border: mix(background, foreground, 0.08),
        highlight: [255, 255, 255, if is_dark { 0x1f } else { 0x80 }],
        inactive_highlight: [255, 255, 255, if is_dark { 0x10 } else { 0x40 }],
        menu: popup, menu_text: foreground, menu_line: line,
        menu_active: accent, menu_active_text: on, menu_disabled_text: mix(popup, foreground, 0.45),
    }
}

/// `(is_dark, first monitor's palette)` from Tessel Dock's palette.json, or `None`.
pub fn current_palette(path: Option<&Path>) -> Option<(bool, Palette)> {
    let path = path.map(Path::to_owned).unwrap_or_else(super::palette_state::palette_path);
    let mut data = Vec::new();
    use std::io::Read;
    std::fs::File::open(path).ok()?.take(256 * 1024).read_to_end(&mut data).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let palette = validate_palette(&value).ok()?;
    let first = palette.monitors.first()?;
    Some((palette.is_dark, Palette { background: first.background, foreground: first.foreground, accent: first.accent }))
}

/// `_active_colors()`: the published palette, else the dark default.
pub fn active_colors(palette_path: Option<&Path>) -> TitlebarColors {
    match current_palette(palette_path) {
        Some((dark, palette)) => titlebar_colors(dark, Some(&palette)),
        None => titlebar_colors(true, None),
    }
}

/// Every themerc key this module manages, in Python's dict order.
pub fn themerc_values(colors: &TitlebarColors) -> Vec<(String, String)> {
    let mut values: Vec<(String, String)> = THEMERC.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let updates = [
        ("window.active.title.bg.color", hex(colors.title)),
        ("window.inactive.title.bg.color", hex(colors.inactive_title)),
        ("window.active.label.text.color", hex(colors.label)),
        ("window.inactive.label.text.color", hex(colors.inactive_label)),
        ("window.active.button.unpressed.image.color", hex(colors.button)),
        ("window.inactive.button.unpressed.image.color", hex(colors.inactive_button)),
        ("window.active.border.color", hex(colors.border)),
        ("window.inactive.border.color", hex(colors.inactive_border)),
        ("window.active.title.highlight.color", hex_alpha(colors.highlight)),
        ("window.inactive.title.highlight.color", hex_alpha(colors.inactive_highlight)),
        ("menu.items.bg.color", hex(colors.menu)),
        ("menu.items.text.color", hex(colors.menu_text)),
        ("menu.items.active.bg.color", hex(colors.menu_active)),
        ("menu.items.active.text.color", hex(colors.menu_active_text)),
        ("menu.items.disabled.text.color", hex(colors.menu_disabled_text)),
        ("menu.border.color", hex(colors.menu_line)),
        ("menu.separator.color", hex(colors.menu_line)),
        ("menu.title.bg.color", hex(colors.menu)),
        ("menu.title.text.color", hex(colors.menu_text)),
        ("osd.bg.color", hex(colors.menu)),
        ("osd.border.color", hex(colors.menu_line)),
        ("osd.label.text.color", hex(colors.menu_text)),
    ];
    for (key, value) in updates {
        match values.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => values.push((key.to_owned(), value)),
        }
    }
    values
}

/// Look up one value of [`themerc_values`].
pub fn themerc_value<'a>(values: &'a [(String, String)], key: &str) -> Option<&'a str> {
    values.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// `<theme><name>` of rc.xml (not the `<name>` of a font in it), else [`DEFAULT_THEME`].
pub fn theme_name(rc: &Path) -> std::io::Result<String> {
    let data = fsx::read_bytes(rc)?;
    let name = rc_xml::theme_value(&data, &["name"]).map_err(std::io::Error::other)?;
    Ok(name.filter(|n| !n.is_empty()).unwrap_or_else(|| DEFAULT_THEME.into()))
}

/// `$XDG_DATA_HOME/themes/<name>/openbox-3` (`data_home` overrides the env).
pub fn theme_dir(name: &str, data_home: Option<&Path>) -> PathBuf {
    let data = data_home.map(Path::to_owned).unwrap_or_else(tessel_core::paths::data_home);
    data.join("themes").join(name).join("openbox-3")
}

fn light(name: &str) -> (Rgb, Rgb) {
    LIGHTS.iter().find(|(key, ..)| *key == name).map(|e| (e.1, e.2)).unwrap()
}

/// `window_glyph_svg` of any glyph; `on` draws it in that color on a filled square.
fn extra_glyph_svg(glyph: &str, color: Rgb, on: Option<Rgb>) -> String {
    let drawing = match on {
        None => format!(r#"<g fill="{}">{glyph}</g>"#, hex(color)),
        Some(title) => format!(r#"<rect x="1.5" y="1.5" width="13" height="13" rx="3" fill="{}"/><g fill="{}" transform="translate(8 8) scale(.85) translate(-8 -8)">{glyph}</g>"#,
                               hex(color), hex(title)),
    };
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="26" height="26" viewBox="-5 -5 26 26">{drawing}</svg>"#)
}

/// `window_light_svg` of any glyph.
fn extra_light_svg(glyph: &str, fill: Rgb, mark: Option<Rgb>) -> String {
    let inner = mark.map(|m| format!(r#"<g fill="{}" transform="translate(8 8) scale(.6) translate(-8 -8)">{glyph}</g>"#, hex(m))).unwrap_or_default();
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="26" height="26" viewBox="-5 -5 26 26"><circle cx="8" cy="8" r="6" fill="{}"/>{inner}</svg>"#, hex(fill))
}

/// A dot that stands out too little from its title bar (yellow on a light one) gets a darker rim.
fn rimmed(svg: String, fill: Rgb, colors: &TitlebarColors) -> String {
    let rim = visible_on(fill, colors.button_hover, &[colors.title, colors.inactive_title]);
    if rim == fill {
        return svg;
    }
    svg.replacen(r#"r="6" "#, &format!(r#"r="5.5" stroke="{}" "#, hex(rim)), 1)
}

/// Plain glyphs, or coloured dots that show their glyph on hover.
pub fn button_files(colored: bool, colors: &TitlebarColors) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let (active, hover, inactive) = (colors.button, colors.button_hover, colors.inactive_button);
    for (button, glyph) in BUTTONS {
        if colored {
            let (fill, mark) = light(glyph);
            files.push((format!("{button}-active.svg"), rimmed(window_light_svg(glyph, fill, None, 5), fill, colors)));
            files.push((format!("{button}-inactive.svg"), window_light_svg(glyph, inactive, None, 5)));
            let hover_svg = rimmed(window_light_svg(glyph, fill, Some(mark), 5), fill, colors);
            files.push((format!("{button}_hover-active.svg"), hover_svg.clone()));
            files.push((format!("{button}_hover-inactive.svg"), hover_svg));
            continue;
        }
        let close_hover = visible_on(CLOSE_HOVER, hover, &[colors.title, colors.inactive_title]);
        let hover_svg = window_glyph_svg(glyph, if button == "close" { close_hover } else { hover }, 5, 1.0);
        for (state, color) in [("active", active), ("inactive", inactive)] {
            files.push((format!("{button}-{state}.svg"), window_glyph_svg(glyph, color, 5, 1.0)));
            files.push((format!("{button}_hover-{state}.svg"), hover_svg.clone()));
        }
    }
    for (button, glyph, fill, mark) in EXTRA_GLYPHS {
        for (state, color, title) in [("active", active, colors.title), ("inactive", inactive, colors.inactive_title)] {
            for (name, on) in [(button.to_owned(), false), (format!("{button}_toggled"), true)] {
                let (rest, over) = if colored {
                    let dot = if state == "active" { fill } else { color };
                    let shown = if state == "active" { mark } else { title };
                    // While it is on, the glyph shows without the pointer too.
                    (rimmed(extra_light_svg(glyph, dot, on.then_some(shown)), dot, colors), rimmed(extra_light_svg(glyph, fill, Some(mark)), fill, colors))
                } else {
                    (extra_glyph_svg(glyph, color, on.then_some(title)), extra_glyph_svg(glyph, hover, on.then_some(title)))
                };
                files.push((format!("{name}-{state}.svg"), rest));
                files.push((format!("{name}_hover-{state}.svg"), over));
            }
        }
    }
    files
}

/// Replace managed keys once each (dropping duplicates), append missing ones.
pub fn updated_themerc(text: &str, colors: &TitlebarColors) -> String {
    let values = themerc_values(colors);
    let mut lines: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for line in fsx::splitlines(text) {
        let key = tessel_core::pyjson::py_strip(line.split(':').next().unwrap_or(""));
        if let Some((key, value)) = values.iter().find(|(k, _)| k == key) {
            if seen.contains(&key.as_str()) {
                continue;
            }
            seen.push(key);
            lines.push(format!("{key}: {value}"));
        } else {
            lines.push(line.to_owned());
        }
    }
    for (key, value) in &values {
        if !seen.contains(&key.as_str()) {
            lines.push(format!("{key}: {value}"));
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(value: &str) -> Rgb {
        tessel_gtk::palette::parse_hex(value).unwrap()
    }

    fn luminance(c: Rgb) -> f64 {
        c[0] as f64 * 0.2126 + c[1] as f64 * 0.7152 + c[2] as f64 * 0.0722
    }

    #[test]
    fn window_buttons_are_as_far_from_the_side_as_from_the_top() {
        let value = |key: &str| THEMERC.iter().find(|(name, _)| *name == key).unwrap().1;
        assert_eq!(value("window.titlebar.padding.width"), value("window.titlebar.padding.height"));
        assert_eq!(value("window.button.width"), value("window.button.height"));
    }

    #[test]
    fn light_and_dark_sets_match_gtk_headerbar_and_dim_when_inactive() {
        for dark in [true, false] {
            let palette = color_palette(dark, None);
            let values = themerc_values(&titlebar_colors(dark, Some(&palette)));
            let get = |k: &str| themerc_value(&values, k).unwrap().to_owned();
            let expected: Rgb = std::array::from_fn(|i| tessel_gtk::palette::round_half_even(
                palette.background[i] as f64 * 0.955 + palette.foreground[i] as f64 * 0.045) as u8);
            assert_eq!(rgb(&get("window.active.title.bg.color")), expected);
            assert!(luminance(rgb(&get("window.inactive.title.bg.color"))) < luminance(rgb(&get("window.active.title.bg.color"))));
            assert_ne!(get("window.active.title.bg.color"), "#222226");
            assert_eq!(rgb(&get("window.active.label.text.color")), palette.foreground);
            assert_ne!(get("window.active.label.text.color"), get("window.inactive.label.text.color"));
            assert_ne!(get("menu.items.bg.color"), "#3584e4");
            assert_eq!(rgb(&get("menu.items.active.bg.color")), palette.accent);
        }
        let dark = themerc_values(&titlebar_colors(true, None));
        let light = themerc_values(&titlebar_colors(false, None));
        assert!(luminance(rgb(themerc_value(&light, "window.active.title.bg.color").unwrap()))
            > luminance(rgb(themerc_value(&dark, "window.active.title.bg.color").unwrap())));
    }

    #[test]
    fn buttons_stand_out_from_title_bars_of_any_wallpaper() {
        let steps = [0u8, 60, 128, 200, 255];
        let wallpapers = steps.into_iter().flat_map(move |r| steps.into_iter().flat_map(move |g| steps.into_iter().map(move |b| Some([r, g, b])))).chain([None]);
        // The fill or stroke of a button's shape that contrasts most with the title bar.
        let best = |svg: &str, title: Rgb| regex::Regex::new("(?:fill|stroke)=\"(#[0-9a-f]{6})\"").unwrap()
            .captures_iter(svg.find("<circle").map_or(svg, |dot| svg[dot..].split_once("/>").unwrap().0))
            .map(|c| contrast(rgb(&c[1]), title)).fold(0.0, f64::max);
        for (dark, wallpaper) in wallpapers.flat_map(|w| [(true, w), (false, w)]) {
            let colors = titlebar_colors(dark, Some(&color_palette(dark, wallpaper)));
            for colored in [false, true] {
                for (name, svg) in button_files(colored, &colors) {
                    let title = if name.contains("-inactive") { colors.inactive_title } else { colors.title };
                    assert!(best(&svg, title) >= BUTTON_CONTRAST, "{name} colored={colored} dark={dark} {wallpaper:?}: {}", best(&svg, title));
                }
            }
        }
    }

    #[test]
    fn keep_above_and_pin_look_different_while_on() {
        for colored in [false, true] {
            let files = button_files(colored, &titlebar_colors(false, None));
            let get = |name: &str| files.iter().find(|f| f.0 == name).unwrap().1.clone();
            for (button, ..) in EXTRA_GLYPHS {
                for state in ["active", "inactive"] {
                    assert_ne!(get(&format!("{button}-{state}.svg")), get(&format!("{button}_toggled-{state}.svg")));
                }
            }
        }
    }

    #[test]
    fn grey_published_accent_is_replaced_in_menus() {
        let palette = Palette { background: [7, 9, 14], foreground: [238, 238, 238], accent: [119, 122, 130] };
        let values = themerc_values(&titlebar_colors(true, Some(&palette)));
        let [red, _green, blue] = rgb(themerc_value(&values, "menu.items.active.bg.color").unwrap());
        assert!(blue as i32 > red as i32 + 40);
    }

    #[test]
    fn updated_themerc_replaces_hardcoded_colors_once_and_keeps_other_keys() {
        let current = "window.active.title.bg.color: #222226\nwindow.inactive.title.bg.color: #222226\n\
                       menu.items.bg.color: #3584e4\nwindow.font: sans-serif-20:pixels\nwindow.active.title.bg.color: #000000\n";
        let colors = titlebar_colors(false, None);
        let text = updated_themerc(current, &colors);
        assert!(!text.contains("#222226") && !text.contains("#3584e4"));
        assert_eq!(text.matches("window.active.title.bg.color:").count(), 1);
        assert!(text.contains("window.font: sans-serif-20:pixels"));
        assert_eq!(updated_themerc(&text, &colors), text);
    }

    #[test]
    fn published_palette_drives_defaults_and_buttons() {
        let base = std::env::temp_dir().join(format!("d-tessel-wc-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join("palette.json");
        std::fs::write(&path, r#"{"version": 1, "is_dark": false, "monitors": [{"name": "A", "geometry": [0, 0, 100, 100], "background": [250, 250, 252], "foreground": [35, 38, 45], "accent": [36, 112, 210]}]}"#).unwrap();
        assert!(!current_palette(Some(&path)).unwrap().0);
        let values = themerc_values(&active_colors(Some(&path)));
        assert_eq!(values, themerc_values(&titlebar_colors(false, Some(&color_palette(false, None)))));
        let files = button_files(false, &active_colors(Some(&path)));
        let button = themerc_value(&values, "window.active.button.unpressed.image.color").unwrap();
        let close = &files.iter().find(|(n, _)| n == "close-active.svg").unwrap().1;
        assert!(close.contains(&format!("fill=\"{button}\"")));
        let missing = base.join("missing.json");
        assert!(current_palette(Some(&missing)).is_none());
        assert_eq!(themerc_values(&active_colors(Some(&missing))), themerc_values(&titlebar_colors(true, None)));
    }

    #[test]
    fn labwc_buttons_switch_between_plain_and_colored() {
        let colors = titlebar_colors(true, None);
        let (plain, colored) = (button_files(false, &colors), button_files(true, &colors));
        let names = |files: &[(String, String)]| { let mut n: Vec<_> = files.iter().map(|f| f.0.clone()).collect(); n.sort(); n };
        assert_eq!(names(&plain), names(&colored));
        let get = |files: &[(String, String)], name: &str| files.iter().find(|f| f.0 == name).unwrap().1.clone();
        assert!(!get(&plain, "close-active.svg").contains("<circle"));
        assert!(get(&colored, "close-active.svg").contains("fill=\"#ff5f57\""));
        assert!(get(&colored, "close_hover-active.svg").contains("scale(.6)"));
        assert!(!get(&colored, "close-active.svg").contains("scale(.6)"));
    }
}
