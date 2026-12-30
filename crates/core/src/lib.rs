//! Non-GUI foundation of Tessel (ports of tessel-bluetooth/shared).
//!
//! Start every binary with [`i18n::initialize`] before GTK initializes.

pub mod app_identity;
pub mod base64;
pub mod bus;
pub mod clock;
pub mod cursor_theme;
pub mod desktop_entry;
pub mod device_copy;
pub mod display_identity;
pub mod executable;
pub mod fsutil;
pub mod glib_compat;
pub mod gtk_theme;
pub mod i18n;
pub mod labwc_hdr;
pub mod launcher_icons;
pub mod icon_theme;
pub mod lang;
pub mod look;
pub mod paths;
pub mod pyerr;
pub mod pyfmt;
pub mod pyjson;
pub mod remote_control;
pub mod scheduler;
pub mod screens;
pub mod session_keys;
pub mod secrets;
pub mod service_settings;
pub mod shell;
pub mod sun;
pub mod single_instance;
pub mod sound;
pub mod startup;
pub mod timer;
pub mod values;
pub mod wallpaper;

pub use i18n::{translate, translate_with};
pub use pyfmt::Arg;
