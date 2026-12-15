//! Rust port of `~/tessel-bluetooth/tessel-shell` (contracts/tessel-shell.md).
pub mod app;
pub mod app_catalog;
pub mod cli;
pub mod monitors;
pub mod server;
pub mod switcher;
pub mod wallpaper_schedule;
#[cfg(feature = "desktop")]
pub mod desktop;
#[cfg(feature = "fileops")]
pub mod fileops;
#[cfg(feature = "fileops")]
pub mod wallpaper_chooser;
#[cfg(feature = "fileops")]
pub mod wallpaper_slideshow;
