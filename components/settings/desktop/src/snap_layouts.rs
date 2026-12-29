//! Desktop Behavior "Snap layouts": per-screen areas that windows snap into,
//! from equal grids to any split of the screen (see [`zones`]), and layouts
//! saved by name. `$XDG_CONFIG_HOME/tessel/snap-layouts.json` is the source of
//! truth; rc.xml gets a managed `<regions>` block of tessel-wc regions limited to
//! one output each, regenerated from it ([`sync_rc`]).
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{json, Map, Value};
use tessel_core::tr;
use tessel_displays::compat::fsx::{self, Replace};
use tessel_displays::labwc::{labwc_config_path, lock_rc, rc_lock_path, reconfigure_labwc, BlockWrite};

#[path = "snap_zones.rs"]
pub mod zones;
#[path = "snap_editor.rs"]
pub mod editor;

pub use editor::{When, ZoneEditor};
pub use zones::{split, Axis, Divider, Layout, Rect, Zone, MAX_AREAS, MAX_COLUMNS, MAX_ROWS, MIN_AREA};

pub const SNAP_BEGIN: &str = "<!-- tessel snap layouts begin -->";
pub const SNAP_END: &str = "<!-- tessel snap layouts end -->";
/// Keyboard divider moves are applied this long after the last key.
pub const DEBOUNCE: Duration = Duration::from_millis(300);

// ------------------------------------------------------------------- model

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Halves,
    Columns2,
    Columns3,
    Columns4,
    Rows2,
    Rows3,
    Grid2x2,
    Grid3x2,
    Custom,
}

/// The presets of the "Layout" drop-down, in order; saved layouts follow, Custom is last.
pub const PRESETS: [Preset; 9] = [Preset::Halves, Preset::Columns2, Preset::Columns3, Preset::Columns4, Preset::Rows2,
                                  Preset::Rows3, Preset::Grid2x2, Preset::Grid3x2, Preset::Custom];

impl Preset {
    pub fn label(self) -> String {
        match self {
            Self::Halves => tr!("Halves (default)"),
            Self::Columns2 => tr!("2 columns"),
            Self::Columns3 => tr!("3 columns"),
            Self::Columns4 => tr!("4 columns"),
            Self::Rows2 => tr!("2 rows"),
            Self::Rows3 => tr!("3 rows"),
            Self::Grid2x2 => tr!("2 × 2 grid"),
            Self::Grid3x2 => tr!("3 × 2 grid"),
            Self::Custom => tr!("Custom"),
        }
    }

    /// (columns, rows); None for Custom.
    pub fn shape(self) -> Option<(usize, usize)> {
        Some(match self {
            Self::Halves => (1, 1),
            Self::Columns2 => (2, 1),
            Self::Columns3 => (3, 1),
            Self::Columns4 => (4, 1),
            Self::Rows2 => (1, 2),
            Self::Rows3 => (1, 3),
            Self::Grid2x2 => (2, 2),
            Self::Grid3x2 => (3, 2),
            Self::Custom => return None,
        })
    }

    pub fn layout(self) -> Option<Layout> { self.shape().map(|(c, r)| Layout::equal(c, r)) }

    /// The preset that gives exactly `layout`, else Custom.
    pub fn of(layout: &Layout) -> Self {
        PRESETS.into_iter().find(|p| p.layout().as_ref() == Some(layout)).unwrap_or(Self::Custom)
    }
}

/// The longest name of a saved layout, in characters.
pub const MAX_NAME: usize = 60;

/// `snap-layouts.json`: unknown keys are kept, invalid entries read as the default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapLayouts {
    pub data: Map<String, Value>,
    /// Valid, non-default layouts by connector.
    pub outputs: BTreeMap<String, Layout>,
    /// Layouts saved by name (`"layouts": [{"name": …, …}]`), in order.
    pub saved: Vec<(String, Layout)>,
}

fn layout_name(value: &Value) -> Option<String> {
    let name = value.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.chars().take(MAX_NAME).collect())
}

impl SnapLayouts {
    pub fn parse(text: &str) -> Self {
        let data = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(data)) => data,
            _ => Map::new(),
        };
        let outputs = data.get("outputs").and_then(Value::as_object).map(|outputs| {
            outputs.iter().filter(|(name, _)| !name.is_empty())
                .filter_map(|(name, value)| Some((name.clone(), Layout::from_value(value)?)))
                .filter(|(_, layout)| !layout.is_default()).collect()
        }).unwrap_or_default();
        let mut saved: Vec<(String, Layout)> = Vec::new();
        for entry in data.get("layouts").and_then(Value::as_array).into_iter().flatten() {
            if let (Some(name), Some(layout)) = (layout_name(entry), Layout::from_value(entry)) {
                if !layout.is_default() && !saved.iter().any(|(n, _)| *n == name) {
                    saved.push((name, layout));
                }
            }
        }
        Self { data, outputs, saved }
    }

    /// A missing or unreadable file is no layouts.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|text| Self::parse(&text)).unwrap_or_default()
    }

    pub fn layout(&self, output: &str) -> Layout { self.outputs.get(output).cloned().unwrap_or_default() }

    /// Save `layout` for `output`; the default (or an invalid one) removes it.
    pub fn set(&mut self, output: &str, layout: &Layout) {
        if !self.data.get("outputs").is_some_and(Value::is_object) {
            self.data.insert("outputs".into(), json!({}));
        }
        let Some(Value::Object(outputs)) = self.data.get_mut("outputs") else { unreachable!() };
        if layout.is_default() || !layout.valid() || output.is_empty() {
            outputs.shift_remove(output);
            self.outputs.remove(output);
            return;
        }
        let entry = outputs.entry(output).or_insert_with(|| json!({}));
        if !entry.is_object() {
            *entry = json!({});
        }
        let Value::Object(entry) = entry else { unreachable!() };
        layout.write(entry);
        self.outputs.insert(output.to_owned(), layout.clone());
    }

    /// The name of a saved layout equal to `layout`.
    pub fn name_of(&self, layout: &Layout) -> Option<&str> {
        self.saved.iter().find(|(_, saved)| saved == layout).map(|(name, _)| name.as_str())
    }

    fn layouts_array(&mut self) -> &mut Vec<Value> {
        if !self.data.get("layouts").is_some_and(Value::is_array) {
            self.data.insert("layouts".into(), json!([]));
        }
        let Some(Value::Array(list)) = self.data.get_mut("layouts") else { unreachable!() };
        list
    }

    /// Save `layout` under `name` (trimmed), replacing one of that name.
    /// False for an empty name or a layout that is the default or not valid.
    pub fn save_named(&mut self, name: &str, layout: &Layout) -> bool {
        let Some(name) = layout_name(&json!({"name": name})) else { return false };
        if layout.is_default() || !layout.valid() {
            return false;
        }
        let list = self.layouts_array();
        let found = list.iter_mut().find(|entry| layout_name(entry).as_deref() == Some(name.as_str()) && entry.is_object());
        match found {
            Some(Value::Object(entry)) => layout.write(entry),
            _ => {
                let mut entry = Map::new();
                entry.insert("name".into(), json!(name));
                layout.write(&mut entry);
                list.push(Value::Object(entry));
            }
        }
        match self.saved.iter_mut().find(|(n, _)| *n == name) {
            Some((_, saved)) => *saved = layout.clone(),
            None => self.saved.push((name, layout.clone())),
        }
        true
    }

    /// Forget the layout saved as `name`; screens using it keep it.
    pub fn remove_named(&mut self, name: &str) -> bool {
        let before = self.saved.len();
        self.saved.retain(|(n, _)| n != name);
        if self.saved.len() == before {
            return false;
        }
        self.layouts_array().retain(|entry| layout_name(entry).as_deref() != Some(name));
        true
    }

    pub fn to_json(&self) -> String {
        let mut data = Map::new();
        if !self.data.contains_key("version") {
            data.insert("version".into(), json!(1));
        }
        data.extend(self.data.clone());
        if !data.get("outputs").is_some_and(Value::is_object) {
            data.insert("outputs".into(), json!({}));
        }
        if data.get("layouts").and_then(Value::as_array).is_some_and(Vec::is_empty) {
            data.shift_remove("layouts");
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(data)).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Atomic, 0600.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        fsx::atomic_write_with(path, self.to_json().as_bytes(), 0o600, ".snap-layouts.json.", &fsx::os_replace)
    }
}

/// `$XDG_CONFIG_HOME/tessel/snap-layouts.json`.
pub fn config_path() -> PathBuf { tessel_core::paths::config_home().join("tessel").join("snap-layouts.json") }

// ------------------------------------------------------------------ rc.xml

/// The managed block for these layouts; None when every screen keeps the default.
pub fn block_text(outputs: &BTreeMap<String, Layout>) -> Option<String> {
    let regions: Vec<String> = outputs.iter().filter(|(name, layout)| !name.is_empty() && !layout.is_default() && layout.valid())
        .flat_map(|(name, layout)| layout.regions(name)).collect();
    if regions.is_empty() {
        return None;
    }
    let mut lines = vec![SNAP_BEGIN.to_owned(), "<regions>".to_owned()];
    lines.extend(regions.iter().map(|line| format!("  {line}")));
    lines.push("</regions>".into());
    lines.push(SNAP_END.into());
    Some(lines.join("\n"))
}

fn find_block(text: &str) -> Option<(usize, usize)> {
    let start = text.find(SNAP_BEGIN)?;
    let end = start + text[start..].find(SNAP_END)? + SNAP_END.len();
    Some((start, end))
}

/// The managed block in rc.xml text, markers included.
pub fn current_block(text: &str) -> Option<&str> { find_block(text).map(|(s, e)| &text[s..e]) }

pub(crate) fn closing_tag(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    ["</labwc_config", "</openbox_config"].iter().filter_map(|tag| {
        let index = lower.rfind(tag)?;
        lower[index + tag.len()..].trim_start().starts_with('>').then_some(index)
    }).max()
}

/// `<labwc_config …/>` opened into `<labwc_config …>\n</labwc_config>`.
pub(crate) fn open_empty_root(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for name in ["labwc_config", "openbox_config"] {
        let tag = format!("<{name}");
        let Some(start) = lower.match_indices(&tag).map(|(i, _)| i).find(|i| {
            lower[i + tag.len()..].chars().next().is_some_and(|c| c.is_ascii_whitespace() || c == '/' || c == '>')
        }) else { continue };
        let after = start + tag.len();
        let close = after + lower[after..].find('>')?;
        if !text[..close].ends_with('/') {
            return None;
        }
        let original = &text[start + 1..after];
        let attributes = text[after..close - 1].trim_end();
        return Some(format!("{}<{original}{attributes}>\n</{original}>{}", &text[..start], &text[close + 1..]));
    }
    None
}

/// rc.xml text with the managed block replaced, added before the closing
/// root element, or (None) removed. Everything else is kept byte for byte.
pub fn with_block(text: &str, block: Option<&str>) -> Result<String, String> {
    match (find_block(text), block) {
        (Some((start, end)), Some(block)) => Ok(format!("{}{block}{}", &text[..start], &text[end..])),
        (Some((start, end)), None) => Ok(format!("{}{}", text[..start].trim_end(), &text[end..])),
        (None, None) => Ok(text.to_owned()),
        (None, Some(block)) => {
            let opened;
            let source = if closing_tag(text).is_none() {
                match open_empty_root(text) {
                    Some(result) => {
                        opened = result;
                        &opened
                    }
                    None => text,
                }
            } else {
                text
            };
            let index = closing_tag(source).ok_or_else(|| "rc.xml has no closing labwc_config element".to_owned())?;
            Ok(format!("{}\n\n{block}\n{}", source[..index].trim_end(), &source[index..]))
        }
    }
}

/// Atomically make rc.xml's snap layouts block say `block` (None removes it)
/// under the shared rc.xml lock. A missing rc.xml is created only to add a block.
pub fn write_block_with(path: &Path, block: Option<&str>, replace: Replace) -> Result<BlockWrite, String> {
    // Write through a linked rc.xml to the file it points to.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if block.is_none() && !path.exists() {
        return Ok(BlockWrite::NoFile);
    }
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory).map_err(|error| tessel_core::pyerr::os_error_path(&error, directory))?;
    let _lock = lock_rc(&path).map_err(|error| tessel_core::pyerr::os_error_path(&error, &rc_lock_path(&path)))?;
    let (text, mode) = match std::fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| format!("'utf-8' codec can't decode file '{}'", path.display()))?;
            (text, fsx::mode_of(&path).map_err(|error| fsx::read_error(&error, &path))?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if block.is_none() {
                return Ok(BlockWrite::NoFile);
            }
            ("<?xml version=\"1.0\"?>\n<labwc_config>\n</labwc_config>\n".to_owned(), 0o600)
        }
        Err(error) => return Err(fsx::read_error(&error, &path)),
    };
    let mut updated = with_block(&text, block)?;
    if updated != text && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if updated == text {
        return Ok(BlockWrite::Unchanged);
    }
    fsx::atomic_write_with(&path, updated.as_bytes(), mode, ".rc.xml.", replace)?;
    Ok(BlockWrite::Written)
}

/// Regenerate rc.xml's block from `layouts`; only when that changed the
/// file, have tessel-wc read it again.
pub fn sync_rc_with(rc: &Path, layouts: &SnapLayouts, replace: Replace,
                    reconfigure: &dyn Fn() -> (bool, Option<String>)) -> Result<BlockWrite, String> {
    let written = write_block_with(rc, block_text(&layouts.outputs).as_deref(), replace)?;
    if written == BlockWrite::Written {
        if let (false, error) = reconfigure() {
            return Err(format!("tessel-wc did not reload rc.xml: {}", error.unwrap_or_default()));
        }
    }
    Ok(written)
}

/// The saved JSON written to the running session's rc.xml (for session start).
pub fn sync_rc() -> Result<BlockWrite, String> {
    sync_rc_with(&labwc_config_path(), &SnapLayouts::load(&config_path()), &fsx::os_replace, &reconfigure_labwc)
}

/// Whether rc.xml's block already says what `layouts` says.
pub fn rc_in_sync(rc: &Path, layouts: &SnapLayouts) -> bool {
    let text = std::fs::read_to_string(rc).unwrap_or_default();
    current_block(&text) == block_text(&layouts.outputs).as_deref()
}

// --------------------------------------------------------------------- GTK

/// A connected screen as the page shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub connector: String,
    pub label: String,
    pub width: i32,
    pub height: i32,
}

impl Screen {
    pub fn portrait(&self) -> bool { self.height > self.width }
}

/// GDK's monitors that have a connector name. GTK thread only.
pub fn display_screens() -> Vec<Screen> {
    let Some(display) = gdk::Display::default() else { return Vec::new() };
    let model = display.monitors();
    (0..model.n_items()).filter_map(|i| model.item(i).and_downcast::<gdk::Monitor>()).filter_map(|monitor| {
        let connector = monitor.connector().map(|c| c.to_string()).filter(|c| !c.is_empty())?;
        let label = tessel_dock::core::monitors::monitor_label(&connector, monitor.description().as_deref().unwrap_or(""),
                                                              monitor.model().as_deref().unwrap_or(""));
        let geometry = monitor.geometry();
        Some(Screen { connector, label, width: geometry.width(), height: geometry.height() })
    }).collect()
}

/// GDK's monitor with this connector name.
pub fn display_monitor(connector: &str) -> Option<gdk::Monitor> {
    let model = gdk::Display::default()?.monitors();
    (0..model.n_items()).filter_map(|i| model.item(i).and_downcast::<gdk::Monitor>())
        .find(|monitor| monitor.connector().is_some_and(|c| c == connector))
}

/// The preview's size for a screen of `width` × `height`: wide screens get a wider preview.
pub fn preview_size(width: i32, height: i32) -> (i32, i32) {
    let (width, height) = (width.max(1) as f64, height.max(1) as f64);
    let (w, h) = if height > width {
        ((270.0 * width / height).round().max(90.0), 270.0)
    } else {
        let w = (150.0 * width / height).clamp(360.0, 540.0);
        (w.round(), (w * height / width).round().clamp(100.0, 270.0))
    };
    (w as i32, h as i32)
}

pub type Reconfigure = Rc<dyn Fn() -> (bool, Option<String>)>;
pub type ScreenList = Rc<dyn Fn() -> Vec<Screen>>;

/// Test seams; each None is the real one.
#[derive(Clone, Default)]
pub struct SnapOptions {
    pub config: Option<PathBuf>,
    pub rc: Option<Rc<dyn Fn() -> PathBuf>>,
    pub reconfigure: Option<Reconfigure>,
    /// With a fake list the page does not watch GDK; call `refresh_screens`.
    pub screens: Option<ScreenList>,
}

const CSS: &str = "\
.tessel-snap-preview separator.tessel-snap-divider { background: transparent; min-width: 0; min-height: 0; border-radius: 6px; }
.tessel-snap-preview separator.tessel-snap-divider:hover { background-color: alpha(@theme_selected_bg_color, .35); }
.tessel-snap-preview separator.tessel-snap-divider:focus-visible { background-color: alpha(@theme_selected_bg_color, .6); outline: none; }
.tessel-snap-preview label.tessel-snap-size { font-size: 9.5pt; }
.tessel-snap-large label.tessel-snap-size { font-size: 18pt; font-weight: bold; }
window.tessel-snap-screen { background-color: alpha(black, .45); }
window.tessel-snap-screen .tessel-snap-bar { padding: 12px 16px; border-radius: 14px; background-color: @theme_bg_color; }
";
/// The area buttons draw nothing of their own (the preview does): above the
/// Tessel theme's button style, which is above application CSS.
const ZONE_CSS: &str = "\
.tessel-snap-preview button.tessel-snap-zone, .tessel-snap-preview button.tessel-snap-zone:hover,
.tessel-snap-preview button.tessel-snap-zone:active, .tessel-snap-preview button.tessel-snap-zone:checked {
  background: none; box-shadow: none; border: none; min-width: 0; min-height: 0; padding: 0; border-radius: 5px; }
.tessel-snap-preview button.tessel-snap-zone:focus-visible { outline: 2px solid @theme_selected_bg_color; outline-offset: -3px; }
";

/// What the "Layout" drop-down offers at one position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Preset(Preset),
    Saved(String),
    Custom,
}

/// The full-screen editor of one screen.
pub struct ScreenEditor {
    pub window: gtk::Window,
    pub editor: Rc<ZoneEditor>,
    pub done: gtk::Button,
}

/// The "Snap layouts" card of Desktop Behavior.
pub struct SnapLayoutsGroup {
    pub widget: gtk::Box,
    pub screen: gtk::DropDown,
    pub screen_caption: gtk::Label,
    pub layout: gtk::DropDown,
    pub columns: gtk::SpinButton,
    pub rows: gtk::SpinButton,
    pub columns_caption: gtk::Label,
    pub rows_caption: gtk::Label,
    /// The editor in the card; `preview` and `overlay` are its parts.
    pub editor: Rc<ZoneEditor>,
    pub preview: gtk::DrawingArea,
    pub overlay: gtk::Overlay,
    pub edit_on_screen: gtk::Button,
    pub save: gtk::MenuButton,
    pub save_name: gtk::Entry,
    pub save_confirm: gtk::Button,
    pub delete_saved: gtk::Button,
    pub hint: gtk::Label,
    pub gap_note: gtk::Label,
    pub tiling_note: gtk::Label,
    pub error: gtk::Label,
    config: PathBuf,
    rc: Rc<dyn Fn() -> PathBuf>,
    reconfigure: Reconfigure,
    screen_list: ScreenList,
    data: RefCell<SnapLayouts>,
    screens: RefCell<Vec<Screen>>,
    choices: RefCell<Vec<Choice>>,
    /// The screen being edited and its layout.
    editing: RefCell<Option<String>>,
    current: RefCell<Layout>,
    on_screen: RefCell<Option<ScreenEditor>>,
    updating: Cell<bool>,
    rc_failed: Cell<bool>,
    pending: RefCell<Option<glib::SourceId>>,
    monitor_watch: RefCell<Option<(gio::ListModel, glib::SignalHandlerId)>>,
    tiling_watch: RefCell<Option<(gtk::Switch, glib::SignalHandlerId)>>,
    /// The pointer's screen being found for [`Self::edit_screen`].
    probe: RefCell<Option<Rc<tessel_dock::ui::menu_probe::MenuProbe>>>,
    me: Weak<Self>,
}

fn caption(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).hexpand(true).wrap(true).valign(gtk::Align::Center).build()
}

fn accessible_label(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
}

fn spin(max: usize, name: &str) -> gtk::SpinButton {
    let spin = gtk::SpinButton::with_range(1.0, max as f64, 1.0);
    spin.set_numeric(true);
    spin.set_width_chars(3);
    spin.set_halign(gtk::Align::End);
    spin.set_valign(gtk::Align::Center);
    accessible_label(&spin, name);
    spin
}

fn muted(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).wrap(true).max_width_chars(60).css_classes(["settings-muted"]).build()
}

impl SnapLayoutsGroup {
    pub fn new(options: SnapOptions) -> Rc<Self> {
        let watch_display = options.screens.is_none();
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["settings-card"]).build();
        tessel_gtk::utils::css_once(&WidgetExt::display(&widget), "tessel-snap-layouts", CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        tessel_gtk::utils::css_once(&WidgetExt::display(&widget), "tessel-snap-zones", ZONE_CSS, gtk::STYLE_PROVIDER_PRIORITY_USER + 4);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        heading.add_css_class("settings-section-heading");
        let title = gtk::Label::builder().label(tr!("Snap layouts")).xalign(0.0).css_classes(["settings-section-title"]).build();
        heading.append(&title);
        gs_base::info::add_feature(&title, "snap");
        widget.append(&heading);
        widget.append(&muted(&tr!("Split a screen into areas that windows snap into.")));
        let grid = gtk::Grid::builder().column_spacing(16).row_spacing(12).build();
        let screen = gtk::DropDown::from_strings(&[]);
        screen.set_valign(gtk::Align::Center);
        screen.set_halign(gtk::Align::End);
        let screen_caption = caption(&tr!("Screen"));
        accessible_label(&screen, &tr!("Screen"));
        let layout = gtk::DropDown::from_strings(&[]);
        layout.set_valign(gtk::Align::Center);
        accessible_label(&layout, &tr!("Layout"));
        let save_name = gtk::Entry::builder().placeholder_text(tr!("Layout name")).max_length(MAX_NAME as i32).activates_default(true).build();
        accessible_label(&save_name, &tr!("Layout name"));
        let save_confirm = gtk::Button::builder().label(tr!("Save")).css_classes(["suggested-action"]).build();
        let save_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).margin_top(6).margin_bottom(6)
            .margin_start(6).margin_end(6).build();
        save_box.append(&save_name);
        save_box.append(&save_confirm);
        let popover = gtk::Popover::builder().child(&save_box).build();
        let save = gtk::MenuButton::builder().label(tr!("Save as…")).popover(&popover).valign(gtk::Align::Center).build();
        save.set_tooltip_text(Some(&tr!("Keep this layout under a name, to use it again on any screen")));
        let delete_saved = gtk::Button::builder().icon_name("user-trash-symbolic").valign(gtk::Align::Center).visible(false).build();
        delete_saved.set_tooltip_text(Some(&tr!("Delete this saved layout")));
        accessible_label(&delete_saved, &tr!("Delete this saved layout"));
        let layout_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
        layout_box.append(&layout);
        layout_box.append(&delete_saved);
        layout_box.append(&save);
        let columns = spin(MAX_COLUMNS, &tr!("Columns"));
        let rows = spin(MAX_ROWS, &tr!("Rows"));
        let (columns_caption, rows_caption) = (caption(&tr!("Columns")), caption(&tr!("Rows")));
        for (row, (label, control)) in [(screen_caption.clone(), screen.clone().upcast::<gtk::Widget>()),
                                        (caption(&tr!("Layout")), layout_box.upcast()),
                                        (columns_caption.clone(), columns.clone().upcast()),
                                        (rows_caption.clone(), rows.clone().upcast())].into_iter().enumerate() {
            grid.attach(&label, 0, row as i32, 1, 1);
            grid.attach(&control, 1, row as i32, 1, 1);
        }
        widget.append(&grid);
        let editor = ZoneEditor::new(false);
        editor.overlay.set_halign(gtk::Align::Center);
        widget.append(&editor.overlay);
        let edit_on_screen = gtk::Button::builder().label(tr!("Edit on screen")).build();
        edit_on_screen.set_tooltip_text(Some(&tr!("Show the areas over the whole screen to edit them there")));
        let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::Center).build();
        actions.append(&editor.actions);
        actions.append(&edit_on_screen);
        widget.append(&actions);
        widget.append(&muted(&tr!("Click an area to split or remove it. Drag the borders between areas to resize them.")));
        let hint = muted(&tr!("Drag a window to a screen edge, or hold Shift while dragging, to snap it into an area. Super+Arrow keys move it between areas."));
        widget.append(&hint);
        let gap_note = muted(&tr!("The space between areas is the Window gap under Window Tiling."));
        widget.append(&gap_note);
        let tiling_note = muted(&tr!("Snap layouts apply to windows that are not tiled."));
        tiling_note.set_visible(false);
        widget.append(&tiling_note);
        let error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        widget.append(&error);
        let config = options.config.unwrap_or_else(config_path);
        let (preview, overlay) = (editor.area.clone(), editor.overlay.clone());
        let this = Rc::new_cyclic(|me| Self {
            me: me.clone(), widget, screen, screen_caption, layout, columns, rows, columns_caption, rows_caption, editor, preview,
            overlay, edit_on_screen, save, save_name, save_confirm, delete_saved, hint, gap_note, tiling_note, error,
            data: RefCell::new(SnapLayouts::load(&config)), config,
            rc: options.rc.unwrap_or_else(|| Rc::new(labwc_config_path)),
            reconfigure: options.reconfigure.unwrap_or_else(|| Rc::new(reconfigure_labwc)),
            screen_list: options.screens.unwrap_or_else(|| Rc::new(display_screens)),
            screens: RefCell::default(), choices: RefCell::default(), editing: RefCell::default(), current: RefCell::default(),
            on_screen: RefCell::default(), updating: Cell::new(false), rc_failed: Cell::new(false), pending: RefCell::default(),
            monitor_watch: RefCell::default(), tiling_watch: RefCell::default(), probe: RefCell::default(),
        });
        this.connect(watch_display);
        this.rebuild_choices();
        this.refresh_screens();
        this
    }

    fn connect(self: &Rc<Self>, watch_display: bool) {
        let weak = Rc::downgrade(self);
        self.screen.connect_selected_notify(move |_| {
            let Some(this) = weak.upgrade() else { return };
            if !this.updating.get() {
                this.flush();
                this.load_selected();
            }
        });
        let weak = Rc::downgrade(self);
        self.layout.connect_selected_notify(move |dropdown| {
            let Some(this) = weak.upgrade() else { return };
            if this.updating.get() {
                return;
            }
            let choice = this.choices.borrow().get(dropdown.selected() as usize).cloned();
            let layout = match choice {
                Some(Choice::Preset(preset)) => preset.layout(),
                Some(Choice::Saved(name)) => this.data.borrow().saved.iter().find(|(n, _)| *n == name).map(|(_, l)| l.clone()),
                _ => None,
            };
            if let Some(layout) = layout {
                this.set_current(layout, When::Now);
            }
        });
        for spin in [&self.columns, &self.rows] {
            let weak = Rc::downgrade(self);
            spin.connect_value_changed(move |_| {
                let Some(this) = weak.upgrade() else { return };
                if !this.updating.get() {
                    let layout = Layout::equal(this.columns.value_as_int() as usize, this.rows.value_as_int() as usize);
                    this.set_current(layout, When::Now);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.editor.connect_changed(Rc::new(move |layout, when| {
            if let Some(this) = weak.upgrade() {
                this.set_current(layout, when);
            }
        }));
        let weak = Rc::downgrade(self);
        self.edit_on_screen.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_on_screen();
            }
        });
        let weak = Rc::downgrade(self);
        let save = move || {
            if let Some(this) = weak.upgrade() {
                let name = this.save_name.text().to_string();
                if this.save_layout(&name) {
                    this.save.popdown();
                }
            }
        };
        let again = save.clone();
        self.save_confirm.connect_clicked(move |_| save());
        self.save_name.connect_activate(move |_| again());
        let weak = Rc::downgrade(self);
        self.save.popover().unwrap().connect_show(move |_| {
            if let Some(this) = weak.upgrade() {
                let name = this.data.borrow().name_of(&this.current()).map(str::to_owned).unwrap_or_default();
                this.save_name.set_text(&name);
                this.save_name.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.delete_saved.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.delete_layout();
            }
        });
        if watch_display {
            if let Some(display) = gdk::Display::default() {
                let model = display.monitors();
                let weak: Weak<Self> = Rc::downgrade(self);
                let id = model.connect_items_changed(move |_, _, _, _| {
                    let weak = weak.clone();
                    // A new monitor's connector arrives with it; read the list once settled.
                    glib::idle_add_local_once(move || {
                        if let Some(this) = weak.upgrade() {
                            this.refresh_screens();
                        }
                    });
                });
                self.monitor_watch.replace(Some((model, id)));
            }
        }
    }

    /// Show the note while `switch` (Window tiling) is on.
    pub fn watch_tiling(self: &Rc<Self>, switch: &gtk::Switch) {
        self.tiling_note.set_visible(switch.is_active());
        let note = self.tiling_note.clone();
        let id = switch.connect_active_notify(move |switch| note.set_visible(switch.is_active()));
        if let Some((old, id)) = self.tiling_watch.replace(Some((switch.clone(), id))) {
            old.disconnect(id);
        }
    }

    pub fn screens(&self) -> Vec<Screen> { self.screens.borrow().clone() }
    pub fn current(&self) -> Layout { self.current.borrow().clone() }
    pub fn editing(&self) -> Option<String> { self.editing.borrow().clone() }
    pub fn saved(&self) -> SnapLayouts { self.data.borrow().clone() }
    pub fn choices(&self) -> Vec<Choice> { self.choices.borrow().clone() }
    pub fn choice(&self) -> Choice { self.choices.borrow().get(self.layout.selected() as usize).cloned().unwrap_or(Choice::Custom) }
    pub fn preset(&self) -> Preset { if let Choice::Preset(preset) = self.choice() { preset } else { Preset::Custom } }
    pub fn dividers(&self) -> Vec<(Axis, usize, gtk::Separator)> { self.editor.dividers() }
    pub fn size_labels(&self) -> Vec<String> { self.editor.size_labels() }
    pub fn has_pending(&self) -> bool { self.pending.borrow().is_some() }
    pub fn screen_editor(&self) -> Option<(gtk::Window, Rc<ZoneEditor>, gtk::Button)> {
        self.on_screen.borrow().as_ref().map(|s| (s.window.clone(), s.editor.clone(), s.done.clone()))
    }

    /// Read the JSON and the screens again (page activation).
    pub fn refresh(&self) {
        self.flush();
        *self.data.borrow_mut() = SnapLayouts::load(&self.config);
        self.rebuild_choices();
        self.refresh_screens();
    }

    /// Rebuild the screen list, keeping the selected screen when it is still there.
    pub fn refresh_screens(&self) {
        if self.editor.dragging() || self.screen_editor().is_some_and(|(_, editor, _)| editor.dragging()) {
            return;
        }
        self.flush();
        let list = (self.screen_list)();
        let keep = self.editing.borrow().clone();
        let index = keep.and_then(|k| list.iter().position(|s| s.connector == k)).unwrap_or(0);
        let labels: Vec<&str> = list.iter().map(|s| s.label.as_str()).collect();
        self.updating.set(true);
        self.screen.set_model(Some(&gtk::StringList::new(&labels)));
        self.screen.set_selected(index as u32);
        self.updating.set(false);
        let several = list.len() > 1;
        self.screen.set_visible(several);
        self.screen_caption.set_visible(several);
        for widget in [self.layout.upcast_ref::<gtk::Widget>(), self.columns.upcast_ref(), self.rows.upcast_ref(),
                       self.editor.actions.upcast_ref(), self.edit_on_screen.upcast_ref(), self.save.upcast_ref()] {
            widget.set_sensitive(!list.is_empty());
        }
        *self.screens.borrow_mut() = list;
        self.load_selected();
    }

    fn selected_screen(&self) -> Option<Screen> { self.screens.borrow().get(self.screen.selected() as usize).cloned() }

    fn load_selected(&self) {
        let screen = self.selected_screen();
        let layout = screen.as_ref().map(|s| self.data.borrow().layout(&s.connector)).unwrap_or_default();
        let connector = screen.as_ref().map(|s| s.connector.clone());
        if *self.editing.borrow() != connector {
            self.close_on_screen();
        }
        *self.editing.borrow_mut() = connector;
        let (width, height) = screen.map(|s| preview_size(s.width, s.height)).unwrap_or_else(|| preview_size(16, 9));
        self.preview.set_content_width(width);
        self.preview.set_content_height(height);
        *self.current.borrow_mut() = layout;
        self.sync_controls();
    }

    /// The drop-down's entries: presets, the saved layouts, Custom.
    fn rebuild_choices(&self) {
        let mut choices: Vec<Choice> = PRESETS.iter().filter(|p| **p != Preset::Custom).map(|p| Choice::Preset(*p)).collect();
        choices.extend(self.data.borrow().saved.iter().map(|(name, _)| Choice::Saved(name.clone())));
        choices.push(Choice::Custom);
        let labels: Vec<String> = choices.iter().map(|choice| match choice {
            Choice::Preset(preset) => preset.label(),
            Choice::Saved(name) => name.clone(),
            Choice::Custom => Preset::Custom.label(),
        }).collect();
        self.updating.set(true);
        self.layout.set_model(Some(&gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>())));
        self.updating.set(false);
        *self.choices.borrow_mut() = choices;
        self.sync_controls();
    }

    fn sync_controls(&self) {
        let current = self.current();
        let choice = match Preset::of(&current) {
            Preset::Custom => self.data.borrow().name_of(&current).map(|n| Choice::Saved(n.to_owned())).unwrap_or(Choice::Custom),
            preset => Choice::Preset(preset),
        };
        let index = self.choices.borrow().iter().position(|c| *c == choice).unwrap_or(self.choices.borrow().len().saturating_sub(1));
        let grid = current.as_grid();
        self.updating.set(true);
        self.layout.set_selected(index as u32);
        if let Some((columns, rows)) = &grid {
            self.columns.set_value(columns.len() as f64);
            self.rows.set_value(rows.len() as f64);
        }
        self.updating.set(false);
        // Columns and Rows make equal grids; a layout of other splits hides them.
        for widget in [self.columns.upcast_ref::<gtk::Widget>(), self.rows.upcast_ref(), self.columns_caption.upcast_ref(),
                       self.rows_caption.upcast_ref()] {
            widget.set_visible(grid.is_some());
        }
        self.delete_saved.set_visible(matches!(choice, Choice::Saved(_)));
        self.save.set_sensitive(!current.is_default() && !self.screens.borrow().is_empty());
        self.editor.set_layout(&current);
        if let Some(on_screen) = self.on_screen.borrow().as_ref() {
            on_screen.editor.set_layout(&current);
        }
    }

    /// Move the `number`th border along `axis` by `delta` percent as a key press does (applied after [`DEBOUNCE`]).
    pub fn move_divider(&self, axis: Axis, number: usize, delta: i32) -> bool { self.editor.move_divider(axis, number, delta) }

    /// A mouse drag of a border from start to end, `offset` in pixels.
    pub fn drag_divider(&self, axis: Axis, number: usize, offset: f64) -> bool { self.editor.drag_divider(axis, number, offset) }

    pub fn set_current(&self, layout: Layout, when: When) {
        *self.current.borrow_mut() = layout;
        self.sync_controls();
        match when {
            When::Now => self.apply_now(),
            When::Debounced => self.schedule(),
            When::Later => {}
        }
    }

    fn schedule(&self) {
        if let Some(source) = self.pending.take() {
            source.remove();
        }
        let weak = self.me.clone();
        let source = glib::timeout_add_local_once(DEBOUNCE, move || {
            if let Some(this) = weak.upgrade() {
                this.pending.replace(None);
                this.apply_now();
            }
        });
        self.pending.replace(Some(source));
    }

    /// Apply a change still waiting for its debounce.
    pub fn flush(&self) {
        if self.pending.borrow().is_some() {
            self.apply_now();
        }
    }

    /// Save the JSON, then regenerate rc.xml's block from it.
    pub fn apply_now(&self) {
        if let Some(source) = self.pending.take() {
            source.remove();
        }
        let Some(output) = self.editing() else { return };
        let layout = self.current();
        if self.data.borrow().layout(&output) == layout && !self.rc_failed.get() {
            return;
        }
        let mut data = self.data.borrow().clone();
        data.set(&output, &layout);
        if let Err(error) = data.save(&self.config) {
            self.show_error(Some(tr!("Could not save the snap layout: {error}", error = error)));
            return;
        }
        *self.data.borrow_mut() = data;
        let result = sync_rc_with(&(self.rc)(), &self.data.borrow(), &fsx::os_replace, &*self.reconfigure);
        self.rc_failed.set(result.is_err());
        self.show_error(result.err().map(|error| tr!("Could not apply the snap layout: {error}", error = error)));
    }

    /// Keep the current layout under `name` (the drop-down then shows it).
    pub fn save_layout(&self, name: &str) -> bool {
        self.flush();
        let mut data = self.data.borrow().clone();
        if !data.save_named(name, &self.current()) {
            return false;
        }
        if let Err(error) = data.save(&self.config) {
            self.show_error(Some(tr!("Could not save the snap layout: {error}", error = error)));
            return false;
        }
        *self.data.borrow_mut() = data;
        self.show_error(None);
        self.rebuild_choices();
        true
    }

    /// Forget the saved layout the drop-down shows; screens keep their areas.
    pub fn delete_layout(&self) -> bool {
        let Choice::Saved(name) = self.choice() else { return false };
        let mut data = self.data.borrow().clone();
        if !data.remove_named(&name) {
            return false;
        }
        if let Err(error) = data.save(&self.config) {
            self.show_error(Some(tr!("Could not save the snap layout: {error}", error = error)));
            return false;
        }
        *self.data.borrow_mut() = data;
        self.rebuild_choices();
        true
    }

    /// Edit the screen called `connector` (a connector name such as DP-1);
    /// false when there is no such screen.
    pub fn select_screen(&self, connector: &str) -> bool {
        let Some(index) = self.screens.borrow().iter().position(|s| s.connector == connector) else { return false };
        // The drop-down's handler loads it (and closes an editor of another screen).
        self.screen.set_selected(index as u32);
        self.editing().as_deref() == Some(connector)
    }

    /// `tessel-settings --snap-editor[=CONNECTOR]` (Super+Shift+T, issue #114):
    /// the full-screen editor on `connector`, or, when that is empty or not a
    /// screen, on the screen under the pointer. Wayland tells no client where
    /// the pointer is, so with several screens an invisible layer surface
    /// without an output is shown for a moment and tessel-wc puts it on the
    /// pointer's output, as the dock's Super key does for the application
    /// menu. `opened` gets the editor (None when there is no screen).
    pub fn edit_screen(self: &Rc<Self>, connector: &str, application: Option<&gtk::Application>,
                       opened: Box<dyn FnOnce(Option<gtk::Window>)>) {
        self.refresh_screens();
        if self.select_screen(connector) || self.screens.borrow().len() <= 1 {
            opened(self.open_on_screen());
            return;
        }
        let weak = Rc::downgrade(self);
        let probe = tessel_dock::ui::menu_probe::MenuProbe::start(application, false, Box::new(move |monitor, _| {
            let Some(this) = weak.upgrade() else { return opened(None) };
            this.probe.replace(None);
            if let Some(connector) = monitor.and_then(|m| m.connector()) {
                this.select_screen(&connector);
            }
            opened(this.open_on_screen());
        }));
        if let Some(old) = self.probe.replace(Some(probe)) {
            old.cancel();
        }
    }

    /// The editor over the whole screen being edited (Escape or Done closes it).
    pub fn open_on_screen(&self) -> Option<gtk::Window> {
        if let Some((window, _, _)) = self.screen_editor() {
            window.present();
            return Some(window);
        }
        let connector = self.editing()?;
        let editor = ZoneEditor::new(true);
        editor.area.set_hexpand(true);
        editor.area.set_vexpand(true);
        editor.select(self.editor.selected());
        let weak = self.me.clone();
        editor.connect_changed(Rc::new(move |layout, when| {
            if let Some(this) = weak.upgrade() {
                this.set_current(layout, when);
            }
        }));
        editor.set_layout(&self.current());
        let window = gtk::Window::builder().title(tr!("Snap layout editor")).decorated(false)
            .css_classes(["tessel-snap-screen"]).build();
        // Settings opened only for the editor (Super+Shift+T) stays hidden: no parent then.
        if let Some(parent) = self.widget.root().and_downcast::<gtk::Window>().filter(|w| w.is_visible()) {
            window.set_transient_for(Some(&parent));
        }
        let done = gtk::Button::builder().label(tr!("Done")).css_classes(["suggested-action"]).build();
        let bar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).halign(gtk::Align::Center)
            .valign(gtk::Align::End).margin_bottom(64).css_classes(["tessel-snap-bar"]).build();
        let label = self.selected_screen().map(|s| s.label).unwrap_or_else(|| connector.clone());
        bar.append(&gtk::Label::builder().label(label).css_classes(["heading"]).build());
        bar.append(&editor.actions);
        bar.append(&done);
        let root = gtk::Overlay::new();
        root.set_child(Some(&editor.overlay));
        root.add_overlay(&bar);
        window.set_child(Some(&root));
        let keys = gtk::EventControllerKey::new();
        let shown = window.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                shown.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let shown = window.clone();
        done.connect_clicked(move |_| shown.close());
        let weak = self.me.clone();
        window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                this.flush();
                if let Some(on_screen) = this.on_screen.take() {
                    this.editor.select(on_screen.editor.selected());
                }
            }
            glib::Propagation::Proceed
        });
        match display_monitor(&connector) {
            Some(monitor) => window.fullscreen_on_monitor(&monitor),
            None => window.fullscreen(),
        }
        self.on_screen.replace(Some(ScreenEditor { window: window.clone(), editor, done }));
        window.present();
        Some(window)
    }

    fn close_on_screen(&self) {
        let window = self.on_screen.borrow().as_ref().map(|s| s.window.clone());
        if let Some(window) = window {
            window.close();
        }
    }

    fn show_error(&self, message: Option<String>) {
        self.error.set_text(message.as_deref().unwrap_or(""));
        self.error.set_visible(message.is_some());
    }

    /// Whether rc.xml already matches the saved JSON (checked, never rewritten, on load).
    pub fn rc_in_sync(&self) -> bool { rc_in_sync(&(self.rc)(), &self.data.borrow()) }
}

impl Drop for SnapLayoutsGroup {
    fn drop(&mut self) {
        if self.pending.borrow().is_some() {
            self.apply_now();
        }
        if let Some(on_screen) = self.on_screen.take() {
            on_screen.window.destroy();
        }
        if let Some(probe) = self.probe.take() {
            probe.cancel();
        }
        if let Some((model, id)) = self.monitor_watch.take() {
            model.disconnect(id);
        }
        if let Some((switch, id)) = self.tiling_watch.take() {
            switch.disconnect(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-snap-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn example() -> SnapLayouts {
        let mut layouts = SnapLayouts::default();
        layouts.set("HDMI-A-1", &Layout::grid(vec![60, 40], vec![100]));
        layouts.set("DP-2", &Preset::Rows3.layout().unwrap());
        layouts
    }

    const EXAMPLE: &str = "<!-- tessel snap layouts begin -->
<regions>
  <region name=\"tessel-1-1\" output=\"DP-2\" x=\"0%\" y=\"0%\" width=\"100%\" height=\"33%\"/>
  <region name=\"tessel-1-2\" output=\"DP-2\" x=\"0%\" y=\"33%\" width=\"100%\" height=\"34%\"/>
  <region name=\"tessel-1-3\" output=\"DP-2\" x=\"0%\" y=\"67%\" width=\"100%\" height=\"33%\"/>
  <region name=\"tessel-1-1\" output=\"HDMI-A-1\" x=\"0%\" y=\"0%\" width=\"60%\" height=\"100%\"/>
  <region name=\"tessel-2-1\" output=\"HDMI-A-1\" x=\"60%\" y=\"0%\" width=\"40%\" height=\"100%\"/>
</regions>
<!-- tessel snap layouts end -->";

    #[test]
    fn presets_give_equal_percentages() {
        let shapes: Vec<_> = PRESETS.iter().map(|p| p.layout()).collect();
        assert_eq!(shapes[0], Some(Layout::default()));
        assert_eq!(Preset::Columns2.layout().unwrap().as_grid().unwrap().0, [50, 50]);
        assert_eq!(Preset::Columns3.layout().unwrap().as_grid().unwrap().0, [33, 34, 33]);
        assert_eq!(Preset::Columns4.layout().unwrap().as_grid().unwrap().0, [25, 25, 25, 25]);
        assert_eq!(Preset::Rows3.layout().unwrap(), Layout::grid(vec![100], vec![33, 34, 33]));
        assert_eq!(Preset::Grid2x2.layout().unwrap(), Layout::grid(vec![50, 50], vec![50, 50]));
        assert_eq!(Preset::Grid3x2.layout().unwrap(), Layout::grid(vec![33, 34, 33], vec![50, 50]));
        assert_eq!(Preset::Custom.layout(), None);
        assert_eq!(split(6), [16, 17, 17, 17, 17, 16]);
        for preset in PRESETS {
            if let Some(layout) = preset.layout() {
                assert_eq!(Preset::of(&layout), preset);
            }
        }
        assert_eq!(Preset::of(&Layout::grid(vec![60, 40], vec![100])), Preset::Custom);
        assert_eq!(Preset::of(&Layout::equal(5, 1)), Preset::Custom);
        assert_eq!(Preset::of(&Layout::default()), Preset::Halves);
    }

    #[test]
    fn every_shape_sums_to_100_and_tiles_without_gaps() {
        for columns in 1..=MAX_COLUMNS {
            for rows in 1..=MAX_ROWS {
                let layout = Layout::equal(columns, rows);
                assert!(layout.valid(), "{columns}x{rows}");
                let (c, r) = layout.as_grid().unwrap();
                assert_eq!((c.iter().sum::<u32>(), r.iter().sum::<u32>()), (100, 100));
                let regions = layout.regions("X");
                assert_eq!(regions.len(), columns * rows);
                // Coverage of every percent cell exactly once.
                let mut cover = vec![0u8; 100 * 100];
                for line in &regions {
                    let value = |key: &str| -> usize {
                        let start = line.find(&format!(" {key}=\"")).unwrap() + key.len() + 3;
                        line[start..].split('%').next().unwrap().parse().unwrap()
                    };
                    let (x, y, w, h) = (value("x"), value("y"), value("width"), value("height"));
                    for yy in y..y + h {
                        for xx in x..x + w {
                            cover[yy * 100 + xx] += 1;
                        }
                    }
                }
                assert!(cover.iter().all(|c| *c == 1), "{columns}x{rows}");
            }
        }
        assert_eq!(Layout::equal(9, 9), Layout::equal(MAX_COLUMNS, MAX_ROWS));
    }

    #[test]
    fn json_round_trip_keeps_unknown_keys_and_ignores_invalid_entries() {
        let text = r#"{"version": 1, "future": {"a": 1}, "outputs": {
            "DP-2": {"columns": [50, 50], "rows": [100], "note": "kept"},
            "BAD-1": {"columns": [50, 40], "rows": [100]},
            "BAD-2": {"columns": [95, 5], "rows": [100]},
            "BAD-3": {"columns": [10, 10, 10, 10, 10, 10, 40], "rows": [100]},
            "BAD-4": {"columns": "x"},
            "BAD-5": 7,
            "ONE-1": {"columns": [100], "rows": [100]}}}"#;
        let mut layouts = SnapLayouts::parse(text);
        assert_eq!(layouts.outputs.keys().collect::<Vec<_>>(), ["DP-2"]);
        assert_eq!(layouts.layout("BAD-1"), Layout::default());
        layouts.set("HDMI-A-1", &Preset::Columns3.layout().unwrap());
        layouts.set("DP-2", &Layout::grid(vec![60, 40], vec![100]));
        let again = SnapLayouts::parse(&layouts.to_json());
        assert_eq!(again, layouts);
        assert_eq!(again.data["future"], json!({"a": 1}));
        assert_eq!(again.data["outputs"]["DP-2"], json!({"columns": [60, 40], "rows": [100], "note": "kept"}));
        assert_eq!(again.data["outputs"]["BAD-5"], json!(7));
        layouts.set("DP-2", &Layout::default());
        assert!(!layouts.data["outputs"].as_object().unwrap().contains_key("DP-2"));
        assert_eq!(layouts.layout("DP-2"), Layout::default());
        for junk in ["", "[]", "null", "{", "{\"outputs\": []}", "{\"outputs\": {\"DP-1\": null}}"] {
            let mut layouts = SnapLayouts::parse(junk);
            assert!(layouts.outputs.is_empty(), "{junk}");
            layouts.set("DP-1", &Preset::Rows2.layout().unwrap());
            assert_eq!(SnapLayouts::parse(&layouts.to_json()).layout("DP-1"), Preset::Rows2.layout().unwrap());
        }
        let fresh = SnapLayouts::default();
        assert_eq!(serde_json::from_str::<Value>(&fresh.to_json()).unwrap(), json!({"version": 1, "outputs": {}}));
    }

    #[test]
    fn json_is_saved_atomically_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("save");
        let path = dir.join("tessel/snap-layouts.json");
        assert_eq!(SnapLayouts::load(&path), SnapLayouts::default());
        let layouts = example();
        layouts.save(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(SnapLayouts::load(&path).outputs, layouts.outputs);
        assert_eq!(SnapLayouts::load(&path).data["version"], json!(1));
        assert_eq!(std::fs::read_dir(dir.join("tessel")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn block_text_matches_the_labwc_contract() {
        assert_eq!(block_text(&example().outputs).unwrap(), EXAMPLE);
        let mut layouts = example();
        layouts.set("DP-2", &Layout::default());
        layouts.set("HDMI-A-1", &Preset::Halves.layout().unwrap());
        assert_eq!(block_text(&layouts.outputs), None);
        let mut odd = SnapLayouts::default();
        odd.set("A\"<&", &Preset::Columns2.layout().unwrap());
        assert!(block_text(&odd.outputs).unwrap().contains("output=\"A&quot;&lt;&amp;\""));
    }

    const USER_RC: &str = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <core gap=\"4\"/>\n  <regions>\n    <region name=\"mine\" x=\"0%\" y=\"0%\" width=\"50%\" height=\"50%\"/>\n  </regions>\n  <!-- tessel-displays adaptive sync begin -->\n  <adaptiveSyncOutputs>\n    <output name=\"DP-2\" mode=\"yes\" />\n  </adaptiveSyncOutputs>\n  <!-- tessel-displays adaptive sync end -->\n</labwc_config>\n";

    #[test]
    fn block_is_added_replaced_and_removed_leaving_the_rest_alone() {
        let added = with_block(USER_RC, Some(EXAMPLE)).unwrap();
        let (start, end) = find_block(&added).unwrap();
        assert_eq!(&added[start..end], EXAMPLE);
        assert!(added.starts_with(USER_RC.trim_end_matches("</labwc_config>\n").trim_end()));
        assert!(added.ends_with(&format!("{EXAMPLE}\n</labwc_config>\n")));
        let other = block_text(&{
            let mut l = SnapLayouts::default();
            l.set("DP-1", &Preset::Columns2.layout().unwrap());
            l
        }.outputs).unwrap();
        let replaced = with_block(&added, Some(&other)).unwrap();
        assert_eq!(replaced, added.replace(EXAMPLE, &other));
        assert_eq!(with_block(&replaced, None).unwrap(), USER_RC);
        assert_eq!(with_block(USER_RC, None).unwrap(), USER_RC);
        assert_eq!(with_block("<?xml version=\"1.0\"?>\n<labwc_config/>\n", Some(EXAMPLE)).unwrap(),
                   format!("<?xml version=\"1.0\"?>\n<labwc_config>\n\n{EXAMPLE}\n</labwc_config>\n"));
        assert_eq!(with_block("<openbox_config xmlns=\"x\" />", Some("B")).unwrap(), "<openbox_config xmlns=\"x\">\n\nB\n</openbox_config>");
        assert!(with_block("<other/>", Some("B")).is_err());
    }

    #[test]
    fn rc_writes_only_on_change_and_reconfigures_once() {
        let dir = scratch("rc");
        let rc = dir.join("rc.xml");
        std::fs::write(&rc, USER_RC).unwrap();
        let calls = Cell::new(0);
        let reconfigure = || {
            calls.set(calls.get() + 1);
            (true, None)
        };
        assert!(!rc_in_sync(&rc, &example()));
        assert_eq!(sync_rc_with(&rc, &example(), &fsx::os_replace, &reconfigure).unwrap(), BlockWrite::Written);
        assert_eq!(calls.get(), 1);
        assert!(rc_in_sync(&rc, &example()));
        let written = std::fs::read(&rc).unwrap();
        assert_eq!(sync_rc_with(&rc, &example(), &fsx::os_replace, &reconfigure).unwrap(), BlockWrite::Unchanged);
        assert_eq!(calls.get(), 1);
        assert_eq!(std::fs::read(&rc).unwrap(), written);
        assert_eq!(sync_rc_with(&rc, &SnapLayouts::default(), &fsx::os_replace, &reconfigure).unwrap(), BlockWrite::Written);
        assert_eq!(calls.get(), 2);
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), USER_RC);
        assert_eq!(sync_rc_with(&rc, &SnapLayouts::default(), &fsx::os_replace, &reconfigure).unwrap(), BlockWrite::Unchanged);
        assert_eq!(calls.get(), 2);
        // No rc.xml: nothing to remove; a layout creates one.
        let missing = dir.join("new/rc.xml");
        assert_eq!(sync_rc_with(&missing, &SnapLayouts::default(), &fsx::os_replace, &reconfigure).unwrap(), BlockWrite::NoFile);
        assert!(!missing.exists());
        assert_eq!(sync_rc_with(&missing, &example(), &fsx::os_replace, &reconfigure).unwrap(), BlockWrite::Written);
        assert!(std::fs::read_to_string(&missing).unwrap().contains(EXAMPLE));
        // A failed reload is reported; the file is still written.
        let failing = || (false, Some("no compositor".to_owned()));
        let error = sync_rc_with(&rc, &example(), &fsx::os_replace, &failing).unwrap_err();
        assert!(error.contains("no compositor"));
        assert!(rc_in_sync(&rc, &example()));
        // A linked rc.xml stays a link.
        let target = dir.join("target.xml");
        std::fs::write(&target, USER_RC).unwrap();
        let link = dir.join("link.xml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        sync_rc_with(&link, &example(), &fsx::os_replace, &reconfigure).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert!(std::fs::read_to_string(&target).unwrap().contains(EXAMPLE));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unwritable_rc_is_an_error() {
        let dir = scratch("ro");
        let rc = dir.join("rc.xml");
        std::fs::write(&rc, USER_RC).unwrap();
        let fail: &dyn Fn(&Path, &Path) -> std::io::Result<()> = &|_, _| Err(std::io::Error::from_raw_os_error(libc::EACCES));
        assert!(sync_rc_with(&rc, &example(), fail, &|| (true, None)).is_err());
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), USER_RC);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn wide_centre() -> Layout {
        let mut layout = Layout::grid(vec![25, 50, 25], vec![100]);
        layout.split_area(&[0], Axis::Rows).unwrap();
        layout.split_area(&[2], Axis::Rows).unwrap();
        layout
    }

    #[test]
    fn named_layouts_are_saved_replaced_and_removed() {
        let mut layouts = SnapLayouts::parse(r#"{"layouts": [{"name": " Kept ", "columns": [50, 50], "rows": [100], "icon": "x"},
            {"name": "", "columns": [50, 50], "rows": [100]}, {"name": "Broken", "columns": [5, 95], "rows": [100]}, 7]}"#);
        assert_eq!(layouts.saved, [("Kept".to_owned(), Preset::Columns2.layout().unwrap())]);
        assert!(!layouts.save_named("  ", &wide_centre()));
        assert!(!layouts.save_named("Default", &Layout::default()));
        assert!(layouts.save_named("Ultrawide", &wide_centre()));
        assert_eq!(layouts.name_of(&wide_centre()), Some("Ultrawide"));
        // The same name replaces it, keeping the entry's other keys.
        assert!(layouts.save_named("Kept", &Preset::Rows2.layout().unwrap()));
        let again = SnapLayouts::parse(&layouts.to_json());
        assert_eq!(again.saved, [("Kept".to_owned(), Preset::Rows2.layout().unwrap()), ("Ultrawide".to_owned(), wide_centre())]);
        let list = again.data["layouts"].as_array().unwrap();
        assert_eq!(list[0], json!({"name": " Kept ", "rows": [50, 50], "icon": "x", "columns": [100]}));
        assert_eq!(list.len(), 5);
        assert_eq!(list[4]["zones"]["sizes"], json!([25, 50, 25]));
        let mut again = again;
        assert!(again.remove_named("Kept") && !again.remove_named("Kept"));
        assert_eq!(again.saved.len(), 1);
        assert!(!again.to_json().contains("Kept"));
        assert!(again.remove_named("Ultrawide"));
        // Only the broken entries are left; they are kept as they were.
        assert_eq!(SnapLayouts::parse(&again.to_json()).data["layouts"].as_array().unwrap().len(), 3);
        let mut empty = SnapLayouts::default();
        empty.save_named("A", &wide_centre());
        empty.remove_named("A");
        assert!(!empty.to_json().contains("layouts"));
    }

    #[test]
    fn a_tree_layout_is_saved_for_its_screen_and_written_as_regions() {
        let mut layouts = SnapLayouts::default();
        layouts.set("DP-1", &wide_centre());
        let again = SnapLayouts::parse(&layouts.to_json());
        assert_eq!(again.layout("DP-1"), wide_centre());
        assert!(again.data["outputs"]["DP-1"].get("columns").is_none());
        let block = block_text(&again.outputs).unwrap();
        assert!(block.contains("<region name=\"tessel-2\" output=\"DP-1\" x=\"25%\" y=\"0%\" width=\"50%\" height=\"100%\"/>"), "{block}");
        assert_eq!(block.matches("<region ").count(), 5);
        // Back to a grid: the columns / rows form again.
        layouts.set("DP-1", &Preset::Columns3.layout().unwrap());
        assert_eq!(layouts.data["outputs"]["DP-1"], json!({"columns": [33, 34, 33], "rows": [100]}));
    }

    #[test]
    fn previews_follow_the_screen_shape() {
        assert_eq!(preview_size(1920, 1080), (360, 203));
        assert_eq!(preview_size(7680, 2160), (533, 150));
        assert_eq!(preview_size(1080, 1920), (152, 270));
        assert_eq!(preview_size(0, 0), (360, 270));
    }
}
