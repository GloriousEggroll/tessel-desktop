//! Tessel Printers backend: CUPS access (libcups FFI), a polling monitor, the
//! component's settings and the dock status stream. The GTK UI builds on this
//! crate; see API.md for the contract.

pub mod backend;
pub mod cups;
mod ffi;
pub mod ipp;
pub mod monitor;
pub mod notify;
pub mod options;
pub mod settings;
pub mod status;
pub mod testing;

pub use backend::{AddPrinter, AuthRequest, Authenticator, Credentials, Device, Driver, DriverChoice, Job, JobState,
                  PrintBackend, PrintError, Printer, PrinterState, Supply, WhichJobs};
pub use cups::CupsBackend;
pub use options::{OptionChoice, PrinterOptions};
