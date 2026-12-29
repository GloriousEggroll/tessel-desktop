//! Pure parts of the application menu, previews and pin drops (no widgets):
//! `app_menu_size`, the padded result grid and its arrow-key navigation,
//! `position_popup` arithmetic, `dropped_desktop_ids`, `pin_drop_index`.

use crate::core::app_catalog::{AppCatalog, AppEntry};
use gio::prelude::FileExt;
use tessel_core::pyjson::py_strip;

/// Internal drag payload naming one desktop ID; external drops use file URIs.
pub const DRAG_PREFIX: &str = "tessel-dock-app:";
/// Width of one application tile at the default text size (logical pixels):
/// three of them beside the side column make a menu about the size of the
/// Windows 11 Start menu.
pub const MENU_TILE_WIDTH: i32 = 136;
/// The application grid always has this many columns (also the Frequent row
/// and search results). Kept under its old name for callers.
pub const MENU_MAX_COLUMNS: i32 = 3;
/// Space between grid columns (`FlowBox` column spacing).
pub const MENU_TILE_SPACING: i32 = 8;
/// Application icon size in the grid and the Frequent row.
pub const MENU_ICON_SIZE: i32 = 48;
/// The menu body's height at the default text size, where the screen has it.
pub const MENU_BODY_HEIGHT: i32 = 600;
/// How tall the body may grow to show the categories and session actions
/// together: not at all at the default size, so the menu stays about as tall
/// as the Windows 11 Start menu and the categories scroll instead.
pub const MENU_BODY_MAX_HEIGHT: i32 = 600;
/// Spacing and the separator between the side column and the applications.
const SIDE_GAP: i32 = 25;

/// What `app_menu_size` reads from the dock and its monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MenuMetrics {
    /// `monitor.get_geometry()` width/height (logical pixels).
    pub monitor_width: i32,
    pub monitor_height: i32,
    /// Sum of the positive exclusive zones of every live *horizontal* dock
    /// clone on this monitor (`Layer.get_exclusive_zone(dock.reservation)`).
    pub reserved: i32,
    /// `self.horizontal`.
    pub horizontal: bool,
    /// `dock_dimensions()` height (the panel thickness on a horizontal edge).
    pub dock_height: i32,
    /// `self.edge_gap`.
    pub edge_gap: i32,
    /// `self.headroom` (magnifier headroom).
    pub headroom: i32,
    /// `self.window.get_allocated_width()` (vertical docks narrow the menu).
    pub dock_window_width: i32,
}

/// The width the menu may use before `app_menu_size` (toggle_app_menu).
pub fn available_width(metrics: &MenuMetrics) -> i32 {
    if metrics.horizontal {
        metrics.monitor_width - 32
    } else {
        // The menu is centred on the screen: keep it clear of a side dock
        // by leaving the dock's span free on both sides.
        metrics.monitor_width - 2 * (metrics.dock_window_width + metrics.edge_gap + 7) - 16
    }
}

/// Text size relative to the default 11 pt at 96 dpi (never below 1, at most
/// 2): the menu's tiles, icons and height grow with it.
pub fn text_scale(font_points: f64, dpi: f64) -> f64 {
    let dpi = if dpi > 0.0 { dpi } else { 96.0 };
    let scale = font_points * dpi / (11.0 * 96.0);
    if scale.is_finite() { scale.clamp(1.0, 2.0) } else { 1.0 }
}

/// A default-size length at this text scale.
pub fn scaled(length: i32, text_scale: f64) -> i32 {
    (length as f64 * text_scale).round() as i32
}

/// `DockSurface.app_menu_size(available_width, chrome)` → (body width, body
/// height, grid columns). The body holds the side column (`side_width`,
/// already scaled) and three tiles; a narrower screen shrinks the tiles, a
/// shorter one the height. Larger text grows both.
pub fn app_menu_size(metrics: &MenuMetrics, available_width: i32, chrome: i32, side_width: i32, text_scale: f64) -> (i32, i32, i32) {
    let usable_height = usable_height(metrics);
    // Header, search and padding take about 160 logical pixels.
    let body_height = 120.max(scaled(MENU_BODY_HEIGHT, text_scale).min(usable_height - 160));
    let wanted = side_width + SIDE_GAP + MENU_MAX_COLUMNS * scaled(MENU_TILE_WIDTH, text_scale) + (MENU_MAX_COLUMNS - 1) * MENU_TILE_SPACING;
    let body_width = 200.max(wanted.min(available_width - chrome));
    (body_width, body_height, MENU_MAX_COLUMNS)
}

/// The body's height with a bottom row of `footer` pixels (the session
/// actions) in the menu too: `body_height` from [`app_menu_size`], lowered
/// only as far as the screen needs, never below 120.
pub fn body_height_with_footer(metrics: &MenuMetrics, body_height: i32, footer: i32) -> i32 {
    body_height.min(120.max(usable_height(metrics) - 160 - footer))
}

fn usable_height(metrics: &MenuMetrics) -> i32 {
    let mut reserved = metrics.reserved;
    if metrics.horizontal {
        reserved = reserved.max(metrics.dock_height + metrics.edge_gap);
    }
    160.max(metrics.monitor_height - reserved - metrics.headroom - 16)
}

/// Width of the category column.
pub const CATEGORY_SIDE_WIDTH: i32 = 180;

/// Results read left to right, top to bottom; the incomplete final row is
/// padded with `None` so the FlowBox keeps its column count.
pub fn grid_cells<T: Clone>(entries: &[T], columns: usize) -> Vec<Option<T>> {
    let columns = columns.max(1);
    let mut cells = Vec::new();
    for row in entries.chunks(columns) {
        cells.extend(row.iter().cloned().map(Some));
        cells.extend(std::iter::repeat_n(None, columns - row.len()));
    }
    cells
}

/// The applications of a list of desktop IDs, in its order: the Favorites
/// category (`config.favorites`), and whether a tile is pinned to the dock
/// (`config.pins`). IDs resolve exactly as the dock's own pinned strip does
/// (`DockModel::update`): the desktop ID, else a legacy alias; IDs without a
/// launcher are skipped and an application listed twice is listed once.
/// Hidden launchers stay: the dock shows them when pinned, so they can be
/// favorites too.
pub fn favorite_apps(catalog: &AppCatalog, pins: &[String]) -> Vec<AppEntry> {
    let mut favorites: Vec<AppEntry> = Vec::new();
    for pin in pins.iter().filter(|p| !p.is_empty()) {
        let Some(entry) = catalog.get(pin).or_else(|| catalog.resolve(pin, None)) else { continue };
        if !favorites.iter().any(|f| f.id == entry.id) {
            favorites.push(entry.clone());
        }
    }
    favorites
}

/// Result of an arrow key on a grid tile (`grid_key`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridMove {
    /// Move focus to the search entry.
    Search,
    /// Select and focus the cell at this index.
    Select(usize),
    /// Consumed without moving.
    Stay,
}

/// Arrow direction `(row, column)` of a key name, as `grid_key` maps them.
pub fn arrow_direction(key: &str) -> Option<(i32, i32)> {
    Some(match key {
        "Left" | "KP_Left" => (0, -1),
        "Right" | "KP_Right" => (0, 1),
        "Up" | "KP_Up" => (-1, 0),
        "Down" | "KP_Down" => (1, 0),
        _ => return None,
    })
}

/// `grid_key` navigation: `has_app[i]` tells whether cell `i` is an
/// application (padding cells are not).
pub fn grid_move(index: usize, columns: usize, has_app: &[bool], direction: (i32, i32), search_at_bottom: bool) -> GridMove {
    let columns = columns.max(1) as i64;
    let (row, column) = (index as i64 / columns, index as i64 % columns);
    let (target_row, target_column) = (row + direction.0 as i64, column + direction.1 as i64);
    let count = has_app.len() as i64;
    if (search_at_bottom && target_row * columns >= count) || (!search_at_bottom && target_row < 0) {
        return GridMove::Search;
    }
    if target_row >= 0 && (0..columns).contains(&target_column) {
        let start = (target_row * columns).min(count) as usize;
        let end = (target_row * columns + columns).min(count) as usize;
        let candidates: Vec<usize> = (start..end).filter(|&i| has_app[i]).collect();
        if !candidates.is_empty() {
            let pick = (target_column as usize).min(candidates.len() - 1);
            return GridMove::Select(candidates[pick]);
        }
    }
    GridMove::Stay
}

/// Width of one pinned application in the Start menu, and the most beside
/// each other, at the default text size.
pub const START_TILE_WIDTH: i32 = 100;
pub const START_MAX_COLUMNS: i32 = 6;
/// The Start menu's whole height at the default text size, where the screen has it.
pub const START_HEIGHT: i32 = 720;

/// The Start menu's inner width and the columns of its pinned grid: six
/// tiles, fewer where the screen is too narrow for them at this text size.
pub fn start_menu_width(available_width: i32, chrome: i32, text_scale: f64) -> (i32, i32) {
    let tile = scaled(START_TILE_WIDTH, text_scale);
    let wanted = START_MAX_COLUMNS * tile + (START_MAX_COLUMNS - 1) * MENU_TILE_SPACING;
    let width = 200.max(wanted.min(available_width - chrome));
    (width, ((width + MENU_TILE_SPACING) / (tile + MENU_TILE_SPACING)).clamp(2, START_MAX_COLUMNS))
}

/// The height of the Start menu's applications: what its search field and
/// bottom row (`rest`) leave.
pub fn start_list_height(metrics: &MenuMetrics, rest: i32, text_scale: f64) -> i32 {
    120.max(scaled(START_HEIGHT, text_scale).min(usable_height(metrics)) - rest)
}

/// The heading an application is listed under: the first letter of its name
/// without accents, `#` for a digit, `&` for anything else. Ideographs share
/// one heading: each would be its own.
pub fn letter_heading(name: &str) -> String {
    let plain = glib::normalize(name.trim(), glib::NormalizeMode::All);
    match plain.chars().next() {
        Some(c) if c.is_numeric() => "#".into(),
        Some('\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{3ffff}') => "文".into(),
        Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
        _ => "&".into(),
    }
}

/// Applications under their headings: `&`, `#`, then the letters in order.
/// Inside a heading they keep the order they came in.
pub fn letter_sections(entries: &[AppEntry]) -> Vec<(String, Vec<AppEntry>)> {
    let mut sections: std::collections::BTreeMap<(u8, String), Vec<AppEntry>> = Default::default();
    for entry in entries {
        let heading = letter_heading(&entry.name);
        let rank = match heading.as_str() { "&" => 0, "#" => 1, _ => 2 };
        sections.entry((rank, heading)).or_default().push(entry.clone());
    }
    sections.into_iter().map(|((_, heading), entries)| (heading, entries)).collect()
}

/// Where an arrow key goes in the Start menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMove {
    Search,
    /// A cell of the pinned grid.
    Pinned(usize),
    /// A row of the list.
    List(usize),
    Stay,
}

/// Arrow keys in the Start menu: the search field, the pinned grid below it
/// and the list below that are one column of keyboard stops. `pinned` and
/// `list` tell which cells are applications (a heading or padding is not);
/// the key was pressed on cell `index` of the one `in_pinned` names.
pub fn start_move(in_pinned: bool, index: usize, columns: usize, pinned: &[bool], list: &[bool], direction: (i32, i32)) -> StartMove {
    if in_pinned {
        return match grid_move(index, columns, pinned, direction, false) {
            GridMove::Search => StartMove::Search,
            GridMove::Select(target) if target != index => StartMove::Pinned(target),
            _ if direction.0 > 0 => list.iter().position(|app| *app).map_or(StartMove::Stay, StartMove::List),
            _ => StartMove::Stay,
        };
    }
    match direction.0 {
        1 => list.iter().skip(index + 1).position(|app| *app).map_or(StartMove::Stay, |ahead| StartMove::List(index + 1 + ahead)),
        -1 => match list.iter().take(index).rposition(|app| *app) {
            Some(target) => StartMove::List(target),
            // Up from the first row: the start of the grid's last row, else the search field.
            None => pinned.iter().rposition(|app| *app).map_or(StartMove::Search, |last| StartMove::Pinned(last - last % columns.max(1))),
        },
        _ => StartMove::Stay,
    }
}

/// `"{n} app"` / `"{n} apps"` header count (translated).
pub fn count_text(count: usize) -> String {
    if count == 1 {
        tessel_core::tr!("{value1} app", value1 = count)
    } else {
        tessel_core::tr!("{value1} apps", value1 = count)
    }
}

/// Row tooltip: name plus the description on a second line.
pub fn tile_tooltip(entry: &AppEntry) -> String {
    // Many entries repeat their name as the description ("Epic Games Launcher").
    if entry.description.is_empty() || entry.description.trim().eq_ignore_ascii_case(entry.name.trim()) {
        entry.name.clone()
    } else {
        format!("{}\n{}", entry.name, entry.description)
    }
}

// ---- Popup placement --------------------------------------------------------

/// Everything `DockSurface.position_popup(popup, anchor, alignment)` reads
/// from the dock. The host fills it; [`popup_margins`] does the arithmetic.
#[derive(Clone, Debug, PartialEq)]
pub struct PopupPlacement {
    /// `config.edge`: "top" | "bottom" | "left" | "right".
    pub edge: String,
    /// `self.edge_gap`.
    pub edge_gap: i32,
    /// Panel thickness: `dock_dimensions()` height (horizontal) or width.
    pub thickness: i32,
    /// `self.headroom`.
    pub headroom: i32,
    /// Monitor width (horizontal) or height (vertical).
    pub total: i32,
    /// `dock_dimensions()` width (horizontal) or height (vertical).
    pub dock_length: i32,
    /// `config.alignment`: "start" | "center" | "end".
    pub dock_alignment: String,
    /// Separate app dock: `_panel_frost_geometry()[2 or 3]` replaces the origin.
    pub app_dock_origin: Option<f64>,
    /// Anchor widget translated into the dock window: (coordinate along the
    /// dock, allocated extent). `None` = no anchor or translation failed.
    pub anchor: Option<(f64, f64)>,
    /// Popup alignment: "center" (default) or "start" (the app dock's menu
    /// button anchor).
    pub alignment: String,
    /// Smallest side margin: 8, or `_top_bar_span() + 8` for a vertical
    /// separate app dock.
    pub minimum: f64,
}

impl PopupPlacement {
    pub fn horizontal(&self) -> bool {
        matches!(self.edge.as_str(), "top" | "bottom")
    }
}

/// (margin on the dock edge, margin on the leading side) for a popup whose
/// natural length along the dock is `length`.
pub fn popup_margins(placement: &PopupPlacement, length: i32) -> (i32, i32) {
    let edge_margin = placement.edge_gap + placement.thickness + placement.headroom + 7;
    let total = placement.total as f64;
    let dock_length = placement.dock_length as f64;
    let mut origin = (total - dock_length) / 2.0;
    if placement.dock_alignment == "start" {
        origin = placement.edge_gap as f64;
    } else if placement.dock_alignment == "end" {
        origin = total - dock_length - placement.edge_gap as f64;
    }
    if let Some(app_dock) = placement.app_dock_origin {
        origin = app_dock;
    }
    let (coordinate, extent) = placement.anchor.unwrap_or((0.0, dock_length));
    let mut position = origin + coordinate;
    if placement.alignment != "start" {
        position += (extent - length as f64) / 2.0;
    }
    let margin = placement.minimum.max((total - length as f64 - 8.0).min(position));
    (edge_margin, margin as i32)
}

// ---- Drops -------------------------------------------------------------------

/// A dropped value: a `G_TYPE_STRING` or a `GdkFileList` (local paths;
/// `None` for non-local files).
#[derive(Clone, Debug, PartialEq)]
pub enum DropValue {
    Text(String),
    Files(Vec<Option<String>>),
}

/// Python `str.splitlines()`.
pub fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let breaks = matches!(ch, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if breaks {
            lines.push(&text[start..index]);
            let mut next = index + ch.len_utf8();
            if ch == '\r' {
                if let Some(&(_, '\n')) = chars.peek() {
                    chars.next();
                    next += 1;
                }
            }
            start = next;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `DockSurface.dropped_desktop_ids(value)`: installed desktop IDs named by a
/// dropped value, in order.
pub fn dropped_desktop_ids(value: &DropValue, catalog: &AppCatalog) -> Vec<String> {
    let paths: Vec<String> = match value {
        DropValue::Text(text) => {
            if let Some(ident) = text.strip_prefix(DRAG_PREFIX) {
                return if ident.is_empty() { Vec::new() } else { vec![ident.to_owned()] };
            }
            py_splitlines(text)
                .into_iter()
                .map(py_strip)
                .filter(|line| line.starts_with("file://"))
                .map(|line| gio::File::for_uri(line).path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default())
                .collect()
        }
        DropValue::Files(files) => files.iter().map(|p| p.clone().unwrap_or_default()).collect(),
    };
    let mut result: Vec<String> = Vec::new();
    for path in paths {
        if !path.ends_with(".desktop") {
            continue;
        }
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let found = catalog.apps().iter().find(|app| app.filename == path).or_else(|| catalog.get(&name));
        if let Some(app) = found {
            if !result.contains(&app.id) {
                result.push(app.id.clone());
            }
        }
    }
    result
}

/// Which dropped items a desktop entry's `Exec` line can take: `%f`/`%F`
/// (local files) and `%u`/`%U` (URIs, any scheme). `%%` is a literal percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecArgs {
    pub files: bool,
    pub uris: bool,
}

impl ExecArgs {
    pub fn any(self) -> bool {
        self.files || self.uris
    }
}

/// Read the field codes of an `Exec` line (Desktop Entry spec, "The Exec key").
pub fn exec_args(exec: &str) -> ExecArgs {
    let mut args = ExecArgs::default();
    let mut chars = exec.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            continue;
        }
        match chars.next() {
            Some('f' | 'F') => args.files = true,
            Some('u' | 'U') => args.uris = true,
            _ => {}
        }
    }
    args
}

/// The URIs of a dropped value, in order: local files of a file list as
/// `file://` URIs, or the URI lines of text (`text/uri-list`, or one dragged
/// link). Text that is not a URI gives nothing.
pub fn dropped_uris(value: &DropValue) -> Vec<String> {
    match value {
        DropValue::Files(files) => files
            .iter()
            .flatten()
            .filter_map(|path| glib::filename_to_uri(path, None).ok().map(|uri| uri.to_string()))
            .collect(),
        DropValue::Text(text) if text.starts_with(DRAG_PREFIX) => Vec::new(),
        DropValue::Text(text) => py_splitlines(text)
            .into_iter()
            .map(py_strip)
            .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.chars().any(char::is_whitespace))
            .filter(|line| glib::Uri::parse_scheme(line).is_some_and(|scheme| scheme.len() > 1))
            .map(str::to_owned)
            .collect(),
    }
}

/// An application button a drag is over: its desktop ID (empty without an
/// entry) and the entry's `Exec` line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropButtonTarget<'a> {
    pub desktop_id: &'a str,
    pub exec: Option<&'a str>,
}

/// What a drop on the dock does.
#[derive(Clone, Debug, PartialEq)]
pub enum DropPlan {
    /// Pin (or move) these desktop IDs: dock or menu icons, `.desktop` files.
    Pin(Vec<String>),
    /// Open the URIs with the application of the button under the pointer.
    Open { desktop_id: String, uris: Vec<String> },
    /// Nothing to do here: the drop is refused.
    Refuse,
}

/// Decide a drop: launchers pin wherever they land (today's behaviour);
/// other files open with the application button under the pointer when its
/// `Exec` takes them (`%f`/`%F` local files only, `%u`/`%U` any URI);
/// anything else is refused.
pub fn plan_drop(value: &DropValue, catalog: &AppCatalog, button: Option<DropButtonTarget>) -> DropPlan {
    let identities = dropped_desktop_ids(value, catalog);
    if !identities.is_empty() {
        return DropPlan::Pin(identities);
    }
    let Some(button) = button.filter(|b| !b.desktop_id.is_empty()) else { return DropPlan::Refuse };
    let args = exec_args(button.exec.unwrap_or(""));
    if !args.any() {
        return DropPlan::Refuse;
    }
    let uris: Vec<String> = dropped_uris(value)
        .into_iter()
        .filter(|uri| args.uris || glib::Uri::parse_scheme(uri).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file")))
        .collect();
    if uris.is_empty() {
        return DropPlan::Refuse;
    }
    DropPlan::Open { desktop_id: button.desktop_id.to_owned(), uris }
}

/// `pin_drop_index(x, y)`: `buttons` are the visible pinned buttons as
/// (start coordinate in the panel along the dock, extent); a button whose
/// translation failed is `None` and does not count.
pub fn pin_drop_index(coordinate: f64, buttons: &[Option<(f64, f64)>]) -> usize {
    buttons.iter().flatten().filter(|(start, extent)| coordinate > start + extent / 2.0).count()
}

/// `_dropped`: the pin the drop goes before (`None` = append).
pub fn drop_before(index: usize, pinned: &[String]) -> Option<String> {
    pinned.get(index).cloned()
}

/// `scroll_horizontal`: the new adjustment value, or `None` when the strip
/// cannot scroll (Python returns False and leaves the event alone).
pub fn scroll_value(lower: f64, upper: f64, page: f64, value: f64, dx: f64, dy: f64, icon_size: i32) -> Option<f64> {
    let maximum = lower.max(upper - page);
    if maximum <= lower {
        return None;
    }
    let delta = if dx.abs() > dy.abs() { dx } else { dy };
    Some(lower.max(maximum.min(value + delta * (icon_size + 18) as f64)))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A wider category column (the session actions were once in it).
    const WIDE_SIDE: i32 = 260;
    use crate::core::app_catalog::AppInfoData;

    fn metrics(width: i32, height: i32) -> MenuMetrics {
        MenuMetrics { monitor_width: width, monitor_height: height, horizontal: true, ..Default::default() }
    }

    /// test_app_menu_size_follows_monitor_and_frequent_row (size part).
    #[test]
    fn app_menu_size_follows_monitor() {
        for (width, height) in [(1280, 720), (1920, 1080), (3840, 2160)] {
            let m = MenuMetrics { dock_height: 56, edge_gap: 8, ..metrics(width, height) };
            for side in [CATEGORY_SIDE_WIDTH, WIDE_SIDE] {
                let (body_width, body_height, columns) = app_menu_size(&m, width - 32, 0, side, 1.0);
                assert!(body_height <= height - 160, "{width}");
                assert!(body_height >= 120);
                assert!(body_height <= MENU_BODY_HEIGHT, "{width}: the menu does not grow with the screen");
                assert_eq!(columns, 3, "{width}");
                // Side column, its gap and three tiles: about the Windows 11 Start menu.
                assert_eq!(body_width, side + 25 + 3 * 136 + 2 * 8, "{width}");
            }
        }
        // 1920x1080, bottom dock 56 + gap 8: 600 tall; 180 + 25 + 408 + 16 wide.
        let m = MenuMetrics { dock_height: 56, edge_gap: 8, ..metrics(1920, 1080) };
        assert_eq!(app_menu_size(&m, 1888, 34, CATEGORY_SIDE_WIDTH, 1.0), (629, 600, 3));
        assert_eq!(app_menu_size(&m, 1888, 34, WIDE_SIDE, 1.0), (709, 600, 3));
        // 1280x720: the height leaves room for the header and search.
        let small = MenuMetrics { dock_height: 56, edge_gap: 8, ..metrics(1280, 720) };
        assert_eq!(app_menu_size(&small, 1248, 34, WIDE_SIDE, 1.0), (709, 480, 3));
        // Larger text grows the tiles and the height, still three columns.
        let (wide, tall, columns) = app_menu_size(&metrics(3840, 2160), 3808, 0, scaled(WIDE_SIDE, 1.5), 1.5);
        assert_eq!((wide, tall, columns), (390 + 25 + 3 * 204 + 16, 900, 3));
        // A narrow screen shrinks the width to what is available.
        assert_eq!(app_menu_size(&metrics(640, 1080), 608, 32, WIDE_SIDE, 1.0).0, 576);
        // Tiny screens keep the floor values and three columns.
        assert_eq!(app_menu_size(&metrics(300, 200), 100, 50, CATEGORY_SIDE_WIDTH, 1.0), (200, 120, 3));
        // Bars on the same output reserve their zones; a vertical dock does not add its own.
        let vertical = MenuMetrics { horizontal: false, reserved: 40, dock_height: 900, ..metrics(1920, 1080) };
        assert_eq!(app_menu_size(&vertical, 1500, 0, CATEGORY_SIDE_WIDTH, 1.0).1, 600);
        let short = MenuMetrics { horizontal: false, reserved: 40, ..metrics(1920, 700) };
        assert_eq!(app_menu_size(&short, 1500, 0, CATEGORY_SIDE_WIDTH, 1.0).1, 700 - 40 - 16 - 160);
        // At the default size the body does not grow for the session actions.
    }

    #[test]
    fn text_scale_follows_font_and_dpi() {
        assert_eq!(text_scale(11.0, 96.0), 1.0);
        assert_eq!(text_scale(10.0, 96.0), 1.0);
        assert_eq!(text_scale(11.0, 144.0), 1.5);
        assert_eq!(text_scale(16.5, 96.0), 1.5);
        assert_eq!(text_scale(40.0, 96.0), 2.0);
        assert_eq!(text_scale(11.0, 0.0), 1.0);
        assert_eq!(scaled(MENU_ICON_SIZE, 1.25), 60);
    }

    #[test]
    fn available_width_vertical_subtracts_dock() {
        assert_eq!(available_width(&metrics(1920, 1080)), 1888);
        let m = MenuMetrics { horizontal: false, dock_window_width: 64, edge_gap: 8, ..metrics(1920, 1080) };
        assert_eq!(available_width(&m), 1920 - 2 * (64 + 8 + 7) - 16);
    }

    #[test]
    fn grid_pads_final_row() {
        let cells = grid_cells(&["a", "b", "c", "d", "e", "f", "g"], 3);
        assert_eq!(cells, vec![Some("a"), Some("b"), Some("c"), Some("d"), Some("e"), Some("f"), Some("g"), None, None]);
        assert!(grid_cells::<&str>(&[], 3).is_empty());
        assert_eq!(grid_cells(&["a", "b", "c"], 3).len(), 3);
    }

    /// The keyboard half of test_app_grid_search_placement_spacing_order_and_keyboard_on_every_edge.
    #[test]
    fn grid_navigation_matches_grid_key() {
        // 4 apps + 2 padding cells in 3 columns.
        let apps = [true, true, true, true, false, false];
        // Top search: Up from the first row returns to the search entry.
        assert_eq!(grid_move(0, 3, &apps, (-1, 0), false), GridMove::Search);
        assert_eq!(grid_move(0, 3, &apps, (0, 1), false), GridMove::Select(1));
        assert_eq!(grid_move(0, 3, &apps, (1, 0), false), GridMove::Select(3));
        // Down from column 2 lands on the last real app of the next row.
        assert_eq!(grid_move(2, 3, &apps, (1, 0), false), GridMove::Select(3));
        // Bottom search: Down past the last row returns to search.
        assert_eq!(grid_move(0, 3, &apps, (1, 0), true), GridMove::Select(3));
        assert_eq!(grid_move(3, 3, &apps, (1, 0), true), GridMove::Search);
        // Bottom search, Up from the first row stays (the search is below).
        assert_eq!(grid_move(0, 3, &apps, (-1, 0), true), GridMove::Stay);
        // Left of the first column stays.
        assert_eq!(grid_move(3, 3, &apps, (0, -1), false), GridMove::Stay);
        // Row without apps beyond the end (top search): stays.
        assert_eq!(grid_move(3, 3, &apps, (1, 0), false), GridMove::Stay);
        assert_eq!(arrow_direction("KP_Down"), Some((1, 0)));
        assert_eq!(arrow_direction("Return"), None);
    }

    #[test]
    fn popup_margins_follow_position_popup() {
        let base = PopupPlacement {
            edge: "bottom".into(), edge_gap: 8, thickness: 56, headroom: 0, total: 1920, dock_length: 600,
            dock_alignment: "center".into(), app_dock_origin: None, anchor: None, alignment: "center".into(), minimum: 8.0,
        };
        // Centered over the dock.
        assert_eq!(popup_margins(&base, 400), (71, 760));
        // Over an anchor at 100..148 of the dock.
        let anchored = PopupPlacement { anchor: Some((100.0, 48.0)), ..base.clone() };
        assert_eq!(popup_margins(&anchored, 300), (71, 660 + 100 - 126));
        // Clamped to the screen ends.
        let start = PopupPlacement { dock_alignment: "start".into(), anchor: Some((0.0, 48.0)), ..base.clone() };
        assert_eq!(popup_margins(&start, 400).1, 8);
        let end = PopupPlacement { dock_alignment: "end".into(), anchor: Some((590.0, 48.0)), ..base.clone() };
        assert_eq!(popup_margins(&end, 400).1, 1920 - 400 - 8);
        // App dock origin + start alignment, top-bar minimum.
        let app = PopupPlacement { app_dock_origin: Some(30.0), alignment: "start".into(), anchor: Some((4.0, 40.0)),
                                   minimum: 40.0, edge: "left".into(), ..base.clone() };
        assert_eq!(popup_margins(&app, 500), (71, 40));
        assert!(!app.horizontal());
        // The application menu: the whole monitor stands in for the dock, so
        // the popup is centred on the screen whatever the dock's alignment.
        let menu = PopupPlacement { dock_length: 1920, ..base.clone() };
        assert_eq!(popup_margins(&menu, 900), (71, 510));
        assert_eq!(popup_margins(&PopupPlacement { edge: "top".into(), edge_gap: 33, thickness: 0, ..menu }, 2000), (40, 8));
        // Headroom clears magnified icons.
        assert_eq!(popup_margins(&PopupPlacement { headroom: 30, ..base }, 10).0, 101);
    }

    #[test]
    fn splitlines_like_python() {
        assert_eq!(py_splitlines("a\r\nb\nc\rd"), vec!["a", "b", "c", "d"]);
        assert_eq!(py_splitlines("a\n"), vec!["a"]);
        assert_eq!(py_splitlines(""), Vec::<&str>::new());
        assert_eq!(py_splitlines("\n\nx"), vec!["", "", "x"]);
    }

    fn catalog() -> AppCatalog {
        let mut terminal = AppInfoData::fake("terminal.desktop", "Terminal");
        terminal.filename = Some("/opt/apps/term.desktop".into());
        AppCatalog::from_infos(vec![
            AppInfoData::fake("browser.desktop", "Web Browser"),
            AppInfoData::fake("files.desktop", "Files"),
            terminal,
        ])
    }

    /// test_drops_pin_and_reorder_relative_to_pinned_icons (identity part).
    #[test]
    fn dropped_ids_follow_python() {
        let catalog = catalog();
        let text = |s: &str| DropValue::Text(s.into());
        assert_eq!(dropped_desktop_ids(&text("tessel-dock-app:files.desktop"), &catalog), vec!["files.desktop"]);
        assert!(dropped_desktop_ids(&text("tessel-dock-app:"), &catalog).is_empty());
        assert_eq!(
            dropped_desktop_ids(&text("file:///usr/share/applications/files.desktop\r\nfile:///tmp/notes.txt"), &catalog),
            vec!["files.desktop"]
        );
        assert!(dropped_desktop_ids(&text("file:///tmp/unknown.desktop"), &catalog).is_empty());
        assert!(dropped_desktop_ids(&text("plain text"), &catalog).is_empty());
        // A file list; filename match wins, basename fallback, duplicates once.
        let files = DropValue::Files(vec![Some("/opt/apps/term.desktop".into()), Some("/elsewhere/files.desktop".into()),
                                          Some("/usr/share/applications/files.desktop".into()), None]);
        assert_eq!(dropped_desktop_ids(&files, &catalog), vec!["terminal.desktop", "files.desktop"]);
        // Percent-encoded URIs decode like Gio.File.
        assert_eq!(dropped_desktop_ids(&text("  file:///usr/share/applications/%66iles.desktop  "), &catalog), vec!["files.desktop"]);
    }

    #[test]
    fn exec_field_codes_say_what_an_entry_takes() {
        let both = ExecArgs { files: true, uris: true };
        assert_eq!(exec_args("gedit %U"), ExecArgs { files: false, uris: true });
        assert_eq!(exec_args("gimp-2.10 %u"), ExecArgs { files: false, uris: true });
        assert_eq!(exec_args("vlc --started-from-file %F"), ExecArgs { files: true, uris: false });
        assert_eq!(exec_args("mousepad %f"), ExecArgs { files: true, uris: false });
        assert_eq!(exec_args("odd %f --url=%U"), both);
        assert!(!exec_args("tessel-calculator").any());
        assert!(!exec_args("").any());
        // %% is a literal percent sign, never a field code.
        assert!(!exec_args("printf 100%%f").any());
        assert_eq!(exec_args("sh -c 'echo %%' %F"), ExecArgs { files: true, uris: false });
        // Deprecated and other codes take nothing; a lone % at the end too.
        assert!(!exec_args("app %i %c %k %d %D %n %N %v %m %").any());
        assert!(!exec_args("steam steam://rungameid/570").any());
    }

    #[test]
    fn dropped_uris_come_from_file_lists_and_uri_lines() {
        let files = DropValue::Files(vec![Some("/home/u/a b.txt".into()), None, Some("/tmp/x.png".into())]);
        assert_eq!(dropped_uris(&files), vec!["file:///home/u/a%20b.txt", "file:///tmp/x.png"]);
        let text = |s: &str| DropValue::Text(s.into());
        assert_eq!(
            dropped_uris(&text("# comment\r\nfile:///tmp/one.txt\r\n\r\nhttps://example.org/page\r\n")),
            vec!["file:///tmp/one.txt", "https://example.org/page"]
        );
        assert!(dropped_uris(&text("plain text")).is_empty());
        assert!(dropped_uris(&text("two words: here")).is_empty());
        assert!(dropped_uris(&text("C:\\stuff")).is_empty());
        assert!(dropped_uris(&text("tessel-dock-app:files.desktop")).is_empty());
    }

    #[test]
    fn drop_plans_pin_launchers_and_open_files_with_the_button_app() {
        let catalog = catalog();
        let text = |s: &str| DropValue::Text(s.into());
        let button = |id: &'static str, exec: Option<&'static str>| Some(DropButtonTarget { desktop_id: id, exec });
        let editor = button("browser.desktop", Some("editor %U"));
        let paths = button("browser.desktop", Some("viewer %F"));
        let bare = button("browser.desktop", Some("calculator"));
        let file = DropValue::Files(vec![Some("/tmp/notes.txt".into())]);

        // Dock/menu icons and .desktop files pin wherever they land, buttons included.
        for target in [None, editor, bare] {
            assert_eq!(plan_drop(&text("tessel-dock-app:files.desktop"), &catalog, target), DropPlan::Pin(vec!["files.desktop".into()]));
            let launcher = DropValue::Files(vec![Some("/usr/share/applications/files.desktop".into())]);
            assert_eq!(plan_drop(&launcher, &catalog, target), DropPlan::Pin(vec!["files.desktop".into()]));
        }
        // Files open with the button's app when its Exec takes them.
        let open = |uris: &[&str]| DropPlan::Open { desktop_id: "browser.desktop".into(), uris: uris.iter().map(|s| s.to_string()).collect() };
        assert_eq!(plan_drop(&file, &catalog, editor), open(&["file:///tmp/notes.txt"]));
        assert_eq!(plan_drop(&file, &catalog, paths), open(&["file:///tmp/notes.txt"]));
        assert_eq!(plan_drop(&text("file:///tmp/a.txt\nfile:///tmp/b.txt"), &catalog, paths), open(&["file:///tmp/a.txt", "file:///tmp/b.txt"]));
        // An entry that takes no files refuses; so does the panel outside buttons.
        assert_eq!(plan_drop(&file, &catalog, bare), DropPlan::Refuse);
        assert_eq!(plan_drop(&file, &catalog, button("browser.desktop", None)), DropPlan::Refuse);
        assert_eq!(plan_drop(&file, &catalog, None), DropPlan::Refuse);
        // A running window without a desktop entry has nothing to launch.
        assert_eq!(plan_drop(&file, &catalog, button("", Some("editor %U"))), DropPlan::Refuse);
        // Web links only go to entries that take URIs; %f/%F take local files only.
        let link = text("https://example.org/page");
        assert_eq!(plan_drop(&link, &catalog, editor), open(&["https://example.org/page"]));
        assert_eq!(plan_drop(&link, &catalog, paths), DropPlan::Refuse);
        assert_eq!(plan_drop(&text("file:///tmp/a.txt\nhttps://example.org/"), &catalog, paths), open(&["file:///tmp/a.txt"]));
        // Plain text is never opened.
        assert_eq!(plan_drop(&text("plain text"), &catalog, editor), DropPlan::Refuse);
        assert_eq!(plan_drop(&DropValue::Files(vec![None]), &catalog, editor), DropPlan::Refuse);
    }

    #[test]
    fn drop_index_counts_buttons_before_the_pointer() {
        let buttons = [Some((0.0, 50.0)), None, Some((50.0, 50.0)), Some((100.0, 50.0))];
        assert_eq!(pin_drop_index(-1000.0, &buttons), 0);
        assert_eq!(pin_drop_index(26.0, &buttons), 1);
        assert_eq!(pin_drop_index(25.0, &buttons), 0);
        assert_eq!(pin_drop_index(100000.0, &buttons), 3);
        let pinned = vec!["browser.desktop".to_owned(), "terminal.desktop".to_owned()];
        assert_eq!(drop_before(0, &pinned).as_deref(), Some("browser.desktop"));
        assert_eq!(drop_before(2, &pinned), None);
    }

    #[test]
    fn horizontal_scroll_value() {
        assert_eq!(scroll_value(0.0, 100.0, 100.0, 0.0, 1.0, 0.0, 48), None);
        assert_eq!(scroll_value(0.0, 1000.0, 200.0, 0.0, 0.0, 1.0, 48), Some(66.0));
        assert_eq!(scroll_value(0.0, 1000.0, 200.0, 790.0, 2.0, 1.0, 48), Some(800.0));
        assert_eq!(scroll_value(0.0, 1000.0, 200.0, 10.0, 0.5, -1.0, 48), Some(0.0));
    }

    /// Favorites (and the pins the tile menu checks) are listed in their
    /// order, as catalog entries.
    #[test]
    fn favorites_follow_their_list_order() {
        let mut hidden = AppInfoData::fake("helper.desktop", "Helper");
        hidden.should_show = false;
        let mut browser = AppInfoData::fake("org.example.Browser.desktop", "Web Browser");
        browser.startup_wm_class = Some("BrowserClass".into());
        let catalog = AppCatalog::from_infos(vec![
            browser,
            AppInfoData::fake("files.desktop", "Files"),
            AppInfoData::fake("terminal.desktop", "Terminal"),
            hidden,
        ]);
        let ids = |pins: &[&str]| -> Vec<String> {
            let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
            favorite_apps(&catalog, &pins).into_iter().map(|e| e.id).collect()
        };
        // The pinned order, not the alphabetical order of All Applications.
        assert_eq!(ids(&["terminal.desktop", "files.desktop"]), ["terminal.desktop", "files.desktop"]);
        assert!(ids(&[]).is_empty());
        // Stale desktop IDs, empty pins and non-application pins are skipped.
        assert_eq!(ids(&["gone.desktop", "", "files.desktop", "window:42"]), ["files.desktop"]);
        // Legacy aliases resolve like the dock's pinned strip and list once.
        assert_eq!(ids(&["org.example.Browser", "files.desktop", "org.example.Browser.desktop"]),
                   ["org.example.Browser.desktop", "files.desktop"]);
        assert_eq!(ids(&["files.desktop", "files.desktop"]), ["files.desktop"]);
        // A pinned hidden launcher is on the dock, so it is a favorite.
        assert_eq!(ids(&["helper.desktop"]), ["helper.desktop"]);
    }

    #[test]
    fn start_menu_fits_the_screen_and_the_text_size() {
        // Six tiles and their spacing; fewer on a narrow screen or with large text.
        assert_eq!(start_menu_width(1888, 34, 1.0), (640, 6));
        assert_eq!(start_menu_width(1248, 34, 2.0), (1214, 5));
        assert_eq!(start_menu_width(480, 34, 1.0), (446, 4));
        assert_eq!(start_menu_width(100, 34, 2.0), (200, 2));
        let screen = |height| MenuMetrics { dock_height: 56, edge_gap: 8, ..metrics(1280, height) };
        assert_eq!(start_list_height(&screen(1080), 140, 1.0), 580);
        assert_eq!(start_list_height(&screen(720), 140, 1.0), 720 - 64 - 16 - 140, "all of a small screen");
        assert_eq!(start_list_height(&screen(200), 140, 2.0), 120);
    }

    #[test]
    fn applications_sit_under_their_letters() {
        for (name, heading) in [("Files", "F"), ("élan", "E"), ("7-Zip", "#"), ("  gimp", "G"), ("@home", "&"), ("", "&"),
                                ("Ёлка", "Е"), ("文件", "文"), ("设置", "文"), ("ملفات", "م")] {
            assert_eq!(letter_heading(name), heading, "{name:?}");
        }
        let entries: Vec<AppEntry> = ["7-Zip", "Archive", "Audio", "Zoom", "Éditeur"].iter().map(|name| AppEntry::new(&format!("{name}.desktop"), *name)).collect();
        let sections: Vec<(String, Vec<String>)> = letter_sections(&entries).into_iter()
            .map(|(heading, entries)| (heading, entries.into_iter().map(|e| e.name).collect())).collect();
        let want = |heading: &str, names: &[&str]| (heading.to_owned(), names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(sections, [want("#", &["7-Zip"]), want("A", &["Archive", "Audio"]), want("E", &["Éditeur"]), want("Z", &["Zoom"])]);
    }

    #[test]
    fn start_arrows_go_from_the_grid_into_the_list_and_back() {
        // Four pinned applications in rows of three, then heading, app, app, heading, app.
        let pinned = [true, true, true, true, false, false];
        let list = [false, true, true, false, true];
        let (up, down, right) = ((-1, 0), (1, 0), (0, 1));
        let go = |in_pinned, index, direction| start_move(in_pinned, index, 3, &pinned, &list, direction);
        assert_eq!(go(true, 1, up), StartMove::Search);
        assert_eq!(go(true, 0, right), StartMove::Pinned(1));
        assert_eq!(go(true, 2, down), StartMove::Pinned(3));
        assert_eq!(go(true, 3, down), StartMove::List(1), "over the heading");
        assert_eq!(go(true, 3, right), StartMove::Stay);
        assert_eq!(go(false, 1, up), StartMove::Pinned(3));
        assert_eq!(go(false, 2, down), StartMove::List(4));
        assert_eq!(go(false, 4, up), StartMove::List(2));
        assert_eq!(go(false, 4, down), StartMove::Stay);
        assert_eq!(go(false, 1, right), StartMove::Stay);
        // Nothing pinned, or search results: the list is right under the search field.
        assert_eq!(start_move(false, 1, 3, &[], &list, up), StartMove::Search);
    }

    #[test]
    fn count_and_tooltip_text() {
        assert_eq!(count_text(1), "1 app");
        assert_eq!(count_text(0), "0 apps");
        assert_eq!(count_text(12), "12 apps");
        let mut entry = AppEntry::new("a.desktop", "Alpha");
        assert_eq!(tile_tooltip(&entry), "Alpha");
        entry.description = "Does things".into();
        assert_eq!(tile_tooltip(&entry), "Alpha\nDoes things");
        entry.description = "alpha ".into();
        assert_eq!(tile_tooltip(&entry), "Alpha");
    }

    #[test]
    fn the_session_row_lowers_the_body_only_on_short_screens() {
        let short = MenuMetrics { dock_height: 56, edge_gap: 8, ..metrics(1280, 720) };
        let (_, body, _) = app_menu_size(&short, 1248, 34, CATEGORY_SIDE_WIDTH, 1.0);
        assert_eq!(body_height_with_footer(&short, body, 60), body.min(720 - 64 - 16 - 160 - 60).max(120));
        assert!(body_height_with_footer(&short, body, 60) < body);
        let tall = MenuMetrics { dock_height: 56, edge_gap: 8, ..metrics(1920, 1080) };
        let (_, body, _) = app_menu_size(&tall, 1888, 34, CATEGORY_SIDE_WIDTH, 1.0);
        assert_eq!(body_height_with_footer(&tall, body, 60), body);
        assert_eq!(body_height_with_footer(&metrics(300, 200), 120, 60), 120);
    }
}
