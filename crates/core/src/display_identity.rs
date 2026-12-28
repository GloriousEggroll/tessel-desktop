//! Which saved per-display setting belongs to which connected screen.
//!
//! DRM connector names (`DP-2`, `HDMI-A-1`) change when GPU drivers load in
//! another order or a cable moves, so a setting saved under a connector name
//! alone is lost then (issue #109). Tessel keeps the connector name as the
//! key every reader already understands, records next to it the monitor's
//! *identity* (its make, model and serial as wlroots prints them in an output
//! description, or tessel-wc's EDID `display_id` for calibration), and the
//! file's owner moves the entry to the new connector name when the same
//! monitor shows up there ([`plan`]).
//!
//! Rules (contracts/INDEX.md "Display identity"):
//! - An identity counts only when exactly one connected screen has it: two
//!   identical monitors without distinct serials are told apart by connector.
//! - A screen takes the entry saved with its identity, preferring one under
//!   its own connector, else the last one in the list.
//! - Otherwise it takes the entry saved under its connector name, unless
//!   that entry's identity belongs to another connected screen.
//! - An entry moved to a new connector displaces an entry already there that
//!   no screen takes: one with an identity is *parked* under
//!   `"<identity> (<old connector>)"`, a name no output has, and comes back
//!   when its monitor does; one without an identity is dropped (it was saved
//!   for a monitor nobody can name any more).
//! - An entry a screen takes by connector without an identity is stamped
//!   with that screen's identity, so old files migrate on the next pass.

/// Whether `text` looks like a connector name: one to three groups that start
/// with a letter and hold only letters and digits, joined by dashes, then a
/// dash and a number of up to five digits (`DP-2`, `HDMI-A-1`, `eDP-1`,
/// `DVI-D-1`, `USB-C-1`, `Virtual-1`, `HEADLESS-1`, `X11-1`).
pub fn is_connector_name(text: &str) -> bool {
    let Some((kind, number)) = text.rsplit_once('-') else { return false };
    let groups: Vec<&str> = kind.split('-').collect();
    (1..=5).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()) && groups.len() <= 3
        && groups.iter().all(|group| group.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) && group.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `"<identity> (<connector>)"` split in two, the form of a wlroots output
/// description. `None` for anything else.
pub fn split_description(text: &str) -> Option<(&str, &str)> {
    let (identity, connector) = text.strip_suffix(')')?.rsplit_once(" (")?;
    (!identity.trim().is_empty() && is_connector_name(connector)).then_some((identity, connector))
}

/// Words wlroots and GDK print for a missing make, model or serial.
fn unknown_word(word: &str) -> bool {
    ["(null)", "unknown", "none", "n/a"].contains(&word.to_ascii_lowercase().as_str())
}

/// The monitor part of an output description `"<make> <model> <serial> (<connector>)"`:
/// `None` when the description names another connector, has another form, or
/// names no monitor (no EDID: `(null) (null)`, `Unknown`).
pub fn identity_of<'a>(description: &'a str, connector: &str) -> Option<&'a str> {
    let (identity, named) = split_description(description)?;
    (named == connector && !identity.split_whitespace().all(unknown_word)).then_some(identity)
}

/// A connected screen: its connector name and identity, if it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen<'a> {
    pub connector: &'a str,
    pub identity: Option<&'a str>,
}

/// A saved entry: its key (normally a connector name) and the identity saved with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved<'a> {
    pub key: &'a str,
    pub identity: Option<&'a str>,
}

impl<'a> Saved<'a> {
    /// The identity saved with the entry, else the one in a parked key.
    fn identity(&self) -> Option<&'a str> {
        self.identity.filter(|identity| !identity.trim().is_empty())
            .or_else(|| split_description(self.key).map(|(identity, _)| identity))
    }
}

/// The identity of `screen` when no other connected screen shares it.
pub fn unique_identity<'a>(screen: &Screen<'a>, screens: &[Screen]) -> Option<&'a str> {
    let identity = screen.identity.filter(|identity| !identity.trim().is_empty())?;
    (screens.iter().filter(|other| other.identity == Some(identity)).count() <= 1).then_some(identity)
}

/// For every screen, the index of the saved entry that applies to it.
pub fn assign(saved: &[Saved], screens: &[Screen]) -> Vec<Option<usize>> {
    let uniques: Vec<Option<&str>> = screens.iter().map(|screen| unique_identity(screen, screens)).collect();
    let by_identity: Vec<Option<usize>> = screens.iter().zip(&uniques).map(|(screen, unique)| {
        let identity = (*unique)?;
        let mine = |entry: &Saved| entry.identity() == Some(identity);
        saved.iter().position(|entry| mine(entry) && entry.key == screen.connector)
            .or_else(|| saved.iter().rposition(mine))
    }).collect();
    screens.iter().enumerate().map(|(index, screen)| {
        by_identity[index].or_else(|| {
            let position = saved.iter().position(|entry| entry.key == screen.connector)?;
            let claimed = by_identity.contains(&Some(position))
                || saved[position].identity().is_some_and(|identity| uniques.iter().enumerate().any(|(other, unique)| other != index && *unique == Some(identity)));
            (!claimed).then_some(position)
        })
    }).collect()
}

/// What to change in one saved entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Save it under this key, with this identity (`None`: keep the one it has).
    Set { key: String, identity: Option<String> },
    /// Remove it: displaced by a moved entry and no monitor can be named for it.
    Drop,
}

/// The changes that make `saved` follow the connected screens: `(entry index, change)`, empty when nothing moved
/// and nothing needs an identity. Keys are unique afterwards when they were before.
pub fn plan(saved: &[Saved], screens: &[Screen]) -> Vec<(usize, Change)> {
    let assigned = assign(saved, screens);
    let mut changes: Vec<(usize, Change)> = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    for (screen, entry) in screens.iter().zip(&assigned) {
        let Some(index) = *entry else { continue };
        let current = &saved[index];
        let stamp = unique_identity(screen, screens).filter(|_| current.identity.is_none_or(|i| i.trim().is_empty()));
        if current.key != screen.connector || stamp.is_some() {
            changes.push((index, Change::Set { key: screen.connector.to_owned(), identity: stamp.map(str::to_owned) }));
        }
        taken.push(screen.connector.to_owned());
    }
    // Entries no screen takes but whose key a moved entry now uses.
    for (index, entry) in saved.iter().enumerate() {
        if assigned.contains(&Some(index)) || !taken.iter().any(|key| key == entry.key) {
            continue;
        }
        let change = match entry.identity() {
            Some(identity) => Change::Set { key: format!("{identity} ({})", entry.key), identity: None },
            None => Change::Drop,
        };
        changes.push((index, change));
    }
    changes.sort_by_key(|(index, _)| *index);
    changes
}

/// The key a setting of `screen` should be saved under right now and the
/// identity to save with it (`None` when it has none or shares it).
pub fn save_as<'a>(screen: &Screen<'a>, screens: &[Screen]) -> (&'a str, Option<&'a str>) {
    (screen.connector, unique_identity(screen, screens))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen<'a>(connector: &'a str, identity: Option<&'a str>) -> Screen<'a> {
        Screen { connector, identity }
    }

    fn saved<'a>(key: &'a str, identity: Option<&'a str>) -> Saved<'a> {
        Saved { key, identity }
    }

    fn set(key: &str, identity: Option<&str>) -> Change {
        Change::Set { key: key.into(), identity: identity.map(Into::into) }
    }

    #[test]
    fn descriptions_name_monitors_only_with_an_edid() {
        assert_eq!(identity_of("Iiyama North America PL2792Q 1234 (DP-1)", "DP-1"), Some("Iiyama North America PL2792Q 1234"));
        assert_eq!(identity_of("Iiyama North America PL2792Q 1234 (DP-1)", "DP-2"), None);
        assert_eq!(identity_of("(null) (null) (DP-1)", "DP-1"), None);
        assert_eq!(identity_of("Unknown (HDMI-A-1)", "HDMI-A-1"), None);
        assert_eq!(identity_of("Headless output 1", "HEADLESS-1"), None);
        assert_eq!(identity_of("Dell Inc.  U2720Q (DP-1)", "DP-1"), Some("Dell Inc.  U2720Q"));
        assert!(is_connector_name("HDMI-A-1") && is_connector_name("USB-C-1") && !is_connector_name("DP") && !is_connector_name("a b-1"));
    }

    #[test]
    fn the_reported_move_follows_both_monitors_and_keeps_others() {
        // Saved on the boot where the NVIDIA card was card2.
        let entries = [saved("DP-2", Some("iiyama PL2792Q 1")), saved("HDMI-A-2", Some("DENON AVR")), saved("eDP-1", None)];
        let screens = [screen("DP-1", Some("iiyama PL2792Q 1")), screen("HDMI-A-1", Some("DENON AVR")), screen("eDP-1", Some("BOE panel"))];
        assert_eq!(assign(&entries, &screens), vec![Some(0), Some(1), Some(2)]);
        assert_eq!(plan(&entries, &screens), vec![
            (0, set("DP-1", None)), (1, set("HDMI-A-1", None)), (2, set("eDP-1", Some("BOE panel"))),
        ]);
        // Once moved and stamped, nothing more to do.
        let entries = [saved("DP-1", Some("iiyama PL2792Q 1")), saved("HDMI-A-1", Some("DENON AVR")), saved("eDP-1", Some("BOE panel"))];
        assert!(plan(&entries, &screens).is_empty());
    }

    #[test]
    fn old_entries_without_identity_keep_working_by_connector_and_get_stamped() {
        let entries = [saved("DP-1", None)];
        let screens = [screen("DP-1", Some("A")), screen("DP-2", Some("B"))];
        assert_eq!(assign(&entries, &screens), vec![Some(0), None]);
        assert_eq!(plan(&entries, &screens), vec![(0, set("DP-1", Some("A")))]);
        // No EDID: by connector, nothing stamped.
        let screens = [screen("DP-1", None)];
        assert_eq!(assign(&entries, &screens), vec![Some(0)]);
        assert!(plan(&entries, &screens).is_empty());
    }

    #[test]
    fn identical_monitors_without_serials_stay_on_their_connectors() {
        let entries = [saved("DP-1", Some("Twin")), saved("DP-2", Some("Twin"))];
        let screens = [screen("DP-3", Some("Twin")), screen("DP-1", Some("Twin"))];
        assert_eq!(assign(&entries, &screens), vec![None, Some(0)]);
        assert!(plan(&entries, &screens).is_empty());
    }

    #[test]
    fn swapped_connectors_swap_entries_without_duplicates() {
        let entries = [saved("DP-1", Some("A")), saved("DP-2", Some("B"))];
        let screens = [screen("DP-1", Some("B")), screen("DP-2", Some("A"))];
        assert_eq!(assign(&entries, &screens), vec![Some(1), Some(0)]);
        assert_eq!(plan(&entries, &screens), vec![(0, set("DP-2", None)), (1, set("DP-1", None))]);
    }

    #[test]
    fn a_displaced_entry_is_parked_and_comes_back_with_its_monitor() {
        // A moved from DP-2 to DP-1, where B used to be; B is not connected.
        let entries = [saved("DP-1", Some("B")), saved("DP-2", Some("A"))];
        let screens = [screen("DP-1", Some("A"))];
        assert_eq!(plan(&entries, &screens), vec![(0, set("B (DP-1)", None)), (1, set("DP-1", None))]);
        let parked = [saved("B (DP-1)", None), saved("DP-1", Some("A"))];
        let screens = [screen("DP-1", Some("A")), screen("HDMI-A-1", Some("B"))];
        assert_eq!(assign(&parked, &screens), vec![Some(1), Some(0)]);
        assert_eq!(plan(&parked, &screens), vec![(0, set("HDMI-A-1", Some("B")))]);
        // An unnamed entry in the way is dropped.
        let entries = [saved("DP-1", None), saved("DP-2", Some("A"))];
        assert_eq!(plan(&entries, &[screen("DP-1", Some("A"))]), vec![(0, Change::Drop), (1, set("DP-1", None))]);
    }

    #[test]
    fn a_connector_entry_of_another_connected_monitor_is_not_taken() {
        // DP-1's entry is A's; A is now on DP-2 and B on DP-1.
        let entries = [saved("DP-1", Some("A"))];
        let screens = [screen("DP-1", Some("B")), screen("DP-2", Some("A"))];
        assert_eq!(assign(&entries, &screens), vec![None, Some(0)]);
        // A not connected: B on DP-1 still gets it, as before identities.
        assert_eq!(assign(&entries, &[screen("DP-1", Some("B"))]), vec![Some(0)]);
        assert!(plan(&entries, &[screen("DP-1", Some("B"))]).is_empty());
    }

    #[test]
    fn the_entry_under_the_own_connector_wins_over_older_copies() {
        let entries = [saved("DP-2", Some("A")), saved("DP-1", Some("A")), saved("DP-3", Some("A"))];
        assert_eq!(assign(&entries, &[screen("DP-1", Some("A"))]), vec![Some(1)]);
        assert_eq!(assign(&entries, &[screen("HDMI-A-1", Some("A"))]), vec![Some(2)]);
    }
}
