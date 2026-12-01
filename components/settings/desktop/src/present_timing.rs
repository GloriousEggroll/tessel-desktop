//! Displays "Present timing": tessel-wc's `<core><presentTiming>` (fifo-v1 and
//! commit-timing-v1 for Vulkan present timing; default yes). The switch writes
//! a managed block right before rc.xml's closing root element, so it comes
//! after (and wins over) a `<core>` entry of the user's own, then has tessel-wc
//! read rc.xml again; programs started afterwards see the change.
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gs_base::style::{card, setting_row};
use gtk::prelude::*;
use tessel_core::tr;
use tessel_displays::compat::fsx::{self, Replace};
use tessel_displays::labwc::{labwc_config_path, lock_rc, rc_lock_path, reconfigure_labwc, BlockWrite};

use crate::snap_layouts::{closing_tag, open_empty_root};
use crate::util::Runner;

pub const PRESENT_TIMING_BEGIN: &str = "<!-- tessel present timing begin -->";
pub const PRESENT_TIMING_END: &str = "<!-- tessel present timing end -->";

// ------------------------------------------------------------------ rc.xml

/// tessel-wc's `parse_bool`: case-insensitive yes/true/on, no/false/off, and
/// exactly `1`/`0`; anything else is not a boolean.
fn parse_bool(value: &str) -> Option<bool> {
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "yes" | "true" | "on" | "1" => Some(true),
        "no" | "false" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// Index of the `>` ending the tag that starts at `tag[0] == '<'`, outside quotes.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (index, c) in tag.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(index),
            _ => {}
        }
    }
    None
}

/// The effective `<core><presentTiming>` of rc.xml text: tessel-wc applies
/// every `<presentTiming>` directly inside a top-level `<core>` in document
/// order, ignores a value that is not a boolean, and defaults to yes.
pub fn enabled(text: &str) -> bool {
    let mut value = true;
    // Lower-case element names from the root down.
    let mut stack: Vec<String> = Vec::new();
    // Text of an open <presentTiming> (comments are not part of it).
    let mut content: Option<String> = None;
    let mut index = 0;
    while let Some(offset) = text[index..].find('<') {
        let start = index + offset;
        if let Some(content) = content.as_mut() {
            content.push_str(&text[index..start]);
        }
        let rest = &text[start..];
        let skip_to = |end: &str, keep: usize| rest.find(end).map_or(text.len(), |e| start + e + keep);
        if rest.starts_with("<!--") {
            index = skip_to("-->", 3);
        } else if let Some(data) = rest.strip_prefix("<![CDATA[") {
            if let Some(content) = content.as_mut() {
                content.push_str(&data[..data.find("]]>").unwrap_or(data.len())]);
            }
            index = skip_to("]]>", 3);
        } else if rest.starts_with("<?") {
            index = skip_to("?>", 2);
        } else if rest.starts_with("<!") {
            // <!DOCTYPE …>, possibly with an internal subset in brackets.
            let bracket = rest.find('[');
            let close = rest.find('>');
            index = match (bracket, close) {
                (Some(b), Some(c)) if b < c => rest[b..].find(']').and_then(|e| rest[b + e..].find('>').map(|g| start + b + e + g + 1))
                    .unwrap_or(text.len()),
                (_, Some(c)) => start + c + 1,
                _ => text.len(),
            };
        } else {
            let Some(end) = tag_end(rest) else { break };
            index = start + end + 1;
            let inner = &rest[1..end];
            if inner.starts_with('/') {
                if stack.len() == 3 {
                    if let Some(text) = content.take() {
                        value = parse_bool(&text).unwrap_or(value);
                    }
                }
                stack.pop();
            } else {
                let self_closing = inner.trim_end().ends_with('/');
                let name: String = inner.trim_end().trim_end_matches('/')
                    .split(|c: char| c.is_ascii_whitespace()).next().unwrap_or_default().to_ascii_lowercase();
                stack.push(name);
                // An empty <presentTiming/> is not a boolean. Text of elements
                // inside one counts, as tessel-wc reads all of it.
                if stack.len() == 3 && stack[1] == "core" && stack[2] == "presenttiming" && !self_closing {
                    content = Some(String::new());
                }
                if self_closing {
                    stack.pop();
                }
            }
        }
    }
    value
}

/// The managed block saying `on`, indented as a child of the root.
pub fn block_text(on: bool) -> String {
    format!("  {PRESENT_TIMING_BEGIN}\n  <core><presentTiming>{}</presentTiming></core>\n  {PRESENT_TIMING_END}",
            if on { "yes" } else { "no" })
}

fn find_block(text: &str) -> Option<(usize, usize)> {
    let start = text.find(PRESENT_TIMING_BEGIN)?;
    let end = start + text[start..].find(PRESENT_TIMING_END)? + PRESENT_TIMING_END.len();
    Some((start, end))
}

/// The managed block in rc.xml text, markers included.
pub fn current_block(text: &str) -> Option<&str> { find_block(text).map(|(s, e)| &text[s..e]) }

/// `block` added before the closing root element (opening `<labwc_config/>`).
fn append_block(text: &str, block: &str) -> Result<String, String> {
    let opened;
    let source = match closing_tag(text).is_none().then(|| open_empty_root(text)).flatten() {
        Some(result) => {
            opened = result;
            &opened
        }
        None => text,
    };
    let index = closing_tag(source).ok_or_else(|| "rc.xml has no closing labwc_config element".to_owned())?;
    Ok(format!("{}\n\n{block}\n{}", source[..index].trim_end(), &source[index..]))
}

/// rc.xml text whose managed block says `on`: an existing block is replaced
/// in place, else one is added before the closing root element. Everything
/// else is kept byte for byte. A block that a later `<core>` entry of the
/// user's would override is moved to the end instead.
pub fn with_setting(text: &str, on: bool) -> Result<String, String> {
    let block = block_text(on);
    let Some((start, end)) = find_block(text) else { return append_block(text, &block) };
    let replaced = format!("{}{}{}", &text[..start], block.trim_start(), &text[end..]);
    if enabled(&replaced) == on {
        return Ok(replaced);
    }
    let without = format!("{}{}", text[..start].trim_end(), &text[end..]);
    append_block(&without, &block)
}

/// rc.xml's effective setting; a missing rc.xml is tessel-wc's default (yes).
pub fn read(path: &Path) -> Result<bool, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(enabled(&String::from_utf8_lossy(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(fsx::read_error(&error, path)),
    }
}

/// Atomically make rc.xml's present timing block say `on` under the shared
/// rc.xml lock. A missing rc.xml already means yes: it is created only for no.
pub fn write_with(path: &Path, on: bool, replace: Replace) -> Result<BlockWrite, String> {
    // Write through a linked rc.xml to the file it points to.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if on && !path.exists() {
        return Ok(BlockWrite::NoFile);
    }
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory).map_err(|error| tessel_core::pyerr::os_error_path(&error, directory))?;
    let _lock = lock_rc(&path).map_err(|error| tessel_core::pyerr::os_error_path(&error, &rc_lock_path(&path)))?;
    let (text, mode) = match std::fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| format!("'utf-8' codec can't decode file '{}'", path.display()))?;
            (text, fsx::mode_of(&path).map_err(|error| fsx::read_error(&error, &path))?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if on {
                return Ok(BlockWrite::NoFile);
            }
            ("<?xml version=\"1.0\"?>\n<labwc_config>\n</labwc_config>\n".to_owned(), 0o600)
        }
        Err(error) => return Err(fsx::read_error(&error, &path)),
    };
    let mut updated = with_setting(&text, on)?;
    if updated != text && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if updated == text {
        return Ok(BlockWrite::Unchanged);
    }
    fsx::atomic_write_with(&path, updated.as_bytes(), mode, ".rc.xml.", replace)?;
    Ok(BlockWrite::Written)
}

/// Set present timing in rc.xml; only when that changed the file, have
/// tessel-wc read it again.
pub fn set_with(rc: &Path, on: bool, replace: Replace,
                reconfigure: &dyn Fn() -> (bool, Option<String>)) -> Result<BlockWrite, String> {
    let written = write_with(rc, on, replace)?;
    if written == BlockWrite::Written {
        if let (false, error) = reconfigure() {
            return Err(format!("tessel-wc did not reload rc.xml: {}", error.unwrap_or_default()));
        }
    }
    Ok(written)
}

// --------------------------------------------------------------------- GTK

/// `tessel-wc --reconfigure`, run on the worker thread.
pub type Reconfigure = Arc<dyn Fn() -> (bool, Option<String>) + Send + Sync>;

/// Test seams; each None is the real one.
#[derive(Clone, Default)]
pub struct PresentTimingOptions {
    /// rc.xml; the running tessel-wc's when None.
    pub rc: Option<PathBuf>,
    pub reconfigure: Option<Reconfigure>,
    /// Where rc.xml is read and written; the default is a worker thread.
    pub runner: Option<Runner>,
}

/// The "Present timing" card of the Displays page.
pub struct PresentTimingGroup {
    pub widget: gtk::Box,
    /// The titled row (search target).
    pub row: gtk::Box,
    pub switch: gtk::Switch,
    pub error: gtk::Label,
    rc: Option<PathBuf>,
    reconfigure: Reconfigure,
    runner: Runner,
    /// The switch is being set from rc.xml, not by the user.
    updating: Cell<bool>,
    busy: Cell<bool>,
    me: Weak<Self>,
}

impl PresentTimingGroup {
    pub fn new(options: PresentTimingOptions) -> Rc<Self> {
        let widget = card(8);
        widget.add_css_class("tessel-present-timing");
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).halign(gtk::Align::End).sensitive(false).active(true).build();
        let title = tr!("Present timing");
        let detail = tr!("Lets games and other Vulkan programs choose the exact moment each frame is shown, which keeps frame pacing even on variable refresh rate monitors. Applies to programs started after the change.");
        let row = setting_row(&title, Some(&detail), Some(switch.upcast_ref())).root;
        widget.append(&row);
        let error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        widget.append(&error);
        let this = Rc::new_cyclic(|me| Self {
            widget, row, switch, error, rc: options.rc,
            reconfigure: options.reconfigure.unwrap_or_else(|| Arc::new(reconfigure_labwc)),
            runner: options.runner.unwrap_or_default(),
            updating: Cell::new(false), busy: Cell::new(false), me: me.clone(),
        });
        let weak = Rc::downgrade(&this);
        this.switch.connect_active_notify(move |switch| {
            let Some(this) = weak.upgrade() else { return };
            if !this.updating.get() {
                this.toggled(switch.is_active());
            }
        });
        this.refresh();
        this
    }

    fn rc_path(&self) -> PathBuf { self.rc.clone().unwrap_or_else(labwc_config_path) }

    fn show_state(&self, on: bool) {
        self.updating.set(true);
        self.switch.set_active(on);
        self.updating.set(false);
    }

    fn show_error(&self, message: Option<String>) {
        self.error.set_text(message.as_deref().unwrap_or(""));
        self.error.set_visible(message.is_some());
    }

    /// Read rc.xml again (page activation); not while a change is being written.
    pub fn refresh(&self) {
        if self.busy.get() {
            return;
        }
        let (path, weak) = (self.rc_path(), self.me.clone());
        self.runner.run(move || read(&path), move |result| {
            let Some(this) = weak.upgrade() else { return };
            if this.busy.get() {
                return;
            }
            match result.unwrap_or_else(|| Err("worker failed".into())) {
                Ok(on) => {
                    this.show_state(on);
                    this.show_error(None);
                }
                Err(error) => this.show_error(Some(error)),
            }
            this.switch.set_sensitive(true);
        });
    }

    fn toggled(&self, on: bool) {
        self.busy.set(true);
        self.switch.set_sensitive(false);
        self.show_error(None);
        let (path, reconfigure, weak) = (self.rc_path(), self.reconfigure.clone(), self.me.clone());
        self.runner.run(move || {
            let result = set_with(&path, on, &fsx::os_replace, &*reconfigure);
            (result, read(&path))
        }, move |result| {
            let Some(this) = weak.upgrade() else { return };
            this.busy.set(false);
            this.switch.set_sensitive(true);
            let (result, now) = result.unwrap_or_else(|| (Err("worker failed".into()), Err(String::new())));
            // The switch says what rc.xml says now; when that is unknown, what it said before.
            this.show_state(now.unwrap_or(if result.is_ok() { on } else { !on }));
            if let Err(error) = result {
                this.show_error(Some(tr!("Could not change present timing: {error}", error = error)));
            }
        });
    }

    pub fn is_busy(&self) -> bool { self.busy.get() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BLOCK_NO: &str = "  <!-- tessel present timing begin -->\n  <core><presentTiming>no</presentTiming></core>\n  <!-- tessel present timing end -->";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-desktop-present-timing-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_is_on_without_an_element() {
        assert!(enabled(""));
        assert!(enabled("<?xml version=\"1.0\"?>\n<labwc_config>\n</labwc_config>\n"));
        assert!(enabled("<labwc_config/>"));
        assert!(enabled("<labwc_config><core><gap>4</gap></core></labwc_config>"));
    }

    #[test]
    fn last_core_entry_wins_and_values_follow_tessel_wc() {
        assert!(!enabled("<labwc_config><core><presentTiming>no</presentTiming></core></labwc_config>"));
        assert!(!enabled("<labwc_config><core><PRESENTTIMING>Off</PRESENTTIMING></core></labwc_config>"));
        assert!(!enabled("<labwc_config><core><presentTiming>0</presentTiming></core></labwc_config>"));
        assert!(enabled("<labwc_config><core><presentTiming>no</presentTiming><presentTiming>TRUE</presentTiming></core></labwc_config>"));
        assert!(!enabled("<labwc_config><core><presentTiming>yes</presentTiming></core>\n<core><presentTiming>false</presentTiming></core></labwc_config>"));
        // Not a boolean: ignored, the earlier value stays.
        assert!(!enabled("<labwc_config><core><presentTiming>no</presentTiming><presentTiming>maybe</presentTiming></core></labwc_config>"));
        assert!(!enabled("<labwc_config><core><presentTiming>no</presentTiming><presentTiming/></core></labwc_config>"));
        assert!(enabled("<labwc_config><core><presentTiming> no </presentTiming></core></labwc_config>"));
        // Only <core> directly under the root counts; comments do not.
        assert!(enabled("<labwc_config><theme><core><presentTiming>no</presentTiming></core></theme></labwc_config>"));
        assert!(enabled("<labwc_config><presentTiming>no</presentTiming></labwc_config>"));
        assert!(enabled("<labwc_config><!-- <core><presentTiming>no</presentTiming></core> --></labwc_config>"));
        assert!(!enabled("<labwc_config><core attr=\"a>b\"><presentTiming><![CDATA[no]]></presentTiming></core></labwc_config>"));
        assert!(!enabled("<?xml version=\"1.0\"?>\n<!DOCTYPE labwc_config [<!ENTITY x \"y\">]>\n<labwc_config><core><presentTiming>no</presentTiming></core></labwc_config>"));
    }

    #[test]
    fn block_is_added_before_the_closing_root_and_the_rest_is_kept() {
        let text = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <core><gap>4</gap></core>\n  <!-- mine -->\n</labwc_config>\n";
        let updated = with_setting(text, false).unwrap();
        assert_eq!(updated, format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <core><gap>4</gap></core>\n  <!-- mine -->\n\n{BLOCK_NO}\n</labwc_config>\n"));
        assert!(!enabled(&updated));
        assert_eq!(current_block(&updated), Some(BLOCK_NO.trim_start()));
        let on = with_setting(text, true).unwrap();
        assert!(on.contains("<core><presentTiming>yes</presentTiming></core>"));
        assert!(enabled(&on));
    }

    #[test]
    fn block_wins_over_the_users_earlier_core_entry() {
        let text = "<labwc_config>\n  <core><presentTiming>no</presentTiming></core>\n</labwc_config>\n";
        let updated = with_setting(text, true).unwrap();
        assert!(enabled(&updated));
        assert!(updated.starts_with("<labwc_config>\n  <core><presentTiming>no</presentTiming></core>\n\n  <!-- tessel"));
    }

    #[test]
    fn existing_block_is_replaced_in_place() {
        let text = format!("<labwc_config>\n{BLOCK_NO}\n  <keyboard/>\n</labwc_config>\n");
        let updated = with_setting(&text, true).unwrap();
        assert_eq!(updated, text.replace(">no<", ">yes<"));
        assert_eq!(with_setting(&updated, false).unwrap(), text);
        // Unchanged when it already says so.
        assert_eq!(with_setting(&text, false).unwrap(), text);
    }

    #[test]
    fn block_moves_to_the_end_when_a_later_user_entry_would_override_it() {
        let text = format!("<labwc_config>\n{BLOCK_NO}\n  <core><presentTiming>no</presentTiming></core>\n</labwc_config>\n");
        let updated = with_setting(&text, true).unwrap();
        assert!(enabled(&updated));
        assert_eq!(updated.matches(PRESENT_TIMING_BEGIN).count(), 1);
        assert!(updated.ends_with("<core><presentTiming>yes</presentTiming></core>\n  <!-- tessel present timing end -->\n</labwc_config>\n"));
        assert!(updated.starts_with("<labwc_config>\n  <core><presentTiming>no</presentTiming></core>\n\n  <!-- tessel"));
    }

    #[test]
    fn self_closing_root_is_opened() {
        let updated = with_setting("<?xml version=\"1.0\"?>\n<labwc_config xmlns=\"x\"/>\n", false).unwrap();
        assert_eq!(updated, format!("<?xml version=\"1.0\"?>\n<labwc_config xmlns=\"x\">\n\n{BLOCK_NO}\n</labwc_config>\n"));
        assert!(!enabled(&updated));
        assert!(with_setting("<other/>", false).is_err());
    }

    #[test]
    fn round_trip_keeps_everything_outside_the_block() {
        let text = "<?xml version=\"1.0\"?>\n<!-- head -->\n<labwc_config>\n\t<core>\n\t\t<gap>2</gap>\n\t</core>\n</labwc_config>\n<!-- tail -->\n";
        let off = with_setting(text, false).unwrap();
        let on = with_setting(&off, true).unwrap();
        let off_again = with_setting(&on, false).unwrap();
        assert_eq!(off_again, off);
        let (start, end) = find_block(&on).unwrap();
        let (s2, e2) = find_block(&off).unwrap();
        assert_eq!(&on[..start], &off[..s2]);
        assert_eq!(&on[end..], &off[e2..]);
        assert!(on.ends_with("</labwc_config>\n<!-- tail -->\n"));
        assert!(enabled(&on) && !enabled(&off));
    }

    #[test]
    fn writes_reconfigure_once_only_when_the_file_changed() {
        let dir = scratch("write");
        let rc = dir.join("rc.xml");
        std::fs::write(&rc, "<labwc_config>\n  <core><gap>4</gap></core>\n</labwc_config>\n").unwrap();
        let calls = AtomicUsize::new(0);
        let fake = || {
            calls.fetch_add(1, Ordering::SeqCst);
            (true, None)
        };
        assert_eq!(set_with(&rc, false, &fsx::os_replace, &fake), Ok(BlockWrite::Written));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(read(&rc), Ok(false));
        assert_eq!(set_with(&rc, false, &fsx::os_replace, &fake), Ok(BlockWrite::Unchanged));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(set_with(&rc, true, &fsx::os_replace, &fake), Ok(BlockWrite::Written));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let text = std::fs::read_to_string(&rc).unwrap();
        assert!(text.starts_with("<labwc_config>\n  <core><gap>4</gap></core>\n\n  <!-- tessel present timing begin -->"));
        assert!(read(&rc).unwrap());
        // The lock file sits next to rc.xml; nothing else is left behind.
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["rc.xml", "rc.xml.tessel-lock"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_reconfigure_is_an_error_after_the_write() {
        let dir = scratch("fail");
        let rc = dir.join("rc.xml");
        std::fs::write(&rc, "<labwc_config/>\n").unwrap();
        let result = set_with(&rc, false, &fsx::os_replace, &|| (false, Some("no compositor".to_owned())));
        assert_eq!(result, Err("tessel-wc did not reload rc.xml: no compositor".into()));
        assert_eq!(read(&rc), Ok(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_rc_xml_is_created_only_to_turn_it_off() {
        let dir = scratch("missing");
        let rc = dir.join("sub").join("rc.xml");
        let calls = AtomicUsize::new(0);
        let fake = || {
            calls.fetch_add(1, Ordering::SeqCst);
            (true, None)
        };
        assert_eq!(read(&rc), Ok(true));
        assert_eq!(set_with(&rc, true, &fsx::os_replace, &fake), Ok(BlockWrite::NoFile));
        assert!(!rc.exists());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(set_with(&rc, false, &fsx::os_replace, &fake), Ok(BlockWrite::Written));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read_to_string(&rc).unwrap(),
                   format!("<?xml version=\"1.0\"?>\n<labwc_config>\n\n{BLOCK_NO}\n</labwc_config>\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
