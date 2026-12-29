//! The snap layout editor: a screen's areas drawn to scale, a button for each
//! area (click to choose it), draggable borders between them and the actions
//! for the chosen area. The Snap layouts card shows one small; "Edit on
//! screen" shows one over the whole screen it edits, like KDE's Meta+T editor.
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use tessel_core::tr;

use super::zones::{Axis, Divider, Layout, Rect};

/// When a change is saved: now, after the keyboard debounce, or at the end of a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Now,
    Debounced,
    Later,
}

pub type Changed = Rc<dyn Fn(Layout, When)>;

pub struct ZoneEditor {
    pub overlay: gtk::Overlay,
    pub area: gtk::DrawingArea,
    /// The actions for the chosen area.
    pub actions: gtk::Box,
    pub split_columns: gtk::Button,
    pub split_rows: gtk::Button,
    pub remove: gtk::Button,
    layout: RefCell<Layout>,
    /// What the children were built for.
    shape: RefCell<String>,
    selected: RefCell<Option<Vec<usize>>>,
    dividers: RefCell<Vec<(Divider, gtk::Separator)>>,
    zones: RefCell<Vec<(Vec<usize>, Rect, gtk::Button, gtk::Label)>>,
    drag: RefCell<Option<(usize, Layout)>>,
    changed: RefCell<Option<Changed>>,
    /// Border handle width and the space around each drawn area, in pixels.
    handle: i32,
    inset: f64,
    me: Weak<Self>,
}

fn accessible_label(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
}

fn percent(value: u32) -> String { tr!("{value1}%", value1 = value) }

impl ZoneEditor {
    /// `large`: the full-screen editor (wider handles, bigger text).
    pub fn new(large: bool) -> Rc<Self> {
        let area = gtk::DrawingArea::new();
        accessible_label(&area, &tr!("Preview"));
        let overlay = gtk::Overlay::builder().css_classes(["tessel-snap-preview"]).build();
        if large {
            overlay.add_css_class("tessel-snap-large");
        }
        overlay.set_child(Some(&area));
        let button = |label: String, tooltip: String| {
            let button = gtk::Button::builder().label(label).sensitive(false).build();
            button.set_tooltip_text(Some(&tooltip));
            button
        };
        let split_columns = button(tr!("Split side by side"), tr!("Split the chosen area into a left and a right half"));
        let split_rows = button(tr!("Split top and bottom"), tr!("Split the chosen area into a top and a bottom half"));
        let remove = button(tr!("Remove area"), tr!("Remove the chosen area; the area beside it takes its place"));
        let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        for widget in [&split_columns, &split_rows, &remove] {
            actions.append(widget);
        }
        let this = Rc::new_cyclic(|me| Self {
            overlay, area, actions, split_columns, split_rows, remove, layout: RefCell::default(), shape: RefCell::default(),
            selected: RefCell::default(), dividers: RefCell::default(), zones: RefCell::default(), drag: RefCell::default(),
            changed: RefCell::default(), handle: if large { 24 } else { 12 }, inset: if large { 8.0 } else { 4.0 }, me: me.clone(),
        });
        this.connect();
        this.set_layout(&Layout::default());
        this
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.area.set_draw_func(move |area, context, width, height| {
            if let Some(this) = weak.upgrade() {
                this.draw(area, context, width as f64, height as f64);
            }
        });
        let weak = Rc::downgrade(self);
        self.overlay.connect_get_child_position(move |_, child| weak.upgrade().and_then(|this| this.child_position(child)));
        let drag = gtk::GestureDrag::new();
        // Before the area buttons, so a press on a border drags it.
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            if weak.upgrade().is_some_and(|this| this.begin_drag(x, y)) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
            } else {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(this) = weak.upgrade() {
                this.update_drag(dx, dy);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                this.end_drag();
            }
        });
        self.overlay.add_controller(drag);
        for (button, axis) in [(&self.split_columns, Some(Axis::Columns)), (&self.split_rows, Some(Axis::Rows)), (&self.remove, None)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    match axis {
                        Some(axis) => this.split_selected(axis),
                        None => this.remove_selected(),
                    };
                }
            });
        }
    }

    pub fn connect_changed(&self, changed: Changed) { self.changed.replace(Some(changed)); }

    pub fn layout(&self) -> Layout { self.layout.borrow().clone() }
    pub fn selected(&self) -> Option<Vec<usize>> { self.selected.borrow().clone() }
    pub fn dragging(&self) -> bool { self.drag.borrow().is_some() }

    /// The border handles with the axis and their number along it.
    pub fn dividers(&self) -> Vec<(Axis, usize, gtk::Separator)> {
        let mut counts = [0usize; 2];
        self.dividers.borrow().iter().map(|(divider, separator)| {
            let slot = &mut counts[usize::from(divider.axis == Axis::Rows)];
            *slot += 1;
            (divider.axis, *slot - 1, separator.clone())
        }).collect()
    }

    pub fn zone_buttons(&self) -> Vec<(Vec<usize>, gtk::Button)> {
        self.zones.borrow().iter().map(|(path, _, button, _)| (path.clone(), button.clone())).collect()
    }

    pub fn size_labels(&self) -> Vec<String> { self.zones.borrow().iter().map(|(_, _, _, l)| l.text().to_string()).collect() }

    /// What is drawn: the default shows tessel-wc's two halves, both standing for the whole screen.
    fn shown(&self) -> Vec<(Vec<usize>, Rect)> {
        let layout = self.layout.borrow();
        if layout.is_default() {
            Layout::equal(2, 1).areas().into_iter().map(|(_, rect)| (Vec::new(), rect)).collect()
        } else {
            layout.areas()
        }
    }

    /// Show `layout`; children are rebuilt only when its areas or borders changed.
    pub fn set_layout(&self, layout: &Layout) {
        *self.layout.borrow_mut() = layout.clone();
        let keep = self.selected().filter(|path| {
            if layout.is_default() { path.is_empty() } else { layout.rect_of(path).is_some() }
        });
        // One area: the whole screen is the one to split.
        let keep = keep.or_else(|| layout.is_default().then(Vec::new));
        self.selected.replace(keep);
        let shape = format!("{}|{:?}|{:?}", layout.is_default(), layout.areas().into_iter().map(|(p, _)| p).collect::<Vec<_>>(),
                            layout.dividers().into_iter().map(|d| (d.node, d.index, d.axis, d.all)).collect::<Vec<_>>());
        if *self.shape.borrow() != shape {
            self.shape.replace(shape);
            self.rebuild();
        }
        self.update();
    }

    /// Choose the area at `path` (the whole screen is `[]`).
    pub fn select(&self, path: Option<Vec<usize>>) {
        self.selected.replace(path);
        self.update();
    }

    fn emit(&self, layout: Layout, when: When) {
        let changed = self.changed.borrow().clone();
        match changed {
            Some(changed) => changed(layout, when),
            None => self.set_layout(&layout),
        }
    }

    /// Split the chosen area in two; the first half is chosen then.
    pub fn split_selected(&self, axis: Axis) -> bool {
        let Some(path) = self.selected() else { return false };
        let mut layout = self.layout();
        let Some(first) = layout.split_area(&path, axis) else { return false };
        self.selected.replace(Some(first));
        self.emit(layout, When::Now);
        true
    }

    /// Remove the chosen area; the one now in its place is chosen.
    pub fn remove_selected(&self) -> bool {
        let Some(path) = self.selected() else { return false };
        let mut layout = self.layout();
        let Some(next) = layout.remove_area(&path) else { return false };
        self.selected.replace(Some(next));
        self.emit(layout, When::Now);
        true
    }

    fn rebuild(&self) {
        for (_, separator) in self.dividers.take() {
            self.overlay.remove_overlay(&separator);
        }
        for (_, _, button, _) in self.zones.take() {
            self.overlay.remove_overlay(&button);
        }
        let layout = self.layout();
        for (number, (path, rect)) in self.shown().into_iter().enumerate() {
            let label = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["tessel-snap-size"]).build();
            let button = gtk::Button::builder().child(&label).css_classes(["tessel-snap-zone"]).build();
            accessible_label(&button, &tr!("Area {value1}", value1 = number + 1));
            let weak = self.me.clone();
            let chosen = path.clone();
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.select(Some(chosen.clone()));
                }
            });
            self.overlay.add_overlay(&button);
            self.zones.borrow_mut().push((path, rect, button, label));
        }
        if layout.is_default() {
            return;
        }
        for (index, divider) in layout.dividers().into_iter().enumerate() {
            let axis = divider.axis;
            let orientation = if axis == Axis::Columns { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
            let separator = gtk::Separator::builder().orientation(orientation).focusable(true).focus_on_click(true)
                .css_classes(["tessel-snap-divider"]).build();
            separator.set_cursor_from_name(Some(if axis == Axis::Columns { "col-resize" } else { "row-resize" }));
            accessible_label(&separator, &if axis == Axis::Columns { tr!("Border between areas side by side") }
                                       else { tr!("Border between areas above each other") });
            let help = tr!("Drag or use the arrow keys to resize the areas.");
            separator.set_tooltip_text(Some(&help));
            separator.update_property(&[gtk::accessible::Property::Description(&help)]);
            let keys = gtk::EventControllerKey::new();
            let weak = self.me.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                let delta = match (axis, key) {
                    (Axis::Columns, gdk::Key::Left | gdk::Key::KP_Left) | (Axis::Rows, gdk::Key::Up | gdk::Key::KP_Up) => -1,
                    (Axis::Columns, gdk::Key::Right | gdk::Key::KP_Right) | (Axis::Rows, gdk::Key::Down | gdk::Key::KP_Down) => 1,
                    _ => return glib::Propagation::Proceed,
                };
                if let Some(this) = weak.upgrade() {
                    this.move_divider_at(index, delta, When::Debounced);
                }
                glib::Propagation::Stop
            });
            separator.add_controller(keys);
            self.overlay.add_overlay(&separator);
            self.dividers.borrow_mut().push((divider, separator));
        }
    }

    fn update(&self) {
        let layout = self.layout();
        let shown = self.shown();
        let selected = self.selected();
        for ((path, rect, button, label), (_, now)) in self.zones.borrow_mut().iter_mut().zip(&shown) {
            *rect = *now;
            label.set_text(&Layout::size_text(rect, &percent));
            button.update_property(&[gtk::accessible::Property::Description(&label.text())]);
            if selected.as_ref() == Some(path) {
                button.add_css_class("tessel-snap-selected");
            } else {
                button.remove_css_class("tessel-snap-selected");
            }
        }
        let fresh = layout.dividers();
        for ((divider, separator), now) in self.dividers.borrow_mut().iter_mut().zip(fresh) {
            *divider = now;
            separator.update_property(&[gtk::accessible::Property::ValueNow(divider.position as f64),
                                        gtk::accessible::Property::ValueMin(divider.low as f64),
                                        gtk::accessible::Property::ValueMax(divider.high as f64),
                                        gtk::accessible::Property::ValueText(&percent(divider.position))]);
        }
        let chosen = selected.as_deref();
        self.split_columns.set_sensitive(chosen.is_some_and(|p| layout.can_split(p, Axis::Columns)));
        self.split_rows.set_sensitive(chosen.is_some_and(|p| layout.can_split(p, Axis::Rows)));
        self.remove.set_sensitive(chosen.is_some_and(|p| layout.can_remove(p)));
        self.area.queue_draw();
        self.overlay.queue_allocate();
    }

    fn pixels(&self) -> (f64, f64) { (self.area.width() as f64, self.area.height() as f64) }

    fn child_position(&self, child: &gtk::Widget) -> Option<gdk::Rectangle> {
        let (width, height) = self.pixels();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let at = |value: u32, length: f64| (length * value as f64 / 100.0).round() as i32;
        if let Some((divider, _)) = self.dividers.borrow().iter().find(|(_, s)| s.upcast_ref::<gtk::Widget>() == child) {
            let half = self.handle / 2;
            return Some(match divider.axis {
                Axis::Columns => gdk::Rectangle::new(at(divider.position, width) - half, at(divider.start, height), self.handle,
                                                     at(divider.start + divider.length, height) - at(divider.start, height)),
                Axis::Rows => gdk::Rectangle::new(at(divider.start, width), at(divider.position, height) - half,
                                                  at(divider.start + divider.length, width) - at(divider.start, width), self.handle),
            });
        }
        let zones = self.zones.borrow();
        let (_, rect, button, _) = zones.iter().find(|(_, _, b, _)| b.upcast_ref::<gtk::Widget>() == child)?;
        let inset = self.inset.round() as i32;
        let (x0, x1) = (at(rect.x, width) + inset, at(rect.x + rect.width, width) - inset);
        let (y0, y1) = (at(rect.y, height) + inset, at(rect.y + rect.height, height) - inset);
        let (minimum_width, _, _, _) = button.measure(gtk::Orientation::Horizontal, -1);
        let w = (x1 - x0).max(minimum_width);
        let (minimum_height, _, _, _) = button.measure(gtk::Orientation::Vertical, w);
        let h = (y1 - y0).max(minimum_height);
        Some(gdk::Rectangle::new(x0 + (x1 - x0 - w) / 2, y0 + (y1 - y0 - h) / 2, w, h))
    }

    #[allow(deprecated)]
    fn draw(&self, area: &gtk::DrawingArea, context: &cairo::Context, width: f64, height: f64) {
        let foreground = area.color();
        let accent = area.style_context().lookup_color("theme_selected_bg_color").unwrap_or(foreground);
        let rgba = |color: &gdk::RGBA, alpha: f64| (color.red() as f64, color.green() as f64, color.blue() as f64, alpha);
        let rounded = |x: f64, y: f64, w: f64, h: f64, r: f64| {
            let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
            context.new_sub_path();
            context.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
            context.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
            context.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
            context.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
            context.close_path();
        };
        let set = |(r, g, b, a): (f64, f64, f64, f64)| context.set_source_rgba(r, g, b, a);
        rounded(0.5, 0.5, width - 1.0, height - 1.0, 8.0);
        set(rgba(&foreground, 0.05));
        let _ = context.fill_preserve();
        set(rgba(&foreground, 0.35));
        context.set_line_width(1.0);
        let _ = context.stroke();
        let layout = self.layout();
        let default = layout.is_default();
        let selected = self.selected();
        let at = |value: u32, length: f64| length * value as f64 / 100.0;
        let inset = self.inset;
        for (number, (path, rect)) in self.shown().into_iter().enumerate() {
            let (x0, x1) = (at(rect.x, width), at(rect.x + rect.width, width));
            let (y0, y1) = (at(rect.y, height), at(rect.y + rect.height, height));
            rounded(x0 + inset, y0 + inset, x1 - x0 - 2.0 * inset, y1 - y0 - 2.0 * inset, inset + 1.0);
            let chosen = !default && selected.as_ref() == Some(&path);
            let tint = if chosen { 0.5 } else if default { 0.06 } else if number % 2 == 0 { 0.22 } else { 0.32 };
            set(rgba(&accent, tint));
            let _ = context.fill_preserve();
            set(rgba(&accent, if chosen { 1.0 } else if default { 0.45 } else { 0.7 }));
            context.set_line_width(if chosen { 2.0 } else { 1.0 });
            if default && !chosen {
                context.set_dash(&[4.0, 3.0], 0.0);
            }
            let _ = context.stroke();
            context.set_dash(&[], 0.0);
        }
        if default {
            return;
        }
        // A grip in the middle of each border.
        set(rgba(&foreground, 0.55));
        context.set_line_width(if self.handle > 12 { 5.0 } else { 3.0 });
        context.set_line_cap(cairo::LineCap::Round);
        let grip = self.handle as f64 * 0.85;
        for divider in layout.dividers() {
            let middle = divider.start as f64 + divider.length as f64 / 2.0;
            match divider.axis {
                Axis::Columns => {
                    let (x, y) = (at(divider.position, width).round(), height * middle / 100.0);
                    context.move_to(x, y - grip);
                    context.line_to(x, y + grip);
                }
                Axis::Rows => {
                    let (x, y) = (width * middle / 100.0, at(divider.position, height).round());
                    context.move_to(x - grip, y);
                    context.line_to(x + grip, y);
                }
            }
        }
        let _ = context.stroke();
    }

    fn divider_at(&self, x: f64, y: f64) -> Option<usize> {
        let (width, height) = self.pixels();
        let reach = self.handle as f64 / 2.0 + 2.0;
        self.dividers.borrow().iter().enumerate().filter_map(|(index, (divider, _))| {
            let (along, across, length, span) = if divider.axis == Axis::Columns { (x, y, width, height) } else { (y, x, height, width) };
            let distance = (along - length * divider.position as f64 / 100.0).abs();
            let start = span * divider.start as f64 / 100.0;
            let inside = across >= start - 2.0 && across <= start + span * divider.length as f64 / 100.0 + 2.0;
            (inside && distance <= reach).then_some((distance, index))
        }).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, index)| index)
    }

    fn begin_drag(&self, x: f64, y: f64) -> bool {
        let Some(index) = self.divider_at(x, y) else { return false };
        if let Some((_, separator)) = self.dividers.borrow().get(index) {
            separator.grab_focus();
        }
        self.drag.replace(Some((index, self.layout())));
        true
    }

    fn update_drag(&self, dx: f64, dy: f64) {
        let Some((index, start)) = self.drag.borrow().clone() else { return };
        let Some(divider) = start.dividers().get(index).cloned() else { return };
        let (width, height) = self.pixels();
        let (offset, length) = if divider.axis == Axis::Columns { (dx, width) } else { (dy, height) };
        if length <= 0.0 {
            return;
        }
        let mut layout = start;
        layout.move_divider(&divider, (offset * 100.0 / length).round() as i32);
        if layout != self.layout() {
            self.emit(layout, When::Later);
        }
    }

    fn end_drag(&self) {
        if self.drag.take().is_some() {
            self.emit(self.layout(), When::Now);
        }
    }

    fn move_divider_at(&self, index: usize, delta: i32, when: When) -> bool {
        let Some((divider, _)) = self.dividers.borrow().get(index).cloned() else { return false };
        let mut layout = self.layout();
        if !layout.move_divider(&divider, delta) {
            return false;
        }
        self.emit(layout, when);
        true
    }

    fn index_of(&self, axis: Axis, number: usize) -> Option<usize> {
        self.dividers.borrow().iter().enumerate().filter(|(_, (d, _))| d.axis == axis).nth(number).map(|(i, _)| i)
    }

    /// Move the `number`th border along `axis` by `delta` percent as a key press does.
    pub fn move_divider(&self, axis: Axis, number: usize, delta: i32) -> bool {
        self.index_of(axis, number).is_some_and(|index| self.move_divider_at(index, delta, When::Debounced))
    }

    /// A mouse drag of that border from start to end, `offset` in pixels.
    pub fn drag_divider(&self, axis: Axis, number: usize, offset: f64) -> bool {
        let Some(index) = self.index_of(axis, number) else { return false };
        if let Some((_, separator)) = self.dividers.borrow().get(index) {
            separator.grab_focus();
        }
        self.drag.replace(Some((index, self.layout())));
        if axis == Axis::Columns { self.update_drag(offset, 0.0) } else { self.update_drag(0.0, offset) }
        self.end_drag();
        true
    }
}
