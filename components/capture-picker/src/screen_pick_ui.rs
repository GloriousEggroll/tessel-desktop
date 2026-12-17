//! The overlay of `--pick-color` and `--select-area` (see `screen_pick.rs`): every output is
//! frozen with grim first, then each gets a fullscreen layer-shell OVERLAY surface (keyboard
//! exclusive, namespace `tessel-color-picker` / `tessel-area-selection`) showing that image.

use crate::screen_pick::{self, Frozen, Mode, EXIT_CANCELLED, EXIT_ERROR, EXIT_PICKED, MAGNIFIER_PIXELS};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::process::{Command, Stdio};
use std::rc::Rc;
use tessel_core::tr;
use tessel_gtk::layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// Logical size of one magnified pixel.
const CELL: f64 = 11.0;
/// Height of the hex value strip under the magnifier.
const STRIP: f64 = 26.0;
/// Distance between the pointer and the magnifier.
const GAP: f64 = 24.0;

const CSS: &str = "
window.tessel-screen-pick { background: transparent; box-shadow: none; }
label.tessel-screen-pick-hint { background: rgba(0, 0, 0, 0.72); color: white; border-radius: 9999px;
  padding: 8px 18px; margin-top: 24px; font-weight: bold; }
";

struct Output {
    connector: String,
    geometry: gdk::Rectangle,
    frozen: Frozen,
    texture: gdk::Texture,
    view: RefCell<Option<gtk::DrawingArea>>,
    window: RefCell<Option<gtk::Window>>,
}

impl Output {
    fn logical(&self) -> (i32, i32) {
        (self.geometry.width(), self.geometry.height())
    }

    fn image(&self) -> (u32, u32) {
        (self.frozen.width, self.frozen.height)
    }
}

struct State {
    mode: Mode,
    outputs: Vec<Output>,
    /// Color mode: output index and physical pixel under the pointer (or moved by the arrows).
    pixel: Cell<Option<(usize, u32, u32)>>,
    /// Area mode: output index, drag origin and the current logical rectangle.
    origin: Cell<Option<(usize, f64, f64)>>,
    rectangle: Cell<Option<(usize, (f64, f64, f64, f64))>>,
    result: RefCell<Option<(i32, String)>>,
    main_loop: glib::MainLoop,
}

impl State {
    fn redraw(&self) {
        for output in &self.outputs {
            if let Some(view) = output.view.borrow().as_ref() {
                view.queue_draw();
            }
        }
    }

    fn finish(&self, status: i32, line: String) {
        if self.result.borrow().is_some() {
            return;
        }
        self.result.replace(Some((status, line)));
        for output in &self.outputs {
            if let Some(window) = output.window.borrow_mut().take() {
                window.destroy();
            }
        }
        self.main_loop.quit();
    }

    fn cancel(&self) {
        self.finish(EXIT_CANCELLED, String::new());
    }

    fn point(&self, index: usize, x: f64, y: f64) {
        let output = &self.outputs[index];
        let (px, py) = screen_pick::physical_pixel(x, y, output.logical(), output.image());
        self.pixel.set(Some((index, px, py)));
        self.redraw();
    }

    fn pick(&self) {
        let Some((index, x, y)) = self.pixel.get() else { return };
        match self.outputs[index].frozen.pixel(x, y) {
            Some(color) => self.finish(EXIT_PICKED, screen_pick::format_rgb(color)),
            None => self.finish(EXIT_ERROR, String::new()),
        }
    }

    fn key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let step = if modifiers.contains(gdk::ModifierType::SHIFT_MASK) { 10 } else { 1 };
        let delta = match key {
            gdk::Key::Escape => {
                self.cancel();
                return true;
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space if self.mode == Mode::PickColor => {
                self.pick();
                return true;
            }
            gdk::Key::Left | gdk::Key::KP_Left => (-step, 0),
            gdk::Key::Right | gdk::Key::KP_Right => (step, 0),
            gdk::Key::Up | gdk::Key::KP_Up => (0, -step),
            gdk::Key::Down | gdk::Key::KP_Down => (0, step),
            _ => return false,
        };
        if self.mode != Mode::PickColor {
            return false;
        }
        if let Some((index, x, y)) = self.pixel.get() {
            let (x, y) = screen_pick::moved_pixel((x, y), delta, self.outputs[index].image());
            self.pixel.set(Some((index, x, y)));
            self.redraw();
        }
        true
    }

    // Area mode.

    fn begin(&self, index: usize, x: f64, y: f64) {
        self.origin.set(Some((index, x, y)));
        self.rectangle.set(Some((index, (x, y, 0.0, 0.0))));
        self.redraw();
    }

    fn drag(&self, dx: f64, dy: f64) {
        let Some((index, ax, ay)) = self.origin.get() else { return };
        let (width, height) = self.outputs[index].logical();
        let bx = (ax + dx).clamp(0.0, width as f64);
        let by = (ay + dy).clamp(0.0, height as f64);
        self.rectangle.set(Some((index, (ax.min(bx), ay.min(by), (bx - ax).abs(), (by - ay).abs()))));
        self.redraw();
    }

    fn end(&self, dx: f64, dy: f64) {
        self.drag(dx, dy);
        let Some((index, rectangle)) = self.rectangle.get() else { return };
        let output = &self.outputs[index];
        // A click without a drag selects the whole output.
        let rectangle = if rectangle.2 < 2.0 || rectangle.3 < 2.0 {
            (0.0, 0.0, output.geometry.width() as f64, output.geometry.height() as f64)
        } else {
            rectangle
        };
        let line = screen_pick::format_area((output.geometry.x(), output.geometry.y()), rectangle);
        if let Mode::SelectArea { png: Some(path) } = &self.mode {
            let (x, y, w, h) = screen_pick::crop_rectangle(rectangle, output.logical(), output.image());
            if let Err(error) = write_png(&output.frozen.crop(x, y, w, h), path) {
                eprintln!("tessel-capture-picker: {}: {error}", path.display());
                self.finish(EXIT_ERROR, String::new());
                return;
            }
        }
        self.finish(EXIT_PICKED, line);
    }

    // Drawing.

    fn draw(&self, index: usize, context: &gtk::cairo::Context, width: i32, height: i32) {
        match self.mode {
            Mode::PickColor => self.draw_magnifier(index, context, width, height),
            Mode::SelectArea { .. } => self.draw_area(index, context, width, height),
        }
    }

    fn draw_magnifier(&self, index: usize, context: &gtk::cairo::Context, width: i32, height: i32) {
        let Some((current, px, py)) = self.pixel.get() else { return };
        if current != index {
            return;
        }
        let output = &self.outputs[index];
        let (logical, image) = (output.logical(), output.image());
        let (bx, by, bw, bh) = screen_pick::pixel_bounds(px, py, logical, image);
        let pointer = (bx + bw / 2.0, by + bh / 2.0);
        // The picked pixel itself, outlined on the frozen image.
        context.set_line_width(1.0);
        context.set_source_rgba(0.0, 0.0, 0.0, 0.9);
        context.rectangle(bx - 1.5, by - 1.5, bw + 3.0, bh + 3.0);
        let _ = context.stroke();
        context.set_source_rgba(1.0, 1.0, 1.0, 0.9);
        context.rectangle(bx - 0.5, by - 0.5, bw + 1.0, bh + 1.0);
        let _ = context.stroke();

        let side = CELL * MAGNIFIER_PIXELS as f64;
        let (ox, oy) = screen_pick::box_origin(pointer, (side, side + STRIP), (width, height), GAP);
        // Frame and shadow.
        context.set_source_rgba(0.0, 0.0, 0.0, 0.85);
        context.rectangle(ox - 3.0, oy - 3.0, side + 6.0, side + STRIP + 6.0);
        let _ = context.fill();
        let half = MAGNIFIER_PIXELS / 2;
        for row in 0..MAGNIFIER_PIXELS {
            for column in 0..MAGNIFIER_PIXELS {
                let (x, y) = (px as i64 + (column - half) as i64, py as i64 + (row - half) as i64);
                let color = (x >= 0 && y >= 0).then(|| output.frozen.pixel(x as u32, y as u32)).flatten();
                match color {
                    Some([r, g, b]) => context.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0),
                    None => context.set_source_rgb(0.12, 0.12, 0.12),
                }
                context.rectangle(ox + column as f64 * CELL, oy + row as f64 * CELL, CELL, CELL);
                let _ = context.fill();
            }
        }
        // Pixel grid.
        context.set_source_rgba(0.5, 0.5, 0.5, 0.35);
        context.set_line_width(1.0);
        for line in 1..MAGNIFIER_PIXELS {
            let offset = line as f64 * CELL + 0.5;
            context.move_to(ox + offset, oy);
            context.line_to(ox + offset, oy + side);
            context.move_to(ox, oy + offset);
            context.line_to(ox + side, oy + offset);
        }
        let _ = context.stroke();
        // The centre pixel: black and white outline, visible on any colour.
        let (cx, cy) = (ox + half as f64 * CELL, oy + half as f64 * CELL);
        context.set_line_width(2.0);
        context.set_source_rgb(0.0, 0.0, 0.0);
        context.rectangle(cx - 1.0, cy - 1.0, CELL + 2.0, CELL + 2.0);
        let _ = context.stroke();
        context.set_line_width(1.0);
        context.set_source_rgb(1.0, 1.0, 1.0);
        context.rectangle(cx + 0.5, cy + 0.5, CELL - 1.0, CELL - 1.0);
        let _ = context.stroke();
        // Swatch and hex value.
        if let Some(color) = output.frozen.pixel(px, py) {
            let (sy, size) = (oy + side + 5.0, STRIP - 10.0);
            context.set_source_rgb(color[0] as f64 / 255.0, color[1] as f64 / 255.0, color[2] as f64 / 255.0);
            context.rectangle(ox + 4.0, sy, size, size);
            let _ = context.fill_preserve();
            context.set_source_rgb(1.0, 1.0, 1.0);
            let _ = context.stroke();
            context.select_font_face("monospace", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
            context.set_font_size(13.0);
            context.move_to(ox + size + 12.0, sy + size - 3.0);
            let _ = context.show_text(&screen_pick::format_hex(color));
        }
    }

    #[allow(deprecated)]
    fn draw_area(&self, index: usize, context: &gtk::cairo::Context, width: i32, height: i32) {
        context.set_source_rgba(0.0, 0.0, 0.0, 0.38);
        context.rectangle(0.0, 0.0, width as f64, height as f64);
        match self.rectangle.get() {
            Some((current, (x, y, w, h))) if current == index && (w > 0.0 || h > 0.0) => {
                context.rectangle(x, y, w, h);
                context.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
                let _ = context.fill();
                let accent = self.outputs[index].view.borrow().as_ref()
                    .and_then(|view| view.style_context().lookup_color("theme_selected_bg_color"));
                match accent {
                    Some(accent) => context.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, 1.0),
                    None => context.set_source_rgb(0.21, 0.52, 0.89),
                }
                context.set_line_width(2.0);
                context.rectangle(x + 1.0, y + 1.0, (w - 2.0).max(0.0), (h - 2.0).max(0.0));
                let _ = context.stroke();
            }
            _ => {
                let _ = context.fill();
            }
        }
    }
}

fn write_png(image: &Frozen, path: &std::path::Path) -> Result<(), String> {
    let texture = texture(image);
    let bytes = texture.save_to_png_bytes();
    // Write into the file the portal created (keeps its 0600 mode), no rename.
    std::fs::write(path, &bytes[..]).map_err(|error| error.to_string())
}

fn texture(image: &Frozen) -> gdk::Texture {
    gdk::MemoryTexture::new(image.width as i32, image.height as i32, gdk::MemoryFormat::R8g8b8,
                            &glib::Bytes::from(&image.rgb[..]), image.width as usize * 3).upcast()
}

/// Every output's pixels, all grabbed before anything is shown. `grim` from PATH
/// (`TESSEL_PICKER_GRIM` overrides it, for tests).
fn freeze(monitors: &[(String, gdk::Rectangle, f64)]) -> Result<Vec<Frozen>, String> {
    let grim = std::env::var("TESSEL_PICKER_GRIM").ok().filter(|value| !value.is_empty()).unwrap_or_else(|| "grim".into());
    let mut children = Vec::new();
    for (connector, geometry, scale) in monitors {
        let factor = screen_pick::grim_scale(geometry.width(), *scale);
        let child = Command::new(&grim)
            .args(["-s", &format!("{factor:.9}"), "-o", connector, "-t", "ppm", "-"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).spawn()
            .map_err(|error| format!("{grim}: {error}"))?;
        children.push(child);
    }
    let mut images = Vec::new();
    for (mut child, (connector, _, _)) in children.into_iter().zip(monitors) {
        let mut data = Vec::new();
        if let Some(mut stdout) = child.stdout.take() {
            stdout.read_to_end(&mut data).map_err(|error| error.to_string())?;
        }
        let status = child.wait().map_err(|error| error.to_string())?;
        if !status.success() {
            return Err(format!("{grim} -o {connector} failed ({status})"));
        }
        images.push(screen_pick::parse_ppm(&data).map_err(|error| format!("{connector}: {error}"))?);
    }
    Ok(images)
}

/// Runs the overlay; returns the exit status and the stdout line (empty unless picked).
pub fn run(mode: Mode) -> (i32, String) {
    match run_inner(mode) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("tessel-capture-picker: {error}");
            (EXIT_ERROR, String::new())
        }
    }
}

fn run_inner(mode: Mode) -> Result<(i32, String), String> {
    gtk::init().map_err(|_| "Failed to open display".to_owned())?;
    let display = gdk::Display::default().ok_or("Failed to open display")?;
    if !tessel_gtk::layer_shell::is_supported() {
        return Err(tr!("Screen selection requires a Wayland layer-shell desktop."));
    }
    let list = display.monitors();
    let mut monitors = Vec::new();
    for index in 0..list.n_items() {
        let Some(monitor) = list.item(index).and_downcast::<gdk::Monitor>() else { continue };
        let Some(connector) = monitor.connector() else { continue };
        monitors.push((monitor, connector.to_string()));
    }
    if monitors.is_empty() {
        return Err("no outputs".into());
    }
    let described: Vec<_> = monitors.iter().map(|(monitor, connector)| (connector.clone(), monitor.geometry(), monitor.scale())).collect();
    let images = freeze(&described)?;
    let outputs = described.into_iter().zip(images).map(|((connector, geometry, _), frozen)| Output {
        connector, geometry, texture: texture(&frozen), frozen, view: RefCell::default(), window: RefCell::default(),
    }).collect();
    let state = Rc::new(State {
        mode: mode.clone(), outputs, pixel: Cell::new(None), origin: Cell::new(None), rectangle: Cell::new(None),
        result: RefCell::new(None), main_loop: glib::MainLoop::new(None, false),
    });
    let css = tessel_gtk::utils::add_css(CSS, Some(&display), tessel_gtk::utils::PRIORITY_USER + 100);
    let (namespace, hint) = match mode {
        Mode::PickColor => ("tessel-color-picker", tr!("Click to pick a color. Esc to cancel.")),
        Mode::SelectArea { .. } => ("tessel-area-selection", tr!("Drag to select an area, or click a screen. Esc to cancel.")),
    };
    for (index, (monitor, _)) in monitors.iter().enumerate() {
        let output = &state.outputs[index];
        let window = gtk::Window::builder().decorated(false).title(namespace).build();
        window.add_css_class("tessel-screen-pick");
        window.init_layer_shell();
        window.set_namespace(Some(namespace));
        window.set_monitor(Some(monitor));
        window.set_layer(Layer::Overlay);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        let picture = gtk::Picture::for_paintable(&output.texture);
        picture.set_content_fit(gtk::ContentFit::Fill);
        picture.set_can_shrink(true);
        let view = gtk::DrawingArea::builder().hexpand(true).vexpand(true).build();
        let weak = Rc::downgrade(&state);
        view.set_draw_func(move |_, context, width, height| {
            if let Some(state) = weak.upgrade() {
                state.draw(index, context, width, height);
            }
        });
        view.set_cursor_from_name(Some("crosshair"));
        let label = gtk::Label::builder().label(hint.as_str()).halign(gtk::Align::Center).valign(gtk::Align::Start)
            .can_target(false).build();
        label.add_css_class("tessel-screen-pick-hint");
        let layers = gtk::Overlay::builder().child(&picture).build();
        layers.add_overlay(&view);
        layers.add_overlay(&label);
        window.set_child(Some(&layers));
        match &mode {
            Mode::PickColor => {
                let motion = gtk::EventControllerMotion::new();
                let weak = Rc::downgrade(&state);
                motion.connect_enter(move |_, x, y| if let Some(state) = weak.upgrade() { state.point(index, x, y) });
                let weak = Rc::downgrade(&state);
                motion.connect_motion(move |_, x, y| if let Some(state) = weak.upgrade() { state.point(index, x, y) });
                view.add_controller(motion);
                let click = gtk::GestureClick::builder().button(0).build();
                let weak = Rc::downgrade(&state);
                click.connect_pressed(move |gesture, _, x, y| {
                    let Some(state) = weak.upgrade() else { return };
                    match gesture.current_button() {
                        1 => {
                            state.point(index, x, y);
                            state.pick();
                        }
                        3 => state.cancel(),
                        _ => {}
                    }
                });
                view.add_controller(click);
            }
            Mode::SelectArea { .. } => {
                let drag = gtk::GestureDrag::builder().button(1).build();
                let weak = Rc::downgrade(&state);
                drag.connect_drag_begin(move |_, x, y| if let Some(state) = weak.upgrade() { state.begin(index, x, y) });
                let weak = Rc::downgrade(&state);
                drag.connect_drag_update(move |_, x, y| if let Some(state) = weak.upgrade() { state.drag(x, y) });
                let weak = Rc::downgrade(&state);
                drag.connect_drag_end(move |_, x, y| if let Some(state) = weak.upgrade() { state.end(x, y) });
                view.add_controller(drag);
                let click = gtk::GestureClick::builder().button(3).build();
                let weak = Rc::downgrade(&state);
                click.connect_pressed(move |_, _, _, _| if let Some(state) = weak.upgrade() { state.cancel() });
                view.add_controller(click);
            }
        }
        // Capture phase: before GtkWindow's own arrow-key focus moves.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&state);
        keys.connect_key_pressed(move |_, key, _, modifiers| match weak.upgrade() {
            Some(state) if state.key(key, modifiers) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
        output.view.replace(Some(view));
        output.window.replace(Some(window));
    }
    for output in &state.outputs {
        if let Some(window) = output.window.borrow().as_ref() {
            window.present();
        }
        eprintln!("tessel-capture-picker: {} frozen at {}x{} ({}x{} logical)", output.connector, output.frozen.width,
                  output.frozen.height, output.geometry.width(), output.geometry.height());
    }
    let mut sources = Vec::new();
    let weak = Rc::downgrade(&state);
    sources.push(glib::timeout_add_seconds_local(screen_pick::TIMEOUT_SECONDS, move || {
        if let Some(state) = weak.upgrade() {
            state.cancel();
        }
        glib::ControlFlow::Break
    }));
    // The portal went away: nobody is waiting for the answer.
    let parent = crate::entry::parent_pid();
    let weak = Rc::downgrade(&state);
    sources.push(glib::timeout_add_seconds_local(1, move || {
        if unsafe { libc::getppid() } != parent {
            if let Some(state) = weak.upgrade() {
                state.cancel();
            }
        }
        glib::ControlFlow::Continue
    }));
    for signum in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let weak = Rc::downgrade(&state);
        sources.push(tessel_core::glib_compat::unix_signal_add_local(signum, move || {
            if let Some(state) = weak.upgrade() {
                state.cancel();
            }
            glib::ControlFlow::Continue
        }));
    }
    state.main_loop.run();
    for source in sources {
        tessel_core::glib_compat::source_remove(source);
    }
    // Let the compositor unmap the surfaces before the answer goes out.
    let context = glib::MainContext::default();
    while context.pending() {
        context.iteration(false);
    }
    tessel_gtk::utils::remove_css(&display, &css);
    let result = state.result.borrow().clone().unwrap_or((EXIT_CANCELLED, String::new()));
    Ok(result)
}
