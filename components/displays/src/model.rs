//! Pure logic of the Displays window: transforms, the arrangement model of
//! `MonitorLayout` (positions, snapping, recentering) and the `save_config`
//! CFG_SET / CFG_DEL computation (tessel-displays:1379-1431, 1432-2171,
//! 2669-2897).

use crate::daemon::config::{Cfg, VrrMode};
use crate::daemon::layout::{self, Head, Rect};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use tessel_core::pyjson::{py_str, truthy};

fn field(head: &Value, key: &str) -> String {
    match head.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(value) => py_str(value),
    }
}

/// A head of the daemon's state as the matching rules see it.
pub fn screen(head: &Value) -> Head {
    Head { name: field(head, "NAME"), description: field(head, "DESCRIPTION"), make: field(head, "MAKE"),
           model: field(head, "MODEL"), serial: field(head, "SERIAL_NUMBER"), ..Default::default() }
}

pub fn screens(heads: &[Value]) -> Vec<Head> {
    heads.iter().map(screen).collect()
}

/// The mode the daemon gives a head of its state with no MODE entry
/// (`layout::best_mode`), as (width, height, refresh in mHz).
pub fn best_mode_of(head: &Value) -> Option<(i32, i32, i32)> {
    let mode = |value: &Value| -> Option<(i32, i32, i32)> {
        let number = |key: &str| value.get(key).and_then(Value::as_i64).map(|n| n as i32);
        Some((number("WIDTH")?, number("HEIGHT")?, number("REFRESH_MHZ")?))
    };
    let modes: Vec<layout::Mode> = head.get("MODES").and_then(Value::as_array)?.iter().filter_map(mode).enumerate()
        .map(|(id, (width, height, mhz))| layout::Mode { id: id as u32, width, height, mhz }).collect();
    let preferred = head.get("MODE_PREFERRED").and_then(mode)
        .and_then(|(w, h, mhz)| modes.iter().find(|m| (m.width, m.height, m.mhz) == (w, h, mhz)).map(|m| m.id));
    let best = layout::best_mode(&Head { modes, preferred, ..Default::default() })?;
    Some((best.width, best.height, best.mhz))
}

/// `STATE.HEADS` of the daemon's answer.
pub fn state_heads(data: &Value) -> Vec<Value> {
    data.get("STATE").and_then(|s| s.get("HEADS")).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The adaptive sync choice of a head in the daemon's state: its `VRR_MODE`,
/// or, from an older daemon, what `VRR_OFF`, `VRR_ALWAYS` and `VRR_AUTO` in
/// `cfg` say.
pub fn vrr_mode_of(head: &Value, cfg: &Value, heads: &[Value]) -> VrrMode {
    if let Some(mode) = head.get("VRR_MODE").and_then(Value::as_str).and_then(VrrMode::from_name) {
        return mode;
    }
    let names = |key: &str| cfg.get(key).and_then(Value::as_array).map(|items| items.iter().map(py_str).collect()).unwrap_or_default();
    let lists = Cfg { vrr_off: names("VRR_OFF"), vrr_always: names("VRR_ALWAYS"), vrr_auto: names("VRR_AUTO"), ..Default::default() };
    layout::vrr_mode(&lists, &screen(head), &screens(heads))
}

/// The entry of a section saved for this monitor under another connector
/// that the daemon uses for it: none when another entry matches it, else the
/// last one.
fn moved_entry(section: &Map<String, Value>, screen: &Head, screens: &[Head]) -> Option<(String, Value)> {
    if section.keys().any(|name| layout::matches(screen, name)) {
        return None;
    }
    section.iter().rev().find(|(name, _)| layout::matches_moved(screen, screens, name)).map(|(name, value)| (name.clone(), value.clone()))
}

/// This monitor's entries under other connectors.
fn moved_names<'a>(names: impl IntoIterator<Item = &'a String>, screen: &Head, screens: &[Head]) -> Vec<String> {
    names.into_iter().filter(|name| layout::matches_moved(screen, screens, name)).cloned().collect()
}

/// The configuration as the window shows it. A monitor that no entry of
/// MODE, SCALE, TRANSFORM, DISABLED, POSITION, MIRROR or ORDER matches gets the one saved for
/// it under another connector under its own description, as the daemon uses it.
pub fn resolved_cfg(cfg: &Value, heads: &[Value]) -> Value {
    let screens = screens(heads);
    let mut out = cfg.clone();
    let Some(map) = out.as_object_mut() else { return out };
    for screen in screens.iter().filter(|screen| !screen.description.is_empty()) {
        for key in ["MODE", "SCALE", "TRANSFORM", "DISABLED", "POSITION", "MIRROR"] {
            let Some(section) = map.get_mut(key).and_then(Value::as_object_mut) else { continue };
            if let Some((_, value)) = moved_entry(section, screen, &screens) {
                section.insert(screen.description.clone(), value);
            }
        }
        if let Some(order) = map.get_mut("ORDER").and_then(Value::as_array_mut) {
            if !order.iter().any(|item| layout::matches(screen, &py_str(item))) {
                if let Some(item) = order.iter_mut().find(|item| layout::matches_moved(screen, &screens, &py_str(item))) {
                    *item = Value::String(screen.description.clone());
                }
            }
        }
    }
    out
}

/// The description of the connected screen each head is saved to show the
/// picture of (`layout::mirror_sources`), in the order of `heads`.
pub fn mirror_choices(cfg: &Value, heads: &[Value]) -> Vec<Option<String>> {
    let screens = screens(heads);
    let mirrors = cfg.get("MIRROR").and_then(Value::as_object).map(|map| {
        map.iter().filter_map(|(name, source)| Some((name.clone(), source.as_str()?.to_owned()))).collect()
    }).unwrap_or_default();
    layout::mirror_sources(&Cfg { mirrors, ..Default::default() }, &screens).into_iter()
        .map(|source| source.map(|source| screens[source].description.clone())).collect()
}

/// Whether the daemon's compositor can mirror screens. Unknown is not.
pub fn mirror_supported(data: &Value) -> bool {
    data.get("STATE").and_then(|state| state.get("MIRROR_SUPPORTED")) == Some(&Value::Bool(true))
}

/// Whether the daemon found adaptive sync refused on this head. Unknown is capable.
pub fn vrr_capable_of(head: &Value) -> bool {
    head.get("VRR_CAPABLE").and_then(Value::as_bool).unwrap_or(true)
}

pub const SCALE: f64 = 0.08;

/// How far shapes in the preview may be apart and still count as touching or
/// lined up (`layout::POSITION_TOLERANCE` at the preview's scale).
pub const PREVIEW_TOLERANCE: i32 = 5;

/// Python `str(value)` of a transform (`0` → `"0"`, `None` → `"None"`).
pub fn transform_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(b)) => if *b { "True".into() } else { "False".into() },
        Some(other) => py_str(other),
    }
}

/// `(angle, is_flipped)` of `'90'`, `'FLIPPED'`, `'FLIPPED-270'`…
pub fn parse_transform(transform: &str) -> (i64, bool) {
    if transform.is_empty() {
        return (0, false);
    }
    let transform = transform.to_uppercase();
    let mut angle = 0;
    let mut flipped = false;
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if transform.contains("FLIPPED") {
        flipped = true;
        if transform.contains('-') {
            let parts: Vec<&str> = transform.split('-').collect();
            if parts.len() == 2 && digits(parts[1]) {
                angle = parts[1].parse::<i64>().unwrap_or(0);
            }
        }
    } else if digits(&transform) {
        angle = transform.parse::<i64>().unwrap_or(0);
    }
    (angle.rem_euclid(360), flipped)
}

/// Width and height adjusted for rotation (`str(transform) in ("90", "270")`).
pub fn rotated_dimensions(width: i64, height: i64, transform: &str) -> (i64, i64) {
    if transform == "90" || transform == "270" { (height, width) } else { (width, height) }
}

pub fn snap_to_edges(mut x: i64, mut y: i64, rects: &[(i64, i64, i64, i64)], width: i64, height: i64) -> (i64, i64) {
    let (margin, threshold) = (0, 30);
    for &(rx, ry, rw, rh) in rects {
        if (x - (rx + rw)).abs() <= threshold {
            x = rx + rw + margin;
        } else if ((x + width) - rx).abs() <= threshold {
            x = rx - width - margin;
        }
        if (y - (ry + rh)).abs() <= threshold {
            y = ry + rh + margin;
        } else if ((y + height) - ry).abs() <= threshold {
            y = ry - height - margin;
        }
    }
    (x, y)
}

fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key)
}

/// `value.get(key, {})` as an object (missing → empty).
fn object<'a>(value: &'a Value, key: &str, empty: &'a Value) -> &'a Value {
    value.get(key).unwrap_or(empty)
}

fn int_of(value: Option<&Value>, default: i64) -> i64 {
    match value {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(default as f64) as i64),
        Some(Value::Bool(b)) => *b as i64,
        _ => default,
    }
}

fn float_of(value: Option<&Value>, default: f64) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::Bool(b)) => *b as i64 as f64,
        _ => default,
    }
}

/// Python `key in container` for a dict (keys) or list (items).
pub fn contains(container: Option<&Value>, key: &str) -> bool {
    match container {
        Some(Value::Object(map)) => map.contains_key(key),
        Some(Value::Array(items)) => items.iter().any(|i| i.as_str() == Some(key)),
        Some(Value::String(text)) => text.contains(key),
        _ => false,
    }
}

/// One monitor shape of `MonitorLayout.monitor_data`.
#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    pub name: String,
    pub desc: String,
    pub width: i64,
    pub height: i64,
    pub x: i64,
    pub y: i64,
    pub orig_width: i64,
    pub orig_height: i64,
    pub transform: String,
    /// Put into the Gtk.Fixed (monitors in `CFG.DISABLED` are only tracked).
    pub placed: bool,
    /// The shape's size before its mode or rotation last changed, until the
    /// shapes are placed again: where it stood is still at that size.
    pub before: Option<(i64, i64)>,
}

impl Meta {
    /// The preview size of a `width`×`height` mode shown with `transform`: a display
    /// turned by 90 or 270 degrees is as tall as its mode is wide.
    /// The size of the display's mode, turned with it: what POSITION is saved in.
    pub fn turned_size(&self) -> (i32, i32) {
        let (angle, _) = parse_transform(&self.transform.to_uppercase());
        let (width, height) = rotated_dimensions(self.orig_width, self.orig_height, &angle.to_string());
        (width as i32, height as i32)
    }

    fn rect(&self) -> Rect {
        (self.x as i32, self.y as i32, self.width as i32, self.height as i32)
    }

    pub fn set_mode(&mut self, width: i64, height: i64, transform: &str) {
        let (angle, _) = parse_transform(transform);
        let (w, h) = rotated_dimensions(width, height, &angle.to_string());
        self.before = self.before.or(Some((self.width, self.height)));
        self.orig_width = width;
        self.orig_height = height;
        self.width = (w as f64 * SCALE) as i64;
        self.height = (h as f64 * SCALE) as i64;
        self.transform = transform.to_owned();
    }
}

/// The arrangement data of `MonitorLayout` (widgets live in `layout.rs`).
#[derive(Clone, Debug, Default)]
pub struct LayoutModel {
    pub entries: Vec<Meta>,
    pub align: String,
    pub arrange: String,
    pub size_request: (i64, i64),
}

fn upper_text(value: Option<&Value>, default: &str) -> String {
    match value {
        Some(Value::String(s)) => s.to_uppercase(),
        Some(other) => py_str(other).to_uppercase(),
        None => default.to_uppercase(),
    }
}

impl LayoutModel {
    /// `MonitorLayout.__init__` minus widgets.
    pub fn new(monitors: &[Value], cfg: &Value, align: Option<&str>, arrange: Option<&str>, order: Option<&[String]>,
               transform_overrides: &Map<String, Value>) -> Self {
        let empty = json!({});
        let align = upper_text(cfg.get("ALIGN"), &align.unwrap_or("TOP").to_uppercase());
        let arrange = upper_text(cfg.get("ARRANGE"), &arrange.unwrap_or("ROW").to_uppercase());
        let config_order: Vec<String> = cfg.get("ORDER").filter(|v| truthy(v)).and_then(Value::as_array)
            .map(|items| items.iter().map(py_str).collect()).unwrap_or_default();
        let disabled = cfg.get("DISABLED").filter(|v| truthy(v));
        let order: Vec<String> = match order {
            Some(order) if !order.is_empty() => order.to_vec(),
            _ => config_order,
        };
        // monitor_map = {m["DESCRIPTION"]: m}: first position, last value.
        let mut map: Vec<(String, Value)> = Vec::new();
        for monitor in monitors {
            let desc = py_str(&monitor["DESCRIPTION"]);
            match map.iter_mut().find(|(d, _)| *d == desc) {
                Some(entry) => entry.1 = monitor.clone(),
                None => map.push((desc, monitor.clone())),
            }
        }
        let prepare = |desc: &str, monitor: &Value| {
            let mut monitor = monitor.clone();
            let mut current = Map::new();
            if let Some(transform) = transform_overrides.get(desc) {
                current.insert("TRANSFORM".into(), transform.clone());
            }
            monitor["CURRENT"] = Value::Object(current);
            monitor
        };
        let mut ordered = Vec::new();
        let mut seen = Vec::new();
        for desc in &order {
            if let Some((_, monitor)) = map.iter().find(|(d, _)| d == desc) {
                ordered.push(prepare(desc, monitor));
                seen.push(desc.clone());
            }
        }
        for (desc, monitor) in &map {
            if !seen.contains(desc) {
                ordered.push(prepare(desc, monitor));
            }
        }
        let mut entries = Vec::new();
        for monitor in &ordered {
            let name = py_str(&monitor["NAME"]);
            let desc = py_str(&monitor["DESCRIPTION"]);
            let desired = object(monitor, "DESIRED", &empty);
            let current = object(monitor, "CURRENT", &empty);
            let mode = desired.get("MODE").unwrap_or_else(|| object(current, "MODE", &empty));
            let width = int_of(get(mode, "WIDTH"), 1920);
            let height = int_of(get(mode, "HEIGHT"), 1080);
            let fallback = current.get("TRANSFORM").cloned().unwrap_or(json!(0));
            let transform = desired.get("TRANSFORM").cloned().unwrap_or(fallback);
            let (angle, _) = parse_transform(&transform_text(Some(&transform)).to_uppercase());
            let (rw, rh) = rotated_dimensions(width, height, &angle.to_string());
            let (w, h) = ((rw as f64 * SCALE) as i64, (rh as f64 * SCALE) as i64);
            let placed = disabled.is_none() || !contains(disabled, &desc);
            entries.push(Meta { name, desc, width: w, height: h, x: 0, y: 0, orig_width: width, orig_height: height,
                                transform: transform_text(Some(&transform)), placed, before: None });
        }
        let mut model = LayoutModel { entries, align, arrange, size_request: (640, 280) };
        model.position();
        model.snap_monitors_to_edges();
        model.place_saved(cfg);
        model
    }

    /// Indices of the placed shapes, a repeated description only once (the last).
    fn placed_indices(&self) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate().filter(|(_, e)| e.placed) {
            match out.iter_mut().find(|other| self.entries[**other].desc == entry.desc) {
                Some(other) => *other = index,
                None => out.push(index),
            }
        }
        out
    }

    /// Shapes with a saved POSITION are arranged as saved, at the preview's
    /// size; the others follow in a row to their right. Then all are centred.
    fn place_saved(&mut self, cfg: &Value) {
        let Some(saved) = cfg.get("POSITION").and_then(Value::as_object).filter(|map| !map.is_empty()) else { return };
        let spot = |value: &Value| -> Option<(i32, i32)> {
            let number = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()));
            Some((number(value.get("X")?)?.round() as i32, number(value.get("Y")?)?.round() as i32))
        };
        let placed: Vec<usize> = (0..self.entries.len()).filter(|i| self.entries[*i].placed).collect();
        let (mut with, mut without) = (Vec::new(), Vec::new());
        for index in placed {
            match saved.get(&self.entries[index].desc).and_then(spot) {
                Some((x, y)) => {
                    let (width, height) = self.entries[index].turned_size();
                    with.push((index, (x, y, width, height)));
                }
                None => without.push(index),
            }
        }
        if with.is_empty() {
            return;
        }
        let rects: Vec<Rect> = with.iter().map(|(_, rect)| *rect).collect();
        let sizes: Vec<(i32, i32)> = with.iter().map(|(i, _)| (self.entries[*i].width as i32, self.entries[*i].height as i32)).collect();
        let mut right = 0;
        for ((index, _), (x, y)) in with.iter().zip(layout::settle(&rects, &sizes, layout::POSITION_TOLERANCE)) {
            (self.entries[*index].x, self.entries[*index].y) = (i64::from(x), i64::from(y));
            right = right.max(self.entries[*index].x + self.entries[*index].width);
        }
        for index in without {
            (self.entries[index].x, self.entries[index].y) = (right, 0);
            right += self.entries[index].width;
        }
        let (width, height) = self.placed_size();
        self.size_request = (640.max(width + 100), 280.max(height + 100));
        let (layout_width, layout_height) = self.size_request;
        self.center(layout_width, layout_height);
    }

    /// Width and height of what the placed shapes cover.
    fn placed_size(&self) -> (i64, i64) {
        let placed = || self.entries.iter().filter(|e| e.placed);
        let span = |lo: i64, hi: i64| (hi - lo).max(0);
        (span(placed().map(|e| e.x).min().unwrap_or(0), placed().map(|e| e.x + e.width).max().unwrap_or(0)),
         span(placed().map(|e| e.y).min().unwrap_or(0), placed().map(|e| e.y + e.height).max().unwrap_or(0)))
    }

    /// Move the placed shapes together to the middle of the layout area.
    fn center(&mut self, layout_width: i64, layout_height: i64) {
        let Some(left) = self.entries.iter().filter(|e| e.placed).map(|e| e.x).min() else { return };
        let top = self.entries.iter().filter(|e| e.placed).map(|e| e.y).min().unwrap_or(0);
        let (width, height) = self.placed_size();
        let (dx, dy) = ((layout_width - width).div_euclid(2) - left, (layout_height - height).div_euclid(2) - top);
        for entry in self.entries.iter_mut().filter(|e| e.placed) {
            entry.x += dx;
            entry.y += dy;
        }
    }

    /// Whether the placed shapes need more than one row or column.
    pub fn two_dimensional(&self) -> bool {
        let rects: Vec<Rect> = self.placed_indices().iter().map(|i| self.entries[*i].rect()).collect();
        layout::two_dimensional(&rects, PREVIEW_TOLERANCE)
    }

    /// POSITION for the shapes as arranged, in pixels of each display's turned
    /// mode, with gaps closed: only for an arrangement that needs more than one
    /// row or column. ARRANGE, ALIGN and ORDER describe the others, as before.
    pub fn positions(&self) -> Option<Map<String, Value>> {
        if !self.two_dimensional() {
            return None;
        }
        let indices = self.placed_indices();
        let rects: Vec<Rect> = indices.iter().map(|i| {
            let entry = &self.entries[*i];
            let (width, height) = entry.before.unwrap_or((entry.width, entry.height));
            (entry.x as i32, entry.y as i32, width as i32, height as i32)
        }).collect();
        let sizes: Vec<(i32, i32)> = indices.iter().map(|i| self.entries[*i].turned_size()).collect();
        let spots = layout::settle(&rects, &sizes, PREVIEW_TOLERANCE);
        Some(indices.iter().zip(spots).map(|(i, (x, y))| (self.entries[*i].desc.clone(), json!({"X": x, "Y": y}))).collect())
    }

    fn position(&mut self) {
        let placed: Vec<usize> = (0..self.entries.len()).filter(|i| self.entries[*i].placed).collect();
        if placed.is_empty() {
            // Python raises ValueError (max() of an empty sequence) here.
            return;
        }
        let max_width = placed.iter().map(|i| self.entries[*i].width).max().unwrap();
        let max_height = placed.iter().map(|i| self.entries[*i].height).max().unwrap();
        let (group_width, group_height) = if self.arrange == "ROW" {
            (placed.iter().map(|i| self.entries[*i].width).sum::<i64>(), max_height)
        } else {
            (max_width, placed.iter().map(|i| self.entries[*i].height).sum::<i64>())
        };
        let (layout_w, layout_h) = (640.max(group_width + 100), 280.max(group_height + 100));
        self.size_request = (layout_w, layout_h);
        let mut x_cursor = (layout_w - group_width).div_euclid(2);
        let mut y_cursor = (layout_h - group_height).div_euclid(2);
        for i in placed {
            let (w, h) = (self.entries[i].width, self.entries[i].height);
            let (x, y);
            if self.arrange == "ROW" {
                let mut yy = y_cursor;
                if self.align == "MIDDLE" {
                    yy += (max_height - h).div_euclid(2);
                } else if self.align == "BOTTOM" {
                    yy += max_height - h;
                }
                x = x_cursor;
                y = yy;
                x_cursor += w;
            } else {
                let mut xx = x_cursor;
                if self.align == "MIDDLE" {
                    xx += (max_width - w).div_euclid(2);
                } else if self.align == "RIGHT" {
                    xx += max_width - w;
                }
                x = xx;
                y = y_cursor;
                y_cursor += h;
            }
            self.entries[i].x = x;
            self.entries[i].y = y;
        }
    }

    /// `_snap_monitors_to_edges(tolerance=20)`.
    pub fn snap_monitors_to_edges(&mut self) {
        let tolerance = 20;
        for i in 0..self.entries.len() {
            let (mut ax, mut ay) = (self.entries[i].x, self.entries[i].y);
            let (aw, ah) = (self.entries[i].width, self.entries[i].height);
            for j in 0..self.entries.len() {
                if i == j {
                    continue;
                }
                let b = &self.entries[j];
                let (bx, by, bw, bh) = (b.x, b.y, b.width, b.height);
                if ((ax + aw) - bx).abs() <= tolerance {
                    ax = bx - aw;
                } else if (ax - (bx + bw)).abs() <= tolerance {
                    ax = bx + bw;
                }
                if ((ay + ah) - by).abs() <= tolerance {
                    ay = by - ah;
                } else if (ay - (by + bh)).abs() <= tolerance {
                    ay = by + bh;
                }
            }
            self.entries[i].x = ax;
            self.entries[i].y = ay;
        }
    }

    /// `recenter_all_monitors()` with the allocated layout size and `CFG`.
    pub fn recenter(&mut self, layout_width: i64, layout_height: i64, cfg: &Value) {
        if self.entries.is_empty() {
            return;
        }
        // Not one row or column: kept as arranged at the sizes the shapes had
        // there, gaps closed, centred.
        let before: Vec<Meta> = self.entries.iter().map(|e| {
            let (width, height) = e.before.unwrap_or((e.width, e.height));
            Meta { width, height, ..e.clone() }
        }).collect();
        for entry in &mut self.entries {
            entry.before = None;
        }
        let indices = self.placed_indices();
        let rects: Vec<Rect> = indices.iter().map(|i| before[*i].rect()).collect();
        if layout::two_dimensional(&rects, PREVIEW_TOLERANCE) {
            let sizes: Vec<(i32, i32)> = indices.iter().map(|i| (self.entries[*i].width as i32, self.entries[*i].height as i32)).collect();
            for (index, (x, y)) in indices.iter().zip(layout::settle(&rects, &sizes, PREVIEW_TOLERANCE)) {
                (self.entries[*index].x, self.entries[*index].y) = (i64::from(x), i64::from(y));
            }
            self.center(layout_width, layout_height);
            return;
        }
        let arrange = cfg.get("ARRANGE").map(|v| py_str(v)).unwrap_or_else(|| "ROW".into());
        let align = cfg.get("ALIGN").map(|v| py_str(v)).unwrap_or_else(|| "TOP".into());
        // Shape sizes are already turned with their display.
        let sizes: Vec<(i64, i64)> = self.entries.iter().map(|e| (e.width, e.height)).collect();
        if arrange == "ROW" {
            let total: i64 = sizes.iter().map(|s| s.0).sum();
            let start_x = (layout_width - total).div_euclid(2);
            let first_h = sizes[0].1;
            let base = match align.as_str() {
                "MIDDLE" => Some(None),
                "TOP" => Some(Some(layout_height.div_euclid(2) - first_h.div_euclid(2))),
                "BOTTOM" => Some(Some(layout_height.div_euclid(2) + first_h.div_euclid(2))),
                _ => None,
            };
            if let Some(base) = base {
                let mut x = start_x;
                for (i, (w, h)) in sizes.iter().enumerate() {
                    let y = match (align.as_str(), base) {
                        ("MIDDLE", _) => layout_height.div_euclid(2) - h.div_euclid(2),
                        ("TOP", Some(top)) => top,
                        (_, Some(bottom)) => bottom - h,
                        _ => unreachable!(),
                    };
                    self.entries[i].x = x;
                    self.entries[i].y = y;
                    x += w;
                }
            }
        } else if arrange == "COLUMN" {
            let total: i64 = sizes.iter().map(|s| s.1).sum();
            let start_y = (layout_height - total).div_euclid(2);
            let first_w = sizes[0].0;
            if matches!(align.as_str(), "MIDDLE" | "LEFT" | "RIGHT") {
                let mut y = start_y;
                for (i, (w, h)) in sizes.iter().enumerate() {
                    let x = match align.as_str() {
                        "MIDDLE" => layout_width.div_euclid(2) - w.div_euclid(2),
                        "LEFT" => layout_width.div_euclid(2) - first_w.div_euclid(2),
                        _ => layout_width.div_euclid(2) + first_w.div_euclid(2) - w,
                    };
                    self.entries[i].x = x;
                    self.entries[i].y = y;
                    y += h;
                }
            }
        }
    }

    pub fn index_of(&self, desc: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.desc == desc)
    }

    /// Initial position of `add_monitor` (`_current_arrange` is never set: ROW).
    pub fn add_position(&self) -> (i64, i64) {
        if self.entries.is_empty() {
            return (100, 100);
        }
        let max_x = self.entries.iter().map(|d| d.x + d.width).max().unwrap();
        let min_y = self.entries.iter().map(|d| d.y).min().unwrap();
        (max_x + 20, min_y)
    }

    /// `add_monitor(monitor)` data (the caller checks placed duplicates).
    pub fn add_meta(&self, monitor: &Value, transform_overrides: &Map<String, Value>) -> Meta {
        let empty = json!({});
        let desc = py_str(&monitor["DESCRIPTION"]);
        let current = object(monitor, "CURRENT", &empty);
        let mode = object(current, "MODE", &empty);
        let width = int_of(get(mode, "WIDTH"), 1920);
        let height = int_of(get(mode, "HEIGHT"), 1080);
        let transform = transform_overrides.get(&desc).filter(|v| truthy(v)).cloned()
            .unwrap_or_else(|| current.get("TRANSFORM").cloned().unwrap_or(json!(0)));
        let (angle, _) = parse_transform(&transform_text(Some(&transform)).to_uppercase());
        let (rw, rh) = rotated_dimensions(width, height, &angle.to_string());
        let (x, y) = self.add_position();
        Meta { name: py_str(&monitor["NAME"]), desc, width: (rw as f64 * SCALE) as i64, height: (rh as f64 * SCALE) as i64,
               x, y, orig_width: width, orig_height: height, transform: transform_text(Some(&transform)), placed: true, before: None }
    }

    /// `ARRANGE`, `ALIGN` (if decided) and `ORDER` from the shapes (save_config).
    pub fn arrangement(&self) -> Option<(String, Option<String>, Vec<String>)> {
        if self.entries.is_empty() {
            return None;
        }
        // positions = {desc: …}: a repeated description keeps its first slot
        // with the last shape's values.
        let mut positions: Vec<(String, i64, i64, i64, i64)> = Vec::new();
        for e in &self.entries {
            match positions.iter_mut().find(|p| p.0 == e.desc) {
                Some(p) => *p = (e.desc.clone(), e.x, e.y, e.width, e.height),
                None => positions.push((e.desc.clone(), e.x, e.y, e.width, e.height)),
            }
        }
        let xs: Vec<i64> = positions.iter().map(|p| p.1).collect();
        let ys: Vec<i64> = positions.iter().map(|p| p.2).collect();
        let spread = |v: &[i64]| v.iter().max().unwrap() - v.iter().min().unwrap();
        let arrange = if spread(&xs) >= spread(&ys) { "ROW" } else { "COLUMN" };
        let mut align = None;
        let mut sorted = positions.clone();
        if arrange == "ROW" {
            sorted.sort_by_key(|p| p.1);
        } else {
            sorted.sort_by_key(|p| p.2);
        }
        if positions.len() >= 2 {
            let (main, neighbor) = (&sorted[0], &sorted[1]);
            // Shape sizes are already turned with their display.
            let (mw, mh) = (main.3, main.4);
            let (nw, nh) = (neighbor.3, neighbor.4);
            if arrange == "ROW" {
                let (mt, nt) = (main.2 as f64, neighbor.2 as f64);
                let top = (nt - mt).abs();
                let mid = ((nt + nh as f64 / 2.0) - (mt + mh as f64 / 2.0)).abs();
                let bottom = ((nt + nh as f64) - (mt + mh as f64)).abs();
                let min = top.min(mid).min(bottom);
                align = Some(if min == mid && mid < 100.0 { "MIDDLE" } else if min == bottom && bottom < 100.0 { "BOTTOM" } else { "TOP" });
            } else {
                let (ml, nl) = (main.1 as f64, neighbor.1 as f64);
                let left = (nl - ml).abs();
                let mid = ((nl + nw as f64 / 2.0) - (ml + mw as f64 / 2.0)).abs();
                let right = ((nl + nw as f64) - (ml + mw as f64)).abs();
                let min = left.min(mid).min(right);
                align = Some(if min == mid && mid < 25.0 { "MIDDLE" } else if min == right && right < 25.0 { "RIGHT" } else { "LEFT" });
            }
        }
        let order = sorted.into_iter().map(|p| p.0).collect();
        Some((arrange.to_owned(), align.map(String::from), order))
    }
}

/// `MonitorWidget.get_desired_state()`.
#[derive(Clone, Debug, PartialEq)]
pub struct DesiredState {
    pub desc: String,
    pub name: Option<String>,
    pub width: Value,
    pub height: Value,
    pub refresh: Value,
    pub enabled: bool,
    pub enabled_changed: bool,
    pub primary: bool,
    pub vrr: VrrMode,
    pub vrr_changed: bool,
    pub hdr: bool,
    pub hdr_changed: bool,
    pub scale: f64,
    pub scale_auto: bool,
    pub transform: Option<String>,
    /// The description of the screen whose picture this one shows.
    pub mirror: Option<String>,
    pub mirror_changed: bool,
}

/// The daemon and tessel-wc changes of one Apply.
#[derive(Clone, Debug, PartialEq)]
pub struct SavePlan {
    pub cfg: Value,
    pub del_cfg: Value,
    pub hdr_overrides: BTreeMap<String, bool>,
    /// Indices (into the states) whose HDR switch changed.
    pub hdr_changed: Vec<usize>,
    /// Indices whose enable switch changed (their `initial_enabled` is reset).
    pub enabled_changed: Vec<usize>,
}

fn take_object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

/// `save_config` from the CFG of `CONFIG_DATA`, each tab's desired state
/// (`None` = invalid mode selection), the callback command and the layout.
/// `heads` is the daemon's `STATE.HEADS`: a monitor's entries under other
/// connectors are moved to its description.
pub fn save_plan(data_cfg: Option<&Value>, states: &[Option<DesiredState>], callback: &str,
                 layout: Option<&LayoutModel>, managed_hdr: &BTreeMap<String, bool>, heads: &[Value]) -> SavePlan {
    let original_cfg = data_cfg.filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!({}));
    let mut cfg = match &original_cfg { Value::Object(map) => map.clone(), _ => Map::new() };
    let original_transforms = take_object(cfg.get("TRANSFORM").filter(|v| truthy(v)));
    let original_disabled = take_object(cfg.get("DISABLED").filter(|v| truthy(v)));
    let mut hdr_overrides = managed_hdr.clone();
    let mut hdr_changed = Vec::new();
    let mut enabled_changed_list = Vec::new();
    let mut mode_overrides = take_object(cfg.get("MODE").filter(|v| truthy(v)));
    let mut scale_overrides = take_object(cfg.get("SCALE").filter(|v| truthy(v)));
    let mut transform_overrides = original_transforms.clone();
    let mut disabled_overrides = original_disabled.clone();
    // CFG_SET adds members to VRR_OFF, VRR_ALWAYS and VRR_AUTO; sending an old
    // full list would change other monitors back after a change in another editor.
    let mut vrr_off: Vec<Value> = Vec::new();
    let mut vrr_always: Vec<Value> = Vec::new();
    let mut vrr_auto: Vec<Value> = Vec::new();
    let mut mirrors = take_object(cfg.get("MIRROR").filter(|v| truthy(v)));
    let mut mirrors_to_delete = Map::new();
    let mut transforms_to_delete = Map::new();
    let mut disabled_to_delete = Map::new();
    let mut scales_to_delete = Map::new();
    let mut any_auto_scale = false;
    let mut vrr_off_to_delete: Vec<String> = Vec::new();
    let mut vrr_always_to_delete: Vec<String> = Vec::new();
    let mut vrr_auto_to_delete: Vec<String> = Vec::new();
    let mut modes_to_delete = Map::new();
    let screens = screens(heads);
    let list_names = |key: &str| -> Vec<String> {
        original_cfg.get(key).and_then(Value::as_array).map(|items| items.iter().map(py_str).collect()).unwrap_or_default()
    };
    let (saved_vrr_off, saved_vrr_always, saved_vrr_auto) = (list_names("VRR_OFF"), list_names("VRR_ALWAYS"), list_names("VRR_AUTO"));

    for (index, state) in states.iter().enumerate() {
        let Some(state) = state else { continue };
        let desc = state.desc.clone();
        let screen = screens.iter().find(|screen| screen.description == desc).cloned()
            .unwrap_or_else(|| Head { name: state.name.clone().unwrap_or_default(), description: desc.clone(), ..Default::default() });
        // This monitor's entries under other connectors give way to its description.
        let moved_scale = moved_entry(&scale_overrides, &screen, &screens);
        let moved_transform = moved_entry(&transform_overrides, &screen, &screens);
        let moved_disabled = moved_entry(&disabled_overrides, &screen, &screens);
        for name in moved_names(mode_overrides.clone().keys(), &screen, &screens) {
            if let Some(value) = mode_overrides.shift_remove(&name) {
                modes_to_delete.insert(name, value);
            }
        }
        for name in moved_names(scale_overrides.clone().keys(), &screen, &screens) {
            if let Some(value) = scale_overrides.shift_remove(&name) {
                scales_to_delete.insert(name, value);
            }
        }
        for name in moved_names(transform_overrides.clone().keys(), &screen, &screens) {
            transform_overrides.shift_remove(&name);
            if let Some(original) = original_transforms.get(&name) {
                transforms_to_delete.insert(name, original.clone());
            }
        }
        for name in moved_names(disabled_overrides.clone().keys(), &screen, &screens) {
            disabled_overrides.shift_remove(&name);
            disabled_to_delete.insert(name.clone(), original_disabled.get(&name).cloned().unwrap_or(Value::Null));
        }
        let hz = float_of(Some(&state.refresh), 0.0) / 1000.0;
        if state.hdr_changed {
            if let Some(name) = state.name.as_ref().filter(|n| !n.is_empty()) {
                hdr_overrides.insert(name.clone(), state.hdr);
                hdr_changed.push(index);
            }
        }
        // The best mode is the one a screen gets with no entry: saving it would
        // keep the screen at it after a better one appears (a new cable or
        // driver), so its entry goes instead. Only a mode chosen over the best
        // one is saved.
        let chosen = (int_of(Some(&state.width), 0) as i32, int_of(Some(&state.height), 0) as i32, float_of(Some(&state.refresh), 0.0).round() as i32);
        let best = heads.iter().find(|head| field(head, "DESCRIPTION") == desc).and_then(best_mode_of);
        if best == Some(chosen) {
            if let Some(value) = mode_overrides.shift_remove(&desc) {
                modes_to_delete.insert(desc.clone(), value);
            }
        } else {
            mode_overrides.insert(desc.clone(), json!({
                "WIDTH": int_of(Some(&state.width), 0),
                "HEIGHT": int_of(Some(&state.height), 0),
                "HZ": hz,
            }));
        }
        if state.vrr_changed {
            // Saved by description; an entry by connector name is removed too.
            let mut keys = vec![desc.clone()];
            keys.extend(state.name.clone().filter(|n| !n.is_empty()));
            vrr_off_to_delete.extend(moved_names(&saved_vrr_off, &screen, &screens));
            vrr_always_to_delete.extend(moved_names(&saved_vrr_always, &screen, &screens));
            vrr_auto_to_delete.extend(moved_names(&saved_vrr_auto, &screen, &screens));
            // Off is also saved, though it is the default: a pattern in
            // another list may match the screen.
            let (list, others) = match state.vrr {
                VrrMode::Auto => (&mut vrr_auto, [&mut vrr_off_to_delete, &mut vrr_always_to_delete]),
                VrrMode::Always => (&mut vrr_always, [&mut vrr_off_to_delete, &mut vrr_auto_to_delete]),
                VrrMode::Off => (&mut vrr_off, [&mut vrr_always_to_delete, &mut vrr_auto_to_delete]),
            };
            list.push(Value::String(desc.clone()));
            for other in others {
                other.extend(keys.iter().cloned());
            }
        }
        if state.scale_auto {
            any_auto_scale = true;
            if let Some(value) = scale_overrides.shift_remove(&desc) {
                scales_to_delete.insert(desc.clone(), value);
            }
        } else if state.scale > 0.0 {
            scale_overrides.insert(desc.clone(), json!(state.scale));
        } else if let Some((_, value)) = moved_scale {
            scale_overrides.insert(desc.clone(), value);
        }
        if let Some(transform) = state.transform.as_ref().filter(|t| !t.is_empty()) {
            if transform.contains("STANDARD") && !transform.contains("FLIPPED") {
                transform_overrides.shift_remove(&desc);
                if let Some(original) = original_transforms.get(&desc) {
                    transforms_to_delete.insert(desc.clone(), original.clone());
                }
            } else {
                let transform = if transform.contains("FLIPPED-STANDARD") { "FLIPPED".to_owned() } else { transform.clone() };
                transform_overrides.insert(desc.clone(), Value::String(transform));
            }
        } else if let Some((_, value)) = moved_transform {
            transform_overrides.insert(desc.clone(), value);
        }
        if state.mirror_changed {
            // Saved by description; an entry by connector name is removed too.
            let mut keys = moved_names(mirrors.keys(), &screen, &screens);
            keys.extend(state.name.clone().filter(|name| !name.is_empty() && *name != desc));
            if state.mirror.is_none() {
                keys.push(desc.clone());
            }
            for key in keys {
                if let Some(value) = mirrors.shift_remove(&key) {
                    mirrors_to_delete.insert(key, value);
                }
            }
            if let Some(source) = &state.mirror {
                mirrors.insert(desc.clone(), Value::String(source.clone()));
            }
        }
        if state.enabled_changed {
            if state.enabled {
                disabled_overrides.shift_remove(&desc);
                disabled_to_delete.insert(desc.clone(), original_disabled.get(&desc).cloned().unwrap_or(Value::Null));
            } else {
                disabled_overrides.insert(desc.clone(), Value::Null);
            }
            enabled_changed_list.push(index);
        } else if let Some((_, value)) = moved_disabled {
            disabled_overrides.insert(desc.clone(), value);
        }
    }

    cfg.insert("MODE".into(), Value::Object(mode_overrides));
    let set_or_remove = |cfg: &mut Map<String, Value>, key: &str, value: Value, keep: bool| {
        if keep {
            cfg.insert(key.into(), value);
        } else {
            cfg.shift_remove(key);
        }
    };
    let keep = !scale_overrides.is_empty();
    set_or_remove(&mut cfg, "SCALE", Value::Object(scale_overrides), keep);
    if any_auto_scale {
        cfg.insert("AUTO_SCALE".into(), Value::Bool(true));
    }
    let keep = !transform_overrides.is_empty();
    set_or_remove(&mut cfg, "TRANSFORM", Value::Object(transform_overrides), keep);
    let keep = !disabled_overrides.is_empty();
    set_or_remove(&mut cfg, "DISABLED", Value::Object(disabled_overrides), keep);
    let keep = !mirrors.is_empty();
    set_or_remove(&mut cfg, "MIRROR", Value::Object(mirrors), keep);
    let keep = !vrr_off.is_empty();
    set_or_remove(&mut cfg, "VRR_OFF", Value::Array(vrr_off), keep);
    let keep = !vrr_always.is_empty();
    set_or_remove(&mut cfg, "VRR_ALWAYS", Value::Array(vrr_always), keep);
    let keep = !vrr_auto.is_empty();
    set_or_remove(&mut cfg, "VRR_AUTO", Value::Array(vrr_auto), keep);
    set_or_remove(&mut cfg, "CALLBACK_CMD", Value::String(callback.to_owned()), !callback.is_empty());

    let mut del_cfg = Map::new();
    if !modes_to_delete.is_empty() {
        del_cfg.insert("MODE".into(), Value::Object(modes_to_delete));
    }
    if !transforms_to_delete.is_empty() {
        del_cfg.insert("TRANSFORM".into(), Value::Object(transforms_to_delete));
    }
    if !disabled_to_delete.is_empty() {
        del_cfg.insert("DISABLED".into(), Value::Object(disabled_to_delete));
    }
    if !mirrors_to_delete.is_empty() {
        del_cfg.insert("MIRROR".into(), Value::Object(mirrors_to_delete));
    }
    if !scales_to_delete.is_empty() {
        del_cfg.insert("SCALE".into(), Value::Object(scales_to_delete));
    }
    for (key, items) in [("VRR_OFF", vrr_off_to_delete), ("VRR_ALWAYS", vrr_always_to_delete), ("VRR_AUTO", vrr_auto_to_delete)] {
        let mut unique: Vec<String> = Vec::new();
        for item in items {
            if !unique.contains(&item) {
                unique.push(item);
            }
        }
        if !unique.is_empty() {
            del_cfg.insert(key.into(), json!(unique));
        }
    }
    if callback.is_empty() && original_cfg.get("CALLBACK_CMD").is_some() {
        del_cfg.insert("CALLBACK_CMD".into(), json!(""));
    }

    // A screen that shows another one's picture has no place in the arrangement.
    // What is left says nothing about rows and columns when it is one screen:
    // the saved arrangement stays for when mirroring ends.
    let mirroring = states.iter().flatten().any(|state| state.enabled && state.mirror.is_some());
    let layout = layout.filter(|layout| !(mirroring && layout.entries.len() < 2));
    if let Some((arrange, align, order)) = layout.and_then(LayoutModel::arrangement) {
        if let Some(align) = align {
            cfg.insert("ALIGN".into(), Value::String(align));
        }
        cfg.insert("ORDER".into(), json!(order));
        cfg.insert("ARRANGE".into(), Value::String(arrange));
    }
    // An arrangement of more than one row or column is saved as POSITION; any
    // other leaves it to ARRANGE, ALIGN and ORDER and removes a saved one.
    match layout.map(LayoutModel::positions) {
        Some(Some(positions)) => {
            cfg.insert("POSITION".into(), Value::Object(positions));
        }
        Some(None) => {
            if let Some(saved) = cfg.shift_remove("POSITION").filter(truthy) {
                del_cfg.insert("POSITION".into(), saved);
            }
        }
        None => {}
    }
    SavePlan { cfg: Value::Object(cfg), del_cfg: Value::Object(del_cfg), hdr_overrides, hdr_changed,
               enabled_changed: enabled_changed_list }
}

/// The `(CFG_SET, CFG_DEL)` requests that put `before` back while `after` is in
/// effect. `enabled` lists the displays Apply switched: `(description, now on)`.
/// A request only merges into the daemon's settings, so anything Apply added has
/// to be removed by name. A display Apply turned off has an entry of its own in
/// DISABLED, also under a conditional rule (the lid rule), and loses it again. A
/// display under a conditional rule that Apply turned on was switched by name
/// without changing any saved list, and is switched back by name.
pub fn revert_plan(before: &Value, after: &Value, enabled: &[(String, bool)]) -> (Value, Value) {
    let mut set = Map::new();
    if let Some(map) = before.as_object() {
        for (key, value) in map {
            if truthy(value) || matches!(value, Value::Bool(_) | Value::Number(_)) {
                set.insert(key.clone(), value.clone());
            }
        }
    }
    let mut del = Map::new();
    for key in ["SCALE", "MODE", "TRANSFORM", "DISABLED", "MIRROR"] {
        let saved = before.get(key).and_then(Value::as_object);
        let mut added = Map::new();
        if let Some(current) = after.get(key).and_then(Value::as_object) {
            for (name, value) in current {
                if !saved.is_some_and(|map| map.contains_key(name)) {
                    added.insert(name.clone(), value.clone());
                }
            }
        }
        if !added.is_empty() {
            del.insert(key.into(), Value::Object(added));
        }
    }
    for (description, now_on) in enabled {
        let saved = before.get("DISABLED").and_then(Value::as_object).is_some_and(|map| map.contains_key(description));
        if *now_on && !saved {
            let entry = set.entry("DISABLED").or_insert_with(|| json!({}));
            entry[description.as_str()] = Value::Null;
        } else if !now_on {
            let entry = del.entry("DISABLED").or_insert_with(|| json!({}));
            entry[description.as_str()] = Value::Null;
        }
    }
    for key in ["VRR_OFF", "VRR_ALWAYS", "VRR_AUTO"] {
        let list = |config: &Value| -> Vec<Value> { config.get(key).and_then(Value::as_array).cloned().unwrap_or_default() };
        let saved = list(before);
        let added: Vec<Value> = list(after).into_iter().filter(|item| !saved.contains(item)).collect();
        if !added.is_empty() {
            del.insert(key.into(), Value::Array(added));
        }
    }
    if !before.get("ORDER").is_some_and(truthy) {
        if let Some(order) = after.get("ORDER").filter(|v| truthy(v)) {
            del.insert("ORDER".into(), order.clone());
        }
    }
    if !before.get("POSITION").is_some_and(truthy) {
        if let Some(positions) = after.get("POSITION").filter(|v| truthy(v)) {
            del.insert("POSITION".into(), positions.clone());
        }
    }
    if !before.get("CALLBACK_CMD").is_some_and(truthy) && after.get("CALLBACK_CMD").is_some_and(truthy) {
        del.insert("CALLBACK_CMD".into(), json!(""));
    }
    (Value::Object(set), Value::Object(del))
}
