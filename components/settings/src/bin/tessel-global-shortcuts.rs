//! `tessel-global-shortcuts --approve APP_ID`: ask which keys an application may
//! use while other windows are in use (started by xdg-desktop-portal-tessel).

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(gs_system::app_shortcuts_ui::run_main(&arguments));
}
