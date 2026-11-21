//! Dock status stream for printers (see API.md): JSON lines on stdout,
//! deduplicated and flushed; exits when stdout closes or on SIGTERM/SIGINT.
//! No GTK: libcups + gio (for notifications) only.

use std::io::Write;
use std::sync::Arc;
use tessel_printers::status::{parse_args, Mode, StatusLoop, USAGE};

fn main() {
    tessel_core::i18n::initialize();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match parse_args(&args) {
        Ok(mode) => mode,
        Err(error) => {
            eprint!("{USAGE}");
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    if mode == Mode::Help {
        print!("{USAGE}");
        return;
    }
    // SIGPIPE must surface as EPIPE (write error → clean exit), not kill us.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    let backend = Arc::new(tessel_printers::CupsBackend::new());
    let mut status = StatusLoop::new(backend, Box::new(tessel_printers::notify::DbusNotifier::new()));
    let mut emit = |line: &str| {
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{line}").and_then(|_| stdout.flush()).is_ok()
    };
    if mode == Mode::Once {
        let step = status.step();
        if let Some(line) = step.line {
            emit(&line);
        }
        return;
    }
    let code = status.run(&mut emit, &mut |duration| {
        std::thread::sleep(duration);
        true
    });
    std::process::exit(code);
}
