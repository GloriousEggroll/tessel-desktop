//! The icons running windows set themselves, for apps nothing else names an
//! icon for (no desktop entry or Steam match, whatever the app id; see
//! `tessel_core::app_identity`): Wine's `_NET_WM_ICON` of `battle.net.exe`
//! (run by umu, Lutris or plain Wine), a Wayland app's `xdg_toplevel_icon_v1`. The window-list protocols carry no
//! icons, so the dock asks tessel-wc's control socket (`icon <size> <app id>`,
//! contracts/tessel-tiling.md) once per app id, not per frame, and again
//! only when that app's windows change (one opens or closes, a title
//! changes) or, after a reply without an icon, a few times shortly after
//! (Wine sets the icon after the window appears). An unchanged icon (same
//! key) changes nothing. Pure bookkeeping; the requests are made by the app.

use std::collections::HashMap;
use std::time::Duration;

use tessel_core::app_identity::IconSource;

/// The icon size asked for, in pixels (the compositor never enlarges).
pub const SIZE: u32 = 128;
/// Waits before asking again after replies without an icon.
pub const RETRIES: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(8)];

/// What one `icon` request brought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetched {
    Icon(IconSource),
    /// No window of that app id has an icon (or no answer came).
    NoIcon,
    /// The compositor has no `icon` request: never ask again.
    Unsupported,
}

#[derive(Default)]
struct Entry {
    /// The app's windows when last asked.
    trigger: Option<String>,
    icon: Option<IconSource>,
    pending: bool,
    /// The windows changed while a request was out.
    again: bool,
    misses: usize,
}

#[derive(Default)]
pub struct WindowIcons {
    entries: HashMap<String, Entry>,
    unsupported: bool,
}

impl WindowIcons {
    pub fn new() -> Self {
        Self::default()
    }

    /// The icon a window of `app_id` set, once known.
    pub fn icon(&self, app_id: &str) -> Option<&IconSource> {
        self.entries.get(app_id).and_then(|e| e.icon.as_ref())
    }

    /// Whether to ask for `app_id`'s icon now. `trigger` describes its
    /// windows (ids and titles): asked when first seen and when it changes.
    pub fn want(&mut self, app_id: &str, trigger: &str) -> bool {
        // The request is at most 255 bytes.
        if self.unsupported || app_id.trim().is_empty() || app_id.len() > 240 || app_id.contains(['\n', '\0']) {
            return false;
        }
        let entry = self.entries.entry(app_id.to_owned()).or_default();
        if entry.trigger.as_deref() == Some(trigger) {
            return false;
        }
        entry.trigger = Some(trigger.to_owned());
        entry.misses = 0;
        if entry.pending {
            entry.again = true;
            return false;
        }
        entry.pending = true;
        true
    }

    /// A reply came: whether the icon changed, and when to ask again.
    pub fn finished(&mut self, app_id: &str, fetched: Fetched) -> (bool, Option<Duration>) {
        if fetched == Fetched::Unsupported {
            self.unsupported = true;
        }
        // Gone meanwhile (its windows closed).
        let Some(entry) = self.entries.get_mut(app_id) else { return (false, None) };
        entry.pending = false;
        let (changed, retry) = match fetched {
            Fetched::Unsupported => (false, None),
            Fetched::Icon(icon) => {
                entry.misses = 0;
                let changed = entry.icon.as_ref() != Some(&icon);
                entry.icon = Some(icon);
                (changed, None)
            }
            Fetched::NoIcon => {
                let changed = entry.icon.take().is_some();
                let retry = RETRIES.get(entry.misses).copied();
                entry.misses += 1;
                (changed, retry)
            }
        };
        if std::mem::take(&mut entry.again) && !self.unsupported {
            return (changed, Some(Duration::ZERO));
        }
        (changed, retry)
    }

    /// A retry is due: whether to ask now (the app is still shown and no
    /// request is out).
    pub fn retry(&mut self, app_id: &str) -> bool {
        if self.unsupported {
            return false;
        }
        match self.entries.get_mut(app_id) {
            Some(entry) if !entry.pending => {
                entry.pending = true;
                true
            }
            _ => false,
        }
    }

    /// Forget the apps no longer shown without an icon of their own.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.entries.retain(|app_id, _| keep(app_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_core::app_identity::WindowImage;

    fn image(key: &str) -> IconSource {
        IconSource::Image(WindowImage { key: key.into(), bytes: b"\x89PNG".as_slice().into() })
    }

    #[test]
    fn asks_once_per_app_and_again_when_its_windows_change() {
        let mut icons = WindowIcons::new();
        assert!(icons.want("battle.net.exe", "1:Battle.net"));
        assert!(!icons.want("battle.net.exe", "1:Battle.net"), "a request is out");
        assert_eq!(icons.finished("battle.net.exe", Fetched::Icon(image("a"))), (true, None));
        assert_eq!(icons.icon("battle.net.exe"), Some(&image("a")));
        assert!(!icons.want("battle.net.exe", "1:Battle.net"), "nothing changed: no request per frame");
        // A title changed: ask again; the same icon changes nothing.
        assert!(icons.want("battle.net.exe", "1:Battle.net - Login"));
        assert_eq!(icons.finished("battle.net.exe", Fetched::Icon(image("a"))), (false, None));
        // A second window: the icon changed.
        assert!(icons.want("battle.net.exe", "1:Battle.net - Login|2:Friends"));
        assert_eq!(icons.finished("battle.net.exe", Fetched::Icon(image("b"))), (true, None));
        assert_eq!(icons.icon("battle.net.exe"), Some(&image("b")));
        assert!(!icons.want("", "x") && !icons.want(&"a".repeat(241), "x"));
    }

    #[test]
    fn retries_a_few_times_without_an_icon() {
        let mut icons = WindowIcons::new();
        assert!(icons.want("wine.exe", "1"));
        assert_eq!(icons.finished("wine.exe", Fetched::NoIcon), (false, Some(RETRIES[0])));
        assert!(icons.retry("wine.exe"));
        assert!(!icons.retry("wine.exe"), "a request is out");
        assert_eq!(icons.finished("wine.exe", Fetched::NoIcon), (false, Some(RETRIES[1])));
        assert!(icons.retry("wine.exe"));
        assert_eq!(icons.finished("wine.exe", Fetched::NoIcon), (false, Some(RETRIES[2])));
        assert!(icons.retry("wine.exe"));
        assert_eq!(icons.finished("wine.exe", Fetched::NoIcon), (false, None), "then only when its windows change");
        assert!(icons.want("wine.exe", "1 2"));
        assert_eq!(icons.finished("wine.exe", Fetched::Icon(image("w"))), (true, None));
        // The icon went away (the window that had it closed).
        assert!(icons.want("wine.exe", "2"));
        assert_eq!(icons.finished("wine.exe", Fetched::NoIcon), (true, Some(RETRIES[0])));
        assert_eq!(icons.icon("wine.exe"), None);
    }

    #[test]
    fn changes_during_a_request_ask_again_and_closed_apps_are_forgotten() {
        let mut icons = WindowIcons::new();
        assert!(icons.want("a.exe", "1"));
        assert!(!icons.want("a.exe", "1 2"));
        assert_eq!(icons.finished("a.exe", Fetched::Icon(image("a"))), (true, Some(Duration::ZERO)));
        assert!(icons.retry("a.exe"));
        icons.retain(|id| id != "a.exe");
        assert_eq!(icons.finished("a.exe", Fetched::Icon(image("a"))), (false, None));
        assert_eq!(icons.icon("a.exe"), None);
        assert!(!icons.retry("a.exe"));
    }

    #[test]
    fn an_old_compositor_is_asked_once() {
        let mut icons = WindowIcons::new();
        assert!(icons.want("a.exe", "1"));
        assert_eq!(icons.finished("a.exe", Fetched::Unsupported), (false, None));
        assert!(!icons.want("b.exe", "1") && !icons.want("a.exe", "2") && !icons.retry("a.exe"));
    }
}
