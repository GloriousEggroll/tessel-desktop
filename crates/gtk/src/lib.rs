//! Shared GTK4 helpers of Tessel (widgets, popups, OSD, blur and the
//! Tessel Dock palette theme). Re-exports `gtk4` as `gtk`.

pub use gtk;
pub use gtk4_layer_shell as layer_shell;

pub mod app_menu;
pub mod blur;
pub mod icon_watch;
pub mod launcher_properties;
pub mod button_gap;
pub mod osd;
pub mod palette;
pub mod placement;
pub mod plain_scale;
pub mod popup;
pub mod theme;
pub mod utils;
