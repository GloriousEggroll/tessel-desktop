fn main() -> glib::ExitCode {
    tessel_core::i18n::initialize();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("--daemon") => return glib::ExitCode::from(tessel_displays::daemon::run() as u8),
        // The login screen's compositor (its autostart): apply a fixed layout file.
        Some("--login-screen") => {
            let [_, path] = args.as_slice() else {
                eprintln!("usage: tessel-displays --login-screen FILE");
                return glib::ExitCode::from(2);
            };
            return glib::ExitCode::from(tessel_displays::daemon::run_login_screen(std::path::Path::new(path)) as u8);
        }
        _ => {}
    }
    tessel_displays::window::run()
}
