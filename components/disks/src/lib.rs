//! Tessel Disks: a partition editor with GParted's functionality (see ../DESIGN.md).
pub mod app;
pub mod bar;
pub mod dialogs;
pub mod fixtures;
pub mod format;
pub mod helper;
pub mod placement;
pub mod progress;
pub mod udisks;
pub mod ui;

#[cfg(test)]
mod tests;
