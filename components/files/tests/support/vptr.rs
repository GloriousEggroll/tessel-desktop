//! A zwlr_virtual_pointer_v1 on the private compositor (the one of
//! components/shell/tests/desktop_headless.rs, plus scrolling): real motion,
//! button and axis events, through libwayland-client itself.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{null, null_mut};

#[repr(C)]
pub struct WlMessage { name: *const c_char, signature: *const c_char, types: *const *const WlInterface }
#[repr(C)]
pub struct WlInterface { name: *const c_char, version: c_int, method_count: c_int, methods: *const WlMessage, event_count: c_int, events: *const WlMessage }
struct Shared<T>(T);
unsafe impl<T> Sync for Shared<T> {}

macro_rules! c { ($s:literal) => { concat!($s, "\0").as_ptr() as *const c_char } }
static NO_TYPES: Shared<[*const WlInterface; 5]> = Shared([null(); 5]);
static CREATE_TYPES: Shared<[*const WlInterface; 2]> = Shared([null(), &POINTER.0 as *const WlInterface]);
static POINTER_REQUESTS: Shared<[WlMessage; 9]> = Shared([
    WlMessage { name: c!("motion"), signature: c!("uff"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("motion_absolute"), signature: c!("uuuuu"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("button"), signature: c!("uuu"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("axis"), signature: c!("uuf"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("frame"), signature: c!(""), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("axis_source"), signature: c!("u"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("axis_stop"), signature: c!("uu"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("axis_discrete"), signature: c!("uufi"), types: NO_TYPES.0.as_ptr() },
    WlMessage { name: c!("destroy"), signature: c!(""), types: NO_TYPES.0.as_ptr() },
]);
static POINTER: Shared<WlInterface> = Shared(WlInterface { name: c!("zwlr_virtual_pointer_v1"), version: 1, method_count: 9, methods: &POINTER_REQUESTS.0 as *const WlMessage, event_count: 0, events: null() });
static MANAGER_REQUESTS: Shared<[WlMessage; 2]> = Shared([
    WlMessage { name: c!("create_virtual_pointer"), signature: c!("?on"), types: &CREATE_TYPES.0 as *const *const WlInterface },
    WlMessage { name: c!("destroy"), signature: c!(""), types: NO_TYPES.0.as_ptr() },
]);
static MANAGER: Shared<WlInterface> = Shared(WlInterface { name: c!("zwlr_virtual_pointer_manager_v1"), version: 1, method_count: 2, methods: &MANAGER_REQUESTS.0 as *const WlMessage, event_count: 0, events: null() });

#[link(name = "wayland-client")]
extern "C" {
    static wl_registry_interface: WlInterface;
    static wl_seat_interface: WlInterface;
    fn wl_display_connect(name: *const c_char) -> *mut c_void;
    fn wl_display_disconnect(display: *mut c_void);
    fn wl_display_roundtrip(display: *mut c_void) -> c_int;
    fn wl_display_flush(display: *mut c_void) -> c_int;
    fn wl_proxy_get_version(proxy: *mut c_void) -> u32;
    fn wl_proxy_add_listener(proxy: *mut c_void, implementation: *const c_void, data: *mut c_void) -> c_int;
    fn wl_proxy_marshal_flags(proxy: *mut c_void, opcode: u32, interface: *const WlInterface, version: u32, flags: u32, ...) -> *mut c_void;
}

#[derive(Default)]
struct Globals { manager: Option<u32>, seat: Option<u32> }
#[repr(C)]
struct RegistryListener {
    global: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const c_char, u32),
    global_remove: unsafe extern "C" fn(*mut c_void, *mut c_void, u32),
}
unsafe extern "C" fn global(data: *mut c_void, _: *mut c_void, name: u32, interface: *const c_char, _: u32) {
    let globals = &mut *(data as *mut Globals);
    match CStr::from_ptr(interface).to_bytes() {
        b"zwlr_virtual_pointer_manager_v1" => globals.manager = Some(name),
        b"wl_seat" if globals.seat.is_none() => globals.seat = Some(name),
        _ => {}
    }
}
unsafe extern "C" fn global_remove(_: *mut c_void, _: *mut c_void, _: u32) {}
static LISTENER: RegistryListener = RegistryListener { global, global_remove };

pub struct Pointer { display: *mut c_void, pointer: *mut c_void, extent: (u32, u32), time: u32 }

impl Pointer {
    /// `extent`: the whole output layout, so absolute motion is in global pixels.
    pub fn new(extent: (u32, u32)) -> Result<Pointer, String> {
        unsafe {
            let display = wl_display_connect(null());
            if display.is_null() {
                return Err("no Wayland display".into());
            }
            let registry = wl_proxy_marshal_flags(display, 1, &wl_registry_interface, wl_proxy_get_version(display), 0, null_mut::<c_void>());
            let mut globals = Box::new(Globals::default());
            wl_proxy_add_listener(registry, &LISTENER as *const RegistryListener as *const c_void, &mut *globals as *mut Globals as *mut c_void);
            wl_display_roundtrip(display);
            let (Some(manager), Some(seat)) = (globals.manager, globals.seat) else {
                wl_display_disconnect(display);
                return Err("no zwlr_virtual_pointer_manager_v1 or wl_seat".into());
            };
            let manager = wl_proxy_marshal_flags(registry, 0, &MANAGER.0, 1, 0, manager, MANAGER.0.name, 1u32, null_mut::<c_void>());
            let seat = wl_proxy_marshal_flags(registry, 0, &wl_seat_interface, 1, 0, seat, wl_seat_interface.name, 1u32, null_mut::<c_void>());
            let pointer = wl_proxy_marshal_flags(manager, 0, &POINTER.0, 1, 0, seat, null_mut::<c_void>());
            wl_display_roundtrip(display);
            Ok(Pointer { display, pointer, extent, time: 1 })
        }
    }

    fn tick(&mut self) -> u32 {
        self.time += 16;
        self.time
    }

    fn frame(&mut self) {
        unsafe {
            wl_proxy_marshal_flags(self.pointer, 4, null(), 1, 0);
            wl_display_flush(self.display);
        }
    }

    pub fn move_to(&mut self, x: f64, y: f64) {
        let t = self.tick();
        unsafe { wl_proxy_marshal_flags(self.pointer, 1, null(), 1, 0, t, x.max(0.0) as u32, y.max(0.0) as u32, self.extent.0, self.extent.1) };
        self.frame();
    }

    /// The left button.
    pub fn button(&mut self, pressed: bool) { self.press(0x110, pressed) }

    /// Any button, by its evdev code (0x111 is the right one).
    pub fn press(&mut self, code: u32, pressed: bool) {
        let t = self.tick();
        unsafe { wl_proxy_marshal_flags(self.pointer, 2, null(), 1, 0, t, code, pressed as u32) };
        self.frame();
    }
}

impl Pointer {
    /// One wheel movement in logical pixels, as a wheel (`steps` notches) or a touchpad (`steps` 0).
    pub fn scroll(&mut self, value: f64, steps: i32) {
        let t = self.tick();
        let fixed = (value * 256.0) as c_int;
        unsafe {
            if steps != 0 {
                wl_proxy_marshal_flags(self.pointer, 5, null(), 1, 0, 0u32);
                wl_proxy_marshal_flags(self.pointer, 7, null(), 1, 0, t, 0u32, fixed, steps as c_int);
            } else {
                wl_proxy_marshal_flags(self.pointer, 5, null(), 1, 0, 1u32);
                wl_proxy_marshal_flags(self.pointer, 3, null(), 1, 0, t, 0u32, fixed);
            }
        }
        self.frame();
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        unsafe {
            wl_proxy_marshal_flags(self.pointer, 8, null(), 1, 1);
            wl_display_roundtrip(self.display);
            wl_display_disconnect(self.display);
        }
    }
}
