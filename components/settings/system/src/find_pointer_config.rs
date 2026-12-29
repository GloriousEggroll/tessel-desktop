//! "Find the pointer" (issue #114): tessel-wc's `<findPointer ctrl="" shake=""/>`
//! in rc.xml. Both are off by default, which writes nothing; the rest of the
//! file is kept byte for byte.
//!
//! - `ctrl`: pressing and releasing Ctrl alone shows rings around the pointer;
//! - `shake`: shaking the mouse shows the pointer bigger for a moment.
use std::path::Path;

use crate::compat::{self, tag_end, value, Result};
use crate::labwc_settings::{self, labwc_bool, Reconfigure};
use crate::workspace_config::{parse_section, Parsed};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindPointer {
    pub ctrl: bool,
    pub shake: bool,
}

fn parse(data: &[u8]) -> Result<Parsed> {
    parse_section(data, "findpointer", "XML document types are not supported in pointer settings.",
                  "Expected one labwc_config with at most one findPointer element.")
}

/// What rc.xml says, as tessel-wc reads it: attributes first, then child
/// elements (the last one of a name wins); words other than yes/no change nothing.
pub fn read(data: &[u8]) -> Result<FindPointer> {
    if compat::bytes_strip(data).is_empty() {
        return Ok(FindPointer::default());
    }
    let parsed = parse(data)?;
    let mut result = FindPointer::default();
    let Some(index) = parsed.section else { return Ok(result) };
    let element = compat::child_element(&parsed.doc.root, index);
    let mut set = |name: &str, text: &str| {
        let Some(on) = labwc_bool(compat::strip(text)) else { return };
        if name.eq_ignore_ascii_case("ctrl") {
            result.ctrl = on;
        } else if name.eq_ignore_ascii_case("shake") {
            result.shake = on;
        }
    };
    for (name, text) in &element.attributes {
        set(compat::local(name), text);
    }
    for child in element.children.iter().filter_map(|node| match node {
        tessel_tiling::xml::Node::Element(e) => Some(e),
        _ => None,
    }) {
        set(compat::local(&child.name), &compat::text(child));
    }
    Ok(result)
}

fn is_space(byte: u8) -> bool { matches!(byte, b' ' | b'\t' | b'\r' | b'\n') }

/// rc.xml with `wanted`. A value changed elsewhere since `expected` was read
/// is a conflict. The element is replaced by one written by Settings; with
/// both off it goes (with the whitespace before it).
pub fn with_values(data: &[u8], wanted: FindPointer, expected: FindPointer) -> Result<Vec<u8>> {
    let current = read(data)?;
    if current != expected {
        return compat::runtime("The pointer settings changed elsewhere. Reload before applying.");
    }
    if current == wanted && (wanted != FindPointer::default() || data.is_empty()) {
        return Ok(data.to_vec());
    }
    let word = |on: bool| if on { "yes" } else { "no" };
    let element = format!("<findPointer ctrl=\"{}\" shake=\"{}\"/>", word(wanted.ctrl), word(wanted.shake));
    let off = wanted == FindPointer::default();
    if compat::bytes_strip(data).is_empty() {
        if off {
            return Ok(data.to_vec());
        }
        return Ok(format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  {element}\n</labwc_config>\n").into_bytes());
    }
    let parsed = parse(data)?;
    if let Some((start, end)) = parsed.span {
        if off {
            let from = data[..start].iter().rposition(|b| !is_space(*b)).map_or(0, |i| i + 1);
            return Ok([&data[..from], &data[end..]].concat());
        }
        return Ok([&data[..start], element.as_bytes(), &data[end..]].concat());
    }
    if off {
        return Ok(data.to_vec());
    }
    let opening = tag_end(data, parsed.doc.root.start)?;
    if compat::bytes_rstrip(&data[..opening]).ends_with(b"/>") {
        let name = parsed.doc.root.name.as_bytes();
        return Ok([&data[..opening - 2], b">\n  ", element.as_bytes(), b"\n</", name, b">", &data[opening..]].concat());
    }
    let end = parsed.root_end;
    let at = data[..end].iter().rposition(|b| !is_space(*b)).map_or(0, |i| i + 1).max(opening);
    Ok([&data[..at], format!("\n  {element}").as_bytes(), &data[at..]].concat())
}

/// Read rc.xml (a missing file says nothing).
pub fn load(path: Option<&Path>) -> Result<FindPointer> {
    let path = path.map(Path::to_path_buf).unwrap_or_else(labwc_settings::rc_path);
    read(&labwc_settings::read_bytes(&path)?)
}

/// Write `wanted` and have tessel-wc read rc.xml again when it changed.
pub fn apply(path: Option<&Path>, wanted: FindPointer, expected: FindPointer, reconfigure: &Reconfigure) -> Result<bool> {
    let changed = labwc_settings::update_rc(|data| with_values(data, wanted, expected), path)?;
    if changed {
        reconfigure(None);
    }
    Ok(changed)
}

/// Make sure a value is one of ours (tests and callers that take text).
pub fn validate(ctrl: &str, shake: &str) -> Result<FindPointer> {
    match (labwc_bool(ctrl), labwc_bool(shake)) {
        (Some(ctrl), Some(shake)) => Ok(FindPointer { ctrl, shake }),
        _ => value("Expected yes or no."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RC: &str = "<?xml version=\"1.0\"?>\n<!-- mine -->\n<labwc_config>\n  <mouse><default/></mouse>\n</labwc_config>\n";

    fn set(data: &str, ctrl: bool, shake: bool) -> String {
        let expected = read(data.as_bytes()).unwrap();
        String::from_utf8(with_values(data.as_bytes(), FindPointer { ctrl, shake }, expected).unwrap()).unwrap()
    }

    #[test]
    fn off_by_default_and_round_trips() {
        assert_eq!(read(RC.as_bytes()).unwrap(), FindPointer::default());
        assert_eq!(read(b"").unwrap(), FindPointer::default());
        let on = set(RC, true, false);
        assert_eq!(on, "<?xml version=\"1.0\"?>\n<!-- mine -->\n<labwc_config>\n  <mouse><default/></mouse>\n  \
                        <findPointer ctrl=\"yes\" shake=\"no\"/>\n</labwc_config>\n");
        assert_eq!(read(on.as_bytes()).unwrap(), FindPointer { ctrl: true, shake: false });
        let both = set(&on, true, true);
        assert_eq!(read(both.as_bytes()).unwrap(), FindPointer { ctrl: true, shake: true });
        assert_eq!(both.matches("findPointer").count(), 1);
        // Both off: the element goes, the file is as it was.
        assert_eq!(set(&both, false, false), RC);
        assert_eq!(set(RC, false, false), RC);
    }

    #[test]
    fn elements_attributes_and_other_files() {
        let elements = "<labwc_config>\n  <findPointer>\n    <ctrl>yes</ctrl>\n    <shake>on</shake>\n  </findPointer>\n</labwc_config>\n";
        assert_eq!(read(elements.as_bytes()).unwrap(), FindPointer { ctrl: true, shake: true });
        // A child element wins over the attribute, as in tessel-wc.
        let mixed = "<labwc_config><findPointer ctrl=\"no\"><ctrl>yes</ctrl></findPointer></labwc_config>";
        assert_eq!(read(mixed.as_bytes()).unwrap(), FindPointer { ctrl: true, shake: false });
        assert_eq!(set(elements, false, true), "<labwc_config>\n  <findPointer ctrl=\"no\" shake=\"yes\"/>\n</labwc_config>\n");
        assert_eq!(set("<labwc_config/>", true, true), "<labwc_config>\n  <findPointer ctrl=\"yes\" shake=\"yes\"/>\n</labwc_config>");
        assert_eq!(set("", false, true), "<?xml version=\"1.0\"?>\n<labwc_config>\n  <findPointer ctrl=\"no\" shake=\"yes\"/>\n</labwc_config>\n");
        assert_eq!(set("", false, false), "");
        // Unknown words change nothing.
        assert_eq!(read(b"<labwc_config><findPointer ctrl=\"maybe\"/></labwc_config>").unwrap(), FindPointer::default());
    }

    #[test]
    fn conflicts_and_bad_files_are_refused() {
        let on = set(RC, true, false);
        assert!(with_values(on.as_bytes(), FindPointer { ctrl: false, shake: false }, FindPointer::default()).is_err());
        assert!(read(b"<labwc_config><findPointer/><findPointer/></labwc_config>").is_err());
        assert!(read(b"<other/>").is_err());
        assert_eq!(validate("yes", "no").unwrap(), FindPointer { ctrl: true, shake: false });
        assert!(validate("perhaps", "no").is_err());
    }

    #[test]
    fn apply_writes_and_reloads_only_on_a_change() {
        let folder = crate::testutil::scratch("find-pointer");
        let path = folder.join("rc.xml");
        std::fs::write(&path, RC).unwrap();
        let _env = crate::testutil::EnvGuard::set(&[("XDG_STATE_HOME", folder.join("state").to_str().unwrap())]);
        let reloads = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = reloads.clone();
        let reconfigure: Reconfigure = std::rc::Rc::new(move |_| counter.set(counter.get() + 1));
        let on = FindPointer { ctrl: false, shake: true };
        assert!(apply(Some(&path), on, FindPointer::default(), &reconfigure).unwrap());
        assert_eq!(load(Some(&path)).unwrap(), on);
        assert!(!apply(Some(&path), on, on, &reconfigure).unwrap());
        assert_eq!(reloads.get(), 1);
        assert!(apply(Some(&path), FindPointer::default(), on, &reconfigure).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), RC);
    }
}
