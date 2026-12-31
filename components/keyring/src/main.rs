//! tessel-keyring: Tessel's Secret Service.
//!
//!   tessel-keyring                     serve org.freedesktop.secrets (D-Bus activated / tessel-keyring.service)
//!   tessel-keyring --login             PAM helper: password on stdin, unlocks for this login
//!   tessel-keyring --change-password   PAM helper: "old NUL new" on stdin
//!   tessel-keyring --status            print the running daemon's status as JSON
//!   tessel-keyring --auto-unlock-enable   password on stdin; prints a new unlock secret (exit 2: wrong password,
//!                                         3: no keyring yet)
//!   tessel-keyring --auto-unlock-disable  forget the automatic unlock
//!   tessel-keyring --auto-unlock          PAM helper at automatic sign-in: the unlock secret on stdin
//!
//! Test/dev options: --dir DIR, --gnome-dir DIR, --kwallet-dir DIR, --prompt PROGRAM, --no-kernel, --no-chkpwd.
use std::path::PathBuf;
use tessel_keyring::auto_unlock;
use tessel_keyring::login::{self, Outcome};
use tessel_keyring::service::{self, Config};

const USAGE: &str = "Usage: tessel-keyring [--login | --change-password | --status | --auto-unlock-enable | --auto-unlock-disable \
| --auto-unlock] [--dir DIR] [--gnome-dir DIR] [--kwallet-dir DIR] \
[--prompt PROGRAM] [--no-kernel] [--no-chkpwd]";

fn status() -> i32 {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
        eprintln!("tessel-keyring: no session bus");
        return 1;
    };
    match bus.call_sync(Some(tessel_keyring::BUS_NAME), tessel_keyring::CONTROL_PATH, tessel_keyring::CONTROL_INTERFACE, "Status",
                        None, None, gio::DBusCallFlags::NO_AUTO_START, 3000, None::<&gio::Cancellable>) {
        Ok(reply) => {
            let map = reply.child_value(0);
            let mut out = serde_json::Map::new();
            for entry in map.iter() {
                let key = entry.child_value(0).get::<String>().unwrap_or_default();
                let value = entry.child_value(1).as_variant().unwrap();
                let json = if let Some(b) = value.get::<bool>() { serde_json::json!(b) }
                    else if let Some(n) = value.get::<u32>() { serde_json::json!(n) }
                    else if let Some(list) = value.get::<Vec<String>>() { serde_json::json!(list) }
                    else { serde_json::json!(value.to_string()) };
                out.insert(key, json);
            }
            println!("{}", serde_json::Value::Object(out));
            0
        }
        Err(e) => {
            eprintln!("tessel-keyring: not running ({e})");
            1
        }
    }
}

fn main() {
    tessel_core::i18n::initialize();
    let mut config = Config::installed();
    let mut mode = "serve";
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().map(PathBuf::from).unwrap_or_else(|| {
            eprintln!("tessel-keyring: {name} needs a value\n{USAGE}");
            std::process::exit(2)
        });
        match arg.as_str() {
            "--login" => mode = "login",
            "--change-password" => mode = "change",
            "--status" => mode = "status",
            "--auto-unlock-enable" => mode = "auto-enable",
            "--auto-unlock-disable" => mode = "auto-disable",
            "--auto-unlock" => mode = "auto-unlock",
            "--dir" => config.dir = value("--dir"),
            "--gnome-dir" => config.gnome_dir = value("--gnome-dir"),
            "--kwallet-dir" => config.kwallet_dir = value("--kwallet-dir"),
            "--prompt" => config.prompt = value("--prompt"),
            "--no-kernel" => config.kernel = false,
            "--no-chkpwd" => config.chkpwd = None,
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            other => {
                eprintln!("tessel-keyring: unknown argument {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let code = match mode {
        "login" => match login::login(config.dir, &login::Others {
            kwallet_dir: config.kwallet_dir.clone(),
            kwalletrc: tessel_core::paths::config_home().join("kwalletrc"),
            gnome_dir: config.gnome_dir.clone(),
        }, &login::read_stdin(), config.kernel) {
            Ok(Outcome::WrongPassword) => {
                eprintln!("tessel-keyring: the login password does not open the keyring (changed elsewhere?); \
                           it will ask once when a secret is needed");
                1
            }
            Ok(_) => 0,
            Err(e) => {
                eprintln!("tessel-keyring: {e}");
                1
            }
        },
        "change" => match login::change_password(config.dir, &login::read_stdin()) {
            Ok(Outcome::Changed) => 0,
            Ok(_) => {
                eprintln!("tessel-keyring: the old password does not open the keyring; not changed");
                1
            }
            Err(e) => {
                eprintln!("tessel-keyring: {e}");
                1
            }
        },
        "status" => status(),
        "auto-enable" => match auto_unlock::enable(&config.dir, &login::read_stdin()) {
            Ok(secret) => {
                use std::io::Write;
                let mut out = std::io::stdout().lock();
                if writeln!(out, "{}", secret.as_str()).and_then(|()| out.flush()).is_ok() { 0 } else { 1 }
            }
            Err(error) => {
                eprintln!("tessel-keyring: {error}");
                match error {
                    auto_unlock::EnableError::WrongPassword => 2,
                    auto_unlock::EnableError::NotSetUp => 3,
                    auto_unlock::EnableError::Failed(_) => 1,
                }
            }
        },
        "auto-disable" => match auto_unlock::disable(&config.dir) {
            Ok(_) => 0,
            Err(e) => {
                eprintln!("tessel-keyring: {e}");
                1
            }
        },
        "auto-unlock" => match auto_unlock::unlock(&config.dir, &login::read_stdin())
            .and_then(|master| if config.kernel { tessel_keyring::kernel::store(&master) } else { Ok(()) }) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("tessel-keyring: automatic sign-in did not unlock the keyring: {e}");
                1
            }
        },
        _ => match service::run(config) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("tessel-keyring: {e}");
                1
            }
        },
    };
    std::process::exit(code);
}
