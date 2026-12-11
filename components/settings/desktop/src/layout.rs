//! Desktop Layout (layout_page.LayoutSettings): apply a saved arrangement of
//! the dock, panel and desktop; the current layout is kept for Restore/Undo.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gs_base::style::{card, choose, page_header, setting_row, Toast};
use gs_base::{Host, SettingsPage};
use gtk::prelude::*;
use gtk::pango;
use tessel_core::clock::{ClockPreferences, ClockPreferencesStore};
use tessel_core::tr;

use crate::bridge::{settings_fields, BridgeOptions, DockSettingsBridge, PresetBridge};
use crate::layout_presets::{self as presets, ClockBackend, DesktopIconSizeBackend, DesktopIconsBackend, DesktopTrashBackend, IconSize, Preset, PresetIcon, TilingBackend, WorkspaceBackend};
use crate::theme_share::{LayoutBackends, ThemePackOptions, ThemePackSection, PACKS_CSS};
use crate::util::{label, Runner};

pub const LAYOUT_CSS: &str = "
.layout-settings .subtitle { color: alpha(@theme_fg_color, .66); }
.layout-settings flowbox { background: transparent; }
.layout-settings flowboxchild { padding: 0; border-radius: 8px; background: transparent; }
.layout-settings .layout-card { padding: 12px; border-radius: 8px;
    border: 2px solid alpha(@theme_fg_color, .10); background-color: alpha(@theme_fg_color, .035); }
.layout-settings flowboxchild:hover .layout-card { background-color: alpha(@theme_fg_color, .07); }
.layout-settings flowboxchild:selected .layout-card { border-color: @theme_selected_bg_color; }
.layout-settings .layout-name { font-weight: 600; }
.layout-settings .layout-current { color: alpha(@theme_fg_color, .66); font-size: 9pt; }
.layout-settings button.suggested-action { padding: 8px 16px; border-radius: 8px; }
";

/// `(workspaces, gapless, clock, desktop icons shown)` read from the backends.
pub type DesktopState = (Option<i64>, Option<bool>, Option<ClockPreferences>, Option<bool>);

pub struct LayoutCard {
    pub child: gtk::FlowBoxChild,
    pub preset: Preset,
    pub current: gtk::Label,
    pub matched: Cell<bool>,
}

/// Python keyword arguments of `LayoutSettings(...)`; `None` = the default backend.
#[derive(Default)]
pub struct LayoutOptions {
    pub bridge: Option<Arc<dyn PresetBridge>>,
    pub workspace_backend: Option<Option<Arc<dyn WorkspaceBackend>>>,
    pub tiling_backend: Option<Option<Arc<dyn TilingBackend>>>,
    pub clock_store: Option<Option<Arc<dyn ClockBackend>>>,
    pub desktop_icons: Option<Option<Arc<dyn DesktopIconsBackend>>>,
    pub presets: Option<(Vec<Preset>, Vec<String>)>,
    pub previous_path: Option<PathBuf>,
    pub runner: Runner,
    /// Theme packs (save, apply, import, export the whole look).
    pub theme_packs: ThemePackOptions,
}

#[derive(Clone)]
struct Backends {
    bridge: Arc<dyn PresetBridge>,
    workspaces: Option<Arc<dyn WorkspaceBackend>>,
    tiling: Option<Arc<dyn TilingBackend>>,
    clock: Option<Arc<dyn ClockBackend>>,
    icons: Option<Arc<dyn DesktopIconsBackend>>,
}

impl Backends {
    fn state(&self) -> DesktopState {
        let workspaces = self.workspaces.as_ref().and_then(|b| b.load().ok()).map(|s| s.count);
        let gapless = self.tiling.as_ref().and_then(|b| b.load_preferences().ok())
            .map(|prefs| prefs.get("gapless") == Some(&serde_json::Value::Bool(true)));
        let clock = self.clock.as_ref().and_then(|c| c.load().ok());
        let icons = self.icons.as_ref().and_then(|b| b.shown().ok());
        (workspaces, gapless, clock, icons)
    }
}

pub struct LayoutSettings {
    pub widget: gtk::ScrolledWindow,
    pub flow: gtk::FlowBox,
    pub apply_button: gtk::Button,
    pub restore_button: gtk::Button,
    pub status: gtk::Label,
    pub toast: Toast,
    pub cards: Vec<LayoutCard>,
    pub presets: Vec<Preset>,
    pub busy: Cell<bool>,
    refreshing: Cell<bool>,
    selected_once: Cell<bool>,
    pub current: RefCell<Option<DesktopState>>,
    pub previous: RefCell<Option<Preset>>,
    /// "Theme packs" under the presets.
    pub packs: Rc<ThemePackSection>,
    /// Desktop: "Show Trash on the desktop".
    pub trash_switch: gtk::Switch,
    pub trash_error: gtk::Label,
    trash_backend: RefCell<Rc<dyn DesktopTrashBackend>>,
    /// The saved Show Trash: the switch saves only a different value, so
    /// putting it back after a failed save never saves again.
    trash_saved: Cell<bool>,
    /// Desktop: "Desktop icon size" (Small, Medium, Large).
    pub icon_size_drop: gtk::DropDown,
    pub icon_size_error: gtk::Label,
    icon_size_backend: RefCell<Rc<dyn DesktopIconSizeBackend>>,
    /// The saved size: the drop-down saves only a different one.
    icon_size_saved: Cell<IconSize>,
    previous_path: Option<PathBuf>,
    backends: Backends,
    runner: Runner,
    provider: gtk::CssProvider,
    packs_provider: gtk::CssProvider,
}

fn default_workspaces() -> Option<Arc<dyn WorkspaceBackend>> {
    gs_system::workspace_config::WorkspaceConfig::session().ok().map(|c| Arc::new(c) as Arc<dyn WorkspaceBackend>)
}

fn default_tiling() -> Option<Arc<dyn TilingBackend>> {
    Some(Arc::new(tessel_tiling::config::TilingConfig::default()))
}

fn default_clock() -> Option<Arc<dyn ClockBackend>> {
    Some(Arc::new(Mutex::new(ClockPreferencesStore::default())))
}

fn default_icons() -> Option<Arc<dyn DesktopIconsBackend>> {
    Some(Arc::new(presets::ShellDesktopIcons))
}

/// The drop-down's name of a desktop icon size.
pub fn icon_size_name(size: IconSize) -> String {
    match size {
        IconSize::Small => tr!("Small"),
        IconSize::Medium => tr!("Medium"),
        IconSize::Large => tr!("Large"),
    }
}

fn icon_size_index(size: IconSize) -> u32 {
    IconSize::ALL.iter().position(|s| *s == size).unwrap_or(1) as u32
}

fn picture(preset: &Preset) -> gtk::Picture {
    let picture = gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::Contain).build();
    picture.set_size_request(200, 125);
    match &preset.icon {
        PresetIcon::File(path) if path.is_file() => picture.set_filename(Some(path)),
        PresetIcon::Embedded(bytes) => {
            if let Ok(texture) = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)) {
                picture.set_paintable(Some(&texture));
            }
        }
        _ => {}
    }
    picture.set_alternative_text(Some(&preset.name));
    picture
}

impl LayoutSettings {
    pub fn new(application: Option<gtk::Application>, options: LayoutOptions) -> Result<Rc<Self>, String> {
        let bridge: Arc<dyn PresetBridge> = match options.bridge {
            Some(bridge) => bridge,
            None => DockSettingsBridge::new(application, BridgeOptions { fields: settings_fields(), read: false, ..Default::default() },
                                            None)?.core(),
        };
        let backends = Backends {
            bridge,
            workspaces: options.workspace_backend.unwrap_or_else(default_workspaces),
            tiling: options.tiling_backend.unwrap_or_else(default_tiling),
            clock: options.clock_store.unwrap_or_else(default_clock),
            icons: options.desktop_icons.unwrap_or_else(default_icons),
        };
        let (preset_list, problems) = options.presets.unwrap_or_else(presets::load_presets);
        let widget = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).build();
        widget.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        widget.add_css_class("layout-settings");
        let provider = tessel_gtk::utils::add_css(LAYOUT_CSS, Some(&WidgetExt::display(&widget)), gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(24).margin_bottom(24)
            .margin_start(24).margin_end(24).build();
        widget.set_child(Some(&content));
        content.append(&page_header(&tr!("Desktop Layout"),
            Some(&tr!("Arrange the dock, panel, appearance and desktop behavior from a preset. Wallpapers and pinned apps are not changed. Your current layout is kept so you can restore it.")),
            Some("view-dual-symbolic")).root);
        let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::Single).homogeneous(true)
            .max_children_per_line(4).column_spacing(14).row_spacing(14).halign(gtk::Align::Start).build();
        let mut cards = Vec::new();
        for preset in &preset_list {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
            card.add_css_class("layout-card");
            card.append(&picture(preset));
            let name = gtk::Label::builder().label(&preset.name).xalign(0.5).ellipsize(pango::EllipsizeMode::End).build();
            name.add_css_class("layout-name");
            card.append(&name);
            let current = gtk::Label::builder().label(tr!("Current layout")).xalign(0.5).visible(false).build();
            current.add_css_class("layout-current");
            card.append(&current);
            let child = gtk::FlowBoxChild::builder().child(&card).build();
            flow.append(&child);
            cards.push(LayoutCard { child, preset: preset.clone(), current, matched: Cell::new(false) });
        }
        content.append(&flow);
        if preset_list.is_empty() {
            content.append(&label(&tr!("No desktop layout presets are installed."), Some("subtitle")));
        }
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let apply_button = gtk::Button::builder().label(tr!("Apply Layout")).sensitive(false).build();
        apply_button.add_css_class("suggested-action");
        actions.append(&apply_button);
        let restore_button = gtk::Button::builder().label(tr!("Restore previous layout")).sensitive(false).build();
        restore_button.set_tooltip_text(Some(&tr!("Return to the layout you had before the last preset was applied.")));
        actions.append(&restore_button);
        let status = label("", Some("subtitle"));
        status.set_hexpand(true);
        actions.append(&status);
        content.append(&actions);
        let toast = Toast::new();
        content.append(toast.widget());
        for problem in &problems {
            content.append(&label(problem, Some("error")));
        }
        // Desktop: the Trash icon (Hide Icons in the desktop's menu hides it too).
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        content.append(&label(&tr!("Desktop"), Some("gs-section-title")));
        let trash_card = card(8);
        let trash_switch = gtk::Switch::builder().valign(gtk::Align::Center).halign(gtk::Align::End).build();
        trash_card.append(&setting_row(&tr!("Show Trash on the desktop"),
            Some(&tr!("A Trash icon on the desktop: open it, empty it, or drop files on it. Hide Icons in the desktop's menu hides it too.")),
            Some(trash_switch.upcast_ref())).root);
        let trash_error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        trash_card.append(&trash_error);
        let size_names: Vec<String> = IconSize::ALL.iter().map(|size| icon_size_name(*size)).collect();
        let size_refs: Vec<&str> = size_names.iter().map(String::as_str).collect();
        let icon_size_drop = gtk::DropDown::from_strings(&size_refs);
        icon_size_drop.set_valign(gtk::Align::Center);
        icon_size_drop.set_halign(gtk::Align::End);
        icon_size_drop.set_selected(icon_size_index(IconSize::Medium));
        trash_card.append(&setting_row(&tr!("Desktop icon size"),
            Some(&tr!("How big the icons on the desktop are. Also under Icon Size in the desktop's right-click menu.")),
            Some(icon_size_drop.upcast_ref())).root);
        let icon_size_error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        trash_card.append(&icon_size_error);
        content.append(&trash_card);
        let packs_provider = tessel_gtk::utils::add_css(PACKS_CSS, Some(&WidgetExt::display(&widget)), gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let packs = ThemePackSection::new(options.theme_packs, LayoutBackends {
            bridge: backends.bridge.clone(), workspaces: backends.workspaces.clone(), tiling: backends.tiling.clone(),
            clock: backends.clock.clone(), icons: backends.icons.clone(),
        }, options.runner);
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        content.append(&packs.root);
        let page = Rc::new(Self {
            widget, flow: flow.clone(), apply_button: apply_button.clone(), restore_button: restore_button.clone(), status,
            toast, cards, presets: preset_list, busy: Cell::new(false), refreshing: Cell::new(false),
            selected_once: Cell::new(false), current: RefCell::new(None), previous: RefCell::new(None), packs,
            trash_switch: trash_switch.clone(), trash_error, trash_backend: RefCell::new(Rc::new(presets::ShellDesktopTrash)),
            trash_saved: Cell::new(true),
            icon_size_drop: icon_size_drop.clone(), icon_size_error,
            icon_size_backend: RefCell::new(Rc::new(presets::ShellDesktopIconSize)),
            icon_size_saved: Cell::new(IconSize::Medium),
            previous_path: options.previous_path, backends, runner: options.runner, provider, packs_provider,
        });
        let weak = Rc::downgrade(&page);
        page.packs.set_on_applied(Rc::new(move || {
            if let Some(page) = weak.upgrade() {
                page.refresh();
            }
        }));
        let weak = Rc::downgrade(&page);
        flow.connect_selected_children_changed(move |_| {
            if let Some(page) = weak.upgrade() {
                page.update();
            }
        });
        let weak = Rc::downgrade(&page);
        flow.connect_child_activated(move |_, _| {
            if let Some(page) = weak.upgrade() {
                page.update();
            }
        });
        let weak = Rc::downgrade(&page);
        apply_button.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.apply();
            }
        });
        let weak = Rc::downgrade(&page);
        restore_button.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.restore_previous();
            }
        });
        let weak = Rc::downgrade(&page);
        trash_switch.connect_active_notify(move |switch| {
            if let Some(page) = weak.upgrade() {
                if switch.is_active() != page.trash_saved.get() {
                    page.set_trash_shown(switch.is_active());
                }
            }
        });
        let weak = Rc::downgrade(&page);
        icon_size_drop.connect_selected_notify(move |drop| {
            if let Some(page) = weak.upgrade() {
                let size = IconSize::ALL.get(drop.selected() as usize).copied();
                if let Some(size) = size.filter(|size| *size != page.icon_size_saved.get()) {
                    page.set_icon_size(size);
                }
            }
        });
        page.refresh();
        Ok(page)
    }

    pub fn card(&self, key: &str) -> Option<&LayoutCard> {
        self.cards.iter().find(|card| card.preset.key == key)
    }

    fn card_of(&self, child: &gtk::FlowBoxChild) -> Option<&LayoutCard> {
        self.cards.iter().find(|card| &card.child == child)
    }

    pub fn selected(&self) -> Option<Preset> {
        self.flow.selected_children().first().and_then(|child| self.card_of(child)).map(|card| card.preset.clone())
    }

    /// Use another place for Show Trash (tests); read it again.
    pub fn set_trash_backend(&self, backend: Rc<dyn DesktopTrashBackend>) {
        self.trash_backend.replace(backend);
        self.refresh_trash();
    }

    /// Show the saved Show Trash choice (a small file: read here).
    pub fn refresh_trash(&self) {
        let result = self.trash_backend.borrow().shown();
        match result {
            Ok(shown) => {
                self.trash_saved.set(shown);
                self.trash_switch.set_active(shown);
                self.trash_error.set_visible(false);
            }
            Err(error) => self.show_trash_error(&error),
        }
    }

    fn show_trash_error(&self, error: &str) {
        self.trash_error.set_text(&tr!("Show Trash could not be saved: {error}", error = error));
        self.trash_error.set_visible(true);
    }

    /// Save Show Trash; the running desktop follows it. A failure puts the switch back.
    pub fn set_trash_shown(&self, shown: bool) {
        let result = self.trash_backend.borrow().set_shown(shown);
        match result {
            Ok(()) => {
                self.trash_saved.set(shown);
                self.trash_error.set_visible(false);
            }
            Err(error) => {
                self.show_trash_error(&error);
                let saved = self.trash_saved.get();
                self.trash_switch.set_active(saved);
            }
        }
    }

    /// Use another place for Icon Size (tests); read it again.
    pub fn set_icon_size_backend(&self, backend: Rc<dyn DesktopIconSizeBackend>) {
        self.icon_size_backend.replace(backend);
        self.refresh_icon_size();
    }

    /// Show the saved Icon Size (a small file: read here).
    pub fn refresh_icon_size(&self) {
        let result = self.icon_size_backend.borrow().size();
        match result {
            Ok(size) => {
                self.icon_size_saved.set(size);
                self.icon_size_drop.set_selected(icon_size_index(size));
                self.icon_size_error.set_visible(false);
            }
            Err(error) => self.show_icon_size_error(&error),
        }
    }

    fn show_icon_size_error(&self, error: &str) {
        self.icon_size_error.set_text(&tr!("The desktop icon size could not be saved: {error}", error = error));
        self.icon_size_error.set_visible(true);
    }

    /// Resize the desktop icons and save the choice. A failure puts the drop-down back.
    pub fn set_icon_size(&self, size: IconSize) {
        let result = self.icon_size_backend.borrow().set_size(size);
        match result {
            Ok(()) => {
                self.icon_size_saved.set(size);
                self.icon_size_error.set_visible(false);
            }
            Err(error) => {
                self.show_icon_size_error(&error);
                let saved = self.icon_size_saved.get();
                self.icon_size_drop.set_selected(icon_size_index(saved));
            }
        }
    }

    /// Read the dock, workspaces, tiling and clock off the GTK thread.
    pub fn refresh(self: &Rc<Self>) {
        self.refresh_trash();
        self.refresh_icon_size();
        if self.busy.get() || self.refreshing.get() {
            return;
        }
        self.refreshing.set(true);
        let backends = self.backends.clone();
        let path = self.previous_path.clone();
        let name = tr!("Previous layout");
        let weak = Rc::downgrade(self);
        self.runner.run(move || {
            backends.bridge.refresh();
            (backends.state(), presets::load_previous(path.as_deref(), &name))
        }, move |result| {
            if let Some(page) = weak.upgrade() {
                page.refreshed(result);
            }
        });
    }

    fn refreshed(&self, result: Option<(DesktopState, Option<Preset>)>) {
        self.refreshing.set(false);
        let Some((state, previous)) = result else { return };
        let config = self.backends.bridge.config();
        for card in &self.cards {
            let matched = presets::matches(&card.preset, &config, state.0, state.1, state.2.as_ref(), state.3);
            card.matched.set(matched);
            card.current.set_visible(matched);
        }
        self.current.replace(Some(state));
        self.previous.replace(previous);
        if self.selected().is_none() || !self.selected_once.get() {
            // The first read selects the layout in use (GTK may pre-select the first card).
            self.selected_once.set(true);
            let initial = self.cards.iter().find(|c| c.matched.get()).or_else(|| self.cards.first());
            if let Some(initial) = initial {
                self.flow.select_child(&initial.child);
            }
        }
        self.update();
    }

    fn update(&self) {
        let chosen = self.flow.selected_children();
        // The layout in use can be applied again, e.g. to pick up a preset's
        // new defaults after a package update.
        self.apply_button.set_sensitive(!self.busy.get() && !chosen.is_empty());
        let previous = self.previous.borrow().clone();
        self.restore_button.set_sensitive(!self.busy.get() && previous.as_ref().is_some_and(|p| !self.matches(p)));
    }

    fn matches(&self, preset: &Preset) -> bool {
        match self.current.borrow().as_ref() {
            Some((w, g, c, i)) => presets::matches(preset, &self.backends.bridge.config(), *w, *g, c.as_ref(), *i),
            None => false,
        }
    }

    /// Confirm what will change, then apply; the current layout is kept first.
    pub fn apply(self: &Rc<Self>) {
        let Some(preset) = self.selected() else { return };
        if self.busy.get() {
            return;
        }
        let again = self.matches(&preset);
        let (w, g, c, i) = self.current.borrow().clone().unwrap_or((None, None, None, None));
        let Ok(mut changes) = presets::describe_changes(&preset, &self.backends.bridge.config(), w, g, c.as_ref(), i,
                                                         &presets::translated) else { return };
        let (message, detail) = if again {
            // Nothing to keep: the saved previous layout stays the one to restore.
            (tr!("Apply the {name} layout again?", name = preset.name.as_str()),
             tr!("This layout is already in use. Applying it again resets the dock, panel, appearance and desktop behavior to its settings, including any updated defaults."))
        } else {
            if changes.is_empty() {
                changes.push(tr!("No visible changes"));
            }
            (tr!("Apply the {name} layout?", name = preset.name.as_str()),
             format!("{}\n• {}\n\n{}", tr!("This changes:"), changes.join("\n• "),
                     tr!("Your current layout is saved, so you can restore it afterwards.")))
        };
        let weak = Rc::downgrade(self);
        choose(&self.widget, &message, &detail, &[tr!("Cancel"), tr!("Apply Layout")], move |index| {
            if index == Some(1) {
                if let Some(page) = weak.upgrade() {
                    page.apply_preset_keeping(preset, false, again);
                }
            }
        }, 1, Some(0));
    }

    pub fn restore_previous(self: &Rc<Self>) {
        let previous = self.previous.borrow().clone();
        if let Some(previous) = previous {
            if !self.busy.get() {
                self.apply_preset_keeping(previous, true, false);
            }
        }
    }

    /// `keep_previous`: applying the layout in use again keeps the saved
    /// previous layout instead of replacing it with this same one.
    fn apply_preset_keeping(self: &Rc<Self>, preset: Preset, restoring: bool, keep_previous: bool) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        self.update();
        self.status.remove_css_class("error");
        self.status.set_text(&tr!("Applying layout…"));
        let backends = self.backends.clone();
        let path = self.previous_path.clone();
        let target = preset.clone();
        let weak = Rc::downgrade(self);
        self.runner.run(move || {
            let save_error = if keep_previous {
                None
            } else {
                let (workspaces, gapless, clock, icons) = backends.state();
                let snapshot = presets::capture(&backends.bridge.config(), workspaces, gapless, "Previous layout", clock.as_ref(), icons);
                presets::save_previous(&snapshot, path.as_deref()).err().map(|e| match &path {
                    Some(path) => tessel_core::pyerr::os_error_path(&e, path),
                    None => tessel_core::pyerr::os_error_path(&e, &presets::previous_path()),
                })
            };
            let errors = presets::apply_preset(&target, backends.bridge.as_ref(), backends.workspaces.as_deref(),
                                               backends.tiling.as_deref(), backends.clock.as_deref(), backends.icons.as_deref());
            (errors, save_error)
        }, move |result| {
            let Some(page) = weak.upgrade() else { return };
            page.busy.set(false);
            let (errors, save_error) = match result {
                Some((Ok(errors), save_error)) => (errors, save_error),
                Some((Err(error), _)) => (vec![error], None),
                None => (vec!["worker failed".to_owned()], None),
            };
            if !errors.is_empty() {
                page.status.set_text(&tr!("Some settings could not be applied: {error}", error = errors.join("; ")));
                page.status.add_css_class("error");
            } else if restoring {
                page.status.set_text(&tr!("Previous layout restored."));
            } else {
                page.status.set_text(&tr!("{name} layout applied.", name = preset.name.as_str()));
            }
            if let Some(save_error) = save_error {
                let text = format!("{}\n{}", page.status.text(),
                                   tr!("The previous layout could not be saved: {error}", error = save_error.as_str()));
                page.status.set_text(&text);
            } else if errors.is_empty() {
                let message = if restoring { tr!("Previous layout restored.") } else { tr!("{name} layout applied.", name = preset.name.as_str()) };
                let weak = Rc::downgrade(&page);
                page.toast.show(&message, Some(&tr!("Undo")), Some(Box::new(move || {
                    if let Some(page) = weak.upgrade() {
                        page.restore_previous();
                    }
                })), 10);
            }
            page.refresh();
        });
    }

    pub fn close(&self) {
        self.toast.dismiss();
        self.packs.close();
        self.backends.bridge.close();
        gtk::style_context_remove_provider_for_display(&WidgetExt::display(&self.widget), &self.provider);
        gtk::style_context_remove_provider_for_display(&WidgetExt::display(&self.widget), &self.packs_provider);
    }
}

/// `build_page("layout", host)` with injection.
pub fn build_layout_page(host: &Host, options: LayoutOptions) -> Result<SettingsPage, String> {
    let controller = LayoutSettings::new(host.application(), options)?;
    let page = SettingsPage::new(controller.widget.clone());
    let (c1, c2, c3) = (controller.clone(), controller.clone(), controller.clone());
    page.set_close(move || c1.close());
    page.set_activate(move || c2.refresh());
    page.set_can_close(move || !c3.busy.get() && !c3.packs.busy.get());
    page.add_target("presets", &controller.flow);
    page.add_target("previous", &controller.restore_button);
    page.add_target("theme_packs", &controller.packs.root);
    page.add_target("theme_packs_import", &controller.packs.import_button);
    page.add_target("desktop_trash", &controller.trash_switch);
    page.add_target("desktop_icon_size", &controller.icon_size_drop);
    page.set_controller(controller);
    Ok(page)
}
