//! `tessel-xdg-autostart`: preview or `--apply` tessel-wc's XDG application autostart.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let prog = tessel_session_startup::cli::prog("tessel-xdg-autostart");
    let home = tessel_session_startup::fsops::home();
    match tessel_session_startup::xdg::main(&args, &prog, &home) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
