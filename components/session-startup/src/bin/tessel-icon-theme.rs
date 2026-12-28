//! At login: replace an icon theme that is not installed, or that is KDE's
//! default and was not chosen in Global Settings, with the chosen theme or
//! the default (Papirus-Dark); then make the GTK 3 theme match the saved
//! Light/Dark style (adw-gtk3 / adw-gtk3-dark, see
//! `tessel_core::gtk_theme`). `--check` only reports.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let prog = tessel_session_startup::cli::prog("tessel-icon-theme");
    let environment = tessel_session_startup::icon_theme::Environment::from_session();
    let mut code = tessel_session_startup::icon_theme::main(&args, &prog, &environment);
    // -h/--help exits 0 without checking; bad arguments exit 2.
    let help = args.iter().any(|a| a == "-h" || a == "--help");
    if code != 2 && !help {
        let gtk3 = tessel_session_startup::gtk3_theme::Gtk3Environment::from_session();
        let check = args.iter().any(|a| a == "--check");
        code = code.max(tessel_session_startup::gtk3_theme::main(&gtk3, !check));
    }
    std::process::exit(code);
}
