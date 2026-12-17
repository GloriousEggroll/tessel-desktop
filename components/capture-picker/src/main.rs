//! `tessel-capture-picker`: reads dmenu records on stdin, prints exactly the
//! chosen record (or nothing) on stdout, exits 0, or 1 on error.
//! `--pick-color` and `--select-area` are the Screenshot portal's overlays (`screen_pick`).

use std::io::Write;
use std::process::ExitCode;
use tessel_capture_picker::{entry, gui, output, remote_control, screen_pick, screen_pick_ui, selection};

fn main() -> ExitCode {
    // Before anything can print, and before any thread or GTK exists.
    entry::parent_pid();
    let mut stdout = entry::reserve_stdout();
    entry::configure_portal_environment();
    tessel_core::i18n::initialize();
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    match screen_pick::parse_args(&args) {
        Some(Ok(mode)) => {
            let (status, line) = screen_pick_ui::run(mode);
            if status == screen_pick::EXIT_PICKED {
                let _ = writeln!(stdout, "{line}");
                let _ = stdout.flush();
            }
            return ExitCode::from(status as u8);
        }
        Some(Err(error)) => {
            eprintln!("tessel-capture-picker: {error}");
            return ExitCode::from(screen_pick::EXIT_ERROR as u8);
        }
        None => {}
    }
    let argv_len = std::env::args_os().count();
    let mut stdin = std::io::stdin().lock();
    let mut stderr = std::io::stderr();
    let mut requested = |session: &str, sources: &[_]| selection::requested_selection(session, sources);
    let mut unattended = |sources: &[_]| {
        use remote_control::Choose;
        remote_control::RemoteControl::load(&remote_control::config_path()).choose(sources)
    };
    let mut choose = |sources: &[_], remote: u8, _: &mut dyn Write| gui::choose(sources, remote);
    let mut report = |session: &str, outputs: &[String]| selection::report_selection(session, outputs);
    let mut outputs = |source: &_| output::selected_outputs(Some(source));
    let status = entry::run(argv_len, &mut stdin, &mut stdout, &mut stderr, &|name| std::env::var(name).ok(), entry::Hooks {
        requested_selection: &mut requested, unattended: &mut unattended, choose: &mut choose, report_selection: &mut report, selected_outputs: &mut outputs,
    });
    ExitCode::from(status as u8)
}
