//! `hdr-pattern CONNECTOR black|peak|fullFrame|white|sdr-srgb|sdr-709 NITS`: a
//! fullscreen HDR10 (or SDR reference) test pattern on one monitor, for HDR
//! Calibration (contracts/tessel-hdr-calibration.md §2).
//!
//! The pattern is a 10-bit XRGB2101010 shm buffer tagged through the
//! color-management-v1 protocol: BT.2020 primaries with the ST 2084 (PQ)
//! transfer function for the HDR fields, sRGB primaries with the compound
//! power 2.4 (sRGB) or BT.1886 curve for the SDR references, which the
//! compositor maps to the applied SDR white.
//!
//! Enter prints `{"encoding": …, "nits": …}` and exits 0; Escape (or closing)
//! exits 2; anything that stops the pattern otherwise (the monitor removed, HDR
//! turned off, a compositor without colour management) is a sentence on stderr
//! and exit 1.

use std::io::Write;
use std::os::fd::AsFd;

use tessel_hdr_calibration::pattern::{self, Field};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
                               wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_output_v1 as cm_output, wp_color_management_surface_v1 as cm_surface, wp_color_manager_v1 as cm,
    wp_image_description_creator_params_v1 as cm_params, wp_image_description_info_v1 as cm_info, wp_image_description_v1 as cm_desc,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const CANCELLED: i32 = 2;

// evdev key codes.
const KEY_ESC: u32 = 1;
const KEY_ENTER: u32 = 28;
const KEY_H: u32 = 35;
const KEY_KPENTER: u32 = 96;
const KEY_UP: u32 = 103;
const KEY_PAGEUP: u32 = 104;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_DOWN: u32 = 108;
const KEY_PAGEDOWN: u32 = 109;

enum Outcome {
    Accepted,
    Cancelled,
    Failed(String),
}

/// Which image description an event is about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Desc {
    /// The pattern's own.
    Pattern,
    /// The monitor's (is HDR still on?).
    Output,
}

struct Output {
    output: wl_output::WlOutput,
    global: u32,
    name: Option<String>,
}

#[derive(Default)]
struct Support {
    parametric: bool,
    tfs: Vec<cm::TransferFunction>,
    primaries: Vec<cm::Primaries>,
    perceptual: bool,
}

struct State {
    field: Field,
    nits: f64,
    connector: String,
    outputs: Vec<Output>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shm_10bit: bool,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    manager: Option<cm::WpColorManagerV1>,
    support: Support,
    target: Option<(wl_output::WlOutput, u32)>,
    surface: Option<wl_surface::WlSurface>,
    color_surface: Option<cm_surface::WpColorManagementSurfaceV1>,
    color_output: Option<cm_output::WpColorManagementOutputV1>,
    description: Option<cm_desc::WpImageDescriptionV1>,
    description_ready: bool,
    description_set: bool,
    /// The monitor's transfer function, as its latest image description says.
    output_tf: Option<cm::TransferFunction>,
    size: (u32, u32),
    configured: bool,
    dirty: bool,
    help: bool,
    outcome: Option<Outcome>,
}

impl State {
    fn fail(&mut self, message: impl Into<String>) {
        if self.outcome.is_none() {
            self.outcome = Some(Outcome::Failed(message.into()));
        }
    }

    fn adjust(&mut self, steps: f64) {
        let moved = self.field.adjust(self.nits, steps);
        if moved != self.nits {
            self.nits = moved;
            self.dirty = true;
        }
    }

    /// Asks for the monitor's current image description (answered by `Desc::Output` events).
    fn query_output(&mut self, qh: &QueueHandle<State>) {
        if let Some(color_output) = &self.color_output {
            color_output.get_image_description(qh, Desc::Output);
        }
    }

    fn draw(&mut self, qh: &QueueHandle<State>) -> Result<(), String> {
        let (Some(surface), Some(shm)) = (self.surface.clone(), self.shm.clone()) else { return Ok(()) };
        let (width, height) = self.size;
        let mut pixels = pattern::render(self.field, self.nits, width, height);
        if self.help {
            overlay(&mut pixels, self.field, self.nits, width, height);
        }
        let bytes: Vec<u8> = pixels.iter().flat_map(|pixel| pixel.to_le_bytes()).collect();
        let file = memfd(&bytes)?;
        let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, qh, ());
        let buffer = pool.create_buffer(0, width as i32, height as i32, (width * 4) as i32, wl_shm::Format::Xrgb2101010, qh, ());
        pool.destroy();
        if !self.description_set {
            if let (Some(color_surface), Some(description)) = (&self.color_surface, &self.description) {
                let intent = if self.support.perceptual { cm::RenderIntent::Perceptual } else { cm::RenderIntent::Relative };
                color_surface.set_image_description(description, intent);
                self.description_set = true;
            }
        }
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width as i32, height as i32);
        surface.commit();
        self.dirty = false;
        Ok(())
    }
}

/// The title, value and instructions on a black panel at the bottom centre
/// (the top left is where the compositor shows the display's identifier).
fn overlay(pixels: &mut [u32], field: Field, nits: f64, width: u32, height: u32) {
    use gtk::cairo;
    let value = if field.is_reference() { String::new() } else { format!(": {} nits", format_nits(nits)) };
    let title = format!("{}{value}", field.title());
    let lines = field.instructions();
    // Measure the text first, so the panel is only as wide as it.
    let text_width = {
        let Ok(probe) = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1) else { return };
        let Ok(context) = cairo::Context::new(&probe) else { return };
        context.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        context.set_font_size(28.0);
        let mut widest = context.text_extents(&title).map(|e| e.x_advance()).unwrap_or(0.0);
        context.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        context.set_font_size(18.0);
        for text in lines {
            widest = widest.max(context.text_extents(text).map(|e| e.x_advance()).unwrap_or(0.0));
        }
        widest.ceil() as u32
    };
    let margin = pattern::HELP_MARGIN;
    let panel_width = (text_width + 40).min(width.saturating_sub(2 * margin));
    let panel_height = pattern::help_panel_height(height);
    if panel_width < 40 || panel_height < 40 {
        return;
    }
    let Ok(mut image) = cairo::ImageSurface::create(cairo::Format::ARgb32, panel_width as i32, panel_height as i32) else { return };
    {
        let Ok(context) = cairo::Context::new(&image) else { return };
        let centre = |context: &cairo::Context, text: &str, y: f64| {
            let advance = context.text_extents(text).map(|e| e.x_advance()).unwrap_or(0.0);
            context.move_to(((f64::from(panel_width) - advance) / 2.0).max(20.0), y);
            let _ = context.show_text(text);
        };
        context.set_source_rgb(1.0, 1.0, 1.0);
        context.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        context.set_font_size(28.0);
        centre(&context, &title, 44.0);
        context.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        context.set_font_size(18.0);
        for (line, text) in lines.iter().enumerate() {
            centre(&context, text, 84.0 + 30.0 * line as f64);
        }
    }
    image.flush();
    let stride = image.stride() as usize;
    let Ok(data) = image.data() else { return };
    // HDR patterns: text at 100 nits, not at the 10000 nit maximum. SDR: near white.
    let text_code = if field.is_reference() { 900 } else { pattern::pq_code(100.0) };
    let left = (width - panel_width) / 2;
    let top = height.saturating_sub(margin + panel_height);
    pattern::draw_overlay(pixels, width, &data, panel_width, panel_height, stride, left, top, text_code);
}

fn format_nits(nits: f64) -> String {
    let text = format!("{nits:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn memfd(bytes: &[u8]) -> Result<std::fs::File, String> {
    use std::os::fd::FromRawFd;
    // SAFETY: a plain syscall with a valid NUL-terminated name; the fd is owned below.
    let fd = unsafe { libc::memfd_create(c"hdr-pattern".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(format!("Could not create the pattern buffer: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: fd was just created and is owned by nothing else.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(bytes).map_err(|error| format!("Could not create the pattern buffer: {error}"))?;
    Ok(file)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (connector, field, nits) = match args.as_slice() {
        [connector, field, nits] => match (Field::parse(field), nits.parse::<f64>()) {
            (Some(field), Ok(nits)) if nits.is_finite() => (connector.clone(), field, nits),
            _ => usage(),
        },
        _ => usage(),
    };
    std::process::exit(match run(connector, field, nits) {
        Outcome::Accepted => 0,
        Outcome::Cancelled => CANCELLED,
        Outcome::Failed(message) => {
            eprintln!("{message}");
            1
        }
    });
}

fn usage() -> ! {
    eprintln!("usage: hdr-pattern CONNECTOR black|peak|fullFrame|white|sdr-srgb|sdr-709 NITS");
    std::process::exit(1);
}

fn run(connector: String, field: Field, nits: f64) -> Outcome {
    let (low, high) = field.range();
    let mut state = State {
        field, nits: if field.is_reference() { nits } else { nits.clamp(low, high) }, connector, outputs: Vec::new(), compositor: None,
        shm: None, shm_10bit: false, wm_base: None, seat: None, keyboard: None, pointer: None, manager: None, support: Support::default(),
        target: None, surface: None, color_surface: None, color_output: None, description: None, description_ready: false,
        description_set: false, output_tf: None, size: (0, 0), configured: false, dirty: true, help: true, outcome: None,
    };
    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(error) => return Outcome::Failed(format!("Could not connect to the compositor: {error}")),
    };
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    // Globals, then the outputs' names, the shm formats and colour management support.
    for _ in 0..2 {
        if let Err(error) = queue.roundtrip(&mut state) {
            return Outcome::Failed(format!("The compositor connection failed: {error}"));
        }
    }
    if let Err(message) = setup(&mut state, &qh) {
        return Outcome::Failed(message);
    }
    while state.outcome.is_none() {
        if state.configured && state.description_ready && state.dirty && state.size.0 > 0 && state.size.1 > 0 {
            if let Err(message) = state.draw(&qh) {
                state.fail(message);
                break;
            }
        }
        if let Err(error) = queue.blocking_dispatch(&mut state) {
            state.fail(format!("The compositor connection failed: {error}"));
        }
    }
    let outcome = state.outcome.take().unwrap_or(Outcome::Cancelled);
    if let Outcome::Accepted = outcome {
        println!("{}", serde_json::json!({"encoding": state.field.encoding(), "nits": state.nits}));
    }
    let _ = conn.flush();
    outcome
}

fn setup(state: &mut State, qh: &QueueHandle<State>) -> Result<(), String> {
    let (Some(compositor), Some(wm_base), Some(_)) = (state.compositor.clone(), state.wm_base.clone(), state.shm.as_ref()) else {
        return Err("This compositor cannot show test patterns.".into());
    };
    let Some(manager) = state.manager.clone() else {
        return Err("This compositor has no colour management, so it cannot show HDR test patterns. Start a session with the updated tessel-wc.".into());
    };
    if !state.shm_10bit {
        return Err("This compositor cannot show 10-bit test patterns.".into());
    }
    let Some(target) = state.outputs.iter().find(|output| output.name.as_deref() == Some(state.connector.as_str())) else {
        return Err(format!("Monitor {} is not connected.", state.connector));
    };
    let (output, global) = (target.output.clone(), target.global);
    state.target = Some((output.clone(), global));
    let (tf, primaries) = match state.field {
        Field::SdrSrgb => (cm::TransferFunction::CompoundPower24, cm::Primaries::Srgb),
        Field::Sdr709 => (cm::TransferFunction::Bt1886, cm::Primaries::Srgb),
        _ => (cm::TransferFunction::St2084Pq, cm::Primaries::Bt2020),
    };
    if !state.support.parametric || !state.support.tfs.contains(&tf) || !state.support.primaries.contains(&primaries) {
        return Err("This compositor cannot show this test pattern's colours.".into());
    }
    let creator = manager.create_parametric_creator(qh, ());
    creator.set_tf_named(tf);
    creator.set_primaries_named(primaries);
    state.description = Some(creator.create(qh, Desc::Pattern));

    // HDR patterns stop when the monitor leaves HDR.
    if !state.field.is_reference() {
        state.color_output = Some(manager.get_output(&output, qh, ()));
        state.query_output(qh);
    }

    let surface = compositor.create_surface(qh, ());
    state.color_surface = Some(manager.get_surface(&surface, qh, ()));
    let xdg = wm_base.get_xdg_surface(&surface, qh, ());
    let toplevel = xdg.get_toplevel(qh, ());
    toplevel.set_title("HDR test pattern".into());
    toplevel.set_app_id("org.tessel.HDRPattern".into());
    toplevel.set_fullscreen(Some(&output));
    surface.commit();
    state.surface = Some(surface);
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(state: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        match event {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, version.min(2), qh, ())),
                "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, version.min(5), qh, ())),
                "wp_color_manager_v1" => state.manager = Some(registry.bind(name, version.min(2), qh, ())),
                // Version 4 tells the connector name.
                "wl_output" if version >= 4 => {
                    let output = registry.bind(name, 4, qh, name);
                    state.outputs.push(Output { output, global: name, name: None });
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if state.target.as_ref().is_some_and(|(_, global)| *global == name) {
                    let connector = state.connector.clone();
                    state.fail(format!("Monitor {connector} was disconnected."));
                }
                state.outputs.retain(|output| output.global != name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(state: &mut Self, _: &wl_output::WlOutput, event: wl_output::Event, global: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = event {
            if let Some(output) = state.outputs.iter_mut().find(|output| output.global == *global) {
                output.name = Some(name);
            }
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(state: &mut Self, _: &wl_shm::WlShm, event: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_shm::Event::Format { format: WEnum::Value(wl_shm::Format::Xrgb2101010) } = event {
            state.shm_10bit = true;
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(_: &mut Self, buffer: &wl_buffer::WlBuffer, event: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = event {
            buffer.destroy();
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(_: &mut Self, base: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(state: &mut Self, surface: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
            state.dirty = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(state: &mut Self, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.size = (width as u32, height as u32);
                } else if state.size == (0, 0) {
                    // No size chosen by the compositor: a common screen size until it says otherwise.
                    state.size = (1920, 1080);
                }
            }
            xdg_toplevel::Event::Close => {
                if state.outcome.is_none() {
                    state.outcome = Some(Outcome::Cancelled);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event {
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(state: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let wl_keyboard::Event::Key { key, state: WEnum::Value(wl_keyboard::KeyState::Pressed), .. } = event else { return };
        match key {
            KEY_ESC => state.outcome = state.outcome.take().or(Some(Outcome::Cancelled)),
            KEY_ENTER | KEY_KPENTER => state.outcome = state.outcome.take().or(Some(Outcome::Accepted)),
            KEY_H => {
                state.help = !state.help;
                state.dirty = true;
            }
            KEY_UP | KEY_RIGHT => state.adjust(1.0),
            KEY_DOWN | KEY_LEFT => state.adjust(-1.0),
            KEY_PAGEUP => state.adjust(10.0),
            KEY_PAGEDOWN => state.adjust(-10.0),
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(state: &mut Self, pointer: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            // No pointer over the pattern.
            wl_pointer::Event::Enter { serial, .. } => pointer.set_cursor(serial, None, 0, 0),
            wl_pointer::Event::Axis { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value, .. } if value != 0.0 => {
                state.adjust(if value < 0.0 { 1.0 } else { -1.0 });
            }
            _ => {}
        }
    }
}

impl Dispatch<cm::WpColorManagerV1, ()> for State {
    fn event(state: &mut Self, _: &cm::WpColorManagerV1, event: cm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            cm::Event::SupportedFeature { feature: WEnum::Value(cm::Feature::Parametric) } => state.support.parametric = true,
            cm::Event::SupportedTfNamed { tf: WEnum::Value(tf) } => state.support.tfs.push(tf),
            cm::Event::SupportedPrimariesNamed { primaries: WEnum::Value(primaries) } => state.support.primaries.push(primaries),
            cm::Event::SupportedIntent { render_intent: WEnum::Value(cm::RenderIntent::Perceptual) } => state.support.perceptual = true,
            _ => {}
        }
    }
}

impl Dispatch<cm_desc::WpImageDescriptionV1, Desc> for State {
    fn event(state: &mut Self, description: &cm_desc::WpImageDescriptionV1, event: cm_desc::Event, which: &Desc, _: &Connection,
             qh: &QueueHandle<Self>) {
        match (which, event) {
            (Desc::Pattern, cm_desc::Event::Ready { .. } | cm_desc::Event::Ready2 { .. }) => {
                state.description_ready = true;
                state.dirty = true;
            }
            (Desc::Pattern, cm_desc::Event::Failed { msg, .. }) => state.fail(format!("The compositor refused the test pattern's colours: {msg}")),
            (Desc::Output, cm_desc::Event::Ready { .. } | cm_desc::Event::Ready2 { .. }) => {
                description.get_information(qh, ());
                description.destroy();
            }
            // No description for the monitor: it cannot be in HDR.
            (Desc::Output, cm_desc::Event::Failed { .. }) => {
                description.destroy();
                state.fail("HDR is not on for this monitor.");
            }
            _ => {}
        }
    }
}

impl Dispatch<cm_info::WpImageDescriptionInfoV1, ()> for State {
    fn event(state: &mut Self, _: &cm_info::WpImageDescriptionInfoV1, event: cm_info::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            cm_info::Event::TfNamed { tf: WEnum::Value(tf) } => state.output_tf = Some(tf),
            cm_info::Event::TfPower { .. } => state.output_tf = None,
            cm_info::Event::Done => {
                if state.output_tf != Some(cm::TransferFunction::St2084Pq) {
                    state.fail("HDR was turned off for this monitor.");
                }
                state.output_tf = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<cm_output::WpColorManagementOutputV1, ()> for State {
    fn event(state: &mut Self, _: &cm_output::WpColorManagementOutputV1, event: cm_output::Event, _: &(), _: &Connection,
             qh: &QueueHandle<Self>) {
        if let cm_output::Event::ImageDescriptionChanged = event {
            state.query_output(qh);
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore cm_surface::WpColorManagementSurfaceV1);
delegate_noop!(State: ignore cm_params::WpImageDescriptionCreatorParamsV1);
