//! Printers: the tessel-printers manager (printers, print queue, Add
//! Printer, the panel icon and notification settings) embedded without its
//! window. It polls CUPS only while the page is on screen; leaving the page
//! stops polling and closes its dialogs, closing the window releases it.
use std::rc::Rc;
use std::sync::Arc;

use gs_base::{Host, SettingsPage};
use tessel_printers::ui::{cups_backend, Manager, Options};
use tessel_printers::PrintBackend;

use crate::embed::{embed, Embed};
use crate::Factories;

/// `page.controller` of the Printers page.
pub struct PrintersPage {
    pub manager: Rc<Manager>,
    pub backend: Arc<dyn PrintBackend>,
}

pub(crate) fn build(host: &Host, factories: &Factories) -> Result<SettingsPage, String> {
    let backend = match &factories.printers {
        Some(factory) => factory(),
        None => cups_backend(),
    };
    let settings_path = factories.printers_settings_path.clone().unwrap_or_else(tessel_printers::settings::settings_path);
    let manager = Manager::new_embedded(Options { backend: backend.clone(), settings_path, application: host.application() },
                                        &host.window());
    let deactivate: Rc<dyn Fn()> = {
        let weak = Rc::downgrade(&manager);
        Rc::new(move || {
            if let Some(manager) = weak.upgrade() {
                manager.close_dialogs();
                manager.store.set_active(false);
            }
        })
    };
    let refresh: Rc<dyn Fn()> = {
        let weak = Rc::downgrade(&manager);
        Rc::new(move || if let Some(manager) = weak.upgrade() { manager.refresh() })
    };
    let cleanup = {
        let manager = manager.clone();
        move || manager.close()
    };
    let page = embed(&manager.root, host, Embed {
        refresh: Some(refresh), cleanup: Some(Box::new(cleanup)), deactivate: Some(deactivate), ..Default::default()
    });
    page.add_target("printers", &manager.printer_list);
    page.add_target("add", &manager.add_button);
    page.add_target("queue", &manager.queue.list);
    page.add_target("default", &manager.details.make_default);
    page.add_target("tray_icon", &manager.tray_icon);
    page.add_target("notify_finished", &manager.notify_finished);
    page.add_target("notify_problems", &manager.notify_problems);
    page.set_controller(Rc::new(PrintersPage { manager, backend }));
    Ok(page)
}
