//! Per-monitor desktop icon layout.
//!
//! Every icon lives on exactly one monitor and is saved there, in logical
//! pixels from that monitor's top-left corner. Monitors are known by a stable
//! identity (make, model and serial from the output description), so an icon
//! stays on its monitor when outputs overlap, move, swap ports or get a new
//! mode. The previous layout saved one global point per icon and showed an
//! icon on every monitor whose rectangle held that point: overlapping outputs
//! showed the same icons, and moving one on a monitor moved it on the other.
//!
//! File (`desktop_icons.json`):
//! `{"version": 1, "monitors": {"<id>": {"connector": "DP-1", "icons": {"<name>": [x, y]}}}}`,
//! plus `"cell": [w, h]` when the points are on another grid than Medium's
//! 128 x 128 (the desktop's Icon Size).

use super::icon_layout::{self, cells, clamp_point, clamp_to_cells, constrain_positions, contains, contains_sized, overlaps, point_of, point_value, Point, Positions, Rect, DEFAULT_CELL, EDGE_MARGIN};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub const VERSION: i64 = 1;

/// One monitor's icons, as saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Section {
    /// The connector the monitor was last seen on (a fallback match).
    pub connector: String,
    /// File name -> monitor-local point.
    pub icons: Positions,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Store {
    /// (monitor id, icons), in file order.
    pub monitors: Vec<(String, Section)>,
    /// The cell the points were saved on; `None` = Medium (files from
    /// before the Icon Size choice).
    pub cell: Option<(i64, i64)>,
}

/// A monitor shown now.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub id: String,
    pub connector: String,
    /// Global geometry.
    pub geometry: Rect,
    /// Usable icon area (inset), global.
    pub area: Rect,
}

impl Screen {
    pub fn local_geometry(&self) -> Rect {
        (0, 0, self.geometry.2, self.geometry.3)
    }

    pub fn local_area(&self) -> Rect {
        (self.area.0 - self.geometry.0, self.area.1 - self.geometry.1, self.area.2, self.area.3)
    }
}

/// What a GDK monitor tells about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonitorInfo {
    pub connector: String,
    pub description: Option<String>,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
}

/// Stable ids for the monitors shown now, in the same order. The output
/// description ("LG Electronics 27GN950 102NTGY1G887 (DP-2)") without its
/// connector suffix, else make and model, else the connector. Two monitors
/// with the same id (identical screens without a serial) keep their connector.
pub fn monitor_ids(monitors: &[MonitorInfo]) -> Vec<String> {
    let base: Vec<String> = monitors
        .iter()
        .map(|m| {
            let clean = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let described = clean(&m.description).map(|d| {
                let suffix = format!("({})", m.connector);
                match d.strip_suffix(&suffix) {
                    Some(rest) if !m.connector.is_empty() => rest.trim_end().to_owned(),
                    _ => d,
                }
            });
            let made = || {
                let parts: Vec<String> = [clean(&m.manufacturer), clean(&m.model)].into_iter().flatten().collect();
                (!parts.is_empty()).then(|| parts.join(" "))
            };
            described.filter(|d| !d.is_empty()).or_else(made).unwrap_or_else(|| m.connector.clone())
        })
        .collect();
    base.iter()
        .zip(monitors)
        .map(|(id, m)| if base.iter().filter(|other| *other == id).count() > 1 && *id != m.connector { format!("{id} ({})", m.connector) } else { id.clone() })
        .collect()
}

impl Store {
    pub fn from_value(value: &Value) -> Store {
        let mut store = Store::default();
        store.cell = value.get("cell").and_then(point_of).filter(|&(w, h)| w > 0 && h > 0 && w <= 4096 && h <= 4096).filter(|&c| c != DEFAULT_CELL);
        let Some(monitors) = value.get("monitors").and_then(Value::as_object) else { return store };
        for (id, section) in monitors {
            let connector = section.get("connector").and_then(Value::as_str).unwrap_or_default().to_owned();
            let icons: Positions = section.get("icons").and_then(Value::as_object).map(|icons| icons.iter().filter(|(_, v)| point_of(v).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
            if store.monitors.iter().all(|(known, _)| known != id) {
                store.monitors.push((id.clone(), Section { connector, icons }));
            }
        }
        // A name saved twice keeps its first place.
        let mut seen = HashSet::new();
        for (_, section) in &mut store.monitors {
            section.icons.retain(|name, _| seen.insert(name.clone()));
        }
        store
    }

    /// Empty monitors are left out.
    pub fn to_value(&self) -> Value {
        let mut monitors = Map::new();
        for (id, section) in self.monitors.iter().filter(|(_, s)| !s.icons.is_empty()) {
            let mut entry = Map::new();
            entry.insert("connector".into(), Value::String(section.connector.clone()));
            entry.insert("icons".into(), Value::Object(section.icons.clone()));
            monitors.insert(id.clone(), Value::Object(entry));
        }
        let mut root = Map::new();
        root.insert("version".into(), VERSION.into());
        if self.grid() != DEFAULT_CELL {
            root.insert("cell".into(), point_value(self.grid()));
        }
        root.insert("monitors".into(), Value::Object(monitors));
        Value::Object(root)
    }

    /// The cell the points are on.
    pub fn grid(&self) -> (i64, i64) {
        self.cell.unwrap_or(DEFAULT_CELL)
    }

    /// Say the points are on this cell (Medium is written as no `cell`).
    pub fn set_grid(&mut self, cell: (i64, i64)) {
        self.cell = (cell != DEFAULT_CELL).then_some(cell);
    }

    /// The monitor id and local point of a name.
    pub fn find(&self, name: &str) -> Option<(&str, Point)> {
        self.monitors.iter().find_map(|(id, s)| s.icons.get(name).and_then(point_of).map(|p| (id.as_str(), p)))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.monitors.iter().any(|(_, s)| s.icons.contains_key(name))
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let mut removed = false;
        for (_, section) in &mut self.monitors {
            removed |= section.icons.shift_remove(name).is_some();
        }
        removed
    }

    fn section_mut(&mut self, id: &str, connector: &str) -> &mut Section {
        let index = match self.monitors.iter().position(|(known, _)| known == id) {
            Some(index) => index,
            None => {
                self.monitors.push((id.to_owned(), Section::default()));
                self.monitors.len() - 1
            }
        };
        let section = &mut self.monitors[index].1;
        if !connector.is_empty() {
            section.connector = connector.to_owned();
        }
        section
    }

    /// Put a name on a monitor (and off every other one).
    pub fn set(&mut self, id: &str, connector: &str, name: &str, point: Point) {
        for (known, section) in &mut self.monitors {
            if known != id {
                section.icons.shift_remove(name);
            }
        }
        self.section_mut(id, connector).icons.insert(name.to_owned(), point_value(point));
    }

    /// Give `new` the place of `old` (a rename in progress), unless it has one.
    pub fn reserve(&mut self, old: &str, new: &str) -> bool {
        if self.contains(new) {
            return false;
        }
        for (_, section) in &mut self.monitors {
            if let Some(value) = section.icons.get(old).cloned() {
                section.icons.insert(new.to_owned(), value);
                return true;
            }
        }
        false
    }

    /// Forget files that are gone from the desktop folder.
    pub fn retain(&mut self, existing: &HashSet<String>) {
        for (_, section) in &mut self.monitors {
            section.icons.retain(|name, _| existing.contains(name));
        }
    }

    /// Move one monitor's icons (a bar changed edges there).
    pub fn shift(&mut self, id: &str, (dx, dy): (i64, i64)) {
        if let Some((_, section)) = self.monitors.iter_mut().find(|(known, _)| known == id) {
            for value in section.icons.values_mut() {
                if let Some((x, y)) = point_of(value) {
                    *value = point_value((x + dx, y + dy));
                }
            }
        }
    }

    /// The old layout (`desktop_view_order.json`, one global point per name):
    /// each icon goes to the monitor that holds its point (the first, if
    /// outputs overlap), else to the nearest one.
    pub fn migrate(legacy: &Positions, screens: &[Screen]) -> Store {
        let mut store = Store::default();
        if screens.is_empty() {
            return store;
        }
        for (name, value) in legacy {
            let Some(point) = point_of(value) else { continue };
            let screen = screens.iter().find(|s| contains_sized(s.geometry, point, (1, 1))).unwrap_or_else(|| {
                let distance = |s: &Screen| {
                    let clamped = clamp_point(point, s.geometry);
                    (point.0 - clamped.0).pow(2) + (point.1 - clamped.1).pow(2)
                };
                screens.iter().min_by_key(|s| distance(s)).unwrap()
            });
            store.set(&screen.id, &screen.connector, name, (point.0 - screen.geometry.0, point.1 - screen.geometry.1));
        }
        store
    }

    /// For each screen, the index of its saved monitor: same id, else (a
    /// monitor whose description changed, or the old layout) a saved monitor
    /// that no screen claims, last seen on the same connector.
    pub fn resolve(&self, screens: &[Screen]) -> Vec<Option<usize>> {
        let mut result: Vec<Option<usize>> = screens.iter().map(|s| self.monitors.iter().position(|(id, _)| *id == s.id)).collect();
        for (index, screen) in screens.iter().enumerate() {
            if result[index].is_some() || screen.connector.is_empty() {
                continue;
            }
            result[index] = (0..self.monitors.len()).find(|&k| !result.contains(&Some(k)) && self.monitors[k].1.connector == screen.connector && !screens.iter().any(|s| s.id == self.monitors[k].0));
        }
        result
    }
}

/// The first free cell, monitor by monitor in `order`; on a full desktop, the
/// last cell of the last monitor (still reachable).
pub fn next_free(screens: &[Screen], occupied: &[Vec<Point>], order: &[usize]) -> Option<(usize, Point)> {
    for &index in order {
        if let Some(point) = cells(screens[index].local_area()).find(|point| !overlaps(*point, &occupied[index])) {
            return Some((index, point));
        }
    }
    let &last = order.last()?;
    let area = screens[last].local_area();
    Some((last, clamp_point((area.0 + area.2, area.1 + area.3), area)))
}

/// The free cell nearest to `point` in `area`: the point itself when it is
/// inside and free, else the closest grid cell no icon overlaps (the first in
/// column order among equals). A full monitor keeps the point.
pub fn nearest_free(point: Point, area: Rect, occupied: &[Point]) -> Point {
    if contains(area, point) && !overlaps(point, occupied) {
        return point;
    }
    let distance = |cell: Point| (cell.0 - point.0).pow(2) + (cell.1 - point.1).pow(2);
    cells(area).filter(|cell| !overlaps(*cell, occupied)).min_by_key(|cell| distance(*cell)).unwrap_or_else(|| clamp_point(point, area))
}

/// Icons that share or overlap a cell (#54: dropped on one another, or saved
/// that way) are spread out: the first keeps its place, the next ones take
/// the nearest free cells.
pub fn spread(icons: &Positions, area: Rect) -> Positions {
    spread_shown_first(icons, area, |_| true)
}

/// [`spread`], the icons `shown` says are on screen first: an icon that is
/// not shown (a hidden dotfile) keeps its place only while no shown icon
/// wants it, so it never holds a cell that looks empty (#132).
pub fn spread_shown_first(icons: &Positions, area: Rect, shown: impl Fn(&str) -> bool) -> Positions {
    let mut kept: Vec<Point> = Vec::new();
    let mut moved: HashMap<&str, Point> = HashMap::new();
    for pass in [true, false] {
        for (name, value) in icons.iter().filter(|(name, _)| shown(name) == pass) {
            let Some(point) = point_of(value) else { continue };
            if overlaps(point, &kept) {
                let free = nearest_free(point, area, &kept);
                kept.push(free);
                moved.insert(name, free);
            } else {
                kept.push(point);
            }
        }
    }
    icons
        .iter()
        .filter(|(_, value)| point_of(value).is_some())
        .map(|(name, value)| (name.clone(), moved.get(name.as_str()).map(|&p| point_value(p)).unwrap_or_else(|| value.clone())))
        .collect()
}

/// Dropped icons: `(name, screen index, local point)`, points inside their
/// screen's area. Targets that are free are kept (a group keeps its shape);
/// a target another icon holds becomes the nearest free cell on that same
/// monitor. Icons never share a cell.
pub fn drop_icons(store: &mut Store, screens: &[Screen], moves: &[(String, usize, Point)]) {
    drop_icons_among(store, screens, moves, |_| true);
}

/// [`drop_icons`] where only the icons `shown` says are on screen hold
/// their cells (#132): a saved place of a file not shown now (a hidden
/// dotfile, a name kept for a rename) looks empty, so a drop there wins. That
/// icon keeps its saved place, and the next layout moves it to the nearest
/// free cell when it shows again ([`spread_shown_first`]).
pub fn drop_icons_among(store: &mut Store, screens: &[Screen], moves: &[(String, usize, Point)], shown: impl Fn(&str) -> bool) {
    let dragged: HashSet<&str> = moves.iter().map(|(name, _, _)| name.as_str()).collect();
    let matched = store.resolve(screens);
    let mut occupied: Vec<Vec<Point>> = matched
        .iter()
        .map(|k| {
            k.map(|k| store.monitors[k].1.icons.iter().filter(|(name, _)| !dragged.contains(name.as_str()) && shown(name)).filter_map(|(_, v)| point_of(v)).collect())
                .unwrap_or_default()
        })
        .collect();
    let mut placed: Vec<Option<Point>> = vec![None; moves.len()];
    for (slot, (_, index, point)) in placed.iter_mut().zip(moves) {
        if !overlaps(*point, &occupied[*index]) {
            occupied[*index].push(*point);
            *slot = Some(*point);
        }
    }
    for (slot, (_, index, point)) in placed.iter_mut().zip(moves) {
        if slot.is_none() {
            let free = nearest_free(*point, screens[*index].local_area(), &occupied[*index]);
            occupied[*index].push(free);
            *slot = Some(free);
        }
    }
    for ((name, index, _), point) in moves.iter().zip(placed) {
        let screen = &screens[*index];
        store.set(&screen.id, &screen.connector, name, point.unwrap());
    }
}

/// Where icons show now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arrangement {
    /// The store to save: saved monitors matched to their screen ids,
    /// obscured icons moved back into their monitor, new files placed.
    pub store: Store,
    /// Name -> (screen index, local point), for the names listed.
    pub shown: HashMap<String, (usize, Point)>,
}

/// Lay out the `listed` desktop files (in order) on `screens` (sorted
/// left to right, then top to bottom: the first places new files first).
/// `existing` is every name in the folder: the others are forgotten.
/// Icons of a monitor that is not connected are shown on the first screen
/// for now, but stay saved on their own monitor until they are moved.
pub fn arrange(store: &Store, screens: &[Screen], listed: &[String], existing: &HashSet<String>) -> Arrangement {
    let mut store = store.clone();
    store.retain(existing);
    let mut shown = HashMap::new();
    if screens.is_empty() {
        return Arrangement { store, shown };
    }
    let matched = store.resolve(screens);
    for (index, section) in matched.iter().enumerate() {
        if let Some(k) = *section {
            store.monitors[k].0 = screens[index].id.clone();
            store.monitors[k].1.connector = screens[index].connector.clone();
        }
    }
    // Only icons on screen hold cells: a file not listed (a hidden dotfile)
    // keeps its saved place, but gives it up to any icon that shows (#132).
    let listed_set: HashSet<&str> = listed.iter().map(String::as_str).collect();
    let shown_name = |name: &str| listed_set.contains(name);
    let mut occupied: Vec<Vec<Point>> = vec![Vec::new(); screens.len()];
    for (index, section) in matched.iter().enumerate() {
        let Some(k) = *section else { continue };
        let screen = &screens[index];
        let icons = constrain_positions(&store.monitors[k].1.icons, &[(screen.local_geometry(), screen.local_area())]);
        let icons = spread_shown_first(&icons, screen.local_area(), shown_name);
        occupied[index] = icons.iter().filter(|(name, _)| shown_name(name)).filter_map(|(_, v)| point_of(v)).collect();
        store.monitors[k].1.icons = icons;
    }
    let owner: HashMap<&str, usize> = matched.iter().enumerate().filter_map(|(index, k)| k.map(|k| (store.monitors[k].0.as_str(), index))).collect();
    let all: Vec<usize> = (0..screens.len()).collect();
    let mut placed_new = Vec::new();
    for name in listed {
        match store.find(name) {
            Some((id, point)) => match owner.get(id) {
                Some(&index) => {
                    shown.insert(name.clone(), (index, point));
                }
                None => {
                    // A monitor not connected now: borrow the first screen's free cell.
                    let area = screens[0].local_area();
                    let candidate = clamp_to_cells(point, area);
                    let (index, point) = if overlaps(candidate, &occupied[0]) { next_free(screens, &occupied, &all).unwrap() } else { (0, candidate) };
                    occupied[index].push(point);
                    shown.insert(name.clone(), (index, point));
                }
            },
            None => {
                let (index, point) = next_free(screens, &occupied, &all).unwrap();
                occupied[index].push(point);
                shown.insert(name.clone(), (index, point));
                placed_new.push((name.clone(), index, point));
            }
        }
    }
    for (name, index, point) in placed_new {
        store.set(&screens[index].id, &screens[index].connector, &name, point);
    }
    Arrangement { store, shown }
}

/// Sort: the names fill the screens in order, column by column, from scratch.
pub fn fill(names: &[String], screens: &[Screen]) -> Store {
    let mut store = Store::default();
    let mut occupied: Vec<Vec<Point>> = vec![Vec::new(); screens.len()];
    let all: Vec<usize> = (0..screens.len()).collect();
    for name in names {
        let Some((index, point)) = next_free(screens, &occupied, &all) else { break };
        occupied[index].push(point);
        store.set(&screens[index].id, &screens[index].connector, name, point);
    }
    store
}

/// New names (a paste or drop) get the next free cells; known ones keep theirs.
pub fn place_new(store: &mut Store, screens: &[Screen], names: &[String]) -> bool {
    let matched = store.resolve(screens);
    let mut occupied: Vec<Vec<Point>> = matched.iter().map(|k| k.map(|k| store.monitors[k].1.icons.values().filter_map(point_of).collect()).unwrap_or_default()).collect();
    let all: Vec<usize> = (0..screens.len()).collect();
    let mut changed = false;
    for name in names {
        if store.contains(name) {
            continue;
        }
        let Some((index, point)) = next_free(screens, &occupied, &all) else { break };
        occupied[index].push(point);
        store.set(&screens[index].id, &screens[index].connector, name, point);
        changed = true;
    }
    changed
}

/// The layout moved onto another icon cell (Icon Size): every icon keeps its
/// column and row on its monitor, counted from that monitor's usable area
/// (a monitor not connected now: from the edge margin). Icons that end up
/// off the area or on another icon then move the way `arrange` moves them
/// (into the area, then the nearest free cell). Back to the first cell, a
/// layout that did not have to move comes back exactly.
pub fn rescale(store: &Store, screens: &[Screen], to: (i64, i64)) -> Store {
    let from = store.grid();
    let mut out = store.clone();
    out.set_grid(to);
    if from == to {
        return out;
    }
    let matched = store.resolve(screens);
    for (k, (_, section)) in out.monitors.iter_mut().enumerate() {
        let screen = matched.iter().position(|m| *m == Some(k)).map(|index| &screens[index]);
        let origin = screen.map(|s| (s.local_area().0, s.local_area().1)).unwrap_or((EDGE_MARGIN, EDGE_MARGIN));
        for value in section.icons.values_mut() {
            if let Some(point) = point_of(value) {
                *value = point_value(icon_layout::rescale_point(point, origin, from, to));
            }
        }
        if let Some(screen) = screen {
            section.icons = icon_layout::with_cell(to, || {
                let icons = constrain_positions(&section.icons, &[(screen.local_geometry(), screen.local_area())]);
                spread(&icons, screen.local_area())
            });
        }
    }
    out
}

/// Saved icons in global pixels for the screens shown now (tests, tools).
pub fn global_points(store: &Store, screens: &[Screen]) -> Positions {
    let matched = store.resolve(screens);
    let mut out = Positions::new();
    for (index, k) in matched.iter().enumerate() {
        let Some(k) = *k else { continue };
        let (gx, gy) = (screens[index].geometry.0, screens[index].geometry.1);
        for (name, value) in &store.monitors[k].1.icons {
            if let Some((x, y)) = point_of(value) {
                out.insert(name.clone(), point_value((x + gx, y + gy)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn screen(id: &str, connector: &str, geometry: Rect) -> Screen {
        let area = super::super::icon_layout::inset(geometry);
        Screen { id: id.into(), connector: connector.into(), geometry, area }
    }

    fn info(connector: &str, description: Option<&str>) -> MonitorInfo {
        MonitorInfo { connector: connector.into(), description: description.map(str::to_owned), ..Default::default() }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn set_of(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ids_come_from_make_model_and_serial() {
        let ids = monitor_ids(&[
            info("DP-2", Some("LG Electronics 27GN950 102NTGY1G887 (DP-2)")),
            info("DP-3", Some("Microstep MAG321UX OLED")),
            MonitorInfo { connector: "HDMI-A-1".into(), manufacturer: Some("Dell".into()), model: Some("U2720Q".into()), ..Default::default() },
            info("eDP-1", None),
            info("DP-4", Some("  ")),
        ]);
        assert_eq!(ids, ["LG Electronics 27GN950 102NTGY1G887", "Microstep MAG321UX OLED", "Dell U2720Q", "eDP-1", "DP-4"]);
        // Two identical screens without a serial keep apart by connector.
        let twins = monitor_ids(&[info("DP-1", Some("Acme Panel (DP-1)")), info("DP-2", Some("Acme Panel (DP-2)"))]);
        assert_eq!(twins, ["Acme Panel (DP-1)", "Acme Panel (DP-2)"]);
    }

    #[test]
    fn file_round_trip_drops_bad_values_and_duplicates() {
        let value = json!({"version": 1, "monitors": {
            "A": {"connector": "DP-1", "icons": {"a": [12, 12], "bad": "x", "twice": [140, 12]}},
            "B": {"connector": "DP-2", "icons": {"twice": [12, 140], "b": [12, 12]}},
            "Empty": {"connector": "DP-3", "icons": {}}
        }});
        let store = Store::from_value(&value);
        assert_eq!(store.find("twice"), Some(("A", (140, 12))));
        assert_eq!(store.find("bad"), None);
        assert_eq!(store.to_value(), json!({"version": 1, "monitors": {
            "A": {"connector": "DP-1", "icons": {"a": [12, 12], "twice": [140, 12]}},
            "B": {"connector": "DP-2", "icons": {"b": [12, 12]}}
        }}));
        assert_eq!(Store::from_value(&json!({"a": [1, 2]})), Store::default(), "the old format is not this file");
    }

    #[test]
    fn overlapping_screens_never_share_an_icon() {
        // The report: two outputs at the same place showed the same icons.
        let screens = [screen("Left", "DP-1", (0, 0, 1280, 720)), screen("Right", "DP-2", (0, 0, 1280, 720))];
        let mut store = Store::default();
        store.set("Left", "DP-1", "left.txt", (268, 140));
        store.set("Right", "DP-2", "right.txt", (140, 268));
        let all = names(&["left.txt", "right.txt"]);
        let result = arrange(&store, &screens, &all, &set_of(&["left.txt", "right.txt"]));
        assert_eq!(result.shown["left.txt"], (0, (268, 140)));
        assert_eq!(result.shown["right.txt"], (1, (140, 268)));
        assert_eq!(result.store, store, "nothing to save");
        // A move on the left monitor changes only the left monitor.
        store.set("Left", "DP-1", "left.txt", (396, 268));
        let result = arrange(&store, &screens, &all, &set_of(&["left.txt", "right.txt"]));
        assert_eq!(result.shown["left.txt"], (0, (396, 268)));
        assert_eq!(result.shown["right.txt"], (1, (140, 268)));
        // A drag to the other monitor moves it there.
        store.set("Right", "DP-2", "left.txt", (12, 12));
        assert_eq!(store.find("left.txt"), Some(("Right", (12, 12))));
        assert!(store.monitors[0].1.icons.is_empty());
    }

    #[test]
    fn monitors_follow_their_identity_not_the_connector() {
        let mut store = Store::default();
        store.set("LG", "DP-1", "a", (12, 12));
        store.set("Dell", "DP-2", "b", (140, 12));
        // Cables swapped and the layout flipped.
        let screens = [screen("Dell", "DP-1", (0, 0, 1920, 1080)), screen("LG", "DP-2", (1920, 0, 2560, 1440))];
        let result = arrange(&store, &screens, &names(&["a", "b"]), &set_of(&["a", "b"]));
        assert_eq!(result.shown["a"], (1, (12, 12)));
        assert_eq!(result.shown["b"], (0, (140, 12)));
        assert_eq!(result.store.monitors[0], ("LG".into(), Section { connector: "DP-2".into(), icons: [("a".to_string(), json!([12, 12]))].into_iter().collect() }));
    }

    #[test]
    fn a_new_description_on_the_same_connector_keeps_the_icons() {
        let mut store = Store::default();
        store.set("DP-1", "DP-1", "a", (140, 140));
        let screens = [screen("Acme Panel", "DP-1", (0, 0, 1280, 720))];
        let result = arrange(&store, &screens, &names(&["a"]), &set_of(&["a"]));
        assert_eq!(result.shown["a"], (0, (140, 140)));
        assert_eq!(result.store.monitors[0].0, "Acme Panel", "saved under the new id");
        // A connector match never takes the place of a monitor that is shown.
        let mut store = Store::default();
        store.set("Old", "DP-1", "x", (12, 12));
        store.set("Other", "DP-1", "y", (12, 140));
        let screens = [screen("Other", "DP-2", (0, 0, 1280, 720)), screen("New", "DP-1", (1280, 0, 1280, 720))];
        assert_eq!(store.resolve(&screens), [Some(1), Some(0)]);
    }

    #[test]
    fn icons_of_a_missing_monitor_show_on_the_first_and_stay_saved_there() {
        let mut store = Store::default();
        store.set("Laptop", "eDP-1", "mine", (12, 12));
        store.set("TV", "HDMI-A-1", "tv", (12, 12));
        store.set("TV", "HDMI-A-1", "tv2", (140, 12));
        let laptop = [screen("Laptop", "eDP-1", (0, 0, 1280, 720))];
        let all = names(&["mine", "tv", "tv2"]);
        let result = arrange(&store, &laptop, &all, &set_of(&["mine", "tv", "tv2"]));
        assert_eq!(result.shown["mine"], (0, (12, 12)));
        let tv = result.shown["tv"].1;
        assert_ne!(tv, (12, 12), "a borrowed icon takes a free cell");
        assert_eq!(result.shown["tv2"], (0, (140, 12)));
        assert_eq!(result.store, store, "borrowed icons are not saved on the laptop");
        // The TV comes back: its icons are home again.
        let both = [laptop[0].clone(), screen("TV", "HDMI-A-1", (1280, 0, 1920, 1080))];
        let result = arrange(&store, &both, &all, &set_of(&["mine", "tv", "tv2"]));
        assert_eq!(result.shown["tv"], (1, (12, 12)));
        assert_eq!(result.shown["tv2"], (1, (140, 12)));
    }

    #[test]
    fn new_files_fill_the_first_screen_and_deleted_ones_are_forgotten() {
        let mut store = Store::default();
        store.set("B", "DP-2", "gone", (12, 12));
        store.set("A", "DP-1", "kept", (12, 12));
        let screens = [screen("A", "DP-1", (0, 0, 1280, 720)), screen("B", "DP-2", (1280, 0, 1280, 720))];
        let result = arrange(&store, &screens, &names(&["kept", "new", ".hidden"]), &set_of(&["kept", "new", ".hidden"]));
        assert_eq!(result.shown["new"], (0, (12, 140)));
        assert_eq!(result.store.find("new"), Some(("A", (12, 140))));
        assert!(!result.store.contains("gone"));
        assert_eq!(result.store.find(".hidden"), Some(("A", (12, 268))), "listed names get a place");
        let hidden = arrange(&result.store, &screens, &names(&["kept"]), &set_of(&["kept", "new", ".hidden"]));
        assert!(hidden.store.contains(".hidden") && !hidden.shown.contains_key(".hidden"), "unlisted but present: kept, not shown");
    }

    #[test]
    fn obscured_icons_move_back_inside_their_own_monitor() {
        let mut store = Store::default();
        store.set("A", "DP-1", "off", (5000, 5000));
        store.set("B", "DP-2", "b", (12, 12));
        let screens = [screen("A", "DP-1", (0, 0, 1280, 720)), screen("B", "DP-2", (0, 0, 1280, 720))];
        let result = arrange(&store, &screens, &names(&["off", "b"]), &set_of(&["off", "b"]));
        let (index, point) = result.shown["off"];
        assert_eq!(index, 0);
        assert!(super::super::icon_layout::contains(screens[0].local_area(), point), "{point:?}");
    }

    #[test]
    fn old_global_layout_migrates_to_the_monitor_holding_each_icon() {
        let legacy: Positions = json!({"a": [140, 12], "b": [1292, 140], "lost": [9000, 12], "bad": "x"}).as_object().unwrap().clone();
        let screens = [screen("A", "DP-1", (0, 0, 1280, 720)), screen("B", "DP-2", (1280, 0, 1280, 720))];
        let store = Store::migrate(&legacy, &screens);
        assert_eq!(store.find("a"), Some(("A", (140, 12))));
        assert_eq!(store.find("b"), Some(("B", (12, 140))));
        assert_eq!(store.find("lost"), Some(("B", (7720, 12))), "nearest monitor; arrange pulls it inside");
        assert!(!store.contains("bad"));
        assert_eq!(global_points(&store, &screens), json!({"a": [140, 12], "b": [1292, 140], "lost": [9000, 12]}).as_object().unwrap().clone());
        assert_eq!(Store::migrate(&legacy, &[]), Store::default());
    }

    #[test]
    fn dropped_icons_never_share_a_cell() {
        // #54: a.txt dropped on c.txt.
        let screens = [screen("A", "DP-1", (0, 0, 1280, 720)), screen("B", "DP-2", (1280, 0, 1280, 720))];
        let mut store = Store::default();
        for (name, cell) in [("a", (12, 12)), ("b", (140, 12)), ("c", (268, 12)), ("d", (12, 140))] {
            store.set("A", "DP-1", name, cell);
        }
        store.set("B", "DP-2", "far", (12, 12));
        drop_icons(&mut store, &screens, &[("a".into(), 0, (268, 12))]);
        assert_eq!(store.find("c"), Some(("A", (268, 12))), "the icon already there stays");
        assert_eq!(store.find("a"), Some(("A", (268, 140))), "nearest free cell");
        // Free placement (no grid) that only partly covers another icon moves too.
        drop_icons(&mut store, &screens, &[("a".into(), 0, (300, 40))]);
        assert_eq!(store.find("a"), Some(("A", (396, 12))));
        // A group: free targets kept, taken ones to the nearest free cell.
        drop_icons(&mut store, &screens, &[("b".into(), 0, (12, 140)), ("c".into(), 0, (140, 140))]);
        assert_eq!(store.find("c"), Some(("A", (140, 140))));
        assert_eq!(store.find("b"), Some(("A", (12, 12))));
        // The same cell on another monitor is a different cell.
        drop_icons(&mut store, &screens, &[("d".into(), 1, (140, 12))]);
        assert_eq!(store.find("d"), Some(("B", (140, 12))));
        drop_icons(&mut store, &screens, &[("b".into(), 1, (12, 12))]);
        assert_eq!(store.find("far"), Some(("B", (12, 12))));
        assert_eq!(store.find("b"), Some(("B", (12, 140))));
        // A full monitor still takes the icon (it cannot vanish).
        let tiny = [screen("T", "X-1", (0, 0, 152, 152))];
        let mut full = Store::default();
        full.set("T", "X-1", "one", (12, 12));
        drop_icons(&mut full, &tiny, &[("two".into(), 0, (12, 12))]);
        assert_eq!(full.find("two"), Some(("T", (12, 12))));
    }

    #[test]
    fn a_place_kept_for_a_file_not_shown_never_blocks_a_drop() {
        // #132: the Trash let go on the top-left cell, which looks empty,
        // went to the cell beside or below it. A hidden dotfile (shown once
        // with Ctrl+H, or renamed to a dotfile) keeps its saved place there.
        let geometry = (0, 0, 2560, 1440);
        let usable = (0, 0, 2560, 1440 - 46);
        let screens = [Screen { id: "M".into(), connector: "DP-1".into(), geometry, area: super::super::icon_layout::icon_area(usable) }];
        let mut store = Store::default();
        store.set("M", "DP-1", ".directory", (12, 12));
        store.set("M", "DP-1", "trash:///", (12 + 18 * 128, 12));
        store.set("M", "DP-1", "notes.txt", (140, 12));
        let shown = |name: &str| !name.starts_with('.');
        drop_icons_among(&mut store, &screens, &[("trash:///".into(), 0, (12, 12))], shown);
        assert_eq!(store.find("trash:///"), Some(("M", (12, 12))), "the drop lands on the cell under it");
        assert_eq!(store.find(".directory"), Some(("M", (12, 12))), "the hidden file keeps its saved place for now");
        // A shown icon still holds its cell: the nearest free one is the
        // top-left again, whatever is saved there for the hidden file.
        drop_icons_among(&mut store, &screens, &[("trash:///".into(), 0, (140, 12))], shown);
        assert_eq!(store.find("trash:///"), Some(("M", (12, 12))));
        assert_eq!(store.find("notes.txt"), Some(("M", (140, 12))));
        // The next layout: the Trash stays; the hidden file gets the nearest
        // free cell (still saved, for when it shows again).
        let existing = set_of(&[".directory", "trash:///", "notes.txt"]);
        let hidden = arrange(&store, &screens, &names(&["trash:///", "notes.txt"]), &existing);
        assert_eq!(hidden.shown["trash:///"], (0, (12, 12)));
        assert!(!hidden.shown.contains_key(".directory"));
        assert_eq!(hidden.store.find(".directory"), Some(("M", (12, 140))), "moved aside, not forgotten");
        let shown_again = arrange(&hidden.store, &screens, &names(&[".directory", "trash:///", "notes.txt"]), &existing);
        assert_eq!(shown_again.shown["trash:///"], (0, (12, 12)), "the icon on screen keeps its cell");
        assert_eq!(shown_again.shown["notes.txt"], (0, (140, 12)));
        assert_eq!(shown_again.shown[".directory"], (0, (12, 140)));
        // Saved on one cell (an older layout): the icon on screen wins whatever the file order.
        let mut stacked = Store::default();
        stacked.set("M", "DP-1", ".directory", (12, 12));
        stacked.set("M", "DP-1", "trash:///", (12, 12));
        let result = arrange(&stacked, &screens, &names(&["trash:///"]), &set_of(&[".directory", "trash:///"]));
        assert_eq!(result.shown["trash:///"], (0, (12, 12)));
        assert_eq!(result.store.find(".directory"), Some(("M", (12, 140))));
        // New files are not kept off a cell only a hidden file holds.
        let mut fresh = Store::default();
        fresh.set("M", "DP-1", ".hidden", (12, 12));
        let placed = arrange(&fresh, &screens, &names(&["trash:///", "a.txt"]), &set_of(&[".hidden", "trash:///", "a.txt"]));
        assert_eq!(placed.shown["trash:///"], (0, (12, 12)));
        assert_eq!(placed.shown["a.txt"], (0, (12, 140)));
        // drop_icons (every saved place holds its cell) is unchanged.
        let mut old = Store::default();
        old.set("M", "DP-1", ".directory", (12, 12));
        drop_icons(&mut old, &screens, &[("x".into(), 0, (12, 12))]);
        assert_eq!(old.find("x"), Some(("M", (12, 140))));
    }

    #[test]
    fn saved_layouts_survive_the_whole_cell_grid() {
        // A layout saved before #132 (on the inset area): every icon on a
        // cell keeps it on the same screen; only one placed freely past the
        // last whole cell moves onto the last column.
        let geometry = (0, 0, 2560, 1440);
        let usable = (0, 0, 2560, 1440 - 46);
        let screens = [Screen { id: "M".into(), connector: "DP-1".into(), geometry, area: super::super::icon_layout::icon_area(usable) }];
        let mut store = Store::default();
        let saved = [("trash:///", (12, 12)), ("a", (12, 140)), ("b", (12 + 18 * 128, 12)), ("c", (12 + 18 * 128, 12 + 9 * 128)), ("d", (12 + 7 * 128, 12 + 4 * 128))];
        for (name, point) in saved {
            store.set("M", "DP-1", name, point);
        }
        store.set("M", "DP-1", "free", (2410, 600));
        let listed: Vec<String> = saved.iter().map(|(n, _)| n.to_string()).chain(["free".to_string()]).collect();
        let existing: HashSet<String> = listed.iter().cloned().collect();
        let result = arrange(&store, &screens, &listed, &existing);
        for (name, point) in saved {
            assert_eq!(result.shown[name], (0, point), "{name}");
        }
        assert_eq!(result.shown["free"], (0, (12 + 18 * 128, 600)));
        assert_eq!(arrange(&result.store, &screens, &listed, &existing).store, result.store, "stable");
    }

    #[test]
    fn stacked_saved_icons_are_spread_out() {
        let screens = [screen("A", "DP-1", (0, 0, 1280, 720))];
        let mut store = Store::default();
        for name in ["a", "b", "c"] {
            store.set("A", "DP-1", name, (12, 12));
        }
        store.set("A", "DP-1", "near", (20, 30));
        let all = names(&["a", "b", "c", "near"]);
        let result = arrange(&store, &screens, &all, &set_of(&["a", "b", "c", "near"]));
        assert_eq!(result.shown["a"], (0, (12, 12)), "the first keeps its place");
        let points: Vec<Point> = all.iter().map(|n| result.shown[n].1).collect();
        for (i, p) in points.iter().enumerate() {
            assert!(!overlaps(*p, &points[i + 1..]), "{points:?}");
        }
        assert_eq!(result.shown["b"], (0, (12, 140)));
        let again = arrange(&result.store, &screens, &all, &set_of(&["a", "b", "c", "near"]));
        assert_eq!(again.store, result.store, "saved spread out: stable");
        // The old global file, stacked, the same.
        let legacy: Positions = json!({"x": [12, 12], "y": [12, 12]}).as_object().unwrap().clone();
        let migrated = Store::migrate(&legacy, &screens);
        let result = arrange(&migrated, &screens, &names(&["x", "y"]), &set_of(&["x", "y"]));
        assert_ne!(result.shown["x"].1, result.shown["y"].1);
    }

    #[test]
    fn the_cell_is_saved_only_off_medium() {
        let mut store = Store::default();
        store.set("A", "DP-1", "a", (12, 12));
        assert!(store.to_value().get("cell").is_none(), "Medium files stay as they were");
        store.set_grid((160, 168));
        assert_eq!(store.to_value()["cell"], json!([160, 168]));
        assert_eq!(Store::from_value(&store.to_value()), store);
        store.set_grid(DEFAULT_CELL);
        assert_eq!(store.cell, None);
        for bad in [json!("x"), json!([0, 10]), json!([-5, 10]), json!([128, 128]), json!([100000, 10])] {
            let mut value = store.to_value();
            value["cell"] = bad.clone();
            assert_eq!(Store::from_value(&value).grid(), DEFAULT_CELL, "{bad}");
        }
    }

    #[test]
    fn a_new_icon_size_keeps_columns_and_rows_and_back_restores() {
        use super::super::icon_layout::IconSize;
        // A top bar: the area starts below it.
        let mut a = screen("A", "DP-1", (0, 0, 1920, 1080));
        a.area = super::super::icon_layout::inset((0, 40, 1920, 1040));
        let screens = [a, screen("B", "DP-2", (1920, 0, 1280, 720))];
        let mut store = Store::default();
        for (name, (column, row)) in [("a", (0, 0)), ("b", (0, 1)), ("c", (3, 2)), ("d", (1, 0))] {
            store.set("A", "DP-1", name, (12 + column * 128, 52 + row * 128));
        }
        store.set("B", "DP-2", "e", (12 + 128, 12));
        store.set("Gone", "HDMI-A-1", "tv", (12 + 2 * 128, 12 + 128));
        let large = IconSize::Large.cell();
        let bigger = rescale(&store, &screens, large);
        assert_eq!(bigger.grid(), large);
        assert_eq!(bigger.find("c"), Some(("A", (12 + 3 * large.0, 52 + 2 * large.1))));
        assert_eq!(bigger.find("b"), Some(("A", (12, 52 + large.1))));
        assert_eq!(bigger.find("e"), Some(("B", (12 + large.0, 12))));
        assert_eq!(bigger.find("tv"), Some(("Gone", (12 + 2 * large.0, 12 + large.1))), "a monitor not shown keeps its grid too");
        let back = rescale(&bigger, &screens, DEFAULT_CELL);
        assert_eq!(back, store, "size changed and back: the same layout");
        let small = rescale(&store, &screens, IconSize::Small.cell());
        assert_eq!(rescale(&small, &screens, DEFAULT_CELL), store);
        assert_eq!(rescale(&store, &screens, DEFAULT_CELL), store, "the same cell changes nothing");
    }

    #[test]
    fn icons_pushed_off_by_a_bigger_cell_reflow_onto_free_cells() {
        use super::super::icon_layout::{with_cell, IconSize};
        // 1280 x 720 minus margins: 9 x 5 Medium cells, 7 x 4 Large ones.
        let screens = [screen("A", "DP-1", (0, 0, 1280, 720))];
        let mut store = Store::default();
        let mut names = Vec::new();
        for column in 0..9 {
            for row in 0..5 {
                if (column + row) % 2 == 0 {
                    let name = format!("{column}-{row}");
                    store.set("A", "DP-1", &name, (12 + column * 128, 12 + row * 128));
                    names.push(name);
                }
            }
        }
        let large = IconSize::Large.cell();
        let bigger = rescale(&store, &screens, large);
        let area = screens[0].local_area();
        with_cell(large, || {
            let points: Vec<Point> = names.iter().map(|n| bigger.find(n).unwrap().1).collect();
            for (i, point) in points.iter().enumerate() {
                assert!(contains(area, *point), "{} {point:?} is on the monitor", names[i]);
                assert!(!overlaps(*point, &points[i + 1..]), "{} {point:?} overlaps", names[i]);
            }
        });
        assert_eq!(bigger.find("0-0"), Some(("A", (12, 12))), "icons that fit stay on their column and row");
        assert_eq!(bigger.find("2-2"), Some(("A", (12 + 2 * large.0, 12 + 2 * large.1))));
        // 8-4 was past the last Large column and row: moved inside.
        assert_ne!(bigger.find("8-4").unwrap().1, (12 + 8 * large.0, 12 + 4 * large.1));
    }

    #[test]
    fn sort_fill_reserve_and_shift() {
        let screens = [screen("A", "DP-1", (0, 0, 300, 300)), screen("B", "DP-2", (300, 0, 300, 300))];
        // 2x2 cells per screen.
        let store = fill(&names(&["1", "2", "3", "4", "5"]), &screens);
        assert_eq!(store.find("1"), Some(("A", (12, 12))));
        assert_eq!(store.find("4"), Some(("A", (140, 140))));
        assert_eq!(store.find("5"), Some(("B", (12, 12))));
        let mut store = store;
        assert!(store.reserve("5", "five"));
        assert!(!store.reserve("1", "five"));
        assert_eq!(store.find("five"), Some(("B", (12, 12))));
        store.shift("A", (10, -2));
        assert_eq!(store.find("1"), Some(("A", (22, 10))));
        assert_eq!(store.find("five"), Some(("B", (12, 12))));
        let mut fresh = Store::default();
        fresh.set("A", "DP-1", "x", (12, 12));
        assert!(place_new(&mut fresh, &screens, &names(&["x", "y"])));
        assert_eq!(fresh.find("y"), Some(("A", (12, 140))));
        assert!(!place_new(&mut fresh, &screens, &names(&["x"])));
    }
}
