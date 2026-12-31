//! Back/forward history of the Settings window: the pages and the search
//! results the user went through, so Back after opening a search result
//! returns to the results.

/// One place the window can show.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// A settings page, by section key.
    Page(String),
    /// The search results for `text` (as typed), with the results list's
    /// scroll position and selected row when the user left them.
    Search { text: String, scroll: f64, selected: Option<i32> },
}

impl Place {
    /// The same place: one page, or the search view whatever its query (a
    /// query typed letter by letter is one entry, not one per letter).
    pub fn same(&self, other: &Place) -> bool {
        match (self, other) {
            (Place::Page(a), Place::Page(b)) => a == b,
            (Place::Search { .. }, Place::Search { .. }) => true,
            _ => false,
        }
    }
}

/// How many places Back can return through.
pub const LIMIT: usize = 50;

#[derive(Debug, Default)]
pub struct History {
    back: Vec<Place>,
    current: Option<Place>,
    forward: Vec<Place>,
}

impl History {
    pub fn current(&self) -> Option<&Place> { self.current.as_ref() }
    pub fn current_mut(&mut self) -> Option<&mut Place> { self.current.as_mut() }
    pub fn can_go_back(&self) -> bool { !self.back.is_empty() }
    pub fn can_go_forward(&self) -> bool { !self.forward.is_empty() }
    pub fn back_len(&self) -> usize { self.back.len() }
    pub fn forward_len(&self) -> usize { self.forward.len() }

    /// The user went to `place`. Another place than the current one pushes
    /// the current one on the back list and drops the forward list; the same
    /// place (a page shown again, a search query edited) is updated in place.
    pub fn visit(&mut self, place: Place) {
        match self.current.take() {
            Some(current) if !current.same(&place) => {
                self.back.push(current);
                if self.back.len() > LIMIT {
                    self.back.remove(0);
                }
                self.forward.clear();
            }
            // Another query: what Forward led to came from the old one.
            Some(Place::Search { text, .. }) if !matches!(&place, Place::Search { text: new, .. } if *new == text) => {
                self.forward.clear();
            }
            _ => {}
        }
        self.current = Some(place);
    }

    /// The search was cleared (Escape, emptied entry): the search entry is
    /// dropped instead of kept, and the page under it becomes current again,
    /// taken from the back list when the search started from it.
    pub fn abandon_search(&mut self, page: Option<Place>) {
        if !matches!(self.current, Some(Place::Search { .. })) {
            return;
        }
        self.forward.clear();
        self.current = match page {
            Some(page) if self.back.last().is_some_and(|last| last.same(&page)) => self.back.pop(),
            Some(page) => Some(page),
            None => self.back.pop(),
        };
    }

    /// Step back: the current place goes on the forward list. Returns the
    /// place to show.
    pub fn go_back(&mut self) -> Option<Place> {
        let place = self.back.pop()?;
        if let Some(current) = self.current.replace(place.clone()) {
            self.forward.push(current);
        }
        Some(place)
    }

    /// Step forward again after going back.
    pub fn go_forward(&mut self) -> Option<Place> {
        let place = self.forward.pop()?;
        if let Some(current) = self.current.replace(place.clone()) {
            self.back.push(current);
        }
        Some(place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(s: &str) -> Place { Place::Page(s.into()) }
    fn search(t: &str) -> Place { Place::Search { text: t.into(), scroll: 0.0, selected: None } }

    #[test]
    fn pages_and_search_go_back_and_forward() {
        let mut h = History::default();
        h.visit(page("audio"));
        assert!(!h.can_go_back() && !h.can_go_forward());
        h.visit(search("w"));
        h.visit(search("wallpaper"));
        h.visit(page("theme"));
        assert_eq!(h.back_len(), 2);
        assert_eq!(h.go_back(), Some(search("wallpaper")));
        assert!(h.can_go_forward());
        assert_eq!(h.go_back(), Some(page("audio")));
        assert_eq!(h.go_back(), None);
        assert_eq!(h.current(), Some(&page("audio")));
        assert_eq!(h.go_forward(), Some(search("wallpaper")));
        assert_eq!(h.go_forward(), Some(page("theme")));
        assert_eq!(h.go_forward(), None);
        assert_eq!(h.current(), Some(&page("theme")));
    }

    #[test]
    fn a_new_place_after_going_back_drops_the_forward_list() {
        let mut h = History::default();
        for s in ["audio", "network", "power"] {
            h.visit(page(s));
        }
        h.go_back();
        h.go_back();
        assert_eq!(h.forward_len(), 2);
        h.visit(page("audio"));
        assert_eq!(h.forward_len(), 2, "the same page is no new place");
        h.visit(page("weather"));
        assert_eq!(h.forward_len(), 0);
        assert_eq!(h.go_back(), Some(page("audio")));
    }

    #[test]
    fn clearing_a_search_returns_to_its_page_without_an_entry() {
        let mut h = History::default();
        h.visit(page("audio"));
        h.visit(search("volume"));
        h.abandon_search(Some(page("audio")));
        assert_eq!(h.current(), Some(&page("audio")));
        assert!(!h.can_go_back() && !h.can_go_forward());
        // Back to the results, then Escape: the result page ahead is dropped.
        h.visit(search("volume"));
        h.visit(page("theme"));
        h.go_back();
        h.abandon_search(Some(page("theme")));
        assert_eq!(h.current(), Some(&page("theme")));
        assert_eq!(h.go_back(), Some(page("audio")));
        assert_eq!(h.forward_len(), 1);
    }

    #[test]
    fn a_new_query_drops_the_forward_list_but_the_same_one_keeps_it() {
        let mut h = History::default();
        h.visit(page("audio"));
        h.visit(search("volume"));
        h.visit(page("audio"));
        h.go_back();
        h.visit(search("volume"));
        assert_eq!(h.forward_len(), 1);
        h.visit(search("volume up"));
        assert_eq!(h.forward_len(), 0);
        assert_eq!(h.back_len(), 1, "edited queries are one entry");
    }

    #[test]
    fn the_back_list_is_capped() {
        let mut h = History::default();
        for n in 0..LIMIT + 10 {
            h.visit(page(&n.to_string()));
        }
        assert_eq!(h.back_len(), LIMIT);
    }
}
