//! Tessel Disks engine: the model, the file-system support table, the queue of
//! pending operations and the helper steps. No GTK, D-Bus or processes.
//! See ../DESIGN.md.

pub mod caps;
pub mod model;
pub mod ops;
pub mod steps;

#[cfg(test)]
mod tests;
