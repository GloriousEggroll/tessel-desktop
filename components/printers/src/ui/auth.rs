//! The password dialog behind the backend's [`Authenticator`]. libcups asks
//! on the worker thread running the operation; the dialog is shown on the
//! GTK main loop and the worker waits for the answer. The password is only
//! handed to the backend: never logged, stored or shown.

use crate::backend::{AuthRequest, Authenticator, Credentials};
use crate::ui::{dialog_window, label, wrapped};
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use tessel_core::tr;

/// The dialog's widgets (tests fill and answer it).
#[derive(Clone)]
pub struct AuthDialog {
    pub window: gtk::Window,
    pub message: gtk::Label,
    pub retry: gtk::Label,
    pub username: gtk::Entry,
    pub password: gtk::PasswordEntry,
    pub cancel: gtk::Button,
    pub accept: gtk::Button,
}

thread_local! {
    static OPEN: RefCell<Vec<AuthDialog>> = const { RefCell::new(Vec::new()) };
}

/// Dialogs currently open (main thread).
pub fn open_dialogs() -> Vec<AuthDialog> {
    OPEN.with(|open| open.borrow().iter().filter(|d| d.window.is_visible()).cloned().collect())
}

/// The window the dialog belongs to: the active normal window, else any
/// visible one. Tray popups are layer surfaces: they are hidden instead
/// (their keyboard grab must not sit above the dialog).
fn parent_window() -> Option<gtk::Window> {
    let toplevels = gtk::Window::toplevels();
    let windows: Vec<gtk::Window> = (0..toplevels.n_items()).filter_map(|i| toplevels.item(i).and_downcast::<gtk::Window>())
        .filter(|w| w.is_visible()).collect();
    for popup in windows.iter().filter(|w| w.has_css_class("tray-popup")) {
        popup.set_visible(false);
    }
    let normal: Vec<&gtk::Window> = windows.iter().filter(|w| !w.has_css_class("tray-popup") && !w.has_css_class("dialog")).collect();
    normal.iter().find(|w| w.is_active()).or_else(|| normal.first()).map(|w| (*w).clone())
}

/// Show the dialog for `request`; `reply` gets the answer exactly once
/// (`None` on Cancel, Escape or when the dialog goes away).
pub fn show_dialog(request: &AuthRequest, reply: Box<dyn FnOnce(Option<Credentials>)>) -> AuthDialog {
    let parent = parent_window();
    let window = dialog_window(parent.as_ref(), &tr!("Authentication Required"), 420);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    tessel_gtk::utils::set_margins(&content, 20);
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = tessel_gtk::utils::image("dialog-password-symbolic", 32);
    icon.set_valign(gtk::Align::Start);
    heading.append(&icon);
    let message = wrapped(&tr!("An administrator's name and password are needed to change printers."), &[]);
    message.set_max_width_chars(42);
    message.set_hexpand(true);
    heading.append(&message);
    content.append(&heading);
    let retry = wrapped(&tr!("The name or password was not accepted. Try again."), &["pr-error-text"]);
    retry.set_visible(request.attempt > 1);
    content.append(&retry);
    let grid = gtk::Grid::builder().row_spacing(8).column_spacing(12).margin_top(6).build();
    let user_label = label(&tr!("User name"), &["pr-field-label"]);
    let username = gtk::Entry::builder().text(&request.username_hint).hexpand(true).build();
    tessel_gtk::utils::accessible(&username, &tr!("User name"));
    let password_label = label(&tr!("Password"), &["pr-field-label"]);
    let password = gtk::PasswordEntry::builder().show_peek_icon(true).hexpand(true).build();
    tessel_gtk::utils::accessible(&password, &tr!("Password"));
    grid.attach(&user_label, 0, 0, 1, 1);
    grid.attach(&username, 1, 0, 1, 1);
    grid.attach(&password_label, 0, 1, 1, 1);
    grid.attach(&password, 1, 1, 1, 1);
    content.append(&grid);
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).margin_top(10).build();
    let cancel = gtk::Button::with_label(&tr!("Cancel"));
    let accept = gtk::Button::with_label(&tr!("Authenticate"));
    accept.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&accept);
    content.append(&buttons);
    window.set_child(Some(&content));
    window.set_default_widget(Some(&accept));

    let reply: Rc<RefCell<Option<Box<dyn FnOnce(Option<Credentials>)>>>> = Rc::new(RefCell::new(Some(reply)));
    let answer = {
        let reply = reply.clone();
        move |credentials: Option<Credentials>| {
            if let Some(reply) = reply.borrow_mut().take() {
                reply(credentials);
            }
        }
    };
    let dialog = AuthDialog { window: window.clone(), message, retry, username: username.clone(), password: password.clone(),
                              cancel: cancel.clone(), accept: accept.clone() };
    let finish = {
        let (window, answer) = (window.downgrade(), answer.clone());
        let (username, password) = (username.downgrade(), password.downgrade());
        move |accepted: bool| {
            let (Some(username), Some(password)) = (username.upgrade(), password.upgrade()) else { return };
            let credentials = accepted.then(|| Credentials { username: username.text().trim().to_owned(), password: password.text().to_string() });
            // Never keep the password in a widget longer than needed.
            password.set_text("");
            answer(credentials);
            if let Some(window) = window.upgrade() {
                window.destroy();
            }
        }
    };
    let update = {
        let (accept, username) = (accept.downgrade(), username.downgrade());
        move || {
            if let (Some(accept), Some(username)) = (accept.upgrade(), username.upgrade()) {
                accept.set_sensitive(!username.text().trim().is_empty());
            }
        }
    };
    update();
    username.connect_changed(move |_| update());
    let on_cancel = finish.clone();
    cancel.connect_clicked(move |_| on_cancel(false));
    let on_accept = finish.clone();
    accept.connect_clicked(move |button| if button.is_sensitive() { on_accept(true) });
    let on_activate = finish.clone();
    let accept_weak = accept.downgrade();
    password.connect_activate(move |_| {
        if accept_weak.upgrade().is_some_and(|a| a.is_sensitive()) {
            on_activate(true);
        }
    });
    let username_weak = password.downgrade();
    username.connect_activate(move |_| if let Some(p) = username_weak.upgrade() { p.grab_focus(); });
    // Closing the window (title button, Escape) cancels.
    let on_close = answer.clone();
    window.connect_close_request(move |_| {
        on_close(None);
        glib::Propagation::Proceed
    });
    window.connect_destroy(move |_| answer(None));
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        open.retain(|d| d.window.is_visible());
        open.push(dialog.clone());
    });
    window.present();
    if request.username_hint.is_empty() { username.grab_focus(); } else { password.grab_focus(); }
    dialog
}

/// An [`Authenticator`] that shows [`show_dialog`] on the GTK main loop and
/// blocks the calling worker until it is answered.
pub fn dialog_authenticator() -> Authenticator {
    Arc::new(|request: &AuthRequest| -> Option<Credentials> {
        let context = glib::MainContext::default();
        if context.is_owner() {
            // Called on the main loop itself: waiting here would deadlock.
            glib::g_warning!("tessel-printers", "password requested on the main thread; cancelled");
            return None;
        }
        let (sender, receiver) = mpsc::channel::<Option<Credentials>>();
        let request = request.clone();
        context.invoke(move || {
            let sender = sender.clone();
            show_dialog(&request, Box::new(move |credentials| {
                let _ = sender.send(credentials);
            }));
        });
        // A dropped sender (dialog never shown) also ends the wait.
        receiver.recv().ok().flatten()
    })
}
