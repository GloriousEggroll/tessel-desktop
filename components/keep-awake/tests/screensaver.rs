//! org.freedesktop.ScreenSaver (#124): the real daemon on a private bus
//! (session and "system" = one private dbus-daemon) with a fake logind.
//! Applications on their own connections inhibit; their requests end with
//! UnInhibit or when they leave the bus. No display is given to the daemon.

mod common;

use common::{settle, wait_for, FakeLogin, PrivateBus, Read};
use gio::prelude::*;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tessel_keep_awake::screensaver::{BUS_NAME, INHIBIT_ARGS, INTERFACE, PER_CLIENT};

const BIN: &str = env!("CARGO_BIN_EXE_tessel-keep-awake");

fn connect(address: &str) -> gio::DBusConnection {
    gio::DBusConnection::for_address_sync(address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None::<&gio::DBusAuthObserver>, None::<&gio::Cancellable>).unwrap()
}

/// A call answered while our main loop (the fake logind) keeps running.
fn call(connection: &gio::DBusConnection, path: &str, method: &str, args: Option<glib::Variant>) -> Result<glib::Variant, glib::Error> {
    let result = std::rc::Rc::new(std::cell::RefCell::new(None));
    let sink = result.clone();
    connection.call(Some(BUS_NAME), path, INTERFACE, method, args.as_ref(), None, gio::DBusCallFlags::NO_AUTO_START, 5000,
        None::<&gio::Cancellable>, move |reply| { sink.replace(Some(reply)); });
    assert!(wait_for(|| result.borrow().is_some(), 6.0), "{method} got no reply");
    result.take().unwrap()
}

fn inhibit(connection: &gio::DBusConnection, path: &str, app: &str) -> u32 {
    let reply = call(connection, path, "Inhibit", Some((app, "Playing a game").to_variant())).unwrap();
    reply.get::<(u32,)>().unwrap().0
}

fn has_owner(name: &str) -> bool {
    let connection = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).unwrap();
    tessel_core::single_instance::name_has_owner(&connection, name)
}

fn terminate(child: &mut Child) -> i32 {
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        settle(0.01);
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap_or(-1);
        }
        assert!(Instant::now() < end, "daemon ignored SIGTERM");
    }
}

#[test]
fn screensaver() {
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let bus = PrivateBus::up();
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let state = base.join(format!("keep-awake-screensaver-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let login = FakeLogin::new(&bus.address);
    let mut daemon = Command::new(BIN).arg("--background").env("XDG_STATE_HOME", &state)
        .env_remove("WAYLAND_DISPLAY").env_remove("DISPLAY").env("DESKTOP_SUITE_LOCALE_DIR", "/nonexistent")
        .stdout(Stdio::null()).spawn().unwrap();
    assert!(wait_for(|| has_owner(BUS_NAME), 5.0), "the daemon did not take org.freedesktop.ScreenSaver");
    settle(0.3);
    assert!(login.calls.borrow().is_empty(), "nothing inhibits before an application asks");

    // Steam inhibits (KDE's path), a video player too (the freedesktop path).
    let steam = connect(&bus.address);
    let player = connect(&bus.address);
    let first = inhibit(&steam, "/org/freedesktop/ScreenSaver", "Steam");
    assert_ne!(first, 0);
    assert!(wait_for(|| login.readers.borrow().len() == 1, 5.0), "no logind inhibitor for Inhibit");
    let held = login.calls.borrow()[0].clone();
    assert_eq!((held.0.as_str(), held.1.as_str(), held.2.as_str(), held.3.as_str()), INHIBIT_ARGS);
    assert_eq!(login.reader(0), Read::WouldBlock);
    let second = inhibit(&player, "/ScreenSaver", "mpv");
    assert_ne!(second, first);
    settle(0.2);
    assert_eq!(login.calls.borrow().len(), 1, "one logind inhibitor covers every request");
    assert_eq!(call(&steam, "/ScreenSaver", "GetActive", None).unwrap().get::<(bool,)>(), Some((false,)));
    call(&steam, "/ScreenSaver", "SimulateUserActivity", None).unwrap();

    // Another connection cannot end Steam's request; unknown cookies are ignored.
    call(&player, "/ScreenSaver", "UnInhibit", Some((first,).to_variant())).unwrap();
    call(&player, "/ScreenSaver", "UnInhibit", Some((999_999u32,).to_variant())).unwrap();
    call(&steam, "/ScreenSaver", "UnInhibit", Some((first,).to_variant())).unwrap();
    settle(0.2);
    assert_eq!(login.reader(0), Read::WouldBlock, "the player still inhibits");

    // The player quits without UnInhibit: its request ends with its connection.
    player.close_sync(None::<&gio::Cancellable>).unwrap();
    assert!(wait_for(|| login.reader(0) == Read::Eof, 5.0), "a vanished client kept the screen awake");

    // A new request re-acquires; UnInhibit releases it.
    let third = inhibit(&steam, "/org/freedesktop/ScreenSaver", "Steam");
    assert!(wait_for(|| login.readers.borrow().len() == 2, 5.0));
    assert_eq!(login.reader(1), Read::WouldBlock);
    call(&steam, "/org/freedesktop/ScreenSaver", "UnInhibit", Some((third,).to_variant())).unwrap();
    assert!(wait_for(|| login.reader(1) == Read::Eof, 5.0), "UnInhibit kept the inhibitor");

    // One connection cannot pile up requests without end.
    let cookies: Vec<u32> = (0..PER_CLIENT).map(|_| inhibit(&steam, "/ScreenSaver", "Steam")).collect();
    let error = call(&steam, "/ScreenSaver", "Inhibit", Some(("Steam", "again").to_variant())).unwrap_err();
    assert_eq!(gio::DBusError::remote_error(&error).as_deref(), Some("org.freedesktop.DBus.Error.LimitsExceeded"));
    assert!(wait_for(|| login.readers.borrow().len() == 3, 5.0));
    for cookie in cookies {
        call(&steam, "/ScreenSaver", "UnInhibit", Some((cookie,).to_variant())).unwrap();
    }
    assert!(wait_for(|| login.reader(2) == Read::Eof, 5.0));

    // Shutdown releases a held inhibitor and the name.
    inhibit(&steam, "/ScreenSaver", "Steam");
    assert!(wait_for(|| login.readers.borrow().len() == 4, 5.0));
    assert_eq!(terminate(&mut daemon), 0);
    assert!(wait_for(|| login.reader(3) == Read::Eof, 5.0), "shutdown kept the inhibitor");
    assert!(wait_for(|| !has_owner(BUS_NAME), 5.0));
    drop(steam);
    drop(login);
    let _ = std::fs::remove_dir_all(&state);
}
