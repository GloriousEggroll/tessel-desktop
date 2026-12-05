//! The graphical device bar: one segment per partition or free space,
//! coloured by file system, used space shaded, logical partitions drawn
//! inside their extended one, the selection outlined.

use crate::format;
use gtk::prelude::*;
use gtk::gdk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tessel_disks_engine::model::{Partition, Role};

/// A row of the list and a segment of the bar: a partition or free space,
/// `depth` 1 for what lies inside an extended partition.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub part: Partition,
    pub depth: u8,
}

/// Flatten a `Device::layout` (extended partitions followed by their contents).
pub fn rows(layout: &[Partition]) -> Vec<Row> {
    let mut rows = Vec::new();
    for part in layout {
        rows.push(Row { part: Partition { children: Vec::new(), ..part.clone() }, depth: 0 });
        for child in &part.children {
            rows.push(Row { part: child.clone(), depth: 1 });
        }
    }
    rows
}

/// A segment's horizontal extent and the row it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub row: usize,
    pub x: f64,
    pub width: f64,
    pub depth: u8,
}

pub const MIN_SEGMENT: f64 = 14.0;
const EXTENDED_INSET: f64 = 4.0;

/// Widths proportional to size, at least `MIN_SEGMENT`, filling `width`.
fn spread(sizes: &[u64], x: f64, width: f64) -> Vec<(f64, f64)> {
    if sizes.is_empty() {
        return Vec::new();
    }
    let total: f64 = sizes.iter().map(|s| *s as f64).sum::<f64>().max(1.0);
    let minimum = MIN_SEGMENT.min(width / sizes.len() as f64);
    let mut widths: Vec<f64> = sizes.iter().map(|s| *s as f64 / total * width).collect();
    // Raise tiny ones to the minimum and take the difference from the others.
    for _ in 0..4 {
        let small: f64 = widths.iter().filter(|w| **w <= minimum).count() as f64 * minimum;
        let large: f64 = widths.iter().filter(|w| **w > minimum).sum();
        if large <= 0.0 {
            break;
        }
        let scale = (width - small) / large;
        widths = widths.iter().map(|w| if *w <= minimum { minimum } else { (w * scale).max(minimum) }).collect();
    }
    let mut out = Vec::new();
    let mut position = x;
    for w in widths {
        out.push((position, w));
        position += w;
    }
    out
}

/// Segments for `rows` in a bar `width` wide.
pub fn segments(rows: &[Row], width: f64) -> Vec<Segment> {
    let top: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].depth == 0).collect();
    let sizes: Vec<u64> = top.iter().map(|i| rows[*i].part.size).collect();
    let mut out = Vec::new();
    for (k, (x, w)) in spread(&sizes, 0.0, width).into_iter().enumerate() {
        let index = top[k];
        out.push(Segment { row: index, x, width: w, depth: 0 });
        if rows[index].part.role == Role::Extended {
            let inner: Vec<usize> = (index + 1..rows.len()).take_while(|i| rows[*i].depth == 1).collect();
            let sizes: Vec<u64> = inner.iter().map(|i| rows[*i].part.size).collect();
            let inset = EXTENDED_INSET.min(w / 4.0);
            for (j, (cx, cw)) in spread(&sizes, x + inset, (w - 2.0 * inset).max(0.0)).into_iter().enumerate() {
                out.push(Segment { row: inner[j], x: cx, width: cw, depth: 1 });
            }
        }
    }
    out
}

/// The row under `x` (a logical before its extended partition).
pub fn hit(segments: &[Segment], x: f64) -> Option<usize> {
    segments.iter().filter(|s| x >= s.x && x < s.x + s.width).max_by_key(|s| s.depth).map(|s| s.row)
}

pub fn parse_colour(hex: &str) -> (f64, f64, f64) {
    let hex = hex.trim_start_matches('#');
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("80"), 16).unwrap_or(128) as f64 / 255.0;
    (channel(0), channel(2), channel(4))
}

pub const EXTENDED_COLOUR: &str = "#5fb7d6";

/// Click on the bar: `(row, button, presses, x, y)`.
pub type ClickHandler = Rc<dyn Fn(Option<usize>, u32, i32, f64, f64)>;

pub struct DeviceBar {
    pub area: gtk::DrawingArea,
    pub rows: Rc<RefCell<Vec<Row>>>,
    pub selected: Rc<Cell<Option<usize>>>,
    /// Display names by row (path, "unallocated", "New Partition #1").
    pub names: Rc<RefCell<Vec<String>>>,
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
}

impl DeviceBar {
    pub fn new(on_click: ClickHandler) -> DeviceBar {
        let area = gtk::DrawingArea::builder().hexpand(true).accessible_role(gtk::AccessibleRole::Img).build();
        area.set_content_height(84);
        area.add_css_class("disks-bar");
        area.set_focusable(false);
        let bar = DeviceBar { area, rows: Rc::default(), selected: Rc::default(), names: Rc::default() };
        let (rows, selected, names) = (bar.rows.clone(), bar.selected.clone(), bar.names.clone());
        bar.area.set_draw_func(move |area, cr, width, height| {
            draw(area, cr, width as f64, height as f64, &rows.borrow(), selected.get(), &names.borrow());
        });
        let click = gtk::GestureClick::builder().button(0).build();
        let rows = bar.rows.clone();
        click.connect_pressed(move |gesture, presses, x, y| {
            let Some(widget) = gesture.widget() else { return };
            let found = hit(&segments(&rows.borrow(), widget.width() as f64 - 2.0 * PAD), x - PAD);
            on_click(found, gesture.current_button(), presses, x, y);
        });
        bar.area.add_controller(click);
        bar
    }

    pub fn set(&self, rows: Vec<Row>, names: Vec<String>, selected: Option<usize>) {
        let description = rows.iter().zip(&names).map(|(r, n)| format!("{n} {}", format::size(r.part.size))).collect::<Vec<_>>().join(", ");
        self.area.update_property(&[gtk::accessible::Property::Description(&description)]);
        self.rows.replace(rows);
        self.names.replace(names);
        self.selected.set(selected);
        self.area.queue_draw();
    }

    pub fn select(&self, selected: Option<usize>) {
        self.selected.set(selected);
        self.area.queue_draw();
    }

    /// Segments as currently drawn (tests, hit testing).
    pub fn segments(&self) -> Vec<Segment> { segments(&self.rows.borrow(), self.area.width() as f64 - 2.0 * PAD) }
}

const PAD: f64 = 2.0;

#[allow(deprecated)]
fn draw(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, width: f64, height: f64, rows: &[Row], selected: Option<usize>, names: &[String]) {
    let fg: gdk::RGBA = area.color();
    let (fr, fgg, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
    let inner_w = width - 2.0 * PAD;
    let (top, h) = (PAD, height - 2.0 * PAD);
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    for segment in segments(rows, inner_w) {
        let row = &rows[segment.row];
        let part = &row.part;
        let x = segment.x + PAD + 1.0;
        let w = (segment.width - 2.0).max(1.0);
        let (y, sh) = if segment.depth == 1 { (top + EXTENDED_INSET, h - 2.0 * EXTENDED_INSET) } else { (top, h) };
        if part.role == Role::Extended {
            let (r, g, b) = parse_colour(EXTENDED_COLOUR);
            rounded(cr, x, y, w, sh, 8.0);
            cr.set_source_rgba(r, g, b, 0.12);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(r, g, b, 0.9);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        } else {
            let (r, g, b) = parse_colour(part.fs.colour());
            let free = part.is_free();
            rounded(cr, x, y, w, sh, 6.0);
            cr.set_source_rgba(r, g, b, if free { 0.18 } else { 0.22 });
            let _ = cr.fill();
            if !free {
                if let Some(used) = format::used_of(part) {
                    let fraction = (used as f64 / part.size.max(1) as f64).clamp(0.0, 1.0);
                    cr.save().ok();
                    rounded(cr, x, y, w, sh, 6.0);
                    cr.clip();
                    cr.rectangle(x, y, w * fraction, sh);
                    cr.set_source_rgba(r, g, b, 0.55);
                    let _ = cr.fill();
                    cr.restore().ok();
                }
                cr.save().ok();
                rounded(cr, x, y, w, sh, 6.0);
                cr.clip();
                cr.rectangle(x, y, w, 5.0);
                cr.set_source_rgb(r, g, b);
                let _ = cr.fill();
                cr.restore().ok();
            }
            // Labels: name and size when they fit.
            let name = names.get(segment.row).cloned().unwrap_or_default();
            let lines = [name, format::size(part.size)];
            cr.set_font_size(11.0);
            let fits = lines.iter().all(|l| cr.text_extents(l).map(|e| e.width() + 8.0 < w).unwrap_or(false));
            if fits && sh > 34.0 {
                cr.set_source_rgba(fr, fgg, fb, 0.95);
                for (i, line) in lines.iter().enumerate() {
                    let extents = cr.text_extents(line).unwrap();
                    cr.move_to(x + (w - extents.width()) / 2.0 - extents.x_bearing(), y + sh / 2.0 - 2.0 + i as f64 * 15.0);
                    let _ = cr.show_text(line);
                }
            }
        }
        if selected == Some(segment.row) {
            rounded(cr, x - 0.5, y - 0.5, w + 1.0, sh + 1.0, 7.0);
            cr.set_source_rgba(fr, fgg, fb, 0.95);
            cr.set_line_width(2.5);
            cr.set_dash(&[5.0, 3.0], 0.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
    }
}
