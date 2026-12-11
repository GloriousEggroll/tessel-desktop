//! Dock styling (dock_style.py + the per-clone CSS of dock_ui.set_background).
//!
//! [`CSS`] / [`LIGHT_CSS`] are the Python constants byte for byte (the files
//! in `css/` are generated from dock_style.py and checked by the Python parity
//! test). The palette maths, `background_css` and `popup_css` come from
//! `tessel_gtk::palette`; this module adds Python's argument validation and the
//! combination one dock clone loads ([`dock_css`]).

use tessel_gtk::palette::{self, PanelStyle, Rgb};

/// `dock_style.CSS` (display provider at APPLICATION priority).
pub const CSS: &str = include_str!("css/dock.css");
/// `dock_style.LIGHT_CSS`, appended in light mode.
pub const LIGHT_CSS: &str = include_str!("css/light.css");

/// `appearance_css(is_dark)`.
pub fn appearance_css(is_dark: bool) -> String {
    if is_dark { CSS.to_owned() } else { format!("{CSS}{LIGHT_CSS}") }
}

const SIDES: [&str; 4] = ["top", "bottom", "left", "right"];

fn parse_border_color(color: &str) -> Result<Rgb, String> {
    let valid = color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return Err("Choose a border color in #RRGGBB format.".into());
    }
    Ok(palette::parse_hex(color).unwrap())
}

fn parse_background(color: Option<&str>) -> Result<Option<Rgb>, String> {
    match color {
        None => Ok(None),
        // Python: int(background_color[1:3], 16) for each channel.
        Some(text) => palette::parse_hex(&text.to_ascii_lowercase())
            .map(Some).ok_or_else(|| format!("invalid literal for int() with base 16: {text:?}")),
    }
}

/// Inputs of one `background_css` call with Python's types.
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundRequest {
    pub transparency: i64,
    pub wallpaper: Option<Rgb>,
    pub rounded_corners: bool,
    pub inner_rounded_corners: Option<bool>,
    pub frosted: bool,
    pub frost_strength: i64,
    pub scope: Option<String>,
    pub background_color: Option<String>,
    pub border_sides: Vec<String>,
    pub border_color: Option<String>,
    /// A chosen accent (wallpaper matching off).
    pub accent: Option<Rgb>,
    pub shine: bool,
    pub shadow: bool,
}

impl Default for BackgroundRequest {
    fn default() -> Self {
        Self { transparency: 5, wallpaper: None, rounded_corners: true, inner_rounded_corners: None, frosted: false,
               frost_strength: 50, scope: None, background_color: None, border_sides: Vec::new(), border_color: None,
               accent: None, shine: false, shadow: false }
    }
}

fn percent(value: i64, message: &str) -> Result<u8, String> {
    u8::try_from(value).ok().filter(|v| *v <= 100).ok_or_else(|| message.to_owned())
}

/// `dock_style.background_css` with Python's validation and error text.
pub fn background_css(is_dark: bool, request: &BackgroundRequest) -> Result<String, String> {
    let transparency = percent(request.transparency, "Transparency must be between 0 and 100 percent.")?;
    let frost_strength = percent(request.frost_strength, "Blur strength must be between 0 and 100 percent")?;
    let background_color = parse_background(request.background_color.as_deref())?;
    if request.border_sides.iter().any(|side| !SIDES.contains(&side.as_str())) {
        return Err("Invalid bar border sides.".into());
    }
    let border_color = request.border_color.as_deref().map(parse_border_color).transpose()?;
    let sides: Vec<&str> = request.border_sides.iter().map(String::as_str).collect();
    palette::background_css(is_dark, &PanelStyle {
        transparency, wallpaper: request.wallpaper, rounded_corners: request.rounded_corners,
        inner_rounded_corners: request.inner_rounded_corners, frosted: request.frosted, frost_strength,
        scope: request.scope.as_deref(), background_color, border_sides: &sides, border_color, accent: request.accent, shine: request.shine,
        shadow: request.shadow,
    })
}

/// `dock_style.popup_css` with Python's validation and error text.
#[allow(clippy::too_many_arguments)]
pub fn popup_css(scope: &str, is_dark: bool, wallpaper: Option<Rgb>, transparency: i64, frosted: bool,
                 rounded_corners: bool, frost_strength: i64, background_color: Option<&str>) -> Result<String, String> {
    popup_css_with_accent(scope, is_dark, wallpaper, transparency, frosted, rounded_corners, frost_strength, background_color, None)
}

/// [`popup_css`] with a chosen accent (wallpaper matching off).
#[allow(clippy::too_many_arguments)]
pub fn popup_css_with_accent(scope: &str, is_dark: bool, wallpaper: Option<Rgb>, transparency: i64, frosted: bool,
                             rounded_corners: bool, frost_strength: i64, background_color: Option<&str>,
                             accent: Option<Rgb>) -> Result<String, String> {
    let transparency = percent(transparency, "Transparency must be between 0 and 100 percent.")?;
    let frost_strength = percent(frost_strength, "Blur strength must be between 0 and 100 percent")?;
    let background_color = parse_background(background_color)?;
    palette::popup_css_with_accent(scope, is_dark, wallpaper, transparency, frosted, rounded_corners, frost_strength,
                                   background_color, accent)
}

/// Everything `DockSurface.set_background` styles for one clone.
#[derive(Clone, Debug, PartialEq)]
pub struct DockCssRequest {
    pub is_dark: bool,
    pub transparency: i64,
    pub wallpaper: Option<Rgb>,
    /// The panel outline's corners after maximized-window flattening.
    pub rounded_corners: bool,
    /// The configured corners (workspace buttons, application menu).
    pub requested_rounding: bool,
    pub frosted: bool,
    pub frost_strength: i64,
    /// The clone's unique popup class (`tessel-dock-clone-<n>`).
    pub scope: String,
    pub background_color: Option<String>,
    /// Already empty outside bar mode.
    pub border_sides: Vec<String>,
    pub border_color: Option<String>,
    /// A chosen accent (wallpaper matching off) for the panel and its menus.
    pub accent: Option<Rgb>,
    pub shine: bool,
    pub shadow: bool,
    pub apps_transparency: i64,
    pub apps_frosted: bool,
    pub apps_frost_strength: i64,
    pub apps_rounded_corners: bool,
    /// Also style `.tessel-dock-islands`: the panel turns transparent and
    /// each `.tessel-dock-island` inside it takes the panel's material.
    pub islands: bool,
}

/// The space between two islands of a bar (CSS margin on the center one).
pub const ISLAND_GAP: i32 = 8;

/// The panel's own rule re-targeted at the islands inside it.
fn islands_css(panel_css: &str, scope: &str) -> String {
    let panel = format!(".{scope}.tessel-dock-panel");
    let Some(body) = panel_css.find(&format!("{panel} {{")).and_then(|start| {
        let rest = &panel_css[start + panel.len() + 2..];
        rest.find("\n}").map(|end| rest[..end].trim().to_owned())
    }) else { return String::new() };
    format!("
{panel}.tessel-dock-islands {{ background-image: none; background-color: transparent; box-shadow: none; padding: 0; }}
{panel}.tessel-dock-islands .tessel-dock-island {{ {body}
    padding: 7px;
}}
{panel}.tessel-dock-islands.tessel-dock-compact-bar .tessel-dock-island {{ padding: 2px 6px; }}
{panel}.tessel-dock-islands.tessel-dock-compact-bar.tessel-dock-vertical .tessel-dock-island {{ padding: 6px 2px; }}
{panel}.tessel-dock-islands .tessel-dock-applications.tessel-dock-island {{ margin: 0 {ISLAND_GAP}px; }}
{panel}.tessel-dock-islands.tessel-dock-vertical .tessel-dock-applications.tessel-dock-island {{ margin: {ISLAND_GAP}px 0; }}
")
}

/// Text sizes in a bar with a set height (pixels): the stacked clock's time
/// and date lines, the one-line clock, and status glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizedBarText {
    pub time: i64,
    pub date: i64,
    pub inline: i64,
    pub glyph: i64,
}

/// [`SizedBarText`] for a bar `height` pixels tall: the stacked clock takes
/// about 60 % of the bar (13 and 11 px in a 40 px bar, 15 and 13 px in a
/// 48 px one), so it fits with the padding at every allowed height. Across a
/// left or right bar `height` is its width, which the clock's lines must fit
/// along: "10:59 PM" in about 4.8 times its font size, "12/29/2026" in 5.8.
pub fn sized_bar_text(height: i64, horizontal: bool) -> SizedBarText {
    let scaled = |ratio: f64, low: i64, high: i64| ((height as f64 * ratio).round() as i64).clamp(low, high);
    let mut text = SizedBarText { time: scaled(0.32, 9, 18), date: scaled(0.27, 8, 15), inline: scaled(0.3, 9, 16), glyph: scaled(0.4, 9, 20) };
    if !horizontal {
        let room = (height - 4) as f64;
        text.time = text.time.min((room / 4.8) as i64).max(6);
        text.date = text.date.min((room / 5.8) as i64).max(6);
        text.inline = text.inline.min((room / 4.8) as i64).max(6);
    }
    text
}

/// Panel rules for a bar with a set height (`bar_height`, or icons that scale
/// with the bar): the panel is exactly `height` pixels across (its width on a
/// left or right edge), with 2 px of padding there, and every button and
/// text shrinks its padding, minimum size and font to fit inside it. Loaded
/// after [`dock_css`]'s panel rules in the clone's provider, which outranks
/// css/dock.css (including the compact bar's rules).
pub fn sized_bar_css(scope: &str, height: i64, horizontal: bool) -> String {
    let p = format!(".{scope}.tessel-dock-panel.tessel-dock-sized-bar");
    let inner = height - 4;
    let text = sized_bar_text(height, horizontal);
    let (across, along) = if horizontal { ("height", "width") } else { ("width", "height") };
    // `padding: <across> <along>` for a horizontal bar, swapped for a vertical one.
    let pad = |across: i32, along: i32| if horizontal { format!("{across}px {along}px") } else { format!("{along}px {across}px") };
    let (side_a, side_b) = if horizontal { ("top", "bottom") } else { ("left", "right") };
    let search = if horizontal {
        format!("{p} button.tessel-dock-search {{ min-height: {}px; padding: 0 14px; }}\n", (height - 12).max(16))
    } else {
        String::new()
    };
    format!("
{p} {{ padding: {panel}; min-{across}: {inner}px; min-{along}: 0; }}
{p}.tessel-dock-islands {{ padding: 0; min-{across}: {height}px; }}
{p}.tessel-dock-islands .tessel-dock-island {{ padding: {panel}; }}
{p} button {{ min-{across}: 0; padding-{side_a}: 2px; padding-{side_b}: 2px; }}
{p} button.tessel-dock-status, {p} button.tessel-dock-tray-item, {p} button.tessel-dock-tray-expander,
{p} button.tessel-dock-compact-item {{ min-{across}: 0; min-{along}: 0; padding: {status}; }}
{p} button.tessel-dock-workspace, {p} button.tessel-dock-workspace.dots {{ min-{across}: 0; padding: {status}; }}
{p} .tessel-dock-media button.tessel-dock-media-control {{ min-{across}: 0; }}
{p} button.tessel-dock-clock {{ min-{across}: 0; min-{along}: 0; padding: {clock}; }}
{p} .tessel-dock-clock .tessel-dock-clock-time {{ font-size: {time}px; line-height: normal; }}
{p} .tessel-dock-clock .tessel-dock-clock-date {{ font-size: {date}px; line-height: normal; }}
{p} .tessel-dock-clock.clock-inline .tessel-dock-clock-time,
{p} .tessel-dock-clock.clock-inline .tessel-dock-clock-date {{ font-size: {inline}px; line-height: normal; }}
{p} .tessel-dock-status-glyph, {p} .status-capslock .tessel-dock-status-glyph {{ font-size: {glyph}px; }}
{p} .status-weather .tessel-dock-status-glyph {{ font-size: {date}px; }}
{p} .tessel-dock-focused-title {{ padding: {title}; }}
{search}",
        panel = pad(2, 6), status = pad(2, 4), clock = pad(0, 6), title = pad(0, 6),
        time = text.time, date = text.date, inline = text.inline, glyph = text.glyph)
}

/// Panel CSS (provider at APPLICATION+2), then the popup and application-menu
/// CSS that share a second provider (`popup + menu`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockCss {
    pub panel: String,
    pub popup: String,
    pub menu: String,
}

/// The applets' state colours (css/dock.css, css/light.css) for the More apps
/// popup, where the popup's own text colour rule would otherwise win.
fn popup_status_css(scope: &str, is_dark: bool) -> String {
    const STATES: [(&[&str], &str, &str); 5] = [
        (&["recording"], "#f26b6b", "#f26b6b"),
        (&["connected", "plugged", "balanced", "auto", "active"], "#69a7ff", "#195aaa"),
        (&["power-saver", "full", "vpn"], "#8fd6ab", "#287747"),
        (&["performance", "dimmed", "low", "limited"], "#e3b66b", "#885f10"),
        (&["critical", "needs-attention"], "#e05d65", "#e05d65"),
    ];
    let mut css = String::new();
    for (states, dark, light) in STATES {
        let selectors: Vec<String> = states.iter().flat_map(|state| {
            let button = format!(".{scope} .tessel-dock-popup button.tessel-dock-status.{state}");
            [button.clone(), format!("{button} *")]
        }).collect();
        css.push_str(&format!("\n{} {{ color: {}; }}", selectors.join(", "), if is_dark { dark } else { light }));
    }
    css.push('\n');
    css
}

pub fn dock_css(request: &DockCssRequest) -> Result<DockCss, String> {
    let mut panel = background_css(request.is_dark, &BackgroundRequest {
        transparency: request.transparency, wallpaper: request.wallpaper, rounded_corners: request.rounded_corners,
        inner_rounded_corners: Some(request.requested_rounding), frosted: request.frosted,
        frost_strength: request.frost_strength, scope: Some(request.scope.clone()),
        background_color: request.background_color.clone(), border_sides: request.border_sides.clone(),
        border_color: request.border_color.clone(), accent: request.accent, shine: request.shine, shadow: request.shadow,
    })?;
    if request.islands {
        panel.push_str(&islands_css(&panel, &request.scope));
    }
    // Application menus inherit the surface that opened them; other app popups
    // keep the independently configured application appearance.
    let mut popup = popup_css_with_accent(&request.scope, request.is_dark, request.wallpaper, request.apps_transparency,
                                          request.apps_frosted, request.apps_rounded_corners, request.apps_frost_strength, None,
                                          request.accent)?;
    popup.push_str(&popup_status_css(&request.scope, request.is_dark));
    let menu = popup_css_with_accent(&format!("{}-applications", request.scope), request.is_dark, request.wallpaper,
                                     request.transparency, request.frosted, request.requested_rounding, request.frost_strength,
                                     request.background_color.as_deref(), request.accent)?;
    Ok(DockCss { panel, popup, menu })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sized_bar_rules_fill_the_height_and_shrink_the_text() {
        let css = sized_bar_css("tessel-dock-clone-1", 40, true);
        let p = ".tessel-dock-clone-1.tessel-dock-panel.tessel-dock-sized-bar";
        assert!(css.contains(&format!("{p} {{ padding: 2px 6px; min-height: 36px; min-width: 0; }}")), "{css}");
        assert!(css.contains(&format!("{p}.tessel-dock-islands {{ padding: 0; min-height: 40px; }}")), "{css}");
        assert!(css.contains(&format!("{p} button {{ min-height: 0; padding-top: 2px; padding-bottom: 2px; }}")), "{css}");
        assert!(css.contains("font-size: 13px; line-height: normal; }") && css.contains("font-size: 11px; line-height: normal; }"), "{css}");
        assert!(css.contains("button.tessel-dock-search { min-height: 28px;"), "{css}");
        let side = sized_bar_css("tessel-dock-clone-2", 48, false);
        assert!(side.contains("tessel-dock-sized-bar { padding: 6px 2px; min-width: 44px; min-height: 0; }"), "{side}");
        assert!(side.contains("padding-left: 2px; padding-right: 2px;") && !side.contains("tessel-dock-search"), "{side}");
        // Two clock lines (about 1.4 times their font size each, at the natural line height) fit inside the padding.
        for height in crate::core::config::BAR_HEIGHT_MIN..=crate::core::config::BAR_HEIGHT_MAX {
            let text = sized_bar_text(height, true);
            assert!(((text.time + text.date) as f64 * 1.4) <= (height - 4) as f64, "{height}: {text:?}");
        }
        assert_eq!(sized_bar_text(40, true), SizedBarText { time: 13, date: 11, inline: 12, glyph: 16 });
        assert_eq!(sized_bar_text(48, true), SizedBarText { time: 15, date: 13, inline: 14, glyph: 19 });
        // A side bar's width limits the clock's line length instead.
        assert_eq!(sized_bar_text(48, false), SizedBarText { time: 9, date: 7, inline: 9, glyph: 19 });
        assert_eq!(sized_bar_text(96, false), SizedBarText { time: 18, date: 15, inline: 16, glyph: 20 });
    }

    #[test]
    fn static_css_shape() {
        assert!(CSS.starts_with("\nwindow.tessel-dock-surface { background: transparent;"));
        assert!(LIGHT_CSS.starts_with("\nwindow.tessel-dock-surface { color: #23262d; }"));
        assert_eq!(appearance_css(true), CSS);
        assert!(appearance_css(false).ends_with(LIGHT_CSS));
    }

    #[test]
    fn validation_matches_python_messages() {
        let bad = |request: BackgroundRequest| background_css(true, &request).unwrap_err();
        assert_eq!(bad(BackgroundRequest { transparency: 101, ..Default::default() }), "Transparency must be between 0 and 100 percent.");
        assert_eq!(bad(BackgroundRequest { frost_strength: -1, ..Default::default() }), "Blur strength must be between 0 and 100 percent");
        assert_eq!(bad(BackgroundRequest { border_sides: vec!["middle".into()], ..Default::default() }), "Invalid bar border sides.");
        assert_eq!(bad(BackgroundRequest { border_color: Some("red".into()), ..Default::default() }), "Choose a border color in #RRGGBB format.");
        assert!(background_css(true, &BackgroundRequest { border_color: Some("#AbCdEf".into()), border_sides: vec!["top".into()], ..Default::default() })
            .unwrap().contains("rgb(171, 205, 239)"));
    }

    #[test]
    fn clone_css_routes_app_and_menu_appearance() {
        let css = dock_css(&DockCssRequest {
            is_dark: true, transparency: 30, wallpaper: Some([40, 60, 80]), rounded_corners: false, requested_rounding: true,
            frosted: false, frost_strength: 50, scope: "tessel-dock-clone-1".into(), background_color: None,
            border_sides: vec![], border_color: None, accent: None, shine: false, shadow: false, apps_transparency: 23, apps_frosted: true,
            apps_frost_strength: 50, apps_rounded_corners: false, islands: false }).unwrap();
        assert!(css.panel.contains(".tessel-dock-clone-1.tessel-dock-panel {"));
        assert!(css.panel.contains("border-radius: 0px;"));
        assert!(css.panel.contains("button.tessel-dock-workspace { border-radius: 8px; }"));
        assert!(css.popup.contains(".tessel-dock-clone-1 .tessel-dock-popup *"));
        assert!(css.menu.contains(".tessel-dock-clone-1-applications .tessel-dock-popup, "));
        assert!(!css.menu.contains("border-radius: 0;"));
        assert!(!css.panel.contains("tessel-dock-island"));
    }

    #[test]
    fn popup_applets_keep_their_state_colours() {
        let request = |is_dark| DockCssRequest {
            scope: "tessel-dock-clone-1".into(), is_dark, wallpaper: None, transparency: 0, frosted: false, rounded_corners: false,
            requested_rounding: false, frost_strength: 50, background_color: None, border_sides: Vec::new(), border_color: None,
            accent: None, shine: true, shadow: true, apps_transparency: 0, apps_frosted: false, apps_frost_strength: 50,
            apps_rounded_corners: true, islands: false };
        let dark = dock_css(&request(true)).unwrap().popup;
        assert!(dark.contains(".tessel-dock-clone-1 .tessel-dock-popup button.tessel-dock-status.connected *"));
        assert!(dark.contains("button.tessel-dock-status.active * { color: #69a7ff; }"), "{dark}");
        // The same colours as the panel's own rules, light and dark.
        for (css, sheet) in [(&dark, CSS), (&dock_css(&request(false)).unwrap().popup, LIGHT_CSS)] {
            let colour = css.split("button.tessel-dock-status.vpn * { color: ").nth(1).unwrap().split(';').next().unwrap();
            assert!(sheet.contains(&format!(".tessel-dock-status.vpn {{ color: {colour}; }}")), "{colour}");
        }
    }

    #[test]
    fn chosen_accent_reaches_panel_popups_and_menu() {
        let request = DockCssRequest {
            is_dark: true, transparency: 30, wallpaper: None, rounded_corners: true, requested_rounding: true,
            frosted: false, frost_strength: 50, scope: "tessel-dock-clone-1".into(), background_color: Some("#202020".into()),
            border_sides: vec![], border_color: None, accent: None, shine: false, shadow: false, apps_transparency: 23,
            apps_frosted: false, apps_frost_strength: 50, apps_rounded_corners: true, islands: false };
        let plain = dock_css(&request).unwrap();
        let chosen = dock_css(&DockCssRequest { accent: Some([230, 120, 40]), ..request }).unwrap();
        for (before, after) in [(&plain.panel, &chosen.panel), (&plain.popup, &chosen.popup), (&plain.menu, &chosen.menu)] {
            assert!(!before.contains("230, 120, 40"));
            assert!(after.contains("rgb(230, 120, 40)"), "{after}");
        }
    }

    /// The focused-window indicator and the active workspace (labels and dots)
    /// take each clone's accent: the wallpaper's, a chosen one, or the old blues.
    #[test]
    fn indicator_and_active_workspace_follow_the_accent() {
        let request = |is_dark, wallpaper, accent, scope: &str| DockCssRequest {
            is_dark, transparency: 25, wallpaper, rounded_corners: true, requested_rounding: true, frosted: false,
            frost_strength: 50, scope: scope.into(), background_color: None, border_sides: vec![], border_color: None,
            accent, shine: false, shadow: false, apps_transparency: 10, apps_frosted: false, apps_frost_strength: 50,
            apps_rounded_corners: true, islands: false };
        let rules = |css: &str, scope: &str, rgb: Rgb| {
            let (panel, c) = (format!(".{scope}.tessel-dock-panel"), format!("{}, {}, {}", rgb[0], rgb[1], rgb[2]));
            [format!("{panel} .tessel-dock-indicator.focused {{ background-color: rgb({c}); }}"),
             format!("{panel} button.tessel-dock-workspace.active {{\n    background-color: rgba({c}, 0.38); box-shadow: inset 0 0 0 1px rgba({c}, 0.70);"),
             format!("{panel} button.tessel-dock-workspace.dots.active:not(.urgent) .tessel-dock-workspace-mark {{ background-color: rgb({c}); }}")]
                .iter().all(|rule| css.contains(rule.as_str()))
        };
        for (is_dark, old, sheet) in [(true, [105, 167, 255], CSS), (false, [36, 112, 210], LIGHT_CSS)] {
            // No palette (matching off, nothing chosen): today's blues, as in the static sheets.
            let plain = dock_css(&request(is_dark, None, None, "tessel-dock-clone-1")).unwrap().panel;
            assert!(rules(&plain, "tessel-dock-clone-1", old), "{plain}");
            let hex = format!("#{:02x}{:02x}{:02x}", old[0], old[1], old[2]);
            assert!(sheet.contains(&format!(".tessel-dock-indicator.focused {{ background: {hex};")), "{hex}");
            assert!(sheet.contains(&format!(".tessel-dock-workspace-mark {{ background-color: {hex}; }}"))
                    || sheet.contains(&format!(".tessel-dock-workspace-mark {{ min-width: 24px; background-color: {hex}; }}")), "{hex}");
            // Each clone follows its own monitor's wallpaper, with the palette's legible accent.
            for (scope, wallpaper) in [("tessel-dock-clone-1", [190, 22, 66]), ("tessel-dock-clone-2", [25, 160, 55])] {
                let css = dock_css(&request(is_dark, Some(wallpaper), None, scope)).unwrap().panel;
                let palette = palette::color_palette(is_dark, Some(wallpaper));
                assert!(palette::contrast(palette.accent, palette.background) >= 4.5);
                assert!(rules(&css, scope, palette.accent) && !rules(&css, scope, old), "{css}");
            }
            // A chosen accent (matching off), nudged only as far as legibility needs.
            for chosen in [[230, 120, 40], [20, 30, 140], [250, 220, 90]] {
                let css = dock_css(&request(is_dark, None, Some(chosen), "tessel-dock-clone-3")).unwrap().panel;
                let palette = palette::chosen_palette(is_dark, Some(chosen), None);
                assert!(palette::contrast(palette.accent, palette.background) >= 4.5, "{chosen:?}");
                assert!(rules(&css, "tessel-dock-clone-3", palette.accent), "{chosen:?} {css}");
            }
        }
    }

    #[test]
    fn islands_take_the_panel_material_and_the_panel_turns_transparent() {
        let css = dock_css(&DockCssRequest {
            is_dark: true, transparency: 30, wallpaper: Some([40, 60, 80]), rounded_corners: true, requested_rounding: true,
            frosted: false, frost_strength: 50, scope: "tessel-dock-clone-1".into(), background_color: None,
            border_sides: vec![], border_color: None, accent: None, shine: false, shadow: false, apps_transparency: 23, apps_frosted: true,
            apps_frost_strength: 50, apps_rounded_corners: false, islands: true }).unwrap().panel;
        let panel = ".tessel-dock-clone-1.tessel-dock-panel";
        assert!(css.contains(&format!("{panel}.tessel-dock-islands {{ background-image: none; background-color: transparent;")));
        let island = css.split(&format!("{panel}.tessel-dock-islands .tessel-dock-island {{")).nth(1).unwrap();
        let island = &island[..island.find('}').unwrap()];
        let material = css.split(&format!("{panel} {{")).nth(1).unwrap();
        let material = material[..material.find(';').unwrap()].trim();
        assert!(material.starts_with("background-image: none"), "{material}");
        assert!(island.contains("background-color: rgba(") && island.contains(&format!("border-radius: {}px;", tessel_core::look::CORNER_RADIUS)) && island.contains("padding: 7px;"), "{island}");
    }
}
