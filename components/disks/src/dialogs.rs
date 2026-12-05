//! Tessel-styled modal dialogs: New Partition, Paste, Resize/Move, Create
//! Partition Table, Label, Name, Manage Flags, Information, Device
//! Information, File System Support, Unlock, Take Ownership. Each returns a
//! handle with its controls so tests can drive it.

use crate::bar::parse_colour;
use crate::format;
use crate::placement::{from_mib, to_mib, Placement};
use crate::udisks::Action;
use crate::ui::{ownable, probeable, DisksWindow, Prompt};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tessel_core::tr;
use tessel_disks_engine::caps::{support, FsKind};
use tessel_disks_engine::model::{Device, Flag, Partition, Role, TableKind, MIB};
use tessel_disks_engine::ops::{NewPartition, Operation};
use tessel_disks_engine::steps::PartKind;
use tessel_gtk::utils::{headerbar, set_margins};

/// A modal Tessel dialog: header bar, padded content, buttons at the end.
pub struct Frame {
    pub window: gtk::Window,
    pub content: gtk::Box,
    pub cancel: gtk::Button,
    pub ok: gtk::Button,
    /// Shown above the buttons when input is invalid.
    pub error: gtk::Label,
}

impl DisksWindow {
    pub fn frame(&self, title: &str, ok_label: &str, destructive: bool) -> Frame {
        let window = gtk::Window::builder().transient_for(&self.window).modal(true).destroy_with_parent(true).title(title).resizable(false).build();
        if let Some(app) = self.window.application() {
            window.set_application(Some(&app));
        }
        window.add_css_class("disks-dialog");
        window.set_titlebar(Some(&headerbar(title)));
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 14);
        set_margins(&outer, 20);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        outer.append(&content);
        let error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).build();
        error.add_css_class("disks-error");
        outer.append(&error);
        let actions = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let ok = gtk::Button::with_label(ok_label);
        ok.add_css_class(if destructive { "destructive-action" } else { "suggested-action" });
        actions.append(&cancel);
        actions.append(&ok);
        outer.append(&actions);
        window.set_child(Some(&outer));
        window.set_default_widget(Some(&ok));
        let weak = window.downgrade();
        cancel.connect_clicked(move |_| if let Some(w) = weak.upgrade() { w.close() });
        let keys = gtk::EventControllerKey::new();
        let weak = window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(w) = weak.upgrade() {
                    w.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        tessel_gtk::theme::attach(&window, None);
        Frame { window, content, cancel, ok, error }
    }

    fn selected_partition(&self) -> Option<(Device, Partition, u8)> {
        let row = self.selected_row()?;
        Some((self.current_device()?, row.part, row.depth))
    }
}

fn field_label(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class("disks-field-label");
    label
}

fn grid() -> gtk::Grid { gtk::Grid::builder().row_spacing(8).column_spacing(14).build() }

fn add_row(grid: &gtk::Grid, row: i32, title: &str, widget: &impl IsA<gtk::Widget>) {
    grid.attach(&field_label(title), 0, row, 1, 1);
    widget.set_hexpand(true);
    grid.attach(widget, 1, row, 1, 1);
}

fn value_label(text: &str) -> gtk::Label {
    gtk::Label::builder().label(if text.is_empty() { format::DASH } else { text }).xalign(0.0).selectable(true).wrap(true)
        .wrap_mode(pango::WrapMode::WordChar).width_chars(24).max_width_chars(48).build()
}

// ---------------------------------------------------------------- placement editor

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Left,
    Right,
    Move(u64),
}

/// Graphical slider of the space plus the three MiB spin buttons.
#[derive(Clone)]
pub struct PlacementEditor {
    pub placement: Rc<RefCell<Placement>>,
    pub area: gtk::DrawingArea,
    pub before: gtk::SpinButton,
    pub size: gtk::SpinButton,
    pub after: gtk::SpinButton,
    pub root: gtk::Box,
    guard: Rc<Cell<bool>>,
}

impl PlacementEditor {
    pub fn new(placement: Placement, colour: &str) -> PlacementEditor {
        let area = gtk::DrawingArea::builder().content_height(46).content_width(460).hexpand(true).build();
        accessible_label(&area, &tr!("Partition position"));
        let total = to_mib(placement.hi - placement.lo);
        let spin = || gtk::SpinButton::with_range(0.0, total.max(1.0), 1.0);
        let editor = PlacementEditor { placement: Rc::new(RefCell::new(placement)), area, before: spin(), size: spin(), after: spin(),
                                       root: gtk::Box::new(gtk::Orientation::Vertical, 10), guard: Rc::default() };
        editor.root.append(&editor.area);
        let grid = grid();
        add_row(&grid, 0, &tr!("Free space preceding (MiB)"), &editor.before);
        add_row(&grid, 1, &tr!("New size (MiB)"), &editor.size);
        add_row(&grid, 2, &tr!("Free space following (MiB)"), &editor.after);
        editor.root.append(&grid);
        let (r, g, b) = parse_colour(colour);
        let state = editor.placement.clone();
        editor.area.set_draw_func(move |area, cr, w, h| {
            let p = state.borrow();
            let (w, h) = (w as f64, h as f64);
            let span = (p.hi - p.lo).max(1) as f64;
            let x = |byte: u64| (byte.saturating_sub(p.lo)) as f64 / span * (w - 2.0) + 1.0;
            let fg = area.color();
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.10);
            cr.rectangle(1.0, 4.0, w - 2.0, h - 8.0);
            let _ = cr.fill();
            let (x0, x1) = (x(p.start), x(p.end()).max(x(p.start) + 2.0));
            cr.set_source_rgba(r, g, b, 0.45);
            cr.rectangle(x0, 4.0, x1 - x0, h - 8.0);
            let _ = cr.fill();
            cr.set_source_rgb(r, g, b);
            cr.set_line_width(2.0);
            cr.rectangle(x0, 4.0, x1 - x0, h - 8.0);
            let _ = cr.stroke();
            for hx in [x0, x1] {
                cr.rectangle(hx - 3.0, h / 2.0 - 9.0, 6.0, 18.0);
                let _ = cr.fill();
            }
        });
        let drag = gtk::GestureDrag::new();
        let mode = Rc::new(Cell::new(Drag::None));
        let origin = Rc::new(Cell::new(0.0));
        {
            let (editor2, mode, origin) = (editor.clone(), mode.clone(), origin.clone());
            drag.connect_drag_begin(move |_, x, _| {
                origin.set(x);
                let p = editor2.placement.borrow();
                let w = editor2.area.width() as f64;
                let span = (p.hi - p.lo).max(1) as f64;
                let px = |byte: u64| (byte - p.lo) as f64 / span * (w - 2.0) + 1.0;
                let byte = p.lo + ((x - 1.0).max(0.0) / (w - 2.0).max(1.0) * span) as u64;
                mode.set(if (x - px(p.start)).abs() < 8.0 && p.movable {
                    Drag::Left
                } else if (x - px(p.end())).abs() < 8.0 {
                    Drag::Right
                } else if x > px(p.start) && x < px(p.end()) && p.movable {
                    Drag::Move(byte.saturating_sub(p.start))
                } else {
                    Drag::None
                });
            });
        }
        {
            let editor2 = editor.clone();
            drag.connect_drag_update(move |_, dx, _| {
                let x = origin.get() + dx;
                let w = editor2.area.width() as f64;
                let byte = {
                    let p = editor2.placement.borrow();
                    let span = (p.hi - p.lo).max(1) as f64;
                    p.lo + ((x - 1.0).max(0.0) / (w - 2.0).max(1.0) * span) as u64
                };
                // Drags snap to whole MiB.
                let snap = |b: u64| (b + MIB / 2) / MIB * MIB;
                match mode.get() {
                    Drag::Left => editor2.placement.borrow_mut().drag_start(snap(byte)),
                    Drag::Right => editor2.placement.borrow_mut().drag_end(snap(byte)),
                    Drag::Move(offset) => editor2.placement.borrow_mut().move_to(snap(byte.saturating_sub(offset))),
                    Drag::None => return,
                }
                editor2.sync();
            });
        }
        editor.area.add_controller(drag);
        for (spin, which) in [(&editor.before, 0), (&editor.size, 1), (&editor.after, 2)] {
            let editor2 = editor.clone();
            spin.connect_value_changed(move |spin| {
                if editor2.guard.get() {
                    return;
                }
                let value = from_mib(spin.value());
                {
                    let mut p = editor2.placement.borrow_mut();
                    match which {
                        0 => p.set_before(value),
                        1 => p.set_size(value),
                        _ => p.set_after(value),
                    }
                }
                editor2.sync();
            });
        }
        editor.before.set_sensitive(editor.placement.borrow().movable);
        editor.sync();
        editor
    }

    /// Spin buttons and drawing from the placement.
    pub fn sync(&self) {
        self.guard.set(true);
        let p = self.placement.borrow().clone();
        self.before.set_value(to_mib(p.before()));
        self.size.set_value(to_mib(p.size));
        self.after.set_value(to_mib(p.after()));
        self.guard.set(false);
        self.area.queue_draw();
    }
}

fn accessible_label(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
}

// ---------------------------------------------------------------- new / paste

pub struct NewPartitionDialog {
    pub frame: Frame,
    pub editor: PlacementEditor,
    /// Primary / Extended (MS-DOS, outside an extended partition only).
    pub kind: gtk::DropDown,
    pub name: gtk::Entry,
    /// Index into `FsKind::FORMATTABLE`.
    pub fs: gtk::DropDown,
    pub label: gtk::Entry,
    pub encrypt: gtk::CheckButton,
    pub passphrase: gtk::PasswordEntry,
    pub confirm: gtk::PasswordEntry,
    pub new_uuid: gtk::CheckButton,
}

/// Index of ext4 in the File system list.
fn default_fs_index() -> u32 { FsKind::FORMATTABLE.iter().position(|k| *k == FsKind::Ext4).unwrap_or(0) as u32 }

impl DisksWindow {
    /// New partition in the selected free space.
    pub fn new_partition_dialog(&self) -> Option<Rc<NewPartitionDialog>> { self.create_dialog(None) }

    /// Paste the copied partition into the selected free space.
    pub fn paste_dialog(&self) -> Option<Rc<NewPartitionDialog>> {
        let source = self.clipboard.get()?;
        self.create_dialog(Some(source))
    }

    fn create_dialog(&self, source: Option<u64>) -> Option<Rc<NewPartitionDialog>> {
        let (device, free, depth) = self.selected_partition()?;
        if !free.is_free() {
            return None;
        }
        let simulated = self.queue.borrow().simulated().to_vec();
        let source_part = match source {
            Some(id) => Some(format::find(&simulated, id)?.1.clone()),
            None => None,
        };
        let tools = self.tools.borrow().clone();
        let lo = free.start.max(device.first_usable());
        let hi = free.end().min(device.last_usable());
        if hi <= lo {
            return None;
        }
        let min_size = source_part.as_ref().map(|s| s.size).unwrap_or(MIB);
        let mut placement = Placement::fill(lo, hi, min_size, hi - lo);
        if let Some(source) = &source_part {
            placement.set_size(source.size);
            placement.size = placement.size.max(source.size).min(hi - placement.start);
        }
        let title = if source.is_some() { tr!("Paste Partition") } else { tr!("Create New Partition") };
        let ok_label = if source.is_some() { tr!("Paste") } else { tr!("Add") };
        let frame = self.frame(&title, &ok_label, false);
        let intro = gtk::Label::builder().xalign(0.0).wrap(true).build();
        intro.set_label(&match &source_part {
            Some(s) => tr!("Copy {source} ({size}) into the free space on {device}.", source = format::partition_name(s, &self.new_numbers.borrow()),
                           size = format::size(s.size), device = device.path.as_str()),
            None => tr!("Free space on {device}: {size}", device = device.path.as_str(), size = format::size(hi - lo)),
        });
        frame.content.append(&intro);
        let colour = source_part.as_ref().map(|s| s.fs.colour()).unwrap_or_else(|| FsKind::Ext4.colour());
        let editor = PlacementEditor::new(placement, colour);
        frame.content.append(&editor.root);
        let options = grid();
        let kinds = gtk::StringList::new(&[&tr!("Primary partition"), &tr!("Extended partition")]);
        let kind = gtk::DropDown::builder().model(&kinds).build();
        let inside_extended = depth == 1;
        let row = 0;
        if device.table == TableKind::Msdos && !inside_extended {
            add_row(&options, row, &tr!("Create as"), &kind);
        } else if inside_extended {
            add_row(&options, row, &tr!("Create as"), &value_label(&tr!("Logical partition")));
        }
        let name = gtk::Entry::builder().max_length(36).build();
        if device.table == TableKind::Gpt {
            add_row(&options, 1, &tr!("Partition name"), &name);
        }
        let fs_names: Vec<String> = FsKind::FORMATTABLE.iter().map(|k| {
            let s = support(k, &tools);
            if s.create || s.missing.is_empty() { k.display_name() } else { tr!("{fs} (install {programs})", fs = k.display_name(), programs = s.missing.join(", ")) }
        }).collect();
        let fs_refs: Vec<&str> = fs_names.iter().map(String::as_str).collect();
        let fs = gtk::DropDown::from_strings(&fs_refs);
        fs.set_selected(default_fs_index());
        let label = gtk::Entry::new();
        let encrypt = gtk::CheckButton::with_label(&tr!("Encrypt with LUKS"));
        let passphrase = gtk::PasswordEntry::builder().show_peek_icon(true).build();
        let confirm = gtk::PasswordEntry::builder().show_peek_icon(true).build();
        let new_uuid = gtk::CheckButton::with_label(&tr!("Give the copy a new UUID"));
        if source.is_some() {
            options.attach(&new_uuid, 0, 2, 2, 1);
        } else {
            add_row(&options, 2, &tr!("File system"), &fs);
            add_row(&options, 3, &tr!("Label"), &label);
            options.attach(&encrypt, 0, 4, 2, 1);
            add_row(&options, 5, &tr!("Passphrase"), &passphrase);
            add_row(&options, 6, &tr!("Confirm passphrase"), &confirm);
        }
        frame.content.append(&options);
        let set_encrypt_visible = {
            let (passphrase, confirm) = (passphrase.clone(), confirm.clone());
            move |on: bool| {
                for widget in [passphrase.upcast_ref::<gtk::Widget>(), confirm.upcast_ref()] {
                    widget.set_sensitive(on);
                }
            }
        };
        set_encrypt_visible(false);
        encrypt.connect_toggled(move |b| set_encrypt_visible(b.is_active()));
        {
            let (fs, label, encrypt) = (fs.clone(), label.clone(), encrypt.clone());
            kind.connect_selected_notify(move |kind| {
                let extended = kind.selected() == 1;
                fs.set_sensitive(!extended);
                label.set_sensitive(!extended);
                encrypt.set_sensitive(!extended);
            });
        }
        let dialog = Rc::new(NewPartitionDialog { frame, editor, kind, name, fs, label, encrypt, passphrase, confirm, new_uuid });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        let device_path = device.path.clone();
        let table = device.table;
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let m = DisksWindow(inner);
            let (start, size) = d.editor.placement.borrow().result();
            let operation = match source {
                Some(source) => Operation::Paste { source, device: device_path.clone(), start, size, new_uuid: d.new_uuid.is_active() },
                None => {
                    let kind = if inside_extended { PartKind::Logical } else if table == TableKind::Msdos && d.kind.selected() == 1 {
                        PartKind::Extended
                    } else {
                        PartKind::Primary
                    };
                    let extended = kind == PartKind::Extended;
                    let fs = if extended { FsKind::Unformatted } else { FsKind::FORMATTABLE[d.fs.selected() as usize].clone() };
                    let passphrase = if d.encrypt.is_active() && !extended {
                        let (first, second) = (d.passphrase.text().to_string(), d.confirm.text().to_string());
                        if first.is_empty() {
                            show_error(&d.frame, &tr!("Enter a passphrase for the encryption."));
                            return;
                        }
                        if first != second {
                            show_error(&d.frame, &tr!("The passphrases do not match."));
                            return;
                        }
                        Some(first)
                    } else {
                        None
                    };
                    let settings = NewPartition { kind, fs, label: if extended { String::new() } else { d.label.text().to_string() },
                                                  name: if table == TableKind::Gpt { d.name.text().to_string() } else { String::new() }, passphrase };
                    Operation::Create { device: device_path.clone(), start, size, settings }
                }
            };
            if m.push(operation).is_some() {
                d.frame.window.close();
            }
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        Some(dialog)
    }
}

/// The handle lives as long as its window (its buttons hold weak references).
fn keep_alive<T: 'static>(window: &gtk::Window, handle: Rc<T>) {
    let slot = RefCell::new(Some(handle));
    window.connect_destroy(move |_| { slot.borrow_mut().take(); });
}

fn show_error(frame: &Frame, text: &str) {
    frame.error.set_label(text);
    frame.error.set_visible(true);
}

// ---------------------------------------------------------------- resize / move

pub struct ResizeDialog {
    pub frame: Frame,
    pub editor: PlacementEditor,
    /// Used space unknown: shrinking reads it through the helper first.
    pub needs_probe: bool,
}

impl DisksWindow {
    pub fn resize_dialog(&self) -> Option<Rc<ResizeDialog>> {
        let (_, part, _) = self.selected_partition()?;
        if part.is_free() {
            return None;
        }
        let tools = self.tools.borrow().clone();
        let limits = self.queue.borrow().resize_limits(part.id, &tools);
        let Some((min_start, max_end, mut min_size, max_size)) = limits else {
            self.show_message(&tr!("This partition cannot be resized or moved"), &format::refusal(&tessel_disks_engine::ops::Refusal::Unsupported));
            return None;
        };
        let s = support(&part.fs, &tools);
        let needs_probe = part.role != Role::Extended && format::used_of(&part).is_none() && part.path.is_some() && s.shrink && probeable(&part.fs);
        if needs_probe {
            min_size = s.min_size.max(MIB).min(part.size);
        }
        let movable = part.role == Role::Extended || s.moves;
        let lo = min_start.min(part.start);
        let hi = max_end.max(part.end());
        let placement = Placement::new(lo, hi, part.start, part.size, min_size.min(part.size), max_size.max(part.size), movable && min_start < hi);
        let name = format::partition_name(&part, &self.new_numbers.borrow());
        let frame = self.frame(&tr!("Resize/Move {partition}", partition = name.as_str()), &tr!("Resize/Move"), false);
        let mut text = tr!("{partition}: {fs}, {size}", partition = name.as_str(), fs = format::fs_text(&part), size = format::size(part.size));
        if let Some(used) = format::used_of(&part) {
            text += &tr!(", {size} used", size = format::size(used));
        }
        frame.content.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).build());
        let colour = if part.role == Role::Extended { crate::bar::EXTENDED_COLOUR } else { part.fs.colour() };
        let editor = PlacementEditor::new(placement, colour);
        frame.content.append(&editor.root);
        if needs_probe {
            let hint = gtk::Label::builder().label(tr!("The used space of this file system is not known yet. Shrinking reads it first, which needs administrator rights."))
                .xalign(0.0).wrap(true).max_width_chars(60).build();
            hint.add_css_class("disks-caption");
            frame.content.append(&hint);
        }
        if !movable {
            let hint = gtk::Label::builder().label(tr!("This file system can be resized but not moved.")).xalign(0.0).wrap(true).build();
            hint.add_css_class("disks-caption");
            frame.content.append(&hint);
        }
        let dialog = Rc::new(ResizeDialog { frame, editor, needs_probe });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        let original = part.clone();
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let m = DisksWindow(inner);
            let (start, size) = d.editor.placement.borrow().result();
            let operation = Operation::ResizeMove { id: original.id, start, size };
            if start == original.start && size == original.size {
                d.frame.window.close();
                return;
            }
            if d.needs_probe && size < original.size {
                d.frame.ok.set_sensitive(false);
                d.frame.error.set_label(&tr!("Reading used space…"));
                d.frame.error.set_visible(true);
                let window = d.frame.window.clone();
                m.probe(vec![(original.path.clone().unwrap_or_default(), original.fs.clone())], Box::new(move |m, ok| {
                    window.close();
                    if ok {
                        m.push(operation);
                    }
                }));
                return;
            }
            if m.push(operation).is_some() {
                d.frame.window.close();
            }
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        Some(dialog)
    }
}

// ---------------------------------------------------------------- partition table

pub struct TableDialog {
    pub frame: Frame,
    /// 0: GPT, 1: MS-DOS.
    pub table: gtk::DropDown,
}

impl DisksWindow {
    pub fn create_table_dialog(&self) -> Option<Rc<TableDialog>> {
        let device = self.current_device()?;
        let frame = self.frame(&tr!("Create Partition Table"), &tr!("Create"), true);
        let warning = gtk::Label::builder().label(tr!("WARNING: This will ERASE ALL DATA on the ENTIRE DEVICE {device}.", device = device.path.as_str()))
            .xalign(0.0).wrap(true).max_width_chars(56).build();
        warning.add_css_class("disks-warning");
        frame.content.append(&warning);
        let grid = grid();
        let table = gtk::DropDown::from_strings(&["GPT", "MS-DOS"]);
        add_row(&grid, 0, &tr!("Partition table type"), &table);
        frame.content.append(&grid);
        let hint = gtk::Label::builder().label(tr!("GPT suits all modern computers. MS-DOS is for old BIOS computers and some devices that need it."))
            .xalign(0.0).wrap(true).max_width_chars(56).build();
        hint.add_css_class("disks-caption");
        frame.content.append(&hint);
        let dialog = Rc::new(TableDialog { frame, table });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let m = DisksWindow(inner);
            let table = if d.table.selected() == 1 { TableKind::Msdos } else { TableKind::Gpt };
            d.frame.window.close();
            let describe = if device.model.is_empty() { device.path.clone() } else { format!("{} ({})", device.model, device.path) };
            let prompt = Prompt {
                message: tr!("Erase everything on {device}?", device = describe.as_str()),
                detail: tr!("A new empty {table} partition table will be written to {device} ({size}). All partitions and ALL DATA on this device will be lost when the operations are applied.",
                            table = format::table_name(table), device = device.path.as_str(), size = format::size(device.size)),
                buttons: vec![tr!("Cancel"), tr!("Create Partition Table")],
            };
            let w = Rc::downgrade(&m.0);
            let path = device.path.clone();
            m.ask(prompt, Box::new(move |answer| {
                if answer == Some(1) {
                    if let Some(inner) = w.upgrade() {
                        DisksWindow(inner).push(Operation::CreateTable { device: path, table });
                    }
                }
            }));
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        Some(dialog)
    }
}

// ---------------------------------------------------------------- label / name

pub struct TextDialog {
    pub frame: Frame,
    pub entry: gtk::Entry,
}

impl DisksWindow {
    pub fn label_dialog(&self) -> Option<Rc<TextDialog>> {
        let (_, part, _) = self.selected_partition()?;
        let tools = self.tools.borrow().clone();
        let max = support(&part.fs, &tools).label_max;
        let name = format::partition_name(&part, &self.new_numbers.borrow());
        self.text_dialog(&tr!("Label File System on {partition}", partition = name.as_str()), &tr!("Label"), &part.label, max,
                         move |id, text| Operation::Label { id, label: text }, part.id)
    }

    pub fn name_dialog(&self) -> Option<Rc<TextDialog>> {
        let (_, part, _) = self.selected_partition()?;
        let name = format::partition_name(&part, &self.new_numbers.borrow());
        self.text_dialog(&tr!("Name Partition {partition}", partition = name.as_str()), &tr!("Name"), &part.name, 36,
                         move |id, text| Operation::Name { id, name: text }, part.id)
    }

    fn text_dialog(&self, title: &str, field: &str, initial: &str, max: usize, make: impl Fn(u64, String) -> Operation + 'static, id: u64)
                   -> Option<Rc<TextDialog>> {
        let frame = self.frame(title, &tr!("OK"), false);
        let grid = grid();
        let entry = gtk::Entry::builder().text(initial).activates_default(true).build();
        if max > 0 {
            entry.set_max_length(max as i32);
        }
        add_row(&grid, 0, field, &entry);
        frame.content.append(&grid);
        let dialog = Rc::new(TextDialog { frame, entry });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        let initial = initial.to_owned();
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let text = d.entry.text().to_string();
            if text == initial || DisksWindow(inner).push(make(id, text)).is_some() {
                d.frame.window.close();
            }
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        Some(dialog)
    }
}

// ---------------------------------------------------------------- flags

pub struct FlagsDialog {
    pub frame: Frame,
    pub checks: Vec<(Flag, gtk::CheckButton)>,
}

impl DisksWindow {
    pub fn flags_dialog(&self) -> Option<Rc<FlagsDialog>> {
        let (device, part, _) = self.selected_partition()?;
        let name = format::partition_name(&part, &self.new_numbers.borrow());
        let frame = self.frame(&tr!("Manage Flags on {partition}", partition = name.as_str()), &tr!("OK"), false);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let mut checks = Vec::new();
        for flag in Flag::ALL.into_iter().filter(|f| f.available_on(device.table)) {
            let check = gtk::CheckButton::with_label(flag.parted_name());
            check.set_active(part.flags.contains(&flag));
            list.append(&check);
            checks.push((flag, check));
        }
        frame.content.append(&list);
        let dialog = Rc::new(FlagsDialog { frame, checks });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        let mut original = part.flags.clone();
        original.sort();
        let id = part.id;
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let flags: Vec<Flag> = d.checks.iter().filter(|(_, c)| c.is_active()).map(|(f, _)| *f).collect();
            if flags == original || DisksWindow(inner).push(Operation::Flags { id, flags }).is_some() {
                d.frame.window.close();
            }
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        Some(dialog)
    }
}

// ---------------------------------------------------------------- information

fn info_window(m: &DisksWindow, title: &str) -> (gtk::Window, gtk::Box) {
    let frame = m.frame(title, &tr!("Close"), false);
    frame.cancel.set_visible(false);
    let weak = frame.window.downgrade();
    frame.ok.connect_clicked(move |_| if let Some(w) = weak.upgrade() { w.close() });
    frame.window.set_resizable(true);
    (frame.window, frame.content)
}

/// `(title, value)` pairs of the Information dialog.
pub fn partition_fields(device: &Device, part: &Partition, name: &str) -> Vec<(String, String)> {
    let mut fields = vec![(tr!("Path"), name.to_owned())];
    if part.is_free() {
        fields.push((tr!("File system"), tr!("unallocated")));
    } else {
        fields.push((tr!("File system"), format::fs_text(part)));
        fields.push((tr!("Label"), part.label.clone()));
        fields.push((tr!("UUID"), part.uuid.clone()));
        if device.table == TableKind::Gpt {
            fields.push((tr!("Name"), part.name.clone()));
        }
        fields.push((tr!("Mount point"), format::mount_text(part)));
    }
    fields.push((tr!("Size"), format::size(part.size)));
    if !part.is_free() && part.role != Role::Extended {
        fields.push((tr!("Used"), format::size_opt(format::used_of(part))));
        fields.push((tr!("Unused"), format::size_opt(format::unused_of(part))));
        if let Some(minimum) = part.minimum {
            fields.push((tr!("Minimum size"), format::size(minimum)));
        }
    }
    let sector = device.logical_sector.max(1);
    fields.push((tr!("First sector"), (part.start / sector).to_string()));
    fields.push((tr!("Last sector"), (part.end().saturating_sub(1) / sector).to_string()));
    fields.push((tr!("Total sectors"), (part.size / sector).to_string()));
    if !part.is_free() {
        fields.push((tr!("Type"), format::role_name(part.role)));
        if let Some(number) = part.number {
            fields.push((tr!("Number"), number.to_string()));
        }
        fields.push((tr!("Partition type"), part.type_id.clone()));
        fields.push((tr!("Flags"), format::flags_text(&part.flags)));
        if let Some(e) = &part.encryption {
            fields.push((tr!("Encryption"), if e.open { tr!("open") } else { tr!("locked") }));
            if let Some(path) = &e.cleartext_path {
                fields.push((tr!("Mapped device"), path.clone()));
            }
            if let Some(fs) = &e.inner_fs {
                fields.push((tr!("Inner file system"), fs.display_name()));
                fields.push((tr!("Inner label"), e.inner_label.clone()));
                fields.push((tr!("Inner UUID"), e.inner_uuid.clone()));
            }
        }
    }
    fields
}

impl DisksWindow {
    pub fn information_dialog(&self) -> Option<gtk::Window> {
        let (device, part, _) = self.selected_partition()?;
        let name = format::partition_name(&part, &self.new_numbers.borrow());
        let (window, content) = info_window(self, &tr!("Information about {partition}", partition = name.as_str()));
        if !part.is_free() && part.role != Role::Extended {
            // Used / unused bar.
            let area = gtk::DrawingArea::builder().content_height(22).content_width(420).build();
            let (r, g, b) = parse_colour(part.fs.colour());
            let fraction = format::used_of(&part).map(|u| (u as f64 / part.size.max(1) as f64).clamp(0.0, 1.0));
            area.set_draw_func(move |_, cr, w, h| {
                let (w, h) = (w as f64, h as f64);
                cr.set_source_rgba(r, g, b, 0.2);
                cr.rectangle(0.0, 0.0, w, h);
                let _ = cr.fill();
                if let Some(f) = fraction {
                    cr.set_source_rgba(r, g, b, 0.75);
                    cr.rectangle(0.0, 0.0, w * f, h);
                    let _ = cr.fill();
                }
                cr.set_source_rgb(r, g, b);
                cr.set_line_width(1.5);
                cr.rectangle(0.75, 0.75, w - 1.5, h - 1.5);
                let _ = cr.stroke();
            });
            content.append(&area);
        }
        let grid = grid();
        for (i, (title, value)) in partition_fields(&device, &part, &name).iter().enumerate() {
            add_row(&grid, i as i32, title, &value_label(value));
        }
        let scroll = gtk::ScrolledWindow::builder().child(&grid).propagate_natural_height(true).max_content_height(520)
            .min_content_width(460).hscrollbar_policy(gtk::PolicyType::Never).build();
        content.append(&scroll);
        window.present();
        Some(window)
    }

    pub fn device_information_dialog(&self) -> Option<gtk::Window> {
        let device = self.current_device()?;
        let (window, content) = info_window(self, &tr!("Device Information"));
        let grid = grid();
        let parts = crate::bar::rows(&device.layout()).iter().filter(|r| !r.part.is_free()).count();
        let fields = [
            (tr!("Path"), device.path.clone()), (tr!("Model"), device.model.clone()), (tr!("Serial"), device.serial.clone()),
            (tr!("Size"), format::size(device.size)), (tr!("Bytes"), device.size.to_string()),
            (tr!("Logical sector size"), format!("{} B", device.logical_sector)), (tr!("Physical sector size"), format!("{} B", device.physical_sector)),
            (tr!("Total sectors"), (device.size / device.logical_sector.max(1)).to_string()),
            (tr!("Partition table"), format::table_name(device.table)), (tr!("Partitions"), parts.to_string()),
            (tr!("Removable"), if device.removable { tr!("yes") } else { tr!("no") }),
            (tr!("Read-only"), if device.read_only { tr!("yes") } else { tr!("no") }),
        ];
        for (i, (title, value)) in fields.iter().enumerate() {
            add_row(&grid, i as i32, title, &value_label(value));
        }
        content.append(&grid);
        window.present();
        Some(window)
    }

    pub fn support_dialog(&self) -> Option<gtk::Window> {
        let (window, content) = info_window(self, &tr!("File System Support"));
        let grid = gtk::Grid::builder().row_spacing(6).column_spacing(16).build();
        let headers = [tr!("File system"), tr!("Create"), tr!("Grow"), tr!("Shrink"), tr!("Move"), tr!("Copy"), tr!("Check"), tr!("Label"), tr!("UUID"),
                       tr!("Missing programs")];
        for (c, h) in headers.iter().enumerate() {
            let label = gtk::Label::builder().label(h).xalign(0.0).build();
            label.add_css_class("disks-pending-title");
            grid.attach(&label, c as i32, 0, 1, 1);
        }
        let tools = self.tools.borrow().clone();
        for (r, kind) in format::support_kinds().iter().enumerate() {
            let s = support(kind, &tools);
            let row = r as i32 + 1;
            let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let dot = gtk::DrawingArea::builder().content_width(10).content_height(10).valign(gtk::Align::Center).build();
            let (cr_, cg, cb) = parse_colour(kind.colour());
            dot.set_draw_func(move |_, cr, w, h| {
                cr.set_source_rgb(cr_, cg, cb);
                cr.arc(w as f64 / 2.0, h as f64 / 2.0, w.min(h) as f64 / 2.0, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            });
            swatch.append(&dot);
            swatch.append(&gtk::Label::new(Some(&kind.display_name())));
            grid.attach(&swatch, 0, row, 1, 1);
            for (c, value) in [s.create, s.grow, s.shrink, s.moves, s.copy, s.check, s.label, s.uuid].iter().enumerate() {
                let label = gtk::Label::new(Some(format::tick(*value)));
                label.set_tooltip_text(Some(&if *value { tr!("Supported") } else { tr!("Not available") }));
                grid.attach(&label, c as i32 + 1, row, 1, 1);
            }
            let missing = gtk::Label::builder().label(s.missing.join(", ")).xalign(0.0).build();
            missing.add_css_class("disks-caption");
            grid.attach(&missing, 9, row, 1, 1);
        }
        let scroll = gtk::ScrolledWindow::builder().child(&grid).min_content_height(360).min_content_width(720).build();
        content.append(&scroll);
        let note = gtk::Label::builder().label(tr!("Install the missing programs to enable more actions, then choose Rescan for Programs.")).xalign(0.0).wrap(true).build();
        note.add_css_class("disks-caption");
        content.append(&note);
        let rescan = gtk::Button::with_label(&tr!("Rescan for Programs"));
        rescan.set_halign(gtk::Align::Start);
        let w = Rc::downgrade(&self.0);
        let weak_window = window.downgrade();
        rescan.connect_clicked(move |_| {
            if let Some(inner) = w.upgrade() {
                let m = DisksWindow(inner);
                m.tools.replace(tessel_disks_engine::caps::Tools::detect());
                m.update_actions();
                if let Some(window) = weak_window.upgrade() {
                    window.close();
                }
                m.support_dialog();
            }
        });
        content.append(&rescan);
        window.present();
        Some(window)
    }
}

// ---------------------------------------------------------------- unlock / ownership

pub struct UnlockDialog {
    pub frame: Frame,
    pub passphrase: gtk::PasswordEntry,
}

pub struct OwnershipDialog {
    pub frame: Frame,
    pub recursive: gtk::CheckButton,
    pub warning: gtk::Label,
}

impl DisksWindow {
    pub fn unlock_dialog(&self) -> Option<Rc<UnlockDialog>> {
        let (_, part, _) = self.selected_partition()?;
        let path = part.path.clone()?;
        let frame = self.frame(&tr!("Unlock {device}", device = path.as_str()), &tr!("Unlock"), false);
        frame.content.append(&gtk::Label::builder().label(tr!("Enter the passphrase to open the encrypted partition {device}.", device = path.as_str()))
            .xalign(0.0).wrap(true).max_width_chars(50).build());
        let passphrase = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build();
        frame.content.append(&passphrase);
        let dialog = Rc::new(UnlockDialog { frame, passphrase });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let passphrase = d.passphrase.text().to_string();
            if passphrase.is_empty() {
                show_error(&d.frame, &tr!("Enter the passphrase."));
                return;
            }
            d.frame.window.close();
            DisksWindow(inner).act(Action::Unlock { path: path.clone(), passphrase });
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        dialog.passphrase.grab_focus();
        Some(dialog)
    }

    pub fn take_ownership_dialog(&self) -> Option<Rc<OwnershipDialog>> {
        let (_, part, _) = self.selected_partition()?;
        let (path, name) = ownable(&part)?;
        let frame = self.frame(&tr!("Take Ownership"), &tr!("Take Ownership"), false);
        frame.content.append(&gtk::Label::builder().label(tr!("Give your user ownership of the top folder of {name}?", name = name.as_str()))
            .xalign(0.0).wrap(true).max_width_chars(50).build());
        let recursive = gtk::CheckButton::with_label(&tr!("Also everything inside it"));
        frame.content.append(&recursive);
        let warning = gtk::Label::builder().label(tr!("This changes the owner of every file and folder on the file system, including files of other users."))
            .xalign(0.0).wrap(true).max_width_chars(50).visible(false).build();
        warning.add_css_class("disks-warning");
        frame.content.append(&warning);
        let shown = warning.clone();
        recursive.connect_toggled(move |b| shown.set_visible(b.is_active()));
        let dialog = Rc::new(OwnershipDialog { frame, recursive, warning });
        let w = Rc::downgrade(&self.0);
        let weak_dialog = Rc::downgrade(&dialog);
        dialog.frame.ok.connect_clicked(move |_| {
            let (Some(inner), Some(d)) = (w.upgrade(), weak_dialog.upgrade()) else { return };
            let recursive = d.recursive.is_active();
            d.frame.window.close();
            DisksWindow(inner).act(Action::TakeOwnership { path: path.clone(), recursive });
        });
        keep_alive(&dialog.frame.window, dialog.clone());
        dialog.frame.window.present();
        Some(dialog)
    }
}
