//! Deciding what each monitor should be: the part of the daemon with no
//! Wayland in it. Compatible with the way-displays layout rules (MIT,
//! Copyright 2021 Alexander Courtis), so saved layouts come out the same.

use crate::compositor::Mirror;
use super::config::{Align, Arrange, Cfg, Condition, LidCondition, ModeChoice, Round, VrrMode, SCREEN_SIZE_DPI};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    /// The mode object's protocol id.
    pub id: u32,
    pub width: i32,
    pub height: i32,
    pub mhz: i32,
}

impl Mode {
    pub fn hz(&self) -> i32 { (self.mhz + 500) / 1000 }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub enabled: bool,
    pub mode: Option<u32>,
    /// wl_fixed: 1/256ths.
    pub scale: i32,
    pub x: i32,
    pub y: i32,
    pub transform: i32,
    /// Adaptive sync is on right now. Only read: the compositor switches it
    /// (tessel-wc's `<adaptiveSyncOutputs>`), the daemon never asks for it.
    pub vrr: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Head {
    /// The head object's protocol id.
    pub id: u32,
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub width_mm: i32,
    pub height_mm: i32,
    pub modes: Vec<Mode>,
    pub modes_failed: Vec<Mode>,
    pub preferred: Option<u32>,
    pub cur: State,
    pub des: State,
    pub scaled: (i32, i32),
    /// A manual choice against a conditional DISABLED rule.
    pub override_enabled: Option<bool>,
    pub reapply: bool,
    /// Whether the compositor accepts adaptive sync here: `None` until a test says.
    pub vrr_capable: Option<bool>,
    /// The current mode the last capability answer was for.
    pub vrr_probed: Option<u32>,
    /// The connector whose picture the compositor was told to show here.
    pub mirror: Option<String>,
    /// It will show it once `des` is in effect: both are on. It has no place of
    /// its own among the screens then.
    pub mirroring: bool,
}

/// Lid state; `None` when there is no lid.
pub type Lid = Option<bool>;

pub fn matches_exact(head: &Head, name_desc: &str) -> bool {
    head.name == name_desc || head.description == name_desc
}

pub fn matches_regex(head: &Head, name_desc: &str) -> bool {
    let Some(pattern) = name_desc.strip_prefix('!').filter(|pattern| !pattern.is_empty()) else { return false };
    regex::Regex::new(pattern).is_ok_and(|regex| regex.is_match(&head.name) || regex.is_match(&head.description))
}

pub fn matches_fuzzy(head: &Head, name_desc: &str) -> bool {
    if name_desc.starts_with('!') || name_desc.is_empty() {
        return false;
    }
    let needle = name_desc.to_lowercase();
    head.name.to_lowercase().contains(&needle) || head.description.to_lowercase().contains(&needle)
}

pub fn matches(head: &Head, name_desc: &str) -> bool {
    matches_exact(head, name_desc) || matches_regex(head, name_desc) || matches_fuzzy(head, name_desc)
}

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

/// What wlroots prints for an output without a make or model (no EDID).
const NO_IDENTITY: [&str; 3] = ["", "Unknown", "(null)"];

/// The monitor part of a head's description: what is left without
/// `" (<connector>)"`. `None` when the description has another form or the
/// monitor has neither a make nor a model, so the text names no monitor.
pub fn head_identity(head: &Head) -> Option<&str> {
    let (identity, connector) = split_description(&head.description)?;
    let known = |field: &str| !NO_IDENTITY.contains(&field.trim());
    (connector == head.name && (known(&head.make) || known(&head.model))).then_some(identity)
}

/// The same monitor on another connector: `name_desc` is a description that
/// differs from the head's only in the connector. Never when another connected
/// head has the same identity (identical monitors), nor when the entry's own
/// description is connected.
pub fn matches_moved(head: &Head, heads: &[Head], name_desc: &str) -> bool {
    let (Some(identity), Some((entry_identity, connector))) = (head_identity(head), split_description(name_desc)) else { return false };
    !name_desc.starts_with('!') && identity == entry_identity && connector != head.name
        && !heads.iter().any(|other| other.description == name_desc
            || (other.name != head.name && split_description(&other.description).is_some_and(|(other_identity, _)| other_identity == identity)))
}

/// The entry that applies to a head: the first one matching by name,
/// description, regex or partial name, else the last one saved for this
/// monitor under another connector.
pub fn entry_for<'a, T>(head: &Head, heads: &[Head], entries: &'a [(String, T)]) -> Option<&'a (String, T)> {
    entries.iter().find(|(name, _)| matches(head, name))
        .or_else(|| entries.iter().rev().find(|(name, _)| matches_moved(head, heads, name)))
}

/// Whether a head is present: matched by any rule, the same monitor on another connector included.
fn plugged(heads: &[Head], name: &str) -> bool {
    heads.iter().any(|head| matches(head, name) || matches_moved(head, heads, name))
}

fn condition_met(condition: &Condition, heads: &[Head], lid: Lid, ignore_closed: bool) -> bool {
    condition.plugged.iter().all(|name| plugged(heads, name))
        && !condition.unplugged.iter().any(|name| plugged(heads, name))
        && match condition.lid {
            Some(LidCondition::Closed) => lid == Some(true) && !ignore_closed,
            Some(LidCondition::Open) => lid == Some(false),
            Some(LidCondition::NotPresent) => lid.is_none(),
            None => true,
        }
}

/// The head's adaptive sync choice: in VRR_OFF is Off (whatever other list
/// it is in too), else in VRR_ALWAYS is Always, else in VRR_AUTO is
/// Automatic, else Off. Entries saved for this monitor under another
/// connector count only when no entry in any list matches it otherwise.
pub fn vrr_mode(cfg: &Cfg, head: &Head, heads: &[Head]) -> VrrMode {
    let pick = |test: &dyn Fn(&str) -> bool| {
        if cfg.vrr_off.iter().any(|name| test(name)) {
            Some(VrrMode::Off)
        } else if cfg.vrr_always.iter().any(|name| test(name)) {
            Some(VrrMode::Always)
        } else if cfg.vrr_auto.iter().any(|name| test(name)) {
            Some(VrrMode::Auto)
        } else {
            None
        }
    };
    pick(&|name| matches(head, name)).or_else(|| pick(&|name| matches_moved(head, heads, name))).unwrap_or_default()
}

/// Connector name and adaptive sync choice of every connected head, for tessel-wc.
pub fn vrr_modes(cfg: &Cfg, heads: &[Head]) -> std::collections::BTreeMap<String, VrrMode> {
    heads.iter().filter(|head| !head.name.is_empty()).map(|head| (head.name.clone(), vrr_mode(cfg, head, heads))).collect()
}

/// The next head to test adaptive sync on: enabled, not a mirror, with a current mode that
/// has no answer yet. A head with adaptive sync on right now needs no test.
pub fn vrr_probe_candidate(heads: &[Head]) -> Option<usize> {
    heads.iter().position(|head| head.cur.enabled && !head.mirroring && head.cur.mode.is_some() && head.vrr_probed != head.cur.mode)
}

/// Whether DISABLED turns this head off. A closed lid is ignored when the
/// laptop panel is the only display, so it can still sleep and wake smoothly.
pub fn disabled_applies(cfg: &Cfg, head: &Head, heads: &[Head], lid: Lid) -> bool {
    disabled_entries(cfg, head, heads).iter().any(|(_, conditions)| {
        conditions.is_empty() || conditions.iter().any(|condition| condition_met(condition, heads, lid, heads.len() == 1))
    })
}

/// The DISABLED entries for a head: all that match it by name, description,
/// regex or partial name, else the last one saved for this monitor under
/// another connector.
fn disabled_entries<'a>(cfg: &'a Cfg, head: &Head, heads: &[Head]) -> Vec<&'a (String, Vec<Condition>)> {
    let direct: Vec<_> = cfg.disabled.iter().filter(|(name, _)| matches(head, name)).collect();
    if !direct.is_empty() {
        return direct;
    }
    cfg.disabled.iter().rev().find(|(name, _)| matches_moved(head, heads, name)).into_iter().collect()
}

fn fixed_scale(cfg: &Cfg, scale: f64) -> i32 {
    let base = f64::from(cfg.round_base);
    let fixed = (scale * 256.0).round();
    let scaled = fixed / 256.0 * base;
    let rounded = match cfg.round {
        Round::Nearest => scaled.round(),
        Round::Up => scaled.ceil(),
        Round::Down => scaled.floor(),
    };
    (rounded * (256.0 / base)) as i32
}

/// Pixel density that looks right at scale 1, by how far away a screen is used.
const CLOSE_SCREEN_DPI: f64 = 135.0;
const FAR_SCREEN_DPI: f64 = 110.0;
const CLOSE_SCREEN_MAX_INCHES: f64 = 20.0;
/// The highest automatic scale without an AUTO_SCALE_MAX, and the top of the Displays slider.
const AUTO_SCALE_CEILING: f64 = 2.5;

fn auto_scale(cfg: &Cfg, head: &Head, mode: &Mode) -> i32 {
    if head.width_mm == 0 || head.height_mm == 0 {
        return fixed_scale(cfg, 1.0);
    }
    let (width_mm, height_mm) = (f64::from(head.width_mm), f64::from(head.height_mm));
    let horizontal = f64::from(mode.width) / width_mm * 25.4;
    let vertical = f64::from(mode.height) / height_mm * 25.4;
    let dpi = (horizontal + vertical) / 2.0;
    let inches = width_mm.hypot(height_mm) / 25.4;
    let target = if cfg.dpi != SCREEN_SIZE_DPI {
        f64::from(cfg.dpi)
    } else if inches < CLOSE_SCREEN_MAX_INCHES {
        CLOSE_SCREEN_DPI
    } else {
        FAR_SCREEN_DPI
    };
    let base = f64::from(cfg.round_base);
    let min = ((cfg.auto_min * base).ceil() / base).max(1.0 / base);
    let max = if cfg.auto_max > 0.0 { (cfg.auto_max * base).floor() / base } else { AUTO_SCALE_CEILING };
    let scale = dpi / target;
    let clamped = if scale < min {
        min
    } else if min <= max && scale > max {
        max
    } else {
        scale
    };
    fixed_scale(cfg, clamped)
}

fn greatest_first(modes: &[Mode]) -> Vec<Mode> {
    let mut sorted = modes.to_vec();
    sorted.sort_by_key(|mode| std::cmp::Reverse((mode.width, mode.height, mode.mhz)));
    sorted
}

/// The mode a head should use: its MODE setting if a mode satisfies it, else
/// the best one (`best_mode`). `None` when it has no modes at all.
pub fn find_mode(cfg: &Cfg, head: &Head, heads: &[Head]) -> Option<u32> {
    let preferred = head.preferred.and_then(|id| head.modes.iter().find(|mode| mode.id == id));
    let sorted = greatest_first(&head.modes);
    let chosen = entry_for(head, heads, &cfg.modes).and_then(|(_, choice)| match choice {
        ModeChoice::Max => sorted.first().copied(),
        ModeChoice::MaxPreferredRefresh => preferred.and_then(|p| sorted.iter().find(|m| m.width == p.width && m.height == p.height).copied()),
        ModeChoice::Size { width, height, mhz } => {
            let same = |mode: &&Mode| mode.width == *width && mode.height == *height;
            let exact = mhz.and_then(|mhz| sorted.iter().filter(same).find(|mode| mode.mhz == mhz).copied());
            exact.or_else(|| sorted.iter().filter(same).find(|mode| match mhz {
                Some(mhz) => mode.hz() == (mhz + 500) / 1000,
                None => true,
            }).copied())
        }
    });
    chosen.or_else(|| best_mode(head)).map(|mode| mode.id)
}

/// A screen with no saved mode runs at the size it prefers, its own panel's, at
/// the highest refresh rate there: the preferred mode itself is usually 60 Hz on
/// a 144 Hz or 240 Hz monitor. Larger sizes are passed over, as many 1440p
/// monitors also accept a 4K signal and scale it down. A screen that names no
/// preferred mode runs at its largest size.
pub fn best_mode(head: &Head) -> Option<Mode> {
    let area = |mode: &Mode| i64::from(mode.width) * i64::from(mode.height);
    match head.preferred.and_then(|id| head.modes.iter().find(|mode| mode.id == id)) {
        Some(own) => head.modes.iter().copied().filter(|mode| (mode.width, mode.height) == (own.width, own.height)).max_by_key(|mode| mode.mhz),
        None => head.modes.iter().copied().max_by_key(|mode| (area(mode), mode.mhz)),
    }
}

fn scaled_length(cfg: &Cfg, scale: i32, length: i32) -> i32 {
    let base = f64::from(cfg.round_base);
    let factor = (f64::from(scale) / 256.0 * base + 0.5).floor();
    (f64::from(length) * base / factor).floor() as i32
}

/// A request naming a head under a conditional DISABLED rule (the lid rule) is a
/// manual choice for now, not a change to the rule. It lasts until the rule
/// agrees. A request naming the rule itself is about the rule: Global Settings
/// sends every saved rule back on each Apply, and that must not switch the head.
///
/// One exception: CFG_SET turning off a head that is on by the rules (no manual
/// choice in effect) is saved as an entry of its own, so that turning off the
/// laptop panel in Displays survives a restart. CFG_SET against a manual "on"
/// only takes that choice back (Displays reverting it), and is not saved.
pub fn apply_disabled_overrides(cfg: &Cfg, heads: &mut [Head], command: &str, requested: &mut Vec<(String, Vec<Condition>)>) {
    let is_rule = |name: &str| cfg.disabled.iter().any(|(rule, _)| rule == name);
    let mut handled = Vec::new();
    let snapshot: Vec<Head> = heads.to_vec();
    for head in heads {
        let conditional = disabled_entries(cfg, head, &snapshot).iter().any(|(_, conditions)| !conditions.is_empty());
        if !conditional {
            continue;
        }
        let named: Vec<(String, bool)> = requested.iter().filter(|(name, _)| !is_rule(name) && (matches(head, name) || matches_moved(head, &snapshot, name)))
            .map(|(name, conditions)| (name.clone(), conditions.is_empty())).collect();
        for (name, unconditional) in named {
            if command == "CFG_SET" && unconditional && head.override_enabled != Some(true) {
                // Saved: the request stays, and no manual choice outlives it.
                head.override_enabled = None;
                continue;
            }
            handled.push(name);
            let toggle = match command {
                "CFG_TOGGLE" => true,
                "CFG_DEL" => !head.cur.enabled,
                "CFG_SET" => head.cur.enabled,
                _ => false,
            };
            if toggle {
                head.override_enabled = match head.override_enabled {
                    None => Some(!head.cur.enabled),
                    Some(_) => None,
                };
            }
        }
    }
    requested.retain(|(name, _)| !handled.contains(name));
}

/// The mode, scale and rotation of a head that should be on. One without a
/// usable mode goes off.
fn settings(cfg: &Cfg, head: &mut Head, heads: &[Head]) {
    if head.des.enabled {
        match find_mode(cfg, head, heads) {
            Some(mode) => head.des.mode = Some(mode),
            None => head.des.enabled = false,
        }
    }
    if head.des.enabled {
        let mode = head.des.mode.and_then(|id| head.modes.iter().find(|mode| mode.id == id)).copied();
        head.des.scale = if !cfg.scaling {
            fixed_scale(cfg, 1.0)
        } else if let Some((_, scale)) = entry_for(head, heads, &cfg.scales) {
            fixed_scale(cfg, *scale)
        } else if let (true, Some(mode)) = (cfg.auto_scale, mode) {
            auto_scale(cfg, head, &mode)
        } else {
            fixed_scale(cfg, 1.0)
        };
        head.des.transform = entry_for(head, heads, &cfg.transforms).map_or(0, |(_, transform)| *transform);
        if let (Some(mode), true) = (mode, head.des.scale != 0) {
            let (width, height) = if head.des.transform % 2 == 0 { (mode.width, mode.height) } else { (mode.height, mode.width) };
            head.scaled = (scaled_length(cfg, head.des.scale, width), scaled_length(cfg, head.des.scale, height));
        }
    }
}

/// The built-in panel of a laptop or tablet.
fn is_internal(head: &Head) -> bool {
    let name = head.name.to_lowercase();
    ["edp-", "lvds-", "dsi-"].iter().any(|kind| name.starts_with(kind))
}

/// The head to keep on when the settings would leave no screen at all: a panel
/// saved as off for the dock, with the dock unplugged (issue #89). The saved
/// settings stay as they are and decide again as soon as another screen works.
/// The laptop panel is first, but after the others while the lid is reported
/// closed; that report can be wrong, so the panel still counts then.
fn rescue(heads: &[Head], lid: Lid) -> Option<usize> {
    if heads.iter().any(|head| head.des.enabled || head.reapply) {
        return None;
    }
    let panel_last = lid == Some(true);
    (0..heads.len()).filter(|&index| !heads[index].modes.is_empty()).min_by_key(|&index| is_internal(&heads[index]) == panel_last)
}

/// Fill in `des` and `scaled` for every head. At least one that works is on.
pub fn desire(cfg: &Cfg, heads: &mut [Head], lid: Lid) {
    let snapshot: Vec<Head> = heads.to_vec();
    for head in heads.iter_mut() {
        head.des = head.cur;
        let enabled = !disabled_applies(cfg, head, &snapshot, lid);
        if head.override_enabled == Some(enabled) {
            head.override_enabled = None;
        }
        head.des.enabled = head.override_enabled.unwrap_or(enabled);
        settings(cfg, head, &snapshot);
        if head.reapply {
            head.des.enabled = false;
        }
    }
    if let Some(index) = rescue(heads, lid) {
        heads[index].des.enabled = true;
        settings(cfg, &mut heads[index], &snapshot);
    }
    // A screen that shows another one's picture is nowhere: the compositor
    // reports it where the other one is.
    let on: Vec<String> = heads.iter().filter(|head| head.des.enabled).map(|head| head.name.clone()).collect();
    for head in heads.iter_mut() {
        head.mirroring = head.des.enabled && head.mirror.as_ref().is_some_and(|source| on.contains(source));
        if head.mirroring {
            (head.des.x, head.des.y) = (head.cur.x, head.cur.y);
        }
    }
    let order = ordered(cfg, heads);
    positions(cfg, heads, &order);
}

/// The connected head each head is to show the picture of, as MIRROR says: a
/// head's entry as for SCALE, its value the other screen's description or
/// connector name, followed to another connector too. A head that another one
/// is to show cannot show a third one's itself: the entry of the first is
/// ignored then, and so are both entries of two heads that name each other.
pub fn mirror_sources(cfg: &Cfg, heads: &[Head]) -> Vec<Option<usize>> {
    let named: Vec<Option<usize>> = heads.iter().enumerate().map(|(index, head)| {
        let (_, source) = entry_for(head, heads, &cfg.mirrors)?;
        heads.iter().position(|other| matches_exact(other, source)).or_else(|| heads.iter().position(|other| matches_moved(other, heads, source)))
            .filter(|&source| source != index)
    }).collect();
    named.iter().map(|source| source.filter(|&source| named[source].is_none())).collect()
}

/// What to ask the compositor, which keeps `mirrors` now: pairs of a connector
/// and the one to show there (`None`: none). Those that end come first, as one
/// of them may be in the way of another that starts. A wish for a source that is
/// not connected is left alone while MIRROR has an entry: the compositor
/// follows it by itself when the source is back.
pub fn mirror_requests(cfg: &Cfg, heads: &[Head], mirrors: &[Mirror]) -> Vec<(String, Option<String>)> {
    let (mut off, mut on) = (Vec::new(), Vec::new());
    for (head, source) in heads.iter().zip(mirror_sources(cfg, heads)) {
        if head.name.is_empty() {
            continue;
        }
        let now = mirrors.iter().find(|mirror| mirror.output == head.name).map(|mirror| mirror.source.as_str());
        let wanted = source.map(|source| heads[source].name.as_str());
        if wanted == now {
            continue;
        }
        match wanted {
            Some(source) => on.push((head.name.clone(), Some(source.to_owned()))),
            None => {
                let waiting = entry_for(head, heads, &cfg.mirrors).is_some() && !heads.iter().any(|other| Some(other.name.as_str()) == now);
                if !waiting {
                    off.push((head.name.clone(), None));
                }
            }
        }
    }
    off.extend(on);
    off
}

/// Head indices in layout order: ORDER entries take exact matches first, then
/// regular expressions, then partial names, then the same monitor on another
/// connector; anything unmatched comes last.
pub fn ordered(cfg: &Cfg, heads: &[Head]) -> Vec<usize> {
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); cfg.order.len()];
    let mut left: Vec<usize> = (0..heads.len()).collect();
    let moved = |head: &Head, name: &str| matches_moved(head, heads, name);
    let tests: [&dyn Fn(&Head, &str) -> bool; 4] = [&matches_exact, &matches_regex, &matches_fuzzy, &moved];
    for test in tests {
        for (bucket, name) in buckets.iter_mut().zip(&cfg.order) {
            left.retain(|&index| {
                let found = test(&heads[index], name);
                if found {
                    bucket.push(index);
                }
                !found
            });
        }
    }
    buckets.into_iter().flatten().chain(left).collect()
}

/// How far saved POSITION edges may be apart and still count as touching or
/// lined up, in pixels of the screens' modes.
pub const POSITION_TOLERANCE: i32 = 64;

/// The size of a head's desired mode, turned with it: what POSITION was saved with.
fn turned_mode(head: &Head) -> Option<(i32, i32)> {
    let mode = head.des.mode.and_then(|id| head.modes.iter().find(|mode| mode.id == id))?;
    Some(if head.des.transform % 2 == 0 { (mode.width, mode.height) } else { (mode.height, mode.width) })
}

/// Screens with a saved POSITION are arranged as saved (`settle`) at their
/// scaled size; the others follow in a row to their right, in layout order.
/// False when no screen shown has a POSITION: ARRANGE and ALIGN place them.
fn saved_positions(cfg: &Cfg, heads: &mut [Head], order: &[usize]) -> bool {
    let shown = |head: &Head| head.des.enabled && !head.mirroring && head.des.mode.is_some();
    let snapshot: Vec<Head> = heads.to_vec();
    let mut with = Vec::new();
    let mut without = Vec::new();
    for &index in order.iter().filter(|&&index| shown(&heads[index])) {
        match (entry_for(&heads[index], &snapshot, &cfg.positions), turned_mode(&heads[index])) {
            (Some((_, (x, y))), Some((width, height))) => with.push((index, (*x, *y, width, height))),
            _ => without.push(index),
        }
    }
    if with.is_empty() {
        return false;
    }
    let saved: Vec<Rect> = with.iter().map(|(_, rect)| *rect).collect();
    let sizes: Vec<(i32, i32)> = with.iter().map(|(index, _)| heads[*index].scaled).collect();
    let mut right = 0;
    for ((index, _), (x, y)) in with.iter().zip(settle(&saved, &sizes, POSITION_TOLERANCE)) {
        (heads[*index].des.x, heads[*index].des.y) = (x, y);
        right = right.max(x + heads[*index].scaled.0);
    }
    for index in without {
        (heads[index].des.x, heads[index].des.y) = (right, 0);
        right += heads[index].scaled.0;
    }
    true
}

fn positions(cfg: &Cfg, heads: &mut [Head], order: &[usize]) {
    if !cfg.positions.is_empty() && saved_positions(cfg, heads, order) {
        return;
    }
    let shown = |head: &Head| head.des.enabled && !head.mirroring && head.des.mode.is_some();
    let tallest = heads.iter().filter(|head| shown(head)).map(|head| head.scaled.1).max().unwrap_or(0);
    let widest = heads.iter().filter(|head| shown(head)).map(|head| head.scaled.0).max().unwrap_or(0);
    let (mut x, mut y) = (0, 0);
    for &index in order {
        let head = &mut heads[index];
        if !shown(head) {
            continue;
        }
        let (width, height) = head.scaled;
        match cfg.arrange {
            Arrange::Column => {
                head.des.y = y;
                y += height;
                head.des.x = match cfg.align {
                    Align::Right => widest - width,
                    Align::Middle => (f64::from(widest - width) / 2.0 + 0.5) as i32,
                    _ => 0,
                };
            }
            Arrange::Row => {
                head.des.x = x;
                x += width;
                head.des.y = match cfg.align {
                    Align::Bottom => tallest - height,
                    Align::Middle => (f64::from(tallest - height) / 2.0 + 0.5) as i32,
                    _ => 0,
                };
            }
        }
    }
}

/// A rectangle: x, y, width, height.
pub type Rect = (i32, i32, i32, i32);

/// The side of a placed screen another one is put on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side { Right, Left, Below, Above }

/// How far the ranges (start, length) overlap; negative is the gap between them.
fn overlap(a_start: i32, a_length: i32, b_start: i32, b_length: i32) -> i32 {
    (a_start + a_length).min(b_start + b_length) - a_start.max(b_start)
}

/// Side by side: the rows overlap and `b` lies more beside `a` than above or
/// below it (also when a screen just got larger and overlaps its neighbour).
fn side_by_side(a: Rect, b: Rect, tolerance: i32) -> bool {
    overlap(a.1, a.3, b.1, b.3) > tolerance && matches!(direction(a, b), Side::Left | Side::Right)
}

/// One above the other: the columns overlap and `b` lies more above or below `a`.
fn stacked(a: Rect, b: Rect, tolerance: i32) -> bool {
    overlap(a.0, a.2, b.0, b.2) > tolerance && matches!(direction(a, b), Side::Above | Side::Below)
}

/// Whether the screens need more than one row or column: some are side by
/// side and some are above others. ARRANGE and ALIGN describe only the rest.
pub fn two_dimensional(rects: &[Rect], tolerance: i32) -> bool {
    let pairs: Vec<(Rect, Rect)> = rects.iter().enumerate().flat_map(|(i, a)| rects[i + 1..].iter().map(move |b| (*a, *b))).collect();
    pairs.iter().any(|(a, b)| side_by_side(*a, *b, tolerance)) && pairs.iter().any(|(a, b)| stacked(*a, *b, tolerance))
}

/// The side of `a` that `b` touches, and how long the shared edge is.
fn touching(a: Rect, b: Rect, tolerance: i32) -> Option<(Side, i32)> {
    let rows = overlap(a.1, a.3, b.1, b.3);
    let columns = overlap(a.0, a.2, b.0, b.2);
    let near = |x: i32, y: i32| (x - y).abs() <= tolerance;
    if rows > tolerance && near(b.0, a.0 + a.2) {
        Some((Side::Right, rows))
    } else if rows > tolerance && near(b.0 + b.2, a.0) {
        Some((Side::Left, rows))
    } else if columns > tolerance && near(b.1, a.1 + a.3) {
        Some((Side::Below, columns))
    } else if columns > tolerance && near(b.1 + b.3, a.1) {
        Some((Side::Above, columns))
    } else {
        None
    }
}

/// How far apart two rectangles are (squared; 0 when they touch or overlap).
fn distance(a: Rect, b: Rect) -> i64 {
    let dx = i64::from((-overlap(a.0, a.2, b.0, b.2)).max(0));
    let dy = i64::from((-overlap(a.1, a.3, b.1, b.3)).max(0));
    dx * dx + dy * dy
}

/// How far the middle of `b` is from the middle of `a`, in units of the
/// distance at which they would just touch: 1.0 for neighbours.
fn offset(a: Rect, b: Rect) -> (f64, f64) {
    let dx = f64::from(b.0 * 2 + b.2 - a.0 * 2 - a.2) / f64::from((a.2 + b.2).max(1));
    let dy = f64::from(b.1 * 2 + b.3 - a.1 * 2 - a.3) / f64::from((a.3 + b.3).max(1));
    (dx, dy)
}

/// The side of `a` that `b` lies on most.
fn direction(a: Rect, b: Rect) -> Side {
    let (dx, dy) = offset(a, b);
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 { Side::Right } else { Side::Left }
    } else if dy >= 0.0 {
        Side::Below
    } else {
        Side::Above
    }
}

/// Where `j` starts along one axis (`horizontal`: x) when it is put next to
/// `i`: lined up with the start, end or middle of `i` if it was saved that way,
/// or with the start or end of another placed screen, else at the same share
/// of `i`'s length as saved.
fn line_up(i: usize, j: usize, horizontal: bool, saved: &[Rect], placed: &[Option<Rect>], length: i32, tolerance: i32) -> i32 {
    let span = |r: Rect| if horizontal { (r.0, r.2) } else { (r.1, r.3) };
    let near = |x: i32, y: i32| (x - y).abs() <= tolerance;
    let (start, saved_length) = span(saved[j]);
    let others = (0..placed.len()).filter(|&k| k != i && placed[k].is_some());
    for k in std::iter::once(i).chain(others) {
        let ((s, s_length), (p, p_length)) = (span(saved[k]), span(placed[k].unwrap()));
        if near(start, s) {
            return p;
        }
        if near(start + saved_length, s + s_length) {
            return p + p_length - length;
        }
        if k == i && near(start * 2 + saved_length, s * 2 + s_length) {
            return p + (p_length - length) / 2;
        }
    }
    let ((s, s_length), (p, p_length)) = (span(saved[i]), span(placed[i].unwrap()));
    p + (f64::from(start - s) * f64::from(p_length) / f64::from(s_length.max(1))).round() as i32
}

/// The screens arranged as saved, at the sizes they have now: `saved` holds
/// each screen's saved place with the size it had there, `sizes` its size now.
/// Each screen keeps the side of the neighbour it was saved against and how it
/// lined up with it; screens never overlap and gaps close. The top left corner
/// of the result is (0, 0).
pub fn settle(saved: &[Rect], sizes: &[(i32, i32)], tolerance: i32) -> Vec<(i32, i32)> {
    let count = saved.len().min(sizes.len());
    let mut placed: Vec<Option<Rect>> = vec![None; count];
    let Some(first) = (0..count).min_by_key(|&i| (saved[i].0, saved[i].1)) else { return Vec::new() };
    placed[first] = Some((0, 0, sizes[first].0, sizes[first].1));
    for _ in 1..count {
        let pairs: Vec<(usize, usize)> = (0..count).filter(|&j| placed[j].is_none())
            .flat_map(|j| (0..count).filter(|&i| placed[i].is_some()).map(move |i| (i, j)).collect::<Vec<_>>()).collect();
        // The longest shared edge first, else the nearest screen.
        let touch = pairs.iter().filter_map(|&(i, j)| touching(saved[i], saved[j], tolerance).map(|(side, length)| (length, i, j, side)))
            .max_by_key(|&(length, i, j, _)| (length, std::cmp::Reverse(j), std::cmp::Reverse(i)));
        let (i, j, side) = match touch {
            Some((_, i, j, side)) => (i, j, side),
            None => {
                // A screen in the same row or column first, then any; the nearest,
                // and of those touching or overlapping the one whose middle is nearest.
                let middles = |i: usize, j: usize| { let (dx, dy) = offset(saved[i], saved[j]); ((dx * dx + dy * dy) * 1e6) as i64 };
                let lined = |i: usize, j: usize| { let (a, b) = (saved[i], saved[j]);
                    overlap(a.1, a.3, b.1, b.3) > tolerance || overlap(a.0, a.2, b.0, b.2) > tolerance };
                let &(i, j) = pairs.iter().min_by_key(|&&(i, j)| (!lined(i, j), distance(saved[i], saved[j]), middles(i, j), j, saved[i].0, saved[i].1, i)).unwrap();
                (i, j, direction(saved[i], saved[j]))
            }
        };
        let (width, height) = sizes[j];
        let next = placed[i].unwrap();
        let (mut x, mut y) = match side {
            Side::Right => (next.0 + next.2, line_up(i, j, false, saved, &placed, height, tolerance)),
            Side::Left => (next.0 - width, line_up(i, j, false, saved, &placed, height, tolerance)),
            Side::Below => (line_up(i, j, true, saved, &placed, width, tolerance), next.1 + next.3),
            Side::Above => (line_up(i, j, true, saved, &placed, width, tolerance), next.1 - height),
        };
        // Sizes that changed since saving can make it overlap: move it further out.
        loop {
            let hit: Vec<Rect> = placed.iter().flatten().copied()
                .filter(|k| overlap(k.0, k.2, x, width) > 0 && overlap(k.1, k.3, y, height) > 0).collect();
            if hit.is_empty() {
                break;
            }
            match side {
                Side::Right => x = hit.iter().map(|k| k.0 + k.2).max().unwrap(),
                Side::Left => x = hit.iter().map(|k| k.0 - width).min().unwrap(),
                Side::Below => y = hit.iter().map(|k| k.1 + k.3).max().unwrap(),
                Side::Above => y = hit.iter().map(|k| k.1 - height).min().unwrap(),
            }
        }
        placed[j] = Some((x, y, width, height));
    }
    let placed: Vec<Rect> = placed.into_iter().flatten().collect();
    let left = placed.iter().map(|r| r.0).min().unwrap_or(0);
    let top = placed.iter().map(|r| r.1).min().unwrap_or(0);
    placed.iter().map(|r| (r.0 - left, r.1 - top)).collect()
}

/// The next change to send. Reapplying and a mode change each travel alone,
/// because a compositor can refuse those one by one. Adaptive sync is never
/// part of a change: tessel-wc switches it from rc.xml.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    Nothing,
    Reapply(usize),
    Mode(usize),
    All(Vec<usize>),
}

pub fn plan(heads: &[Head]) -> Plan {
    let changing: Vec<usize> = (0..heads.len()).filter(|&i| heads[i].reapply || heads[i].des != heads[i].cur).collect();
    if changing.is_empty() {
        return Plan::Nothing;
    }
    if let Some(&index) = changing.iter().find(|&&i| heads[i].reapply) {
        return Plan::Reapply(index);
    }
    if let Some(&index) = changing.iter().find(|&&i| heads[i].des.mode != heads[i].cur.mode) {
        return Plan::Mode(index);
    }
    Plan::All(changing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::config::{Cfg, Partial, LAPTOP_PANEL};

    fn mode(id: u32, width: i32, height: i32, mhz: i32) -> Mode { Mode { id, width, height, mhz } }

    fn head(id: u32, name: &str, description: &str, modes: Vec<Mode>, preferred: u32) -> Head {
        Head { id, name: name.into(), description: description.into(), modes, preferred: Some(preferred), width_mm: 600, height_mm: 340,
               cur: State { enabled: true, mode: Some(preferred), scale: 256, ..Default::default() }, ..Default::default() }
    }

    fn pair() -> Vec<Head> {
        vec![
            head(1, "HDMI-A-1", "UGU UGREEN-UHD 0x01000E00 (HDMI-A-1)", vec![mode(10, 1920, 1080, 60000), mode(11, 3840, 2160, 60000)], 11),
            head(2, "DP-2", "Dell Inc. AW3225QF 2Q49YZ3 (DP-2)", vec![mode(20, 3840, 2160, 239990), mode(21, 3840, 2160, 60000)], 20),
        ]
    }

    #[test]
    fn a_panel_saved_as_off_comes_on_while_no_other_screen_is_there() {
        // Issue #89: the panel turned off at the dock, then the dock unplugged.
        let panel = || head(1, "eDP-1", "BOE 0x0CBF (eDP-1)", vec![mode(10, 2560, 1600, 240000)], 10);
        let dock = || head(2, "DP-5", "HP Inc. HP 24mh 3CM5101129 (DP-5)", vec![mode(20, 1920, 1080, 60000)], 20);
        let cfg = Cfg::load("DISABLED:\n  BOE 0x0CBF (eDP-1):\nSCALE:\n  eDP-1: 1.5\n").unwrap();
        let saved = cfg.clone();
        for lid in [None, Some(false), Some(true)] {
            let mut heads = vec![panel(), dock()];
            desire(&cfg, &mut heads, lid);
            assert_eq!((heads[0].des.enabled, heads[1].des.enabled), (false, true), "docked: as saved");
            // Unplugged, with the panel off; the same at login, where it is on.
            for on in [false, true] {
                let mut alone = vec![panel()];
                alone[0].cur.enabled = on;
                desire(&cfg, &mut alone, lid);
                assert!(alone[0].des.enabled, "lid {lid:?}");
                assert_eq!((alone[0].des.mode, alone[0].des.scale, alone[0].des.x), (Some(10), 384, 0), "with its own settings");
            }
            desire(&cfg, &mut heads, lid);
            assert!(!heads[0].des.enabled, "docked again");
        }
        assert_eq!(cfg, saved);
    }

    #[test]
    fn the_rescued_screen_is_one_that_works() {
        let panel = || head(1, "eDP-1", "BOE 0x0CBF (eDP-1)", vec![mode(10, 2560, 1600, 240000)], 10);
        let dock = || head(2, "DP-5", "HP Inc. HP 24mh 3CM5101129 (DP-5)", vec![mode(20, 1920, 1080, 60000)], 20);
        let on = |heads: &[Head]| heads.iter().map(|head| head.des.enabled).collect::<Vec<_>>();
        // Everything saved as off: the panel, but not under a closed lid.
        let all = Cfg::load("DISABLED:\n  eDP-1:\n  DP-5:\n").unwrap();
        for (lid, expected) in [(None, [true, false]), (Some(false), [true, false]), (Some(true), [false, true])] {
            let mut heads = vec![panel(), dock()];
            desire(&all, &mut heads, lid);
            assert_eq!(on(&heads), expected, "lid {lid:?}");
        }
        // The compositor refused every mode of the monitor: the panel, also with the lid said to be closed.
        let mut heads = vec![panel(), dock()];
        heads[1].modes_failed = std::mem::take(&mut heads[1].modes);
        desire(&Cfg::load("DISABLED:\n  eDP-1:\n").unwrap(), &mut heads, Some(true));
        assert_eq!(on(&heads), [true, false]);
        // Reapplying turns a screen off for a moment on purpose.
        let mut heads = vec![panel()];
        heads[0].reapply = true;
        desire(&Cfg::default(), &mut heads, None);
        assert_eq!(on(&heads), [false]);
        // Nothing that works: nothing to turn on.
        let mut heads = vec![panel()];
        heads[0].modes.clear();
        desire(&Cfg::default(), &mut heads, None);
        assert_eq!(on(&heads), [false]);
    }

    #[test]
    fn mirror_entries_name_connected_screens_without_chains_or_loops() {
        let mut heads = pair();
        heads.push(head(3, "eDP-1", "BOE 0x0CBF (eDP-1)", vec![mode(30, 2560, 1600, 60000)], 30));
        for head in &mut heads {
            head.make = "x".into();
        }
        let sources = |text: &str, heads: &[Head]| mirror_sources(&Cfg::load(text).unwrap(), heads);
        assert_eq!(sources("MIRROR:\n  HDMI-A-1: DP-2\n", &heads), [Some(1), None, None]);
        assert_eq!(sources("MIRROR:\n  HDMI-A-1: DP-2\n  eDP-1: DP-2\n", &heads), [Some(1), None, Some(1)], "two of the same");
        assert_eq!(sources("MIRROR:\n  HDMI-A-1: DP-2\n  DP-2: eDP-1\n", &heads), [None, Some(2), None], "a chain");
        assert_eq!(sources("MIRROR:\n  HDMI-A-1: DP-2\n  DP-2: HDMI-A-1\n", &heads), [None, None, None], "a loop");
        assert_eq!(sources("MIRROR:\n  HDMI-A-1: HDMI-A-1\n", &heads), [None, None, None], "itself");
        assert_eq!(sources("MIRROR:\n  HDMI-A-1: DP-9\n", &heads), [None, None, None], "not connected");
        // Both saved on other connectors.
        let moved = "MIRROR:\n  UGU UGREEN-UHD 0x01000E00 (HDMI-A-4): Dell Inc. AW3225QF 2Q49YZ3 (DP-7)\n";
        assert_eq!(sources(moved, &heads), [Some(1), None, None]);
    }

    #[test]
    fn only_what_differs_is_asked_of_the_compositor() {
        let mut heads = pair();
        heads.push(head(3, "eDP-1", "BOE 0x0CBF (eDP-1)", vec![mode(30, 2560, 1600, 60000)], 30));
        let ask = |text: &str, heads: &[Head], now: &[(&str, &str)]| {
            let now: Vec<Mirror> = now.iter().map(|(output, source)| Mirror { output: (*output).into(), source: (*source).into(), active: true }).collect();
            mirror_requests(&Cfg::load(text).unwrap(), heads, &now).into_iter().map(|(output, source)| format!("{output} {}", source.unwrap_or("off".into())))
                .collect::<Vec<_>>()
        };
        let cfg = "MIRROR:\n  HDMI-A-1: DP-2\n";
        assert_eq!(ask(cfg, &heads, &[]), ["HDMI-A-1 DP-2"]);
        assert!(ask(cfg, &heads, &[("HDMI-A-1", "DP-2")]).is_empty());
        assert_eq!(ask(cfg, &heads, &[("DP-2", "eDP-1")]), ["DP-2 off", "HDMI-A-1 DP-2"], "the source stops being a mirror first");
        assert_eq!(ask("ARRANGE: ROW\n", &heads, &[("HDMI-A-1", "DP-2")]), ["HDMI-A-1 off"]);
        // The source is unplugged: the compositor's wish stays, for its return.
        let gone = &heads[..1];
        assert!(ask(cfg, gone, &[("HDMI-A-1", "DP-2")]).is_empty());
        assert_eq!(ask("ARRANGE: ROW\n", gone, &[("HDMI-A-1", "DP-2")]), ["HDMI-A-1 off"]);
    }

    #[test]
    fn name_matching_is_exact_then_regex_then_partial() {
        let heads = pair();
        assert!(matches(&heads[1], "DP-2") && matches(&heads[1], "Dell Inc. AW3225QF 2Q49YZ3 (DP-2)"));
        assert!(matches(&heads[1], "!^DP-[0-9]$") && !matches(&heads[0], "!^DP-[0-9]$"));
        assert!(matches(&heads[1], "aw3225qf"), "partial names ignore case");
        assert!(!matches(&heads[1], "!not(("), "a bad regular expression matches nothing");
    }

    #[test]
    fn order_follows_order_and_the_rest_come_last() {
        let heads = pair();
        let mut cfg = Cfg::default();
        assert_eq!(ordered(&cfg, &heads), [0, 1]);
        cfg.order = vec!["Dell".into(), "UGU".into()];
        assert_eq!(ordered(&cfg, &heads), [1, 0]);
        cfg.order = vec!["DP-2".into()];
        assert_eq!(ordered(&cfg, &heads), [1, 0]);
    }

    #[test]
    fn a_row_places_monitors_side_by_side_at_their_scale() {
        let mut heads = pair();
        let mut cfg = Cfg { order: vec!["DP-2".into(), "HDMI-A-1".into()], ..Default::default() };
        cfg.scales = vec![("DP-2".into(), 2.0)];
        desire(&cfg, &mut heads, None);
        assert_eq!((heads[1].des.x, heads[1].des.y, heads[1].des.scale), (0, 0, 512));
        assert_eq!(heads[1].scaled, (1920, 1080));
        assert_eq!((heads[0].des.x, heads[0].des.y), (1920, 0));
        cfg.align = Align::Bottom;
        desire(&cfg, &mut heads, None);
        assert_eq!((heads[1].des.y, heads[0].des.y), (1080, 0), "the shorter monitor sits at the bottom");
        cfg.align = Align::Middle;
        desire(&cfg, &mut heads, None);
        assert_eq!(heads[1].des.y, 540);
    }

    /// Three 1920x1080 screens in a row and a fourth above the middle one.
    fn t_shape() -> (Vec<Head>, Cfg) {
        let heads: Vec<Head> = ["DP-1", "DP-2", "DP-3", "HDMI-A-1"].iter().enumerate()
            .map(|(i, name)| head(i as u32 + 1, name, &format!("Maker Screen {name}"), vec![mode(i as u32 * 10 + 10, 1920, 1080, 60000)], i as u32 * 10 + 10))
            .collect();
        let positions = [("DP-1", (0, 1080)), ("DP-2", (1920, 1080)), ("DP-3", (3840, 1080)), ("HDMI-A-1", (1920, 0))];
        let cfg = Cfg { positions: positions.iter().map(|(name, spot)| (format!("Maker Screen {name}"), *spot)).collect(), ..Default::default() };
        (heads, cfg)
    }

    fn spots(heads: &[Head]) -> Vec<(i32, i32)> { heads.iter().map(|head| (head.des.x, head.des.y)).collect() }

    #[test]
    fn saved_positions_place_screens_in_two_dimensions() {
        let (mut heads, mut cfg) = t_shape();
        // ARRANGE, ALIGN and ORDER do not matter when every screen has a POSITION.
        cfg.arrange = Arrange::Column;
        cfg.order = vec!["DP-3".into()];
        desire(&cfg, &mut heads, None);
        assert_eq!(spots(&heads), [(0, 1080), (1920, 1080), (3840, 1080), (1920, 0)]);
        // At twice the scale the middle screen is half as large: the others stay against it.
        cfg.scales = vec![("DP-2".into(), 2.0)];
        desire(&cfg, &mut heads, None);
        assert_eq!(heads[1].scaled, (960, 540));
        assert_eq!(spots(&heads), [(0, 1080), (1920, 1080), (2880, 1080), (1920, 0)], "top edges stay lined up");
        // Without the middle screen the gap closes; a new screen joins the row on the right.
        cfg.scales.clear();
        heads[1].cur.enabled = false;
        cfg.disabled = vec![("DP-2".into(), Vec::new())];
        desire(&cfg, &mut heads, None);
        assert_eq!((spots(&heads)[0], spots(&heads)[2], spots(&heads)[3]), ((0, 1080), (1920, 1080), (1920, 0)), "{:?}", spots(&heads));
        cfg.order.clear();
        desire(&cfg, &mut heads, None);
        assert_eq!((spots(&heads)[0], spots(&heads)[2], spots(&heads)[3]), ((0, 1080), (1920, 1080), (1920, 0)), "ORDER does not matter");
        let (mut heads, mut cfg) = t_shape();
        cfg.positions.remove(2);
        desire(&cfg, &mut heads, None);
        assert_eq!(spots(&heads), [(0, 1080), (1920, 1080), (3840, 0), (1920, 0)]);
        // A screen with no POSITION joins the row on the right.
        let (mut heads, cfg) = t_shape();
        heads[3].name = "HDMI-A-2".into();
        heads[3].description = "Maker Screen HDMI-A-2".into();
        desire(&cfg, &mut heads, None);
        assert_eq!(spots(&heads), [(0, 0), (1920, 0), (3840, 0), (5760, 0)]);
    }

    #[test]
    fn settle_keeps_sides_and_lining_up_without_overlaps() {
        // Saved as touching; now the left screen is larger: nothing overlaps.
        let saved = [(0, 0, 1920, 1080), (1920, 0, 1920, 1080), (960, 1080, 1920, 1080)];
        assert_eq!(settle(&saved, &[(2560, 1440), (1920, 1080), (1920, 1080)], 64), [(0, 0), (2560, 0), (1280, 1440)]);
        // Gaps close, small misalignments line up, bottoms and middles stay lined up.
        let saved = [(0, 0, 1920, 1080), (2500, 30, 1920, 1080), (1000, 1200, 1280, 720)];
        assert_eq!(settle(&saved, &[(1920, 1080), (1920, 1080), (1280, 720)], 64), [(0, 0), (1920, 0), (1000, 1080)]);
        let saved = [(0, 0, 1920, 1080), (1920, 360, 1280, 720)];
        assert_eq!(settle(&saved, &[(1920, 1080), (1280, 720)], 64), [(0, 0), (1920, 360)]);
        let saved = [(0, 0, 1920, 1080), (1920, 180, 1280, 720)];
        assert_eq!(settle(&saved, &[(1920, 1080), (640, 360)], 64), [(0, 0), (1920, 360)]);
        // An overlapping screen is moved out to the side it lies on most.
        let saved = [(0, 0, 1920, 1080), (1800, 100, 1920, 1080)];
        assert_eq!(settle(&saved, &[(1920, 1080), (1920, 1080)], 64), [(0, 0), (1920, 100)]);
        assert!(settle(&[], &[], 64).is_empty());
    }

    #[test]
    fn only_rows_and_columns_together_are_two_dimensional() {
        let row = [(0, 0, 100, 50), (100, 0, 100, 50), (200, 10, 100, 50)];
        let column = [(0, 0, 100, 50), (0, 50, 100, 50), (20, 100, 100, 50)];
        let t = [(0, 50, 100, 50), (100, 50, 100, 50), (200, 50, 100, 50), (100, 0, 100, 50)];
        let diagonal = [(0, 0, 100, 50), (100, 50, 100, 50)];
        assert!(!two_dimensional(&row, 5) && !two_dimensional(&column, 5) && !two_dimensional(&diagonal, 5));
        assert!(two_dimensional(&t, 5));
        // A screen above the middle one that just turned (and overlaps it) still counts as above it.
        let turned = [(0, 50, 100, 50), (100, 50, 100, 50), (200, 50, 100, 50), (100, 0, 50, 90)];
        assert!(two_dimensional(&turned, 5));
    }

    #[test]
    fn a_column_stacks_monitors() {
        let mut heads = pair();
        let cfg = Cfg { arrange: Arrange::Column, align: Align::Right, scales: vec![("DP-2".into(), 2.0)], order: vec!["HDMI".into()], ..Default::default() };
        desire(&cfg, &mut heads, None);
        assert_eq!((heads[0].des.x, heads[0].des.y), (0, 0));
        assert_eq!((heads[1].des.x, heads[1].des.y), (1920, 2160));
    }

    #[test]
    fn rotation_swaps_the_scaled_size() {
        let mut heads = pair();
        let cfg = Cfg { transforms: vec![("HDMI".into(), 1)], order: vec!["HDMI".into(), "DP-2".into()], ..Default::default() };
        desire(&cfg, &mut heads, None);
        assert_eq!(heads[0].scaled, (2160, 3840));
        assert_eq!(heads[0].des.transform, 1);
        assert_eq!(heads[1].des.x, 2160);
    }

    #[test]
    fn scale_rounds_to_the_configured_step() {
        let cfg = Cfg::default();
        assert_eq!(fixed_scale(&cfg, 1.3), 320, "1.25 is the nearest eighth");
        assert_eq!(fixed_scale(&Cfg { round: Round::Up, ..Default::default() }, 1.3), 352, "1.375");
        assert_eq!(fixed_scale(&Cfg { round: Round::Down, ..Default::default() }, 1.3), 320);
        assert_eq!(fixed_scale(&Cfg { round_base: 2, ..Default::default() }, 1.3), 384, "1.5 at half steps");
    }

    #[test]
    fn auto_scale_follows_dpi_within_its_limits() {
        // 3840 wide on 600 mm and 2160 on 340 mm: about 162 dpi on a 27 inch screen.
        let heads = pair();
        let mut cfg = Cfg { auto_scale: true, ..Default::default() };
        let mode = heads[0].modes[1];
        assert_eq!(auto_scale(&cfg, &heads[0], &mode), 384, "162 / 110 rounds to 1.5");
        cfg.auto_max = 1.25;
        assert_eq!(auto_scale(&cfg, &heads[0], &mode), 320);
        cfg.auto_max = -1.0;
        cfg.auto_min = 2.0;
        assert_eq!(auto_scale(&cfg, &heads[0], &mode), 512);
        let mut unknown = heads[0].clone();
        unknown.width_mm = 0;
        assert_eq!(auto_scale(&cfg, &unknown, &mode), 256, "no physical size means scale 1");
    }

    #[test]
    fn auto_scale_suits_the_size_of_the_screen() {
        let cfg = Cfg { auto_scale: true, ..Default::default() };
        let scale = |width, height, width_mm, height_mm| {
            let mut screen = pair()[0].clone();
            (screen.width_mm, screen.height_mm) = (width_mm, height_mm);
            auto_scale(&cfg, &screen, &mode(1, width, height, 60000))
        };
        assert_eq!(scale(2880, 1920, 280, 190), 480, "a 13 inch laptop that way-displays' formula put at 2.75 is 1.875");
        assert_eq!(scale(1920, 1080, 344, 194), 256, "15.6 inch 1080p");
        assert_eq!(scale(1920, 1080, 531, 299), 256, "24 inch 1080p never goes below 1");
        assert_eq!(scale(5120, 2880, 600, 340), 512, "27 inch 5K");
        assert_eq!(scale(7680, 4320, 300, 170), 640, "stays within the Displays slider");
    }

    #[test]
    fn a_chosen_auto_scale_dpi_is_used_for_every_screen() {
        let cfg = Cfg { auto_scale: true, dpi: 120, auto_max: 3.0, ..Default::default() };
        let mut laptop = pair()[0].clone();
        (laptop.width_mm, laptop.height_mm) = (280, 190);
        assert_eq!(auto_scale(&cfg, &laptop, &mode(1, 2880, 1920, 60000)), 544, "259 / 120 rounds to 2.125");
    }

    #[test]
    fn a_saved_mode_wins_then_the_best_one() {
        let heads = pair();
        let mut cfg = Cfg::default();
        assert_eq!(find_mode(&cfg, &heads[1], &[]), Some(20), "best");
        cfg.modes = vec![("DP-2".into(), ModeChoice::Size { width: 3840, height: 2160, mhz: Some(60000) })];
        assert_eq!(find_mode(&cfg, &heads[1], &[]), Some(21), "exact refresh");
        cfg.modes = vec![("DP-2".into(), ModeChoice::Size { width: 3840, height: 2160, mhz: Some(239_900) })];
        assert_eq!(find_mode(&cfg, &heads[1], &[]), Some(20), "same rounded refresh");
        cfg.modes = vec![("DP-2".into(), ModeChoice::Size { width: 3840, height: 2160, mhz: None })];
        assert_eq!(find_mode(&cfg, &heads[1], &[]), Some(20), "highest refresh at that size");
        cfg.modes = vec![("DP-2".into(), ModeChoice::Size { width: 1, height: 1, mhz: None })];
        assert_eq!(find_mode(&cfg, &heads[1], &[]), Some(20), "a missing mode falls back to the best one");
        cfg.modes = vec![("HDMI".into(), ModeChoice::Max)];
        assert_eq!(find_mode(&cfg, &heads[0], &[]), Some(11));
        let mut none = heads[0].clone();
        none.preferred = None;
        assert_eq!(find_mode(&Cfg::default(), &none, &[]), Some(11), "largest without a preferred mode");
        none.modes.clear();
        assert_eq!(find_mode(&Cfg::default(), &none, &[]), None);
    }

    #[test]
    fn without_a_saved_mode_the_preferred_size_at_its_highest_refresh_is_used() {
        // A 240 Hz monitor that calls 60 Hz its preferred mode.
        let monitor = head(1, "DP-1", "Monitor", vec![mode(10, 2560, 1440, 59951), mode(11, 2560, 1440, 143912), mode(12, 2560, 1440, 239970),
                                                      mode(13, 1920, 1080, 280000)], 10);
        assert_eq!(find_mode(&Cfg::default(), &monitor, &[]), Some(12));
        // A TV whose cinema 4096x2160 runs at 24 Hz only: its 3840x2160 at 120 Hz is used.
        let tv = head(2, "HDMI-A-1", "TV", vec![mode(20, 3840, 2160, 60000), mode(21, 3840, 2160, 120000), mode(22, 4096, 2160, 24000),
                                                mode(23, 1920, 1080, 120000)], 20);
        assert_eq!(find_mode(&Cfg::default(), &tv, &[]), Some(21));
        // A 1440p monitor that also accepts 4K, as fast as its own size, keeps its own (issue #87).
        let scaler = head(3, "DP-2", "Monitor", vec![mode(30, 2560, 1440, 60000), mode(31, 3840, 2160, 60000), mode(32, 2560, 1440, 164_900)], 30);
        assert_eq!(find_mode(&Cfg::default(), &scaler, &[]), Some(32));
        // The preferred mode is missing: the largest one.
        let mut odd = head(4, "DP-3", "Monitor", vec![mode(40, 1280, 720, 30000), mode(41, 1920, 1080, 30000)], 99);
        assert_eq!(find_mode(&Cfg::default(), &odd, &[]), Some(41));
        odd.preferred = Some(40);
        assert_eq!(find_mode(&Cfg::default(), &odd, &[]), Some(40));
    }

    #[test]
    fn a_saved_mode_is_kept_even_when_it_is_not_the_best() {
        let heads = pair();
        let cfg = Cfg { modes: vec![("DP-2".into(), ModeChoice::Size { width: 3840, height: 2160, mhz: Some(60000) })], ..Cfg::default() };
        assert_eq!(find_mode(&cfg, &heads[1], &[]), Some(21));
    }

    #[test]
    fn saving_the_lid_rule_back_leaves_the_panel_on() {
        let cfg = Cfg::default();
        let mut heads = vec![head(3, "eDP-1", "Internal panel", vec![mode(30, 1920, 1200, 60000)], 30)];
        desire(&cfg, &mut heads, Some(false));
        heads[0].cur = heads[0].des;
        assert!(heads[0].cur.enabled);
        let mut requested = cfg.disabled.clone();
        apply_disabled_overrides(&cfg, &mut heads, "CFG_SET", &mut requested);
        assert_eq!(heads[0].override_enabled, None, "the rule itself is not a request to turn the panel off");
        assert_eq!(requested, cfg.disabled, "the rule stays in the request");
        desire(&cfg, &mut heads, Some(false));
        assert!(heads[0].des.enabled);
    }

    #[test]
    fn turning_off_a_panel_under_the_lid_rule_is_saved() {
        // Issue #33: Displays turned the panel off only in the daemon's memory.
        let cfg = Cfg::default();
        let laptop = || {
            vec![
                head(3, "eDP-1", "Internal panel", vec![mode(30, 1920, 1200, 60000)], 30),
                head(4, "HDMI-A-1", "Ultrawide", vec![mode(40, 3440, 1440, 60000)], 40),
            ]
        };
        let mut heads = laptop();
        desire(&cfg, &mut heads, Some(false));
        heads[0].cur = heads[0].des;
        let mut requested = vec![("Internal panel".to_owned(), Vec::new())];
        apply_disabled_overrides(&cfg, &mut heads, "CFG_SET", &mut requested);
        assert_eq!(heads[0].override_enabled, None, "not a manual choice");
        assert_eq!(requested, vec![("Internal panel".to_owned(), Vec::new())], "the entry stays in the request");
        let mut from = Partial::default();
        from.disabled = requested;
        let saved = cfg.merged_set(&from);
        assert!(saved.disabled.iter().any(|(name, conditions)| name == LAPTOP_PANEL && !conditions.is_empty()), "the lid rule stays");
        desire(&saved, &mut heads, Some(false));
        assert!(!heads[0].des.enabled, "off with the lid open");
        let text = saved.file_text();
        assert!(text.contains("Internal panel"), "written to cfg.yaml: {text}");
        let reread = Cfg::load(&text).unwrap();
        let mut fresh = laptop();
        desire(&reread, &mut fresh, Some(false));
        assert!(!fresh[0].des.enabled, "still off after a restart");

        // Turning it back on removes the entry, and the lid rule decides again.
        heads[0].cur = heads[0].des;
        let mut requested = vec![("Internal panel".to_owned(), Vec::new())];
        apply_disabled_overrides(&saved, &mut heads, "CFG_DEL", &mut requested);
        assert_eq!((heads[0].override_enabled, requested.len()), (None, 1), "naming a saved entry is about the entry");
        let mut from = Partial::default();
        from.disabled = requested;
        let back = saved.merged_del(&from);
        assert_eq!(back.disabled, cfg.disabled);
        desire(&back, &mut heads, Some(false));
        assert!(heads[0].des.enabled);
    }

    #[test]
    fn turning_off_a_manually_enabled_panel_takes_the_choice_back() {
        // Lid closed with another display: the rule turns the panel off; Displays
        // turned it on by hand, and its revert asks for it off again.
        let cfg = Cfg::default();
        let mut heads = pair();
        heads.push(head(3, "eDP-1", "Internal panel", vec![mode(30, 1920, 1200, 60000)], 30));
        desire(&cfg, &mut heads, Some(true));
        heads[2].cur = heads[2].des;
        assert!(!heads[2].cur.enabled);
        let mut requested = vec![("Internal panel".to_owned(), Vec::new())];
        apply_disabled_overrides(&cfg, &mut heads, "CFG_DEL", &mut requested);
        assert_eq!((heads[2].override_enabled, requested.len()), (Some(true), 0), "a manual choice");
        desire(&cfg, &mut heads, Some(true));
        heads[2].cur = heads[2].des;
        assert!(heads[2].cur.enabled);
        let mut requested = vec![("Internal panel".to_owned(), Vec::new())];
        apply_disabled_overrides(&cfg, &mut heads, "CFG_SET", &mut requested);
        assert_eq!(heads[2].override_enabled, None);
        assert!(requested.is_empty(), "taking a manual choice back is not saved");
        desire(&cfg, &mut heads, Some(true));
        assert!(!heads[2].des.enabled);
        desire(&cfg, &mut heads, Some(false));
        assert!(heads[2].des.enabled, "the lid rule still decides");
    }

    #[test]
    fn disabled_rules_and_the_lid() {
        let mut heads = pair();
        heads.push(head(3, "eDP-1", "Internal panel", vec![mode(30, 1920, 1200, 60000)], 30));
        let cfg = Cfg::default();
        desire(&cfg, &mut heads, Some(true));
        assert!(!heads[2].des.enabled, "closed lid with other displays");
        desire(&cfg, &mut heads, Some(false));
        assert!(heads[2].des.enabled);
        let mut alone = vec![heads[2].clone()];
        desire(&cfg, &mut alone, Some(true));
        assert!(alone[0].des.enabled, "the only display stays on with the lid closed");
        let plain = Cfg { disabled: vec![("DP-2".into(), vec![])], ..Default::default() };
        desire(&plain, &mut heads, None);
        assert!(!heads[1].des.enabled);
        assert_eq!(heads[0].des.x, 0, "a disabled monitor takes no space");
        let conditional = Cfg { disabled: vec![("DP-2".into(), vec![Condition { plugged: vec!["HDMI".into()], ..Default::default() }])], ..Default::default() };
        desire(&conditional, &mut heads, None);
        assert!(!heads[1].des.enabled);
        heads[1].override_enabled = Some(true);
        desire(&conditional, &mut heads, None);
        assert!(heads[1].des.enabled, "a manual choice beats the condition");
    }

    #[test]
    fn vrr_mode_comes_from_the_three_lists_and_off_wins() {
        let heads = pair();
        let mut cfg = Cfg::default();
        assert_eq!((vrr_mode(&cfg, &heads[0], &heads), vrr_mode(&cfg, &heads[1], &heads)), (VrrMode::Off, VrrMode::Off), "in no list is off");
        cfg.vrr_auto = vec!["HDMI-A-1".into(), "!^DP-".into()];
        assert_eq!((vrr_mode(&cfg, &heads[0], &heads), vrr_mode(&cfg, &heads[1], &heads)), (VrrMode::Auto, VrrMode::Auto), "in VRR_AUTO");
        cfg.vrr_off = vec!["UGU UGREEN-UHD 0x01000E00 (HDMI-A-1)".into()];
        cfg.vrr_always = vec!["!^DP-".into()];
        assert_eq!((vrr_mode(&cfg, &heads[0], &heads), vrr_mode(&cfg, &heads[1], &heads)), (VrrMode::Off, VrrMode::Always), "by description and regex");
        cfg.vrr_always.push("HDMI-A-1".into());
        assert_eq!(vrr_mode(&cfg, &heads[0], &heads), VrrMode::Off, "in every list is Off");
        let modes = vrr_modes(&cfg, &heads);
        assert_eq!(modes.into_iter().collect::<Vec<_>>(), [("DP-2".to_owned(), VrrMode::Always), ("HDMI-A-1".to_owned(), VrrMode::Off)]);
        let mut unnamed = heads.clone();
        unnamed[0].name.clear();
        assert_eq!(vrr_modes(&cfg, &unnamed).len(), 1, "a head without a name yet is left out");
    }

    #[test]
    fn the_daemon_never_asks_for_adaptive_sync() {
        let mut heads = pair();
        heads[0].cur.vrr = true;
        let cfg = Cfg { vrr_off: vec!["HDMI".into()], vrr_always: vec!["DP-2".into()], ..Default::default() };
        desire(&cfg, &mut heads, None);
        assert!(heads[0].des.vrr && !heads[1].des.vrr, "the desired state keeps what the compositor has");
        for head in &mut heads {
            head.cur = State { vrr: head.cur.vrr, ..head.des };
        }
        heads[1].cur.vrr = true;
        desire(&cfg, &mut heads, None);
        assert_eq!(plan(&heads), Plan::Nothing, "a screen tessel-wc switched is no change to make");
    }

    #[test]
    fn each_enabled_head_is_tested_once_per_mode() {
        let mut heads = pair();
        assert_eq!(vrr_probe_candidate(&heads), Some(0));
        heads[0].vrr_probed = heads[0].cur.mode;
        assert_eq!(vrr_probe_candidate(&heads), Some(1));
        heads[1].vrr_probed = heads[1].cur.mode;
        assert_eq!(vrr_probe_candidate(&heads), None);
        heads[1].cur.mode = Some(21);
        assert_eq!(vrr_probe_candidate(&heads), Some(1), "a new mode is tested again");
        heads[1].cur.enabled = false;
        assert_eq!(vrr_probe_candidate(&heads), None, "a disabled head is not tested");
        heads[1].cur.enabled = true;
        heads[1].cur.mode = None;
        assert_eq!(vrr_probe_candidate(&heads), None, "nor one without a current mode");
    }

    #[test]
    fn modes_change_one_at_a_time_before_the_rest() {
        let mut heads = pair();
        let cfg = Cfg { modes: vec![("DP-2".into(), ModeChoice::Size { width: 3840, height: 2160, mhz: Some(60000) })], scales: vec![("HDMI".into(), 2.0)], ..Default::default() };
        desire(&cfg, &mut heads, None);
        assert_eq!(plan(&heads), Plan::Mode(1));
        heads[1].cur.mode = heads[1].des.mode;
        match plan(&heads) {
            Plan::All(indices) => assert!(indices.contains(&0)),
            other => panic!("{other:?}"),
        }
        for head in &mut heads { head.cur = head.des; }
        assert_eq!(plan(&heads), Plan::Nothing);
        heads[0].reapply = true;
        assert_eq!(plan(&heads), Plan::Reapply(0));
    }

    // ------------------------------------------- the same monitor on another connector

    /// The configuration of GitHub issue #9: one monitor pair seen on two sets of connectors.
    const MOVED_FILE: &str = "ORDER:
- UGD Artist 12     0x20210910 (HDMI-A-2)
- Micro-Star Int'l Co., Ltd. MAG 274Q X24 0x01010101 (DP-2)
MODE:
  UGD Artist 12     0x20210910 (HDMI-A-3): {WIDTH: 1920, HEIGHT: 1080, HZ: 60.003}
  Micro-Star Int'l Co., Ltd. MAG 274Q X24 0x01010101 (DP-4): {WIDTH: 2560, HEIGHT: 1440, HZ: 239.97}
  UGD Artist 12     0x20210910 (HDMI-A-2): {WIDTH: 1920, HEIGHT: 1080, HZ: 60.003}
  Micro-Star Int'l Co., Ltd. MAG 274Q X24 0x01010101 (DP-2): {WIDTH: 2560, HEIGHT: 1440, HZ: 239.97}
VRR_OFF:
- Micro-Star Int'l Co., Ltd. MAG 274Q X24 0x01010101 (DP-2)
";
    const MSI: &str = "Micro-Star Int'l Co., Ltd. MAG 274Q X24 0x01010101";
    const UGD: &str = "UGD Artist 12     0x20210910";

    fn monitor(id: u32, make: &str, model: &str, serial: &str, connector: &str) -> Head {
        let identity = [make, model, serial].join(" ");
        let modes = vec![mode(id * 10, 2560, 1440, 143_999), mode(id * 10 + 1, 2560, 1440, 239_970), mode(id * 10 + 2, 1920, 1080, 60_003)];
        Head { make: make.into(), model: model.into(), serial: serial.into(), ..head(id, connector, &format!("{identity} ({connector})"), modes, id * 10) }
    }

    fn msi(connector: &str) -> Head { monitor(1, "Micro-Star Int'l Co., Ltd.", "MAG 274Q X24", "0x01010101", connector) }
    fn ugd(connector: &str) -> Head { monitor(2, "UGD", "Artist 12    ", "0x20210910", connector) }
    fn moved_cfg() -> Cfg { Cfg::load(MOVED_FILE).unwrap() }
    fn at(msi_connector: &str, ugd_connector: &str) -> Vec<Head> { vec![msi(msi_connector), ugd(ugd_connector)] }
    /// The issue's two sets of connectors and one neither was saved under.
    const BOOTS: [(&str, &str); 3] = [("DP-2", "HDMI-A-2"), ("DP-4", "HDMI-A-3"), ("DP-7", "HDMI-A-7")];

    #[test]
    fn connector_names_are_recognised() {
        for name in ["DP-2", "HDMI-A-1", "eDP-1", "DVI-D-1", "USB-C-1", "Virtual-1", "HEADLESS-1", "DP-12", "X11-1", "WL-1", "Unknown-3"] {
            assert!(is_connector_name(name), "{name}");
        }
        for name in ["", "DP", "DP-", "-1", "DP-2a", "DP 2", "2DP-1", "DP--2", "A-B-C-D-1", "DP-123456", "(null)", "0x01010101", "DP-2 via HDMI"] {
            assert!(!is_connector_name(name), "{name}");
        }
        assert_eq!(split_description(&format!("{MSI} (DP-2)")), Some((MSI, "DP-2")));
        assert_eq!(split_description("Foo (rev 2) (HDMI-A-1)"), Some(("Foo (rev 2)", "HDMI-A-1")), "the last parentheses");
        assert_eq!(split_description("(null) (null) (DP-2)"), Some(("(null) (null)", "DP-2")));
        for text in ["Headless output 1", "Foo (DP-2 via HDMI)", " (DP-2)", "(DP-2)", "Foo (DP-2) ", "Foo DP-2", "DP-2"] {
            assert_eq!(split_description(text), None, "{text}");
        }
    }

    #[test]
    fn only_a_monitor_with_a_make_or_model_has_an_identity() {
        assert_eq!(head_identity(&msi("DP-2")), Some(MSI));
        assert_eq!(head_identity(&ugd("HDMI-A-2")), Some(UGD), "spaces kept as they are");
        let mut no_edid = head(3, "DP-2", "(null) (null) (DP-2)", vec![], 0);
        assert_eq!(head_identity(&no_edid), None, "no EDID: wlroots prints (null) and sends no make or model");
        (no_edid.make, no_edid.model, no_edid.description) = ("Unknown".into(), "Unknown".into(), "Unknown Unknown (DP-2)".into());
        assert_eq!(head_identity(&no_edid), None);
        no_edid.model = "Panel".into();
        assert_eq!(head_identity(&no_edid), Some("Unknown Unknown"), "a model alone is enough");
        let mut other_name = msi("DP-2");
        other_name.name = "DP-3".into();
        assert_eq!(head_identity(&other_name), None, "the description must end with the head's own connector");
        let mut headless = msi("HEADLESS-1");
        headless.description = "Headless output 1".into();
        assert_eq!(head_identity(&headless), None);
        let no_identity = head(4, "DP-7", "(null) (null) (DP-7)", vec![], 0);
        assert!(!matches_moved(&no_identity, &[no_identity.clone()], "(null) (null) (DP-2)"), "monitors without EDID never follow");
    }

    #[test]
    fn the_same_monitor_on_another_connector_matches() {
        let heads = at("DP-7", "HDMI-A-7");
        assert!(matches_moved(&heads[0], &heads, &format!("{MSI} (DP-2)")));
        assert!(matches_moved(&heads[1], &heads, &format!("{UGD} (HDMI-A-3)")), "double spaces included");
        assert!(!matches_moved(&heads[1], &heads, "UGD Artist 12 0x20210910 (HDMI-A-3)"), "the identity is compared byte for byte");
        assert!(!matches_moved(&heads[0], &heads, &format!("{} (DP-2)", MSI.to_lowercase())), "and with case");
        assert!(!matches_moved(&heads[0], &heads, &format!("{MSI} (DP-7)")), "its own connector is an exact match, not a move");
        assert!(!matches_moved(&heads[0], &heads, &format!("{MSI} 2 (DP-2)")), "another serial is another monitor");
        assert!(!matches_moved(&heads[0], &heads, &format!("{MSI} (not a connector)")));
        assert!(!matches_moved(&heads[0], &heads, &format!("!{MSI} (DP-2)")), "a regular expression is not a description");
        for name in ["DP-2", "!^DP-2$", "MAG 274Q X24 0x01010101 (DP-2)", "(DP-2)"] {
            assert!(!matches_moved(&heads[0], &heads, name) && !matches(&heads[0], name), "{name}: short names, regexes and parts stay as they were");
        }
        assert!(matches(&heads[0], "mag 274q") && matches(&heads[0], "!^DP-7$") && matches(&heads[0], "DP-7"));
    }

    #[test]
    fn identical_monitors_never_follow_a_connector() {
        let twin = |id, connector: &str| monitor(id, "Dell Inc.", "U2720Q", "", connector);
        let saved = "Dell Inc. U2720Q  (DP-2)";
        let heads = vec![twin(1, "DP-1"), twin(2, "DP-3")];
        assert_eq!(heads[0].description, "Dell Inc. U2720Q  (DP-1)");
        assert!(!matches_moved(&heads[0], &heads, saved) && !matches_moved(&heads[1], &heads, saved), "two connected: neither");
        assert!(matches_moved(&heads[0], &heads[..1], saved), "one connected: it follows");
        let heads = vec![twin(1, "DP-1"), twin(2, "DP-2")];
        assert!(!matches_moved(&heads[0], &heads, saved), "the entry's own connector is connected with that description");
        assert!(matches(&heads[1], saved));
        let cfg = Cfg { scales: vec![(saved.into(), 2.0)], ..Default::default() };
        let mut heads = heads;
        desire(&cfg, &mut heads, None);
        assert_eq!((heads[0].des.scale, heads[1].des.scale), (256, 512), "today's behaviour for twins");
        // Another monitor on the entry's connector does not stop the move.
        let heads = vec![msi("DP-7"), monitor(3, "Other", "Screen", "", "DP-2")];
        assert!(matches_moved(&heads[0], &heads, &format!("{MSI} (DP-2)")));
    }

    #[test]
    fn an_entry_matching_otherwise_wins_over_a_moved_one() {
        let heads = at("DP-2", "HDMI-A-2");
        let (moved, exact) = (format!("{MSI} (DP-4)"), format!("{MSI} (DP-2)"));
        for scales in [vec![(moved.clone(), 2.0), (exact.clone(), 1.5)], vec![(exact.clone(), 1.5), (moved.clone(), 2.0)]] {
            assert_eq!(entry_for(&heads[0], &heads, &scales).map(|e| e.1), Some(1.5), "{scales:?}");
        }
        for name in ["DP-2", "274Q", "!^DP"] {
            let scales = vec![(moved.clone(), 2.0), (name.to_owned(), 1.25)];
            assert_eq!(entry_for(&heads[0], &heads, &scales).map(|e| e.1), Some(1.25), "{name}");
        }
        // Several moved entries: the last one in the file.
        let heads = at("DP-7", "HDMI-A-7");
        let scales = vec![(moved.clone(), 2.0), (exact.clone(), 1.5)];
        assert_eq!(entry_for(&heads[0], &heads, &scales).map(|e| e.1), Some(1.5));
        let scales = vec![(exact, 1.5), (moved, 2.0)];
        assert_eq!(entry_for(&heads[0], &heads, &scales).map(|e| e.1), Some(2.0));
        assert_eq!(entry_for(&heads[1], &heads, &scales), None, "another monitor's entries");
    }

    #[test]
    fn the_issue_file_keeps_the_mode_on_every_connector() {
        let cfg = moved_cfg();
        for (dp, hdmi) in BOOTS {
            let heads = at(dp, hdmi);
            assert_eq!(find_mode(&cfg, &heads[0], &heads), Some(11), "{dp}: 239.97 Hz, not the preferred 144 Hz");
            assert_eq!(find_mode(&cfg, &heads[1], &heads), Some(22), "{hdmi}: 1080p");
            assert_eq!(find_mode(&Cfg::default(), &heads[0], &heads), Some(11), "unsaved: the best mode, not the preferred");
        }
        let mut cfg = cfg;
        cfg.modes[3].1 = ModeChoice::Size { width: 2560, height: 1440, mhz: Some(143_999) };
        let heads = at("DP-2", "HDMI-A-2");
        assert_eq!(find_mode(&cfg, &heads[0], &heads), Some(10), "on DP-2 the DP-2 entry is used");
        let heads = at("DP-4", "HDMI-A-3");
        assert_eq!(find_mode(&cfg, &heads[0], &heads), Some(11), "on DP-4 the DP-4 entry");
        let heads = at("DP-7", "HDMI-A-7");
        assert_eq!(find_mode(&cfg, &heads[0], &heads), Some(10), "elsewhere the last of the monitor's entries");
    }

    #[test]
    fn the_issue_file_keeps_adaptive_sync_off_and_labwc_gets_the_new_connector() {
        let cfg = moved_cfg();
        for (dp, hdmi) in BOOTS {
            let heads = at(dp, hdmi);
            assert_eq!((vrr_mode(&cfg, &heads[0], &heads), vrr_mode(&cfg, &heads[1], &heads)), (VrrMode::Off, VrrMode::Off), "{dp}");
            let modes: Vec<_> = vrr_modes(&cfg, &heads).into_iter().collect();
            assert_eq!(modes, [(dp.to_owned(), VrrMode::Off), (hdmi.to_owned(), VrrMode::Off)], "the adaptive sync block names {dp}");
        }
        let mut cfg = cfg;
        cfg.vrr_auto = vec![format!("{MSI} (DP-4)")];
        let mode = |cfg: &Cfg, dp| { let heads = at(dp, "HDMI-A-2"); vrr_mode(cfg, &heads[0], &heads) };
        assert_eq!((mode(&cfg, "DP-4"), mode(&cfg, "DP-7")), (VrrMode::Auto, VrrMode::Off),
                   "a VRR_AUTO entry for the connector wins over a moved VRR_OFF one; between moved ones Off wins");
        cfg.vrr_auto.clear();
        cfg.vrr_always = vec![format!("{MSI} (DP-4)")];
        let mode = |cfg: &Cfg, dp| { let heads = at(dp, "HDMI-A-2"); vrr_mode(cfg, &heads[0], &heads) };
        assert_eq!((mode(&cfg, "DP-2"), mode(&cfg, "DP-4"), mode(&cfg, "DP-7")), (VrrMode::Off, VrrMode::Always, VrrMode::Off),
                   "an entry for the connector wins over a moved one in the other list; between moved ones Off wins");
        cfg.vrr_off.clear();
        assert_eq!((mode(&cfg, "DP-2"), mode(&cfg, "DP-7")), (VrrMode::Always, VrrMode::Always));
        cfg.vrr_off = vec!["HDMI".into()];
        assert_eq!(mode(&cfg, "DP-7"), VrrMode::Always, "an entry for another monitor changes nothing");
    }

    #[test]
    fn the_issue_file_keeps_the_order_on_every_connector() {
        let cfg = moved_cfg();
        for (dp, hdmi) in BOOTS {
            let heads = at(dp, hdmi);
            assert_eq!(ordered(&cfg, &heads), [1, 0], "{dp}: the tablet first");
            assert_eq!(ordered(&Cfg::default(), &heads), [0, 1]);
        }
        let heads = at("DP-7", "HDMI-A-7");
        let cfg = Cfg { order: vec![format!("{UGD} (HDMI-A-2)"), "DP-7".into()], ..Default::default() };
        assert_eq!(ordered(&cfg, &heads), [1, 0]);
        let cfg = Cfg { order: vec![format!("{MSI} (DP-2)"), "HDMI-A-7".into(), format!("{MSI} (DP-4)")], ..Default::default() };
        assert_eq!(ordered(&cfg, &heads), [0, 1]);
        let cfg = Cfg { order: vec![format!("{UGD} (HDMI-A-2)"), "MAG 274Q".into()], ..Default::default() };
        let heads = at("DP-7", "HDMI-A-7");
        assert_eq!(ordered(&cfg, &heads), [1, 0]);
        let cfg = Cfg { order: vec![format!("{MSI} (DP-2)"), "Artist".into()], ..Default::default() };
        assert_eq!(ordered(&cfg, &heads), [0, 1], "a partial name and a moved entry each place their own monitor");
    }

    #[test]
    fn scale_rotation_and_position_follow_the_monitor() {
        let mut cfg = moved_cfg();
        cfg.scales = vec![(format!("{MSI} (DP-4)"), 1.25), (format!("{MSI} (DP-2)"), 1.5)];
        cfg.transforms = vec![(format!("{UGD} (HDMI-A-3)"), 1), (format!("{UGD} (HDMI-A-2)"), 3)];
        let expect = [("DP-2", "HDMI-A-2", 384, 3), ("DP-4", "HDMI-A-3", 320, 1), ("DP-7", "HDMI-A-7", 384, 3)];
        for (dp, hdmi, scale, transform) in expect {
            let mut heads = at(dp, hdmi);
            desire(&cfg, &mut heads, None);
            assert_eq!((heads[0].des.scale, heads[1].des.transform), (scale, transform), "{dp}");
            assert_eq!((heads[1].des.x, heads[0].des.x), (0, 1080), "{dp}: the turned tablet sits left of the monitor");
            assert_eq!(heads[0].des.mode, Some(11));
        }
    }

    #[test]
    fn disabled_and_its_conditions_follow_the_monitor() {
        let off = |name: String| Cfg { disabled: vec![(name, vec![])], ..Default::default() };
        let cfg = off(format!("{UGD} (HDMI-A-3)"));
        for (dp, hdmi) in BOOTS {
            let heads = at(dp, hdmi);
            assert!(disabled_applies(&cfg, &heads[1], &heads, None) && !disabled_applies(&cfg, &heads[0], &heads, None), "{hdmi}");
        }
        // The connector's own conditional entry wins; its condition does not hold.
        let mut cfg = cfg;
        cfg.disabled.push((format!("{UGD} (HDMI-A-2)"), vec![Condition { unplugged: vec![format!("{MSI} (DP-2)")], ..Default::default() }]));
        let heads = at("DP-2", "HDMI-A-2");
        assert!(!disabled_applies(&cfg, &heads[1], &heads, None), "the HDMI-A-2 entry, MSI plugged");
        let heads = at("DP-4", "HDMI-A-3");
        assert!(disabled_applies(&cfg, &heads[1], &heads, None), "the HDMI-A-3 entry");
        let heads = at("DP-7", "HDMI-A-7");
        assert!(!disabled_applies(&cfg, &heads[1], &heads, None), "the last entry; the MSI on DP-7 counts as plugged");
        assert!(disabled_applies(&cfg, &heads[1], &heads[1..], None), "and unplugged when it is not connected");
        let cfg = Cfg { disabled: vec![("HDMI-A-7".into(), vec![Condition { plugged: vec![format!("{MSI} (DP-2)")], ..Default::default() }])], ..Default::default() };
        assert!(disabled_applies(&cfg, &heads[1], &heads, None), "PLUGGED names the monitor under its old connector");
        // A manual choice against the moved conditional rule is a manual choice.
        let cfg = Cfg { disabled: vec![(format!("{UGD} (HDMI-A-2)"), vec![Condition { plugged: vec!["DP-7".into()], ..Default::default() }])], ..Default::default() };
        let mut heads = at("DP-7", "HDMI-A-7");
        desire(&cfg, &mut heads, None);
        assert!(!heads[1].des.enabled);
        heads[1].cur = heads[1].des;
        let mut requested = vec![(heads[1].description.clone(), Vec::new())];
        apply_disabled_overrides(&cfg, &mut heads, "CFG_DEL", &mut requested);
        assert_eq!((heads[1].override_enabled, requested.len()), (Some(true), 0));
        let mut requested = cfg.disabled.clone();
        apply_disabled_overrides(&cfg, &mut heads, "CFG_DEL", &mut requested);
        assert_eq!(requested, cfg.disabled, "naming the rule itself is about the rule");
    }
}
