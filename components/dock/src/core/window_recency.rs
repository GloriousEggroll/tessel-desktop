//! Which window was used last: the order windows had the keyboard focus in.
//! The window list says only which window is active now, so the application
//! keeps this from each of its changes.

use super::model::WindowRecord;

/// Window ids, the one used last first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowRecency {
    order: Vec<String>,
}

impl WindowRecency {
    /// Takes in the current windows: closed ones are forgotten, the active
    /// one moves to the front, and new ones that were never active go last.
    pub fn update<W: WindowRecord>(&mut self, windows: &[W]) {
        self.order.retain(|id| windows.iter().any(|w| w.id() == *id));
        for window in windows {
            let id = window.id();
            if !self.order.contains(&id) {
                self.order.push(id);
            }
        }
        if let Some(active) = windows.iter().find(|w| w.activated() && !w.minimized()) {
            let id = active.id();
            self.order.retain(|other| *other != id);
            self.order.insert(0, id);
        }
    }

    /// The window of `windows` that was used last.
    pub fn most_recent<'a, W: WindowRecord>(&self, windows: &'a [W]) -> Option<&'a W> {
        self.order.iter().find_map(|id| windows.iter().find(|w| w.id() == *id)).or_else(|| windows.first())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::WindowData;

    fn windows(ids: &[&str], active: &str) -> Vec<WindowData> {
        ids.iter().map(|id| WindowData { activated: *id == active, ..WindowData::new(id, "app", id) }).collect()
    }

    #[test]
    fn the_window_used_last_comes_first() {
        let mut recency = WindowRecency::default();
        let pick = |recency: &WindowRecency, ids: &[&str]| recency.most_recent(&windows(ids, "")).map(|w| w.id.clone());
        recency.update(&windows(&["a", "b", "c"], ""));
        assert_eq!(pick(&recency, &["a", "b"]).as_deref(), Some("a"), "never active: the window list's order");
        recency.update(&windows(&["a", "b", "c"], "b"));
        recency.update(&windows(&["a", "b", "c"], "c"));
        // Another application is active; of a and b, b was used last.
        assert_eq!(pick(&recency, &["a", "b"]).as_deref(), Some("b"));
        // Nothing active (the menu has the keyboard): the order stays.
        recency.update(&windows(&["a", "b", "c"], ""));
        assert_eq!(pick(&recency, &["a", "b", "c"]).as_deref(), Some("c"));
        // A closed window is forgotten.
        recency.update(&windows(&["a", "b"], ""));
        assert_eq!(pick(&recency, &["a", "b"]).as_deref(), Some("b"));
        assert_eq!(pick(&recency, &[]), None);
        // A minimized window that still says active was not just used.
        let mut list = windows(&["a", "b"], "a");
        list[0].minimized = true;
        recency.update(&list);
        assert_eq!(pick(&recency, &["a", "b"]).as_deref(), Some("b"));
    }
}
