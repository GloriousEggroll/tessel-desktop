//! Port of `desktop_icon_layout.py`: place desktop icon cells inside each
//! monitor's available workspace. Positions are keyed by file name, kept as a
//! `serde_json::Map` (insertion order = Python dict order). The desktop now
//! saves them per monitor in monitor-local pixels (`icon_store`); these
//! helpers work on any one coordinate space.

use serde_json::{Map, Value};

pub type Rect = (i64, i64, i64, i64);
pub type Point = (i64, i64);
/// `(monitor geometry, usable icon area)`.
pub type Region = (Rect, Rect);
pub type Positions = Map<String, Value>;

/// The Medium icon cell (the only size before the Icon Size choice).
pub const DEFAULT_CELL: (i64, i64) = (128, 128);

thread_local! {
    /// The cell of the chosen icon size. The desktop lives on the GTK
    /// thread; every test thread starts at Medium.
    static CELL: std::cell::Cell<(i64, i64)> = const { std::cell::Cell::new(DEFAULT_CELL) };
}

/// The icon cell in use now (width, height).
pub fn cell() -> (i64, i64) {
    CELL.with(|c| c.get())
}

/// Use another cell from now on (the desktop's Icon Size).
pub fn set_cell(size: (i64, i64)) {
    CELL.with(|c| c.set(size));
}

/// Run `f` with another cell, then put the previous one back.
pub fn with_cell<T>(size: (i64, i64), f: impl FnOnce() -> T) -> T {
    let previous = cell();
    set_cell(size);
    let result = f();
    set_cell(previous);
    result
}

/// The desktop's Icon Size (`_view_prefs.icon_size`). Medium is the look
/// from before the choice existed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl IconSize {
    pub const ALL: [IconSize; 3] = [IconSize::Small, IconSize::Medium, IconSize::Large];

    /// The saved and requested name.
    pub fn key(self) -> &'static str {
        match self {
            IconSize::Small => "small",
            IconSize::Medium => "medium",
            IconSize::Large => "large",
        }
    }

    pub fn from_key(key: &str) -> Option<IconSize> {
        IconSize::ALL.into_iter().find(|size| size.key() == key)
    }

    /// `steps` sizes larger (negative: smaller), stopping at Small and Large
    /// (Ctrl + mouse wheel).
    pub fn step(self, steps: i32) -> IconSize {
        let index = IconSize::ALL.iter().position(|size| *size == self).unwrap_or(1) as i32;
        IconSize::ALL[(index + steps).clamp(0, IconSize::ALL.len() as i32 - 1) as usize]
    }

    /// A saved value: anything but a known name is Medium.
    pub fn from_value(value: Option<&Value>) -> IconSize {
        value.and_then(Value::as_str).and_then(IconSize::from_key).unwrap_or_default()
    }

    /// One icon's cell on the grid (width, height).
    pub fn cell(self) -> (i64, i64) {
        match self {
            IconSize::Small => (96, 104),
            IconSize::Medium => DEFAULT_CELL,
            IconSize::Large => (160, 168),
        }
    }

    /// The icon's size in pixels.
    pub fn icon_pixels(self) -> i32 {
        match self {
            IconSize::Small => 48,
            IconSize::Medium => 64,
            IconSize::Large => 96,
        }
    }

    /// The label's widest line, in characters (two lines at most).
    pub fn label_chars(self) -> i32 {
        match self {
            IconSize::Small => 11,
            IconSize::Medium => 14,
            IconSize::Large => 18,
        }
    }
}
/// Keep the icon grid (and its labels) off the very edge of the usable area.
pub const EDGE_MARGIN: i64 = 12;

pub fn inset(area: Rect) -> Rect {
    inset_by(area, EDGE_MARGIN)
}

pub fn inset_by(area: Rect, margin: i64) -> Rect {
    let (x, y, width, height) = area;
    (x + margin, y + margin, (width - 2 * margin).max(0), (height - 2 * margin).max(0))
}

/// The whole cells of an inset area, from its top-left corner: the area
/// icons are saved and laid out in. Saved points stay on the grid they
/// always had (`x + column * cell`); what is left over past the last whole
/// cell is not a place of its own, the screen spreads the cells over it
/// ([`to_screen`]).
pub fn grid_area(area: Rect) -> Rect {
    let (x, y, width, height) = area;
    let size = cell();
    (x, y, width.div_euclid(size.0).max(0) * size.0, height.div_euclid(size.1).max(0) * size.1)
}

/// The usable area of a monitor (workarea) as the icon grid: inset by the
/// edge margin, then whole cells.
pub fn icon_area(usable: Rect) -> Rect {
    grid_area(inset(usable))
}

/// How much farther apart the columns (rows) are on screen than on the
/// grid: the first sits at the inset area's start, the last at its end, so
/// the space left over by the whole cells is shared out between them
/// instead of being a dead strip on the right (bottom) (#132).
fn stretch(length: i64, size: i64) -> f64 {
    let count = length.div_euclid(size.max(1));
    if count < 2 {
        return 1.0;
    }
    (length - size) as f64 / ((count - 1) * size) as f64
}

/// A saved (grid) point where it shows in the inset `area`: column 0 and
/// row 0 stay put, the last column and row end at the area's far edges.
pub fn to_screen(point: Point, area: Rect) -> Point {
    let size = cell();
    let along = |value: i64, origin: i64, length: i64, size: i64| origin + ((value - origin) as f64 * stretch(length, size)).round() as i64;
    (along(point.0, area.0, area.2, size.0), along(point.1, area.1, area.3, size.1))
}

/// A point on screen back on the grid ([`to_screen`] reversed: grid points
/// come back exactly).
pub fn from_screen(point: Point, area: Rect) -> Point {
    let size = cell();
    let along = |value: i64, origin: i64, length: i64, size: i64| origin + ((value - origin) as f64 / stretch(length, size)).round() as i64;
    (along(point.0, area.0, area.2, size.0), along(point.1, area.1, area.3, size.1))
}

/// The grid cell under a point on screen in the inset `area` (see
/// [`to_screen`]): a point in the edge margin or past the last whole cell
/// gets the nearest cell.
pub fn cell_at(point: Point, area: Rect) -> Point {
    let size = cell();
    // The last column (row) that starts at or before the point on screen.
    let along = |value: i64, origin: i64, length: i64, size: i64| {
        let count = length.div_euclid(size.max(1)).max(1);
        let scale = stretch(length, size);
        let start = |index: i64| origin + (index as f64 * size as f64 * scale).round() as i64;
        let mut index = ((value - origin) as f64 / (size as f64 * scale)).floor() as i64;
        index = index.clamp(0, count - 1);
        while index + 1 < count && start(index + 1) <= value {
            index += 1;
        }
        while index > 0 && start(index) > value {
            index -= 1;
        }
        origin + index * size
    };
    (along(point.0, area.0, area.2, size.0), along(point.1, area.1, area.3, size.1))
}

pub fn contains(area: Rect, point: Point) -> bool {
    contains_sized(area, point, cell())
}

pub fn contains_sized(area: Rect, point: Point, size: (i64, i64)) -> bool {
    let (x, y, width, height) = area;
    let (px, py) = point;
    x <= px && y <= py && px + size.0 <= x + width && py + size.1 <= y + height
}

pub fn clamp_point(point: Point, area: Rect) -> Point {
    let (x, y, width, height) = area;
    let size = cell();
    (x.max(point.0.min(x + (width - size.0).max(0))), y.max(point.1.min(y + (height - size.1).max(0))))
}

/// [`clamp_point`], then each coordinate the clamp had to move lands on the
/// area's cell grid (the last whole cell), so an icon pushed back on screen
/// lines up with its neighbours instead of sitting part-way between rows.
/// Issue #32: a new scale (1.5) or a bar makes the area shorter than the
/// saved rows, and the clamped icon was drawn over the row above it.
pub fn clamp_to_cells(point: Point, area: Rect) -> Point {
    let clamped = clamp_point(point, area);
    let onto = |value: i64, moved: i64, origin: i64, size: i64| if moved == value { value } else { origin + (moved - origin).div_euclid(size) * size };
    let size = cell();
    (onto(point.0, clamped.0, area.0, size.0), onto(point.1, clamped.1, area.1, size.1))
}

/// Column-major cells of an area.
pub fn cells(area: Rect) -> impl Iterator<Item = Point> {
    let (x, y, width, height) = area;
    let size = cell();
    let columns = (width.div_euclid(size.0)).max(0);
    let rows = (height.div_euclid(size.1)).max(0);
    (0..columns).flat_map(move |column| (0..rows).map(move |row| (x + column * size.0, y + row * size.1)))
}

pub fn overlaps<'a>(point: Point, occupied: impl IntoIterator<Item = &'a Point>) -> bool {
    let size = cell();
    occupied.into_iter().any(|&(px, py)| (point.0 - px).abs() < size.0 && (point.1 - py).abs() < size.1)
}

/// A point on one grid moved to the same place on another, measured from the
/// area's corner `origin`: an icon on column 3, row 2 stays on column 3, row
/// 2 (and one placed freely keeps its share of a cell). Going back to the
/// first grid gives the grid points back exactly.
pub fn rescale_point(point: Point, origin: Point, from: (i64, i64), to: (i64, i64)) -> Point {
    let along = |value: i64, origin: i64, from: i64, to: i64| origin + ((value - origin) as f64 * to as f64 / from.max(1) as f64).round() as i64;
    (along(point.0, origin.0, from.0, to.0), along(point.1, origin.1, from.1, to.1))
}

/// A saved position as Python's validation sees it: a 2-list of finite
/// int/float (never bool) values, truncated like `int()`.
pub fn point_of(value: &Value) -> Option<Point> {
    let items = value.as_array()?;
    if items.len() != 2 {
        return None;
    }
    let mut out = [0i64; 2];
    for (slot, item) in out.iter_mut().zip(items) {
        let Value::Number(number) = item else { return None };
        *slot = if let Some(int) = number.as_i64() {
            int
        } else {
            let float = number.as_f64()?;
            if !float.is_finite() {
                return None;
            }
            float.trunc() as i64
        };
    }
    // Python ints are unbounded; keep arithmetic on huge saved values
    // overflow-free (they are clamped onto a monitor anyway).
    const LIMIT: i64 = 1 << 40;
    Some((out[0].clamp(-LIMIT, LIMIT), out[1].clamp(-LIMIT, LIMIT)))
}

pub fn point_value(point: Point) -> Value {
    Value::Array(vec![point.0.into(), point.1.into()])
}

fn occupied(positions: &Positions) -> Vec<Point> {
    positions.values().filter_map(point_of).collect()
}

/// Scan monitors vertically, avoiding screen gaps and occupied cells.
pub fn next_slot(positions: &Positions, regions: &[Region]) -> Point {
    next_slot_among(&occupied(positions), regions)
}

pub fn next_slot_among(occupied: &[Point], regions: &[Region]) -> Point {
    for (_geometry, area) in regions {
        for point in cells(*area) {
            if !overlaps(point, occupied) {
                return point;
            }
        }
    }
    // A completely full desktop cannot offer a non-overlapping cell. Keep new
    // items reachable on a real monitor instead of placing them off-screen.
    match regions.last() {
        Some((_, area)) => clamp_point((area.0 + area.2, area.1 + area.3), *area),
        None => (0, 0),
    }
}

fn shifted(value: &Value, delta: i64) -> Value {
    match value {
        Value::Number(n) if n.as_i64().is_some() => (n.as_i64().unwrap() + delta).into(),
        Value::Number(n) => serde_json::Number::from_f64(n.as_f64().unwrap_or(0.0) + delta as f64).map(Value::Number).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

/// Move every cell on a monitor by that monitor's workarea offset, so a bar
/// changing edges carries the whole arrangement with it.
pub fn shift_positions(positions: &Positions, moves: &[(Rect, (i64, i64))]) -> Positions {
    let mut result = Map::new();
    for (name, value) in positions {
        let mut value = value.clone();
        if let Some(point) = point_of(&value) {
            for (geometry, (dx, dy)) in moves {
                if contains_sized(*geometry, point, (1, 1)) {
                    let items = value.as_array().unwrap();
                    value = Value::Array(vec![shifted(&items[0], *dx), shifted(&items[1], *dy)]);
                    break;
                }
            }
        }
        result.insert(name.clone(), value);
    }
    result
}

/// Move only obscured/off-screen cells, retaining their monitor if possible.
pub fn constrain_positions(positions: &Positions, regions: &[Region]) -> Positions {
    if regions.is_empty() {
        return positions.clone();
    }
    let normalized: Vec<(String, Point)> = positions.iter().filter_map(|(name, value)| point_of(value).map(|p| (name.clone(), p))).collect();
    let mut result: Vec<(String, Point)> = normalized
        .iter()
        .filter(|(_, point)| regions.iter().any(|(_, area)| contains(*area, *point)))
        .cloned()
        .collect();
    for (name, point) in &normalized {
        if result.iter().any(|(known, _)| known == name) {
            continue;
        }
        let own = regions.iter().find(|(geometry, _)| contains_sized(*geometry, *point, (1, 1))).copied().unwrap_or_else(|| {
            let distance = |region: &Region| {
                let clamped = clamp_point(*point, region.1);
                (point.0 - clamped.0).pow(2) + (point.1 - clamped.1).pow(2)
            };
            // `min` keeps the first of equal candidates.
            let mut best = regions[0];
            for region in &regions[1..] {
                if distance(region) < distance(&best) {
                    best = *region;
                }
            }
            best
        });
        let mut candidate = clamp_to_cells(*point, own.1);
        let taken: Vec<Point> = result.iter().map(|(_, p)| *p).collect();
        if overlaps(candidate, &taken) {
            let mut order = vec![own];
            order.extend(regions.iter().filter(|region| **region != own).copied());
            candidate = next_slot_among(&taken, &order);
        }
        result.push((name.clone(), candidate));
    }
    result.into_iter().map(|(name, point)| (name, point_value(point))).collect()
}

#[cfg(test)]
mod tests {
    //! test_desktop_icon_layout.py, 1:1.
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> Positions {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn grid_keeps_a_margin_from_every_edge() {
        assert!(EDGE_MARGIN >= 12);
        let area = inset((0, 40, 1920, 1000));
        assert_eq!(area, (EDGE_MARGIN, 40 + EDGE_MARGIN, 1920 - 2 * EDGE_MARGIN, 1000 - 2 * EDGE_MARGIN));
        assert_eq!(cells(area).next(), Some((EDGE_MARGIN, 40 + EDGE_MARGIN)));
        assert_eq!(inset((0, 0, 10, 10)), (EDGE_MARGIN, EDGE_MARGIN, 0, 0));
    }

    #[test]
    fn bar_moving_edges_carries_the_whole_arrangement() {
        let (left, right) = ((0, 0, 1920, 1080), (1920, 0, 1920, 1080));
        let positions = map(json!({"a": [0, 0], "b": [0, 128], "c": [128, 0], "other": [1920, 0]}));
        let moved = shift_positions(&positions, &[(left, (70, 32))]);
        assert_eq!(Value::Object(moved.clone()), json!({"a": [70, 32], "b": [70, 160], "c": [198, 32], "other": [1920, 0]}));
        let regions = [(left, (70, 32, 1850, 1048)), (right, right)];
        assert_eq!(constrain_positions(&moved, &regions), moved);
    }

    #[test]
    fn all_edges_reflow_obscured_cells_without_moving_other_monitor() {
        let full = (0, 0, 1024, 768);
        let other = (1180, -100, 800, 600);
        for (edge, area, blocked) in [
            ("top", (0, 52, 1024, 716), (0, 0)),
            ("bottom", (0, 0, 1024, 716), (0, 640)),
            ("left", (52, 0, 972, 768), (0, 0)),
            ("right", (0, 0, 972, 768), (896, 0)),
        ] {
            let positions = map(json!({"obscured": [blocked.0, blocked.1], "clear": [256, 256], "other": [1308, 28]}));
            let result = constrain_positions(&positions, &[(full, area), (other, other)]);
            assert!(contains(area, point_of(&result["obscured"]).unwrap()), "{edge}");
            assert_eq!(result["clear"], positions["clear"], "{edge}");
            assert_eq!(result["other"], positions["other"], "{edge}");
            assert_eq!(positions["obscured"], json!([blocked.0, blocked.1]), "Input must remain unchanged");
        }
    }

    #[test]
    fn floating_gap_increase_reflows_only_newly_obscured_cells() {
        let full = (0, 0, 1024, 768);
        let positions = map(json!({"near_panel": [128, 40], "clear": [384, 256]}));
        let result = constrain_positions(&positions, &[(full, (0, 52, 1024, 716))]);
        assert_eq!(result["near_panel"], json!([128, 52]));
        assert_eq!(result["clear"], positions["clear"]);
        assert_eq!(constrain_positions(&result, &[(full, full)]), result, "Releasing a reservation must not shuffle valid icons");
    }

    #[test]
    fn new_cells_fill_real_workareas_instead_of_gaps() {
        let left = ((-700, -200, 512, 384), (-648, -200, 460, 384));
        let right = ((100, 50, 512, 384), (100, 102, 512, 332));
        let mut positions = Positions::new();
        let capacity = cells(left.1).count() + cells(right.1).count();
        for index in 0..capacity {
            let point = next_slot(&positions, &[left, right]);
            assert!([left, right].iter().any(|region| contains(region.1, point)));
            assert!(!overlaps(point, &occupied(&positions)));
            positions.insert(index.to_string(), point_value(point));
        }
        assert_eq!(positions["0"], json!([-648, -200]));
        assert!(contains(right.1, next_slot(&positions, &[left, right])), "Even a full desktop must keep new icons reachable");
    }

    #[test]
    fn reflow_avoids_existing_cells_and_prefers_original_monitor() {
        let left = ((0, 0, 768, 512), (0, 52, 768, 460));
        let right = ((768, 0, 768, 512), (768, 0, 768, 512));
        let result = constrain_positions(&map(json!({"fixed": [0, 52], "obscured": [0, 0]})), &[left, right]);
        assert_eq!(result["fixed"], json!([0, 52]));
        let obscured = point_of(&result["obscured"]).unwrap();
        assert!(contains(left.1, obscured));
        assert!(!overlaps(obscured, &[(0, 52)]));
    }

    #[test]
    fn offscreen_and_invalid_saved_positions_do_not_break_layout() {
        let full = (0, 0, 768, 512);
        // NaN cannot be stored in a serde_json value (Python's float("nan")
        // case); point_of rejects it below. Other malformed shapes drop too.
        let positions = map(json!({"removed_monitor": [3000, 800], "string": "bad", "bool": [true, 0], "short": [1], "huge": [1e300, 0]}));
        let result = constrain_positions(&positions, &[(full, (0, 40, 768, 472))]);
        assert_eq!(result.keys().cloned().collect::<Vec<_>>(), ["removed_monitor", "huge"]);
        assert!(contains((0, 40, 768, 472), point_of(&result["removed_monitor"]).unwrap()));
        assert!(point_of(&json!([f64::NAN, 0])).is_none());
    }

    #[test]
    fn icons_pushed_back_on_screen_stay_on_the_grid() {
        // #32: rows saved on a taller desktop (scale 1.0, no dock), shown at
        // 1.5 with a bottom dock: the last rows must not overlap the rows above.
        let full = (0, 0, 2560, 1440);
        let area = inset((0, 0, 2560, 1440 - 46));
        let rows = |y: i64| (y - area.1).rem_euclid(cell().1) == 0;
        let positions = map(json!({"above": [12, 12 + 9 * 128], "below": [12, 12 + 14 * 128], "right": [3000, 12 + 128]}));
        let result = constrain_positions(&positions, &[(full, area)]);
        let below = point_of(&result["below"]).unwrap();
        assert!(contains(area, below) && rows(below.1), "{below:?}");
        assert_eq!(below.0, 12, "only the moved coordinate snaps");
        assert!(!overlaps(below, &[(12, 12 + 9 * 128)]));
        let right = point_of(&result["right"]).unwrap();
        assert!(contains(area, right) && (right.0 - area.0).rem_euclid(cell().0) == 0 && right.1 == 12 + 128, "{right:?}");
        // Unmoved coordinates keep a free placement.
        assert_eq!(clamp_to_cells((50, 70), area), (50, 70));
        assert_eq!(clamp_to_cells((50, 5000), area), (50, area.1 + (area.3 / cell().1 - 1) * cell().1));
        assert_eq!(clamp_to_cells((-9, 70), (0, 0, 100, 100)), (0, 0), "an area smaller than a cell keeps its origin");
    }

    #[test]
    fn icon_sizes_parse_and_medium_is_the_old_look() {
        assert_eq!(IconSize::default(), IconSize::Medium);
        assert_eq!((IconSize::Medium.step(1), IconSize::Medium.step(-1)), (IconSize::Large, IconSize::Small), "Ctrl + wheel");
        assert_eq!((IconSize::Large.step(1), IconSize::Small.step(-1), IconSize::Small.step(5)), (IconSize::Large, IconSize::Small, IconSize::Large), "stops at the ends");
        assert_eq!((IconSize::Medium.cell(), IconSize::Medium.icon_pixels(), IconSize::Medium.label_chars()), (DEFAULT_CELL, 64, 14));
        assert_eq!(cell(), DEFAULT_CELL, "a new thread starts at Medium");
        for size in IconSize::ALL {
            assert_eq!(IconSize::from_key(size.key()), Some(size));
            assert_eq!(IconSize::from_value(Some(&json!(size.key()))), size);
        }
        for value in [None, Some(json!("huge")), Some(json!(1)), Some(json!(null)), Some(json!("Large"))] {
            assert_eq!(IconSize::from_value(value.as_ref()), IconSize::Medium, "{value:?}");
        }
        // Bigger icons get bigger cells and wider labels.
        let [small, medium, large] = IconSize::ALL;
        assert!(small.cell().0 < medium.cell().0 && medium.cell().0 < large.cell().0);
        assert!(small.cell().1 < medium.cell().1 && medium.cell().1 < large.cell().1);
        assert!(small.icon_pixels() < medium.icon_pixels() && medium.icon_pixels() < large.icon_pixels());
        assert!(small.label_chars() < medium.label_chars() && medium.label_chars() < large.label_chars());
        for size in IconSize::ALL {
            // Icon, 8 px spacing, two label lines (about 18 px each) and the highlight fit.
            assert!(size.icon_pixels() as i64 + 8 + 2 * 18 + 6 <= size.cell().1, "{size:?}");
            // About 8 px a character: the label stays inside its cell.
            assert!(size.label_chars() as i64 * 8 <= size.cell().0, "{size:?}");
        }
    }

    #[test]
    fn the_grid_follows_the_chosen_cell() {
        let area = (12, 12, 1000, 700);
        let large = IconSize::Large.cell();
        with_cell(large, || {
            assert_eq!(cell(), large);
            assert_eq!(cells(area).take(2).collect::<Vec<_>>(), [(12, 12), (12, 12 + large.1)]);
            assert_eq!(cells(area).count() as i64, (1000 / large.0) * (700 / large.1));
            assert!(overlaps((12, 12 + 128), &[(12, 12)]), "128 px apart is inside one Large cell");
            assert_eq!(clamp_to_cells((12, 5000), area), (12, 12 + (700 / large.1 - 1) * large.1));
        });
        assert_eq!(cell(), DEFAULT_CELL, "with_cell puts the old cell back");
        assert!(!overlaps((12, 12 + 128), &[(12, 12)]));
    }

    #[test]
    fn rescaled_points_keep_their_column_and_row() {
        let origin = (12, 40);
        let (medium, large, small) = (IconSize::Medium.cell(), IconSize::Large.cell(), IconSize::Small.cell());
        let point = (12 + 3 * 128, 40 + 2 * 128);
        assert_eq!(rescale_point(point, origin, medium, large), (12 + 3 * large.0, 40 + 2 * large.1));
        assert_eq!(rescale_point(point, origin, medium, small), (12 + 3 * small.0, 40 + 2 * small.1));
        for to in [large, small] {
            assert_eq!(rescale_point(rescale_point(point, origin, medium, to), origin, to, medium), point, "and back");
        }
        assert_eq!(rescale_point(origin, origin, medium, large), origin);
        // Off the grid: the same share of a cell.
        assert_eq!(rescale_point((12 + 64, 40), origin, medium, large), (12 + 80, 40));
    }

    /// #132's screen: 2560 x 1440, a bottom bar (46 px reserved).
    const REPORT: Rect = (0, 0, 2560, 1440 - 46);

    #[test]
    fn a_drop_in_the_far_right_strip_lands_in_the_last_column() {
        // The grid used to end at 12 + 19 * 128 = 2444: dropping past it put
        // the icon back on column 18 at x 2316, 116 px from the screen edge.
        let screen = inset(REPORT);
        let grid = grid_area(screen);
        assert_eq!(grid, (12, 12, 19 * 128, 10 * 128));
        let last = (12 + 18 * 128, 12);
        for x in [2450, 2500, 2540, 2559, 2420, 2421] {
            assert_eq!(cell_at((x, 40), screen), last, "pointer at x {x}");
        }
        assert_eq!(to_screen(last, screen), (2560 - 12 - 128, 12), "it shows at the right edge");
        // Every point on screen is in some cell: the one under it.
        for column in 0..19 {
            let (left, _) = to_screen((12 + column * 128, 12), screen);
            let (next, _) = if column < 18 { to_screen((12 + (column + 1) * 128, 12), screen) } else { (2560, 0) };
            for x in [left, left + 64, left + 127, next - 1] {
                assert_eq!(cell_at((x, 700), screen).0, 12 + column * 128, "x {x} is on column {column}");
            }
        }
        // And the top-left cell under a pointer anywhere in its corner.
        for point in [(0, 0), (12, 12), (100, 100), (139, 139), (5, 130)] {
            assert_eq!(cell_at(point, screen), (12, 12), "{point:?}");
        }
    }

    #[test]
    fn the_grid_fills_the_screen_with_balanced_margins() {
        for size in IconSize::ALL {
            with_cell(size.cell(), || {
                for usable in [REPORT, (0, 0, 1920, 1080), (0, 52, 1024, 716), (1920, 0, 1280, 1024 - 70), (0, 0, 3840, 2160)] {
                    let screen = inset(usable);
                    let grid = grid_area(screen);
                    let (columns, rows) = (grid.2 / cell().0, grid.3 / cell().1);
                    let first = to_screen((grid.0, grid.1), screen);
                    let last = to_screen((grid.0 + (columns - 1) * cell().0, grid.1 + (rows - 1) * cell().1), screen);
                    // The same margin on the left and right, top and bottom.
                    assert_eq!(first.0 - usable.0, EDGE_MARGIN, "{size:?} {usable:?}");
                    assert_eq!(first.1 - usable.1, EDGE_MARGIN, "{size:?} {usable:?}");
                    assert_eq!(usable.0 + usable.2 - (last.0 + cell().0), EDGE_MARGIN, "{size:?} {usable:?} right");
                    assert_eq!(usable.1 + usable.3 - (last.1 + cell().1), EDGE_MARGIN, "{size:?} {usable:?} bottom");
                    // Neighbours never overlap on screen, and grid points come back exactly.
                    for column in 0..columns {
                        for row in 0..rows {
                            let point = (grid.0 + column * cell().0, grid.1 + row * cell().1);
                            let shown = to_screen(point, screen);
                            assert_eq!(from_screen(shown, screen), point);
                            assert_eq!(cell_at(shown, screen), point);
                            if column > 0 {
                                assert!(shown.0 - to_screen((point.0 - cell().0, point.1), screen).0 >= cell().0);
                            }
                        }
                    }
                }
            });
        }
        // A screen narrower than two cells is not stretched.
        assert_eq!(to_screen((12, 12), (12, 12, 200, 100)), (12, 12));
        assert_eq!(to_screen((50, 60), (12, 12, 200, 100)), (50, 60));
    }

    #[test]
    fn saved_positions_keep_their_cells_after_the_update() {
        // Saved points are on the same grid as before (`12 + n * 128` from
        // the workarea's corner): nothing is rewritten, the cells only show
        // farther apart. One saved past the last whole cell (free placement)
        // moves onto the last column, which shows where it was.
        let screen = inset(REPORT);
        let grid = grid_area(screen);
        let positions = map(json!({"trash:///": [12, 12], "a": [12 + 5 * 128, 12 + 3 * 128], "last": [12 + 18 * 128, 12 + 9 * 128], "free": [2400, 300]}));
        let result = constrain_positions(&positions, &[((0, 0, 2560, 1440), grid)]);
        for name in ["trash:///", "a", "last"] {
            assert_eq!(result[name], positions[name], "{name}");
        }
        assert_eq!(result["free"], json!([12 + 18 * 128, 300]));
        assert_eq!(to_screen((12 + 18 * 128, 300), screen).0, 2420);
        assert_eq!(to_screen((12, 12), screen), (12, 12), "the first cell stays in the corner");
    }

    #[test]
    fn floats_truncate_like_int() {
        assert_eq!(point_of(&json!([12.9, -3.7])), Some((12, -3)));
        assert_eq!(point_of(&json!([1, "2"])), None);
    }
}
