//! Tessel Printers: CUPS access (libcups FFI), a polling monitor, the
//! component's settings, the dock status stream and the GTK4 UI (`ui`, `app`)
//! that `tessel-printers` and Global Settings use. See API.md for the contract.

pub mod app;
pub mod args;
pub mod backend;
pub mod cups;
pub mod demo;
mod ffi;
pub mod ipp;
pub mod monitor;
pub mod notify;
pub mod options;
pub mod settings;
pub mod status;
pub mod testing;
pub mod ui;

pub use backend::{AddPrinter, AuthRequest, Authenticator, Credentials, Device, Driver, DriverChoice, Job, JobState,
                  PrintBackend, PrintError, Printer, PrinterState, Supply, WhichJobs};
pub use cups::CupsBackend;
pub use options::{OptionChoice, PrinterOptions};
