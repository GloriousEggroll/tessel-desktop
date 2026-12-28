//! Per-screen rc.xml entries follow their monitor to another connector
//! (issue #109).
//!
//! tessel-wc reads the HDR overrides (`<hdrOutputs>`), colour management
//! (`<colorManagement>`) and HDR calibration (`<hdrCalibration>`) blocks by
//! connector name only. Their `<output>` elements carry the monitor too: the
//! HDR and colour blocks a `display="<make model serial>"` attribute (the
//! wlroots output description without `" (<connector>)"`), the calibration
//! block its `displayId` (tessel-wc's EDID fingerprint). tessel-wc ignores
//! the extra attribute. After every layout pass the daemon moves these
//! entries to the connector their monitor is on now, by the shared rules of
//! `tessel_core::display_identity`, and has tessel-wc read rc.xml again.

use crate::compat::fsx::{self, Replace};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;
use tessel_core::display_identity::{plan, Change, Saved, Screen};

static OUTPUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<output\b[^<>]*?/>").unwrap());
static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\s([A-Za-z_][\w.-]*)\s*=\s*"([^"]*)""#).unwrap());

/// The attribute with a monitor's identity in the HDR and colour blocks.
pub const DISPLAY_ATTRIBUTE: &str = "display";

/// A managed block of rc.xml and the attribute holding each output's identity.
pub struct Block<'a> {
    pub begin: &'a str,
    pub end: &'a str,
    /// `display` (stamped by the daemon) or `displayId` (written with the entry).
    pub attribute: &'a str,
    /// Whether to add the attribute to entries that lack it.
    pub stamp: bool,
}

pub const HDR: Block<'static> = Block { begin: crate::labwc::LABWC_HDR_BEGIN, end: crate::labwc::LABWC_HDR_END, attribute: DISPLAY_ATTRIBUTE, stamp: true };
pub const COLOR: Block<'static> = Block { begin: crate::color_config::BEGIN, end: crate::color_config::END, attribute: DISPLAY_ATTRIBUTE, stamp: true };
pub const CALIBRATION: Block<'static> = Block {
    begin: "<!-- tessel-hdr-calibration begin -->", end: "<!-- tessel-hdr-calibration end -->", attribute: "displayId", stamp: false,
};

fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"").replace("&#x27;", "'").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    ATTRIBUTE.captures_iter(tag).find(|c| &c[1] == name).map(|c| unescape(&c[2]))
}

/// `tag` with attribute `name` set to `value`: replaced in place, else added after `<output`.
fn set_attribute(tag: &str, name: &str, value: &str) -> String {
    let escaped = crate::labwc::html_escape(value);
    if let Some(found) = ATTRIBUTE.captures_iter(tag).find(|c| &c[1] == name) {
        let whole = found.get(2).unwrap();
        return format!("{}{escaped}{}", &tag[..whole.start()], &tag[whole.end()..]);
    }
    format!("<output {name}=\"{escaped}\"{}", &tag["<output".len()..])
}

/// The identity saved for each output name in a managed block's text (`display` attributes).
pub fn saved_identities(text: &str, block: &Block) -> std::collections::BTreeMap<String, String> {
    let Some(range) = block_range(text, block) else { return Default::default() };
    OUTPUT.find_iter(&text[range]).filter_map(|tag| {
        Some((attribute(tag.as_str(), "name")?, attribute(tag.as_str(), block.attribute).filter(|v| !v.is_empty())?))
    }).collect()
}

/// Add `display="…"` to the `<output>` tags of `outputs` lines whose name has a saved identity.
pub fn with_identities(outputs: Vec<String>, identities: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    outputs.into_iter().map(|line| match attribute(&line, "name").and_then(|name| identities.get(&name)) {
        Some(identity) if attribute(&line, DISPLAY_ATTRIBUTE).is_none() => set_attribute(&line, DISPLAY_ATTRIBUTE, identity),
        _ => line,
    }).collect()
}

fn block_range(text: &str, block: &Block) -> Option<std::ops::Range<usize>> {
    let start = text.find(block.begin)?;
    let end = text[start..].find(block.end)? + start;
    // One block only: anything else is left to its writer to report.
    (text.matches(block.begin).count() == 1 && text.matches(block.end).count() == 1).then_some(start..end)
}

/// `text` with this block's entries moved to where their monitors are now;
/// `None` when nothing changes. `identity(connector)` names each connected screen's monitor.
pub fn rekey(text: &str, block: &Block, connectors: &[String], identity: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let range = block_range(text, block)?;
    let inner = &text[range.clone()];
    let tags: Vec<(std::ops::Range<usize>, String, Option<String>)> = OUTPUT.find_iter(inner)
        .filter_map(|tag| Some((tag.range(), attribute(tag.as_str(), "name")?, attribute(tag.as_str(), block.attribute).filter(|v| !v.is_empty()))))
        .collect();
    let identities: Vec<Option<String>> = connectors.iter().map(|connector| identity(connector)).collect();
    let screens: Vec<Screen> = connectors.iter().zip(&identities).map(|(connector, identity)| Screen { connector, identity: identity.as_deref() }).collect();
    let saved: Vec<Saved> = tags.iter().map(|(_, key, identity)| Saved { key, identity: identity.as_deref() }).collect();
    let changes = plan(&saved, &screens);
    // Without stamping, a change that only adds the identity is none.
    let changes: Vec<_> = changes.into_iter()
        .filter(|(index, change)| block.stamp || !matches!(change, Change::Set { key, .. } if *key == tags[*index].1))
        .collect();
    if changes.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(inner.len() + 64);
    let mut offset = 0;
    for (index, change) in changes {
        let (tag_range, _, _) = &tags[index];
        let tag = &inner[tag_range.clone()];
        match change {
            Change::Set { key, identity } => {
                out.push_str(&inner[offset..tag_range.start]);
                let mut tag = set_attribute(tag, "name", &key);
                if let Some(identity) = identity.filter(|_| block.stamp) {
                    tag = set_attribute(&tag, block.attribute, &identity);
                }
                out.push_str(&tag);
            }
            Change::Drop => {
                // The whole line goes, with its indentation.
                let line_start = inner[..tag_range.start].rfind('\n').map_or(tag_range.start, |i| i);
                let start = if inner[line_start..tag_range.start].trim().is_empty() { line_start } else { tag_range.start };
                out.push_str(&inner[offset..start.max(offset)]);
            }
        }
        offset = tag_range.end;
    }
    out.push_str(&inner[offset..]);
    if out == inner {
        return None;
    }
    Some(format!("{}{out}{}", &text[..range.start], &text[range.end..]))
}

/// Move the entries of every block in rc.xml, under both rc.xml locks, in
/// one atomic write. `Ok(true)` when it wrote the file. Never creates it.
pub fn rekey_rc(path: &Path, connectors: &[String], description_identity: &dyn Fn(&str) -> Option<String>,
                display_id: &dyn Fn(&str) -> Option<String>, replace: Replace) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let _lock = crate::labwc::lock_rc(path).map_err(|error| tessel_core::pyerr::os_error_path(&error, &crate::labwc::rc_lock_path(path)))?;
    // tessel-hdr-calibration's own lock, `.rc.xml.color.lock` beside rc.xml.
    let _calibration_lock = calibration_lock(path)?;
    let text = match fsx::read_text(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(fsx::read_error(&error, path)),
    };
    let mut updated = text.clone();
    for (block, identity) in [(&HDR, description_identity), (&COLOR, description_identity), (&CALIBRATION, display_id)] {
        if let Some(next) = rekey(&updated, block, connectors, identity) {
            updated = next;
        }
    }
    if updated == text {
        return Ok(false);
    }
    let mode = fsx::mode_of(path).map_err(|error| fsx::read_error(&error, path))?;
    fsx::atomic_write_with(path, updated.as_bytes(), mode, ".rc.xml.", replace)?;
    Ok(true)
}

struct FileLock(std::fs::File);

impl Drop for FileLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        // SAFETY: flock on the descriptor this lock owns.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn calibration_lock(path: &Path) -> Result<FileLock, String> {
    use std::os::fd::AsRawFd;
    let parent = path.parent().unwrap_or(Path::new("/"));
    let name = format!(".{}.color.lock", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let lock_path = parent.join(name);
    let file = std::fs::OpenOptions::new().append(true).create(true).open(&lock_path)
        .map_err(|error| tessel_core::pyerr::os_error_path(&error, &lock_path))?;
    loop {
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(FileLock(file));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(tessel_core::pyerr::os_error_path(&error, &lock_path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IIYAMA: &str = "Iiyama North America PL2792Q 1144";
    const DENON: &str = "DENON, Ltd. DENON-AVR 0x01010101";

    fn rc(hdr: &str, calibration: &str) -> String {
        format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <core><hdr>no</hdr></core>\n\n  {}\n  <hdrOutputs>\n{hdr}  </hdrOutputs>\n  {}\n{}\n<hdrCalibration>\n{calibration}</hdrCalibration>\n{}\n</labwc_config>\n",
                crate::labwc::LABWC_HDR_BEGIN, crate::labwc::LABWC_HDR_END, CALIBRATION.begin, CALIBRATION.end)
    }

    fn identity(connector: &str) -> Option<String> {
        match connector { "DP-1" => Some(IIYAMA.into()), "HDMI-A-1" => Some(DENON.into()), _ => None }
    }

    fn display_id(connector: &str) -> Option<String> {
        (connector == "HDMI-A-1").then(|| "00112233445566ff".into())
    }

    #[test]
    fn hdr_and_calibration_follow_the_tv_to_its_new_connector() {
        let before = rc(
            &format!("    <output name=\"DP-2\" enabled=\"no\" display=\"{IIYAMA}\" />\n    <output name=\"HDMI-A-2\" enabled=\"yes\" display=\"{}\" />\n", crate::labwc::html_escape(DENON)),
            "  <output name=\"HDMI-A-2\" displayId=\"00112233445566ff\" black=\"0\" peak=\"1000\" fullFrame=\"400\" white=\"203\" pictureMode=\"Movie\" />\n",
        );
        let connectors = vec!["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        let after = rekey(&before, &HDR, &connectors, &identity).unwrap();
        let after = rekey(&after, &CALIBRATION, &connectors, &display_id).unwrap();
        assert!(after.contains(&format!("<output name=\"DP-1\" enabled=\"no\" display=\"{IIYAMA}\" />")), "{after}");
        assert!(after.contains("<output name=\"HDMI-A-1\" enabled=\"yes\" display=\"DENON, Ltd. DENON-AVR 0x01010101\" />"), "{after}");
        assert!(after.contains("<output name=\"HDMI-A-1\" displayId=\"00112233445566ff\" black=\"0\""), "{after}");
        assert!(after.contains("<core><hdr>no</hdr></core>"));
        let (_, overrides) = tessel_core::labwc_hdr::parse_labwc_hdr_xml(&after);
        assert_eq!(overrides.get("HDMI-A-1"), Some(&true));
        // Nothing left to do on the next pass.
        assert_eq!(rekey(&after, &HDR, &connectors, &identity), None);
        assert_eq!(rekey(&after, &CALIBRATION, &connectors, &display_id), None);
    }

    #[test]
    fn old_entries_are_stamped_where_their_connector_is_and_kept_elsewhere() {
        let before = rc("    <output name=\"HDMI-A-1\" enabled=\"yes\" />\n    <output name=\"DP-9\" enabled=\"yes\" />\n", "");
        let connectors = vec!["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        let after = rekey(&before, &HDR, &connectors, &identity).unwrap();
        assert!(after.contains("<output display=\"DENON, Ltd. DENON-AVR 0x01010101\" name=\"HDMI-A-1\" enabled=\"yes\" />"), "{after}");
        assert!(after.contains("<output name=\"DP-9\" enabled=\"yes\" />"));
        // Calibration entries are never stamped (their displayId comes with them).
        let calibration = rc("", "  <output name=\"HDMI-A-1\" enabled=\"false\" />\n");
        assert_eq!(rekey(&calibration, &CALIBRATION, &connectors, &display_id), None);
    }

    #[test]
    fn identical_monitors_and_missing_blocks_change_nothing() {
        let before = rc(&format!("    <output name=\"DP-2\" enabled=\"yes\" display=\"{IIYAMA}\" />\n"), "");
        let twins = |_: &str| Some(IIYAMA.to_owned());
        assert_eq!(rekey(&before, &HDR, &["DP-1".into(), "DP-3".into()], &twins), None);
        assert_eq!(rekey("<labwc_config/>", &HDR, &["DP-1".into()], &identity), None);
    }

    #[test]
    fn writers_keep_saved_identities() {
        let text = rc(&format!("    <output name=\"DP-1\" enabled=\"no\" display=\"{IIYAMA}\" />\n"), "");
        let identities = saved_identities(&text, &HDR);
        assert_eq!(identities.get("DP-1").map(String::as_str), Some(IIYAMA));
        let lines = with_identities(vec!["<output name=\"DP-1\" enabled=\"yes\" />".into(), "<output name=\"DP-2\" enabled=\"yes\" />".into()], &identities);
        assert_eq!(lines, vec![format!("<output display=\"{IIYAMA}\" name=\"DP-1\" enabled=\"yes\" />"), "<output name=\"DP-2\" enabled=\"yes\" />".into()]);
    }

    #[test]
    fn rekey_rc_writes_once_and_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!("tessel-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rc.xml");
        assert_eq!(rekey_rc(&path, &["HDMI-A-1".into()], &identity, &display_id, &fsx::os_replace), Ok(false));
        let before = rc(&format!("    <output name=\"HDMI-A-2\" enabled=\"yes\" display=\"{}\" />\n", crate::labwc::html_escape(DENON)), "");
        std::fs::write(&path, &before).unwrap();
        assert_eq!(rekey_rc(&path, &["HDMI-A-1".into()], &identity, &display_id, &fsx::os_replace), Ok(true));
        assert_eq!(rekey_rc(&path, &["HDMI-A-1".into()], &identity, &display_id, &fsx::os_replace), Ok(false));
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, before.replace("name=\"HDMI-A-2\"", "name=\"HDMI-A-1\""));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
