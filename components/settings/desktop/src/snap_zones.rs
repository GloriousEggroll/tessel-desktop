//! The areas of one snap layout as a tree of splits, as KDE's tiling editor
//! (Meta+T) has them: an area is split side by side or top and bottom, any
//! area again, borders are dragged and areas removed. Sizes are whole percent
//! of the screen (tessel-wc's `<region>` units), so neighbours share a border
//! exactly. Equal grids are the presets of the "Layout" drop-down and keep the
//! `{"columns": […], "rows": […]}` form and region names they always had.
use serde_json::{json, Map, Value};
use tessel_displays::labwc::html_escape;

/// The smallest area, in percent of the screen (each way).
pub const MIN_AREA: u32 = 10;
/// The most columns and rows the Columns / Rows buttons give.
pub const MAX_COLUMNS: usize = 6;
pub const MAX_ROWS: usize = 4;
/// The most areas a layout can have.
pub const MAX_AREAS: usize = 24;
/// The deepest nesting of splits a saved layout may have.
const MAX_DEPTH: usize = 8;

/// `count` integer percentages summing to 100; the remainder goes to the
/// middle ones (33/34/33).
pub fn split(count: usize) -> Vec<u32> {
    let count = count.max(1);
    let base = 100 / count as u32;
    let extra = (100 % count as u32) as usize;
    let start = (count - extra) / 2;
    (0..count).map(|i| base + u32::from(i >= start && i < start + extra)).collect()
}

/// Columns: areas side by side (sizes are widths); Rows: one above the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    Columns,
    Rows,
}

impl Axis {
    pub fn other(self) -> Self {
        match self { Self::Columns => Self::Rows, Self::Rows => Self::Columns }
    }

    fn key(self) -> &'static str {
        match self { Self::Columns => "columns", Self::Rows => "rows" }
    }
}

/// A part of the screen, in percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const FULL: Self = Self { x: 0, y: 0, width: 100, height: 100 };

    pub fn start(&self, axis: Axis) -> u32 { if axis == Axis::Columns { self.x } else { self.y } }
    pub fn extent(&self, axis: Axis) -> u32 { if axis == Axis::Columns { self.width } else { self.height } }

    /// The part `offset..offset + size` along `axis`.
    fn part(&self, axis: Axis, offset: u32, size: u32) -> Self {
        match axis {
            Axis::Columns => Self { x: self.x + offset, width: size, ..*self },
            Axis::Rows => Self { y: self.y + offset, height: size, ..*self },
        }
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64 && x < (self.x + self.width) as f64 && y >= self.y as f64 && y < (self.y + self.height) as f64
    }

    pub fn center(&self) -> (f64, f64) { (self.x as f64 + self.width as f64 / 2.0, self.y as f64 + self.height as f64 / 2.0) }
}

/// An area, or a split of one into two or more parts along `axis`; `sizes`
/// are the parts' extents along it and add up to the node's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Zone {
    Area,
    Split { axis: Axis, sizes: Vec<u32>, children: Vec<Zone> },
}

fn min_extent(zone: &Zone, axis: Axis) -> u32 {
    match zone {
        Zone::Area => MIN_AREA,
        Zone::Split { axis: own, children, .. } if *own == axis => children.iter().map(|c| min_extent(c, axis)).sum(),
        Zone::Split { children, .. } => children.iter().map(|c| min_extent(c, axis)).max().unwrap_or(MIN_AREA),
    }
}

/// The node's extent along `axis` changes by `delta` at its end (`at_end`) or start.
fn resize(zone: &mut Zone, axis: Axis, delta: i32, at_end: bool) {
    let Zone::Split { axis: own, sizes, children } = zone else { return };
    if *own != axis {
        for child in children {
            resize(child, axis, delta, at_end);
        }
        return;
    }
    let order: Vec<usize> = if at_end { (0..sizes.len()).rev().collect() } else { (0..sizes.len()).collect() };
    if delta >= 0 {
        let edge = order[0];
        sizes[edge] += delta as u32;
        resize(&mut children[edge], axis, delta, at_end);
        return;
    }
    let mut remaining = delta.unsigned_abs();
    for index in order {
        let slack = sizes[index].saturating_sub(min_extent(&children[index], axis));
        let take = slack.min(remaining);
        if take > 0 {
            sizes[index] -= take;
            resize(&mut children[index], axis, -(take as i32), at_end);
            remaining -= take;
        }
        if remaining == 0 {
            break;
        }
    }
}

/// One-part splits become their part; a split inside one along the same axis joins it.
fn normalize(zone: Zone) -> Zone {
    match zone {
        Zone::Area => Zone::Area,
        Zone::Split { axis, sizes, children } => {
            let mut flat_sizes = Vec::new();
            let mut flat_children = Vec::new();
            for (size, child) in sizes.into_iter().zip(children) {
                match normalize(child) {
                    Zone::Split { axis: inner, sizes, children } if inner == axis => {
                        flat_sizes.extend(sizes);
                        flat_children.extend(children);
                    }
                    child => {
                        flat_sizes.push(size);
                        flat_children.push(child);
                    }
                }
            }
            if flat_children.len() == 1 {
                return flat_children.pop().unwrap();
            }
            Zone::Split { axis, sizes: flat_sizes, children: flat_children }
        }
    }
}

fn count_areas(zone: &Zone) -> usize {
    match zone {
        Zone::Area => 1,
        Zone::Split { children, .. } => children.iter().map(count_areas).sum(),
    }
}

fn check(zone: &Zone, rect: Rect, depth: usize) -> bool {
    match zone {
        Zone::Area => rect.width >= MIN_AREA && rect.height >= MIN_AREA,
        Zone::Split { axis, sizes, children } => {
            if depth >= MAX_DEPTH || children.len() < 2 || sizes.len() != children.len()
                || sizes.iter().sum::<u32>() != rect.extent(*axis) {
                return false;
            }
            let mut offset = 0;
            sizes.iter().zip(children).all(|(size, child)| {
                let part = rect.part(*axis, offset, *size);
                offset += size;
                !matches!(child, Zone::Split { axis: inner, .. } if inner == axis) && check(child, part, depth + 1)
            })
        }
    }
}

fn zone_value(zone: &Zone) -> Value {
    match zone {
        Zone::Area => json!({}),
        Zone::Split { axis, sizes, children } => json!({
            "split": axis.key(), "sizes": sizes, "children": children.iter().map(zone_value).collect::<Vec<_>>()}),
    }
}

fn parse_zone(value: &Value, depth: usize) -> Option<Zone> {
    let object = value.as_object()?;
    let Some(split) = object.get("split") else { return Some(Zone::Area) };
    if depth >= MAX_DEPTH {
        return None;
    }
    let axis = match split.as_str()? { "columns" => Axis::Columns, "rows" => Axis::Rows, _ => return None };
    let sizes: Vec<u32> = object.get("sizes")?.as_array()?.iter()
        .map(|v| v.as_u64().filter(|n| *n <= 100).map(|n| n as u32)).collect::<Option<_>>()?;
    let children = match object.get("children") {
        None => vec![Zone::Area; sizes.len()],
        Some(children) => children.as_array()?.iter().map(|c| parse_zone(c, depth + 1)).collect::<Option<Vec<_>>>()?,
    };
    (children.len() == sizes.len()).then_some(Zone::Split { axis, sizes, children })
}

fn valid_sizes(sizes: &[u32], max: usize) -> bool {
    (1..=max).contains(&sizes.len()) && sizes.iter().all(|s| *s >= MIN_AREA || sizes.len() == 1)
        && sizes.iter().sum::<u32>() == 100
}

/// A border that can be dragged: between parts `index` and `index + 1` of the
/// split at `node`. `all`: a grid's row border, the same one in every column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Divider {
    pub node: Vec<usize>,
    pub index: usize,
    pub axis: Axis,
    pub all: bool,
    /// Where it is along `axis`, and the stretch it spans across it, in percent.
    pub position: u32,
    pub start: u32,
    pub length: u32,
    /// How far it can move.
    pub low: u32,
    pub high: u32,
}

/// One screen's areas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub root: Zone,
}

impl Default for Layout {
    fn default() -> Self { Self { root: Zone::Area } }
}

impl Layout {
    /// Columns of these widths, each with rows of these heights.
    pub fn grid(columns: Vec<u32>, rows: Vec<u32>) -> Self {
        let areas = |count: usize| vec![Zone::Area; count];
        let root = match (columns.len(), rows.len()) {
            (0 | 1, 0 | 1) => Zone::Area,
            (0 | 1, count) => Zone::Split { axis: Axis::Rows, sizes: rows, children: areas(count) },
            (count, 0 | 1) => Zone::Split { axis: Axis::Columns, sizes: columns, children: areas(count) },
            (count, inner) => {
                let column = Zone::Split { axis: Axis::Rows, sizes: rows, children: areas(inner) };
                Zone::Split { axis: Axis::Columns, sizes: columns, children: vec![column; count] }
            }
        };
        Self { root }
    }

    pub fn equal(columns: usize, rows: usize) -> Self {
        Self::grid(split(columns.clamp(1, MAX_COLUMNS)), split(rows.clamp(1, MAX_ROWS)))
    }

    /// A tree in the form [`Layout`] keeps (see `normalize`); a grid of rows
    /// with equal columns becomes columns of rows.
    pub fn from_root(root: Zone) -> Self {
        let root = normalize(root);
        if let Zone::Split { axis: Axis::Rows, sizes: rows, children } = &root {
            if let Some(Zone::Split { axis: Axis::Columns, sizes: columns, .. }) = children.first() {
                let uniform = children.iter().all(|child| matches!(child, Zone::Split { axis: Axis::Columns, sizes, children }
                    if sizes == columns && children.iter().all(|c| *c == Zone::Area)));
                if uniform {
                    return Self::grid(columns.clone(), rows.clone());
                }
            }
        }
        Self { root }
    }

    /// (column widths, row heights) when every column has the same rows.
    pub fn as_grid(&self) -> Option<(Vec<u32>, Vec<u32>)> {
        let leaves = |children: &[Zone]| children.iter().all(|c| *c == Zone::Area);
        match &self.root {
            Zone::Area => Some((vec![100], vec![100])),
            Zone::Split { axis: Axis::Columns, sizes, children } if leaves(children) => Some((sizes.clone(), vec![100])),
            Zone::Split { axis: Axis::Rows, sizes, children } if leaves(children) => Some((vec![100], sizes.clone())),
            Zone::Split { axis: Axis::Columns, sizes, children } => {
                let Some(Zone::Split { axis: Axis::Rows, sizes: rows, .. }) = children.first() else { return None };
                children.iter().all(|child| matches!(child, Zone::Split { axis: Axis::Rows, sizes, children }
                    if sizes == rows && leaves(children))).then(|| (sizes.clone(), rows.clone()))
            }
            Zone::Split { .. } => None,
        }
    }

    /// One area: the screen keeps tessel-wc's halves at the edges.
    pub fn is_default(&self) -> bool { self.root == Zone::Area }

    pub fn valid(&self) -> bool {
        check(&self.root, Rect::FULL, 0) && count_areas(&self.root) <= MAX_AREAS && normalize(self.root.clone()) == self.root
    }

    pub fn area_count(&self) -> usize { count_areas(&self.root) }

    /// Every area with its path (part indices from the top) and place, top-down.
    pub fn areas(&self) -> Vec<(Vec<usize>, Rect)> {
        fn walk(zone: &Zone, rect: Rect, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, Rect)>) {
            match zone {
                Zone::Area => out.push((path.clone(), rect)),
                Zone::Split { axis, sizes, children } => {
                    let mut offset = 0;
                    for (index, (size, child)) in sizes.iter().zip(children).enumerate() {
                        path.push(index);
                        walk(child, rect.part(*axis, offset, *size), path, out);
                        path.pop();
                        offset += size;
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, Rect::FULL, &mut Vec::new(), &mut out);
        out
    }

    /// The area at a point in percent of the screen.
    pub fn area_at(&self, x: f64, y: f64) -> Option<Vec<usize>> {
        let x = x.clamp(0.0, 99.99);
        let y = y.clamp(0.0, 99.99);
        self.areas().into_iter().find(|(_, rect)| rect.contains(x, y)).map(|(path, _)| path)
    }

    pub fn rect_of(&self, path: &[usize]) -> Option<Rect> {
        self.areas().into_iter().find(|(p, _)| p == path).map(|(_, rect)| rect)
    }

    fn node(&self, path: &[usize]) -> Option<&Zone> {
        let mut zone = &self.root;
        for index in path {
            let Zone::Split { children, .. } = zone else { return None };
            zone = children.get(*index)?;
        }
        Some(zone)
    }

    fn node_mut(&mut self, path: &[usize]) -> Option<&mut Zone> {
        let mut zone = &mut self.root;
        for index in path {
            let Zone::Split { children, .. } = zone else { return None };
            zone = children.get_mut(*index)?;
        }
        Some(zone)
    }

    /// The borders that can be dragged, column borders first in a grid.
    pub fn dividers(&self) -> Vec<Divider> {
        fn of(zone: &Zone, rect: Rect, path: &mut Vec<usize>, out: &mut Vec<Divider>) {
            let Zone::Split { axis, sizes, children } = zone else { return };
            let mut position = rect.start(*axis);
            for index in 0..sizes.len() {
                position += sizes[index];
                if index + 1 < sizes.len() {
                    let low = position - (sizes[index] - min_extent(&children[index], *axis).min(sizes[index]));
                    let high = position + (sizes[index + 1] - min_extent(&children[index + 1], *axis).min(sizes[index + 1]));
                    out.push(Divider { node: path.clone(), index, axis: *axis, all: false, position,
                                       start: rect.start(axis.other()), length: rect.extent(axis.other()), low, high });
                }
            }
            let mut offset = 0;
            for (index, (size, child)) in sizes.iter().zip(children).enumerate() {
                path.push(index);
                of(child, rect.part(*axis, offset, *size), path, out);
                path.pop();
                offset += size;
            }
        }
        if let Some((columns, rows)) = self.as_grid().filter(|(c, r)| c.len() > 1 && r.len() > 1) {
            // A grid's row borders run across all columns, as the Columns / Rows buttons made them.
            let column = Layout::grid(vec![100], rows);
            let mut out = Vec::new();
            of(&Layout::grid(columns, vec![100]).root, Rect::FULL, &mut Vec::new(), &mut out);
            let mut rows = Vec::new();
            of(&column.root, Rect::FULL, &mut Vec::new(), &mut rows);
            out.extend(rows.into_iter().map(|d| Divider { node: vec![0], all: true, ..d }));
            return out;
        }
        let mut out = Vec::new();
        of(&self.root, Rect::FULL, &mut Vec::new(), &mut out);
        out
    }

    /// Move a border by `delta` percent; both sides keep at least [`MIN_AREA`]
    /// for every area. False when nothing moved.
    pub fn move_divider(&mut self, divider: &Divider, delta: i32) -> bool {
        let delta = delta.clamp(divider.low as i32 - divider.position as i32, divider.high as i32 - divider.position as i32);
        if delta == 0 {
            return false;
        }
        let nodes: Vec<Vec<usize>> = if divider.all {
            match &self.root {
                Zone::Split { children, .. } => (0..children.len()).map(|i| vec![i]).collect(),
                Zone::Area => return false,
            }
        } else {
            vec![divider.node.clone()]
        };
        let before = self.clone();
        for path in nodes {
            let Some(Zone::Split { axis, sizes, children }) = self.node_mut(&path) else {
                *self = before;
                return false;
            };
            let index = divider.index;
            if *axis != divider.axis || index + 1 >= sizes.len() {
                *self = before;
                return false;
            }
            let (low, high) = (min_extent(&children[index], *axis) as i32 - sizes[index] as i32,
                               sizes[index + 1] as i32 - min_extent(&children[index + 1], *axis) as i32);
            if delta < low || delta > high {
                *self = before;
                return false;
            }
            sizes[index] = (sizes[index] as i32 + delta) as u32;
            sizes[index + 1] = (sizes[index + 1] as i32 - delta) as u32;
            let axis = *axis;
            resize(&mut children[index], axis, delta, true);
            resize(&mut children[index + 1], axis, -delta, false);
        }
        true
    }

    pub fn can_split(&self, path: &[usize], axis: Axis) -> bool {
        matches!(self.node(path), Some(Zone::Area)) && self.area_count() < MAX_AREAS
            && path.len() < MAX_DEPTH && self.rect_of(path).is_some_and(|r| r.extent(axis) >= 2 * MIN_AREA)
    }

    /// Split the area at `path` in two halves along `axis` (side by side for
    /// Columns). Returns the path of the first half.
    pub fn split_area(&mut self, path: &[usize], axis: Axis) -> Option<Vec<usize>> {
        if !self.can_split(path, axis) {
            return None;
        }
        let rect = self.rect_of(path)?;
        let extent = rect.extent(axis);
        let (first, second) = (extent / 2, extent - extent / 2);
        if let Some((index, parent)) = path.split_last().map(|(i, p)| (*i, p.to_vec())) {
            if let Some(Zone::Split { axis: own, sizes, children }) = self.node_mut(&parent) {
                if *own == axis {
                    sizes.splice(index..=index, [first, second]);
                    children.insert(index + 1, Zone::Area);
                    *self = Self::from_root(self.root.clone());
                    return self.area_at(rect.x as f64, rect.y as f64);
                }
            }
        }
        *self.node_mut(path)? = Zone::Split { axis, sizes: vec![first, second], children: vec![Zone::Area, Zone::Area] };
        *self = Self::from_root(self.root.clone());
        self.area_at(rect.x as f64, rect.y as f64)
    }

    pub fn can_remove(&self, path: &[usize]) -> bool { !path.is_empty() && matches!(self.node(path), Some(Zone::Area)) }

    /// Remove the area at `path`; the part before it (else after it) takes
    /// its place. Returns the path of the area now at its centre.
    pub fn remove_area(&mut self, path: &[usize]) -> Option<Vec<usize>> {
        if !self.can_remove(path) {
            return None;
        }
        let rect = self.rect_of(path)?;
        let (index, parent) = path.split_last().map(|(i, p)| (*i, p.to_vec()))?;
        let Some(Zone::Split { axis, sizes, children }) = self.node_mut(&parent) else { return None };
        let size = sizes.remove(index);
        children.remove(index);
        let (neighbour, at_end) = if index > 0 { (index - 1, true) } else { (0, false) };
        sizes[neighbour] += size;
        let axis = *axis;
        resize(&mut children[neighbour], axis, size as i32, at_end);
        *self = Self::from_root(self.root.clone());
        let (x, y) = rect.center();
        self.area_at(x, y)
    }

    /// `<region …/>` lines for `output`. A grid's areas are named
    /// `tessel-<column>-<row>`; other areas by their path.
    pub fn regions(&self, output: &str) -> Vec<String> {
        let name = html_escape(output);
        let line = |id: String, rect: Rect| format!("<region name=\"tessel-{id}\" output=\"{name}\" x=\"{}%\" y=\"{}%\" width=\"{}%\" height=\"{}%\"/>",
                                                     rect.x, rect.y, rect.width, rect.height);
        if let Some((columns, rows)) = self.as_grid() {
            let mut lines = Vec::new();
            let mut x = 0;
            for (column, width) in columns.iter().enumerate() {
                let mut y = 0;
                for (row, height) in rows.iter().enumerate() {
                    lines.push(line(format!("{}-{}", column + 1, row + 1), Rect { x, y, width: *width, height: *height }));
                    y += height;
                }
                x += width;
            }
            return lines;
        }
        self.areas().into_iter().map(|(path, rect)| {
            line(path.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join("-"), rect)
        }).collect()
    }

    /// A saved `{"columns": […], "rows": […]}` or `{"zones": {…}}`; None when it is not valid.
    pub fn from_value(value: &Value) -> Option<Self> {
        if let Some(zones) = value.get("zones") {
            let layout = Self::from_root(parse_zone(zones, 0)?);
            return layout.valid().then_some(layout);
        }
        let sizes = |key: &str| -> Option<Vec<u32>> {
            value.get(key)?.as_array()?.iter().map(|v| v.as_u64().filter(|n| *n <= 100).map(|n| n as u32)).collect()
        };
        let (columns, rows) = (sizes("columns")?, sizes("rows")?);
        if !valid_sizes(&columns, MAX_COLUMNS) || !valid_sizes(&rows, MAX_ROWS) {
            return None;
        }
        let layout = Self::grid(columns, rows);
        layout.valid().then_some(layout)
    }

    /// Write this layout into a saved entry, keeping its other keys.
    pub fn write(&self, entry: &mut Map<String, Value>) {
        match self.as_grid() {
            Some((columns, rows)) => {
                entry.shift_remove("zones");
                entry.insert("columns".into(), json!(columns));
                entry.insert("rows".into(), json!(rows));
            }
            None => {
                entry.shift_remove("columns");
                entry.shift_remove("rows");
                entry.insert("zones".into(), zone_value(&self.root));
            }
        }
    }

    /// The text of an area's size: width, height, or both.
    pub fn size_text(rect: &Rect, percent: &dyn Fn(u32) -> String) -> String {
        match (rect.width == 100, rect.height == 100) {
            (false, true) => percent(rect.width),
            (true, false) => percent(rect.height),
            _ => format!("{} × {}", percent(rect.width), percent(rect.height)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reporter's KDE layout on a 57" super-ultrawide: a wide centre
    /// column with two stacked areas on either side.
    pub fn wide_centre() -> Layout {
        let mut layout = Layout::grid(vec![25, 50, 25], vec![100]);
        layout.split_area(&[0], Axis::Rows).unwrap();
        layout.split_area(&[2], Axis::Rows).unwrap();
        layout
    }

    fn cover(layout: &Layout) -> bool {
        let mut cells = vec![0u8; 100 * 100];
        for (_, rect) in layout.areas() {
            for y in rect.y..rect.y + rect.height {
                for x in rect.x..rect.x + rect.width {
                    cells[(y * 100 + x) as usize] += 1;
                }
            }
        }
        cells.iter().all(|c| *c == 1)
    }

    #[test]
    fn the_wide_centre_layout_is_built_from_splits() {
        let layout = wide_centre();
        assert!(layout.valid());
        assert_eq!(layout.as_grid(), None);
        assert_eq!(layout.areas().into_iter().map(|(_, r)| (r.x, r.y, r.width, r.height)).collect::<Vec<_>>(),
                   [(0, 0, 25, 50), (0, 50, 25, 50), (25, 0, 50, 100), (75, 0, 25, 50), (75, 50, 25, 50)]);
        assert_eq!(layout.regions("DP-1"), [
            "<region name=\"tessel-1-1\" output=\"DP-1\" x=\"0%\" y=\"0%\" width=\"25%\" height=\"50%\"/>",
            "<region name=\"tessel-1-2\" output=\"DP-1\" x=\"0%\" y=\"50%\" width=\"25%\" height=\"50%\"/>",
            "<region name=\"tessel-2\" output=\"DP-1\" x=\"25%\" y=\"0%\" width=\"50%\" height=\"100%\"/>",
            "<region name=\"tessel-3-1\" output=\"DP-1\" x=\"75%\" y=\"0%\" width=\"25%\" height=\"50%\"/>",
            "<region name=\"tessel-3-2\" output=\"DP-1\" x=\"75%\" y=\"50%\" width=\"25%\" height=\"50%\"/>"]);
        assert!(cover(&layout));
        // Saved and read back.
        let mut entry = Map::new();
        entry.insert("note".into(), json!("kept"));
        layout.write(&mut entry);
        assert_eq!(Value::Object(entry.clone()), json!({"note": "kept", "zones": {"split": "columns", "sizes": [25, 50, 25], "children": [
            {"split": "rows", "sizes": [50, 50], "children": [{}, {}]}, {}, {"split": "rows", "sizes": [50, 50], "children": [{}, {}]}]}}));
        assert_eq!(Layout::from_value(&Value::Object(entry)), Some(layout));
    }

    #[test]
    fn grids_keep_their_columns_rows_form_and_region_names() {
        for (columns, rows) in [(1, 1), (3, 1), (1, 3), (3, 2), (6, 4)] {
            let layout = Layout::equal(columns, rows);
            assert!(layout.valid());
            assert_eq!(layout.as_grid(), Some((split(columns), split(rows))));
            let mut entry = Map::new();
            entry.insert("zones".into(), json!({}));
            layout.write(&mut entry);
            assert_eq!(Value::Object(entry), json!({"columns": split(columns), "rows": split(rows)}));
            assert!(cover(&layout));
        }
        let names: Vec<String> = Layout::equal(2, 2).regions("X").iter()
            .map(|l| l.split('"').nth(1).unwrap().to_owned()).collect();
        assert_eq!(names, ["tessel-1-1", "tessel-1-2", "tessel-2-1", "tessel-2-2"]);
        assert!(Layout::equal(1, 3).regions("X")[2].starts_with("<region name=\"tessel-1-3\""));
        // A grid made of rows of columns is the same grid.
        let rows_first = Layout::from_root(Zone::Split { axis: Axis::Rows, sizes: vec![50, 50], children: vec![
            Zone::Split { axis: Axis::Columns, sizes: vec![30, 70], children: vec![Zone::Area, Zone::Area] }; 2] });
        assert_eq!(rows_first, Layout::grid(vec![30, 70], vec![50, 50]));
        // Splitting every area of a column the same way gives a grid again.
        let mut layout = Layout::equal(2, 1);
        layout.split_area(&[0], Axis::Rows).unwrap();
        assert_eq!(layout.as_grid(), None);
        layout.split_area(&[1], Axis::Rows).unwrap();
        assert_eq!(layout, Layout::equal(2, 2));
    }

    #[test]
    fn splitting_and_removing_areas() {
        let mut layout = Layout::default();
        assert!(!layout.can_remove(&[]));
        assert_eq!(layout.split_area(&[], Axis::Columns), Some(vec![0]));
        assert_eq!(layout, Layout::equal(2, 1));
        // A split along the same axis adds a part instead of nesting.
        assert_eq!(layout.split_area(&[1], Axis::Columns), Some(vec![1]));
        assert_eq!(layout, Layout::grid(vec![50, 25, 25], vec![100]));
        assert_eq!(layout.split_area(&[0], Axis::Rows), Some(vec![0, 0]));
        assert!(layout.valid() && cover(&layout));
        // Removing the second area of a split gives its space to the first.
        assert_eq!(layout.remove_area(&[0, 1]), Some(vec![0]));
        assert_eq!(layout, Layout::grid(vec![50, 25, 25], vec![100]));
        // The first one's space goes to the one after it.
        assert_eq!(layout.remove_area(&[0]), Some(vec![0]));
        assert_eq!(layout, Layout::grid(vec![75, 25], vec![100]));
        assert_eq!(layout.remove_area(&[1]), Some(vec![]));
        assert!(layout.is_default());
        // Too small to split; at most MAX_AREAS areas.
        let mut thin = Layout::grid(vec![10, 90], vec![100]);
        assert!(!thin.can_split(&[0], Axis::Columns) && thin.can_split(&[0], Axis::Rows));
        assert_eq!(thin.split_area(&[0], Axis::Columns), None);
        let mut full = Layout::equal(6, 4);
        assert_eq!(full.area_count(), MAX_AREAS);
        assert!(!full.can_split(&[0, 0], Axis::Rows));
        assert_eq!(full.split_area(&[0, 0], Axis::Rows), None);
        assert!(full.remove_area(&[0, 0]).is_some());
        assert_eq!(full.area_count(), MAX_AREAS - 1);
        // Removing from a nested split grows a neighbour that is split itself.
        let mut nested = wide_centre();
        assert_eq!(nested.remove_area(&[1]), Some(vec![0, 1]));
        assert_eq!(nested.areas().into_iter().map(|(_, r)| (r.x, r.y, r.width, r.height)).collect::<Vec<_>>(),
                   [(0, 0, 75, 50), (0, 50, 75, 50), (75, 0, 25, 50), (75, 50, 25, 50)]);
        assert!(nested.valid() && cover(&nested));
    }

    #[test]
    fn borders_move_and_keep_every_area_at_the_smallest_size() {
        let mut layout = Layout::equal(3, 1);
        let dividers = layout.dividers();
        assert_eq!(dividers.len(), 2);
        assert_eq!((dividers[0].position, dividers[0].low, dividers[0].high), (33, 10, 57));
        assert!(layout.move_divider(&dividers[0], 5));
        assert_eq!(layout.as_grid().unwrap().0, [38, 29, 33]);
        assert!(layout.move_divider(&layout.dividers()[0], 50));
        assert_eq!(layout.as_grid().unwrap().0, [57, 10, 33]);
        assert!(!layout.move_divider(&layout.dividers()[0], 1));
        assert!(layout.move_divider(&layout.dividers()[1], 100));
        assert_eq!(layout.as_grid().unwrap().0, [57, 33, 10]);
        assert!(!layout.move_divider(&layout.dividers()[0], 0));
        // A grid's row border is one for all columns.
        let mut grid = Layout::equal(2, 2);
        let rows: Vec<Divider> = grid.dividers().into_iter().filter(|d| d.axis == Axis::Rows).collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].all && rows[0].length == 100);
        assert!(grid.move_divider(&rows[0], -20));
        assert_eq!(grid, Layout::grid(vec![50, 50], vec![30, 70]));
        // In a tree, a column border moves the stacked areas beside it, and a
        // nested one stops where its inner areas would get too small.
        let mut tree = wide_centre();
        let dividers = tree.dividers();
        assert_eq!(dividers.iter().map(|d| (d.axis, d.position, d.start, d.length)).collect::<Vec<_>>(),
                   [(Axis::Columns, 25, 0, 100), (Axis::Columns, 75, 0, 100), (Axis::Rows, 50, 0, 25), (Axis::Rows, 50, 75, 25)]);
        assert!(tree.move_divider(&dividers[0], 5));
        assert!(tree.move_divider(&tree.dividers()[2], -30));
        assert_eq!(tree.areas().into_iter().map(|(_, r)| (r.x, r.y, r.width, r.height)).collect::<Vec<_>>(),
                   [(0, 0, 30, 20), (0, 20, 30, 80), (30, 0, 45, 100), (75, 0, 25, 50), (75, 50, 25, 50)]);
        let mut deep = Layout::grid(vec![50, 50], vec![100]);
        deep.split_area(&[1], Axis::Rows).unwrap();
        deep.split_area(&[1, 0], Axis::Columns).unwrap();
        // The right column holds two areas side by side: it cannot be narrower than 20 %.
        let border = deep.dividers()[0].clone();
        assert_eq!((border.position, border.high), (50, 80));
        assert!(deep.move_divider(&border, 40));
        assert_eq!(deep.areas().into_iter().map(|(_, r)| (r.x, r.width)).collect::<Vec<_>>(), [(0, 80), (80, 10), (90, 10), (80, 20)]);
        assert!(deep.valid() && cover(&deep));
        // Growing it again goes to the area next to the border.
        assert!(deep.move_divider(&deep.dividers()[0], -30));
        assert_eq!(deep.areas().into_iter().map(|(_, r)| (r.x, r.width)).collect::<Vec<_>>(), [(0, 50), (50, 40), (90, 10), (50, 50)]);
    }

    #[test]
    fn invalid_saved_trees_are_refused() {
        for zones in [json!({"split": "columns", "sizes": [50, 40]}),
                      json!({"split": "columns", "sizes": [95, 5]}),
                      json!({"split": "diagonal", "sizes": [50, 50]}),
                      json!({"split": "columns", "sizes": [50, 50], "children": [{}]}),
                      json!({"split": "columns", "sizes": [50, 50], "children": [{}, {"split": "rows", "sizes": [95, 5]}]}),
                      json!("x"), json!([])] {
            assert_eq!(Layout::from_value(&json!({"zones": zones})), None, "{zones}");
        }
        // Too many areas.
        let many = json!({"split": "columns", "sizes": split(5), "children": vec![json!({"split": "rows", "sizes": split(5)}); 5]});
        assert_eq!(Layout::from_value(&json!({"zones": many})), None);
        // Nested same-axis splits and one-part splits are tidied.
        let nested = json!({"zones": {"split": "columns", "sizes": [50, 50], "children": [{}, {"split": "columns", "sizes": [20, 30]}]}});
        assert_eq!(Layout::from_value(&nested), Some(Layout::grid(vec![50, 20, 30], vec![100])));
        assert_eq!(Layout::from_value(&json!({"zones": {}})), Some(Layout::default()));
    }

    #[test]
    fn size_texts() {
        let percent = |v: u32| format!("{v}%");
        assert_eq!(Layout::size_text(&Rect { x: 0, y: 0, width: 25, height: 100 }, &percent), "25%");
        assert_eq!(Layout::size_text(&Rect { x: 0, y: 0, width: 100, height: 40 }, &percent), "40%");
        assert_eq!(Layout::size_text(&Rect { x: 0, y: 0, width: 25, height: 50 }, &percent), "25% × 50%");
    }
}
