//! Window dragging: which modifier moves (left drag) and resizes (right drag)
//! windows. tessel-wc's built-in defaults bind Super, which is the default
//! ("super", no block), so Alt+click reaches games and other applications. A
//! managed block, the last thing in rc.xml's `<mouse>`, adds Alt ("both") or
//! swaps Super for Alt ("alt"). The rest of the file is kept byte for byte.
//!
//! ```xml
//! <mouse>
//!   …
//!   <!-- Tessel window drag begin: alt -->
//!   <context name="Frame">…</context>
//!   <!-- Tessel window drag end -->
//! </mouse>
//! ```
use tessel_core::session_keys::{window_drag_block, window_drag_xml, WINDOW_DRAG_DEFAULT, WINDOW_DRAG_MODES};

use tessel_tiling::xml::Node;

use crate::compat::{self, tag_end, value, Result};
use crate::workspace_config::{parse_section, Parsed};

/// Mode id → label (translated by the page), in page order.
pub const CHOICES: [(&str, &str); 3] = [("super", "Super"), ("both", "Super or Alt"), ("alt", "Alt")];

fn parse(data: &[u8]) -> Result<Parsed> {
    parse_section(data, "mouse", "XML document types are not supported in window drag settings.",
                  "Expected one labwc_config with at most one mouse section.")
}

/// The `<mouse>` section as text and where it starts, when rc.xml has one.
fn section<'a>(data: &'a [u8], parsed: &Parsed) -> Result<Option<(usize, &'a str)>> {
    let Some((begin, end)) = parsed.span else { return Ok(None) };
    match std::str::from_utf8(&data[begin..end]) {
        Ok(text) => Ok(Some((begin, text))),
        Err(_) => value("The mouse section of rc.xml is not valid UTF-8."),
    }
}

/// `(start, end, mode)` of the block in the whole file.
fn block(data: &[u8], parsed: &Parsed) -> Result<Option<(usize, usize, &'static str)>> {
    let Some((offset, text)) = section(data, parsed)? else { return Ok(None) };
    match window_drag_block(text) {
        Ok(found) => Ok(found.map(|(start, end, mode)| (offset + start, offset + end, mode))),
        Err(message) => value(message),
    }
}

/// The mode rc.xml has: "super" without a block.
pub fn read_mode(data: &[u8]) -> Result<String> {
    let parsed = parse(data)?;
    Ok(block(data, &parsed)?.map_or(WINDOW_DRAG_DEFAULT, |(_, _, mode)| mode).to_owned())
}

fn is_space(byte: u8) -> bool { matches!(byte, b' ' | b'\t' | b'\r' | b'\n') }

/// rc.xml with `mode`. Only the block (and the whitespace before it) changes; a
/// missing or self-closing `<mouse>` becomes one with tessel-wc's defaults. A mode
/// changed elsewhere since `expected` was read is a conflict.
pub fn with_mode(data: &[u8], mode: &str, expected: &str) -> Result<Vec<u8>> {
    if !WINDOW_DRAG_MODES.contains(&mode) {
        return value(format!("Unknown window drag mode: {mode}"));
    }
    let parsed = parse(data)?;
    let found = block(data, &parsed)?;
    let current = found.map_or(WINDOW_DRAG_DEFAULT, |(_, _, m)| m);
    if current != expected {
        return compat::runtime("Window dragging changed elsewhere. Reload before applying.");
    }
    let wanted = window_drag_xml(mode);
    let Some(index) = parsed.section else {
        let Some(block) = wanted else { return Ok(data.to_vec()) };
        let mouse = format!("<mouse>\n    <default/>\n    {block}\n  </mouse>").into_bytes();
        let opening = tag_end(data, parsed.doc.root.start)?;
        if compat::bytes_rstrip(&data[..opening]).ends_with(b"/>") {
            let name = parsed.doc.root.name.as_bytes();
            return Ok([&data[..opening - 2], b">\n  ", &mouse[..], b"\n</", name, b">", &data[opening..]].concat());
        }
        let end = parsed.root_end;
        return Ok([&data[..end], b"  ", &mouse[..], b"\n", &data[end..]].concat());
    };
    let element = compat::child_element(&parsed.doc.root, index);
    if element.self_closing {
        let Some(block) = wanted else { return Ok(data.to_vec()) };
        let mouse = format!("<mouse>\n    <default/>\n    {block}\n  </mouse>").into_bytes();
        let (begin, end) = parsed.span.unwrap();
        return Ok([&data[..begin], &mouse[..], &data[end..]].concat());
    }
    // Where the block goes: after the section's last content, before the
    // whitespace that indents the closing tag.
    let close = element.close_start;
    let mut text = data.to_vec();
    if let Some((start, end, _)) = found {
        // Already last and the same: nothing to change.
        if wanted.is_some() && current == mode && data[end..close].iter().all(|b| is_space(*b)) {
            return Ok(text);
        }
        // The block goes with the whitespace that put it on its own line.
        let from = data[..start].iter().rposition(|b| !is_space(*b)).map_or(0, |i| i + 1);
        text = [&data[..from], &data[end..]].concat();
    }
    if let Some(block) = wanted {
        let close = text.len() - (data.len() - close);
        let at = text[..close].iter().rposition(|b| !is_space(*b)).map_or(0, |i| i + 1);
        text = [&text[..at], format!("\n    {block}").as_bytes(), &text[at..]].concat();
    }
    Ok(text)
}

// ---- <snapping><barrier> ------------------------------------------------------
//
// While a window is moved, tessel-wc holds the pointer at an edge shared with
// another display until it has pushed `<snapping><barrier>` pixels further, so
// a window dropped at the border snaps instead of landing on the next display.
// The element is written only for a level other than tessel-wc's default (100);
// the rest of `<snapping>` (`<range>`, `<cornerRange>`, …) is kept byte for byte.

/// tessel-wc's built-in `<snapping><barrier>`.
pub const BARRIER_DEFAULT: i64 = 100;

/// Pixels → label (translated by the page), in page order.
pub const BARRIER_CHOICES: [(i64, &str); 4] = [(0, "Off"), (50, "Low"), (BARRIER_DEFAULT, "Medium"), (200, "High")];

fn parse_snapping(data: &[u8]) -> Result<Parsed> {
    parse_section(data, "snapping", "XML document types are not supported in window drag settings.",
                  "Expected one labwc_config with at most one snapping section.")
}

/// `(start, end, pixels)` of the `<barrier>` element in the whole file.
fn barrier_element(parsed: &Parsed) -> Result<Option<(usize, usize, i64)>> {
    let Some(index) = parsed.section else { return Ok(None) };
    let snapping = compat::child_element(&parsed.doc.root, index);
    let found = compat::element_indices(snapping, "barrier");
    if found.len() > 1 {
        return value("rc.xml has more than one <snapping><barrier>; keep one.");
    }
    let Some(index) = found.first() else { return Ok(None) };
    let element = compat::child_element(snapping, *index);
    let text = compat::text(element);
    let pixels = match compat::py_int(&text) {
        Ok(pixels) if !element.children.iter().any(|n| matches!(n, Node::Element(_))) => pixels,
        _ => return value(format!("rc.xml's <snapping><barrier> is not a number of pixels: {text}")),
    };
    // tessel-wc reads a negative value as 0 (off).
    Ok(Some((element.start, element.end, pixels.max(0))))
}

/// The barrier rc.xml sets, in pixels: [`BARRIER_DEFAULT`] without the element.
pub fn read_barrier(data: &[u8]) -> Result<i64> {
    Ok(barrier_element(&parse_snapping(data)?)?.map_or(BARRIER_DEFAULT, |(_, _, pixels)| pixels))
}

/// Offset just after the last non-space byte before `at`.
fn content_end(data: &[u8], at: usize) -> usize {
    data[..at].iter().rposition(|b| !is_space(*b)).map_or(0, |i| i + 1)
}

/// rc.xml with `pixels` as `<snapping><barrier>`. The default removes the
/// element (and a `<snapping>` section left with nothing else in it). A value
/// changed elsewhere since `expected` was read is a conflict.
pub fn with_barrier(data: &[u8], pixels: i64, expected: i64) -> Result<Vec<u8>> {
    if pixels < 0 {
        return value(format!("Unknown display border resistance: {pixels}"));
    }
    let parsed = parse_snapping(data)?;
    let found = barrier_element(&parsed)?;
    let current = found.map_or(BARRIER_DEFAULT, |(_, _, p)| p);
    if current != expected {
        return compat::runtime("Window dragging changed elsewhere. Reload before applying.");
    }
    if pixels == current {
        return Ok(data.to_vec());
    }
    let barrier = format!("<barrier>{pixels}</barrier>");
    if let Some((start, end, _)) = found {
        if pixels != BARRIER_DEFAULT {
            return Ok([&data[..start], barrier.as_bytes(), &data[end..]].concat());
        }
        // Back to the default: the element goes with the whitespace before it,
        // and with it a section that holds nothing else.
        let index = parsed.section.unwrap();
        let section = compat::child_element(&parsed.doc.root, index);
        let alone = section.attributes.is_empty() && section.children.iter().all(|n| match n {
            Node::Element(e) => e.start == start,
            Node::Text(t) => t.bytes().all(is_space),
            _ => false,
        });
        let (from, to) = if alone { (content_end(data, section.start), section.end) } else { (content_end(data, start), end) };
        return Ok([&data[..from], &data[to..]].concat());
    }
    // A new element (pixels is not the default here).
    let Some(index) = parsed.section else {
        let snapping = format!("<snapping>\n    {barrier}\n  </snapping>").into_bytes();
        let opening = tag_end(data, parsed.doc.root.start)?;
        if compat::bytes_rstrip(&data[..opening]).ends_with(b"/>") {
            let name = parsed.doc.root.name.as_bytes();
            return Ok([&data[..opening - 2], b">\n  ", &snapping[..], b"\n</", name, b">", &data[opening..]].concat());
        }
        let end = parsed.root_end;
        return Ok([&data[..end], b"  ", &snapping[..], b"\n", &data[end..]].concat());
    };
    let section = compat::child_element(&parsed.doc.root, index);
    if section.self_closing {
        // `<snapping …/>` keeps its attributes.
        let tag = compat::bytes_rstrip(&data[section.start..section.end]);
        let tag = compat::bytes_rstrip(&tag[..tag.len() - 2]);
        let name = section.name.as_bytes();
        return Ok([&data[..section.start], tag, format!(">\n    {barrier}\n  </").as_bytes(), name, b">", &data[section.end..]].concat());
    }
    let at = content_end(data, section.close_start).max(section.start_end);
    Ok([&data[..at], format!("\n    {barrier}").as_bytes(), &data[at..]].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rc.xml template's mouse section of older versions (with Alt+drag),
    /// with the tiling block added to it.
    const CONFIG: &str = r#"<?xml version="1.0"?>
<!-- Keep the rest of this file byte for byte. -->
<labwc_config>
  <touchpad/>
  <mouse>
    <default />
    <!-- Move any window, including fullscreen windows, with Alt+left-drag. -->
    <context name="Frame">
      <mousebind button="A-Left" action="Press">
        <action name="Focus"/>
        <action name="Raise"/>
      </mousebind>
      <mousebind button="A-Left" action="Drag">
        <action name="Move"/>
      </mousebind>
    </context>
    <context name="Root">
      <mousebind button="Right" action="Press">
        <action name="ShowMenu" menu="right-click-menu"/>
      </mousebind>
    </context>
  <!-- Tessel Tiling mouse begin -->
    <context name="Frame">
      <mousebind button="W-Left" action="Drag"><action name="Move"/></mousebind>
    </context>
    <!-- Tessel Tiling mouse end --></mouse>
  <hdrOutputs><output name="DP-2"/></hdrOutputs>
</labwc_config>
"#;

    fn apply(data: &str, mode: &str) -> String {
        let data = data.as_bytes();
        String::from_utf8(with_mode(data, mode, &read_mode(data).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn every_mode_round_trips_and_only_the_block_changes() {
        assert_eq!(read_mode(CONFIG.as_bytes()).unwrap(), "super");
        for mode in ["both", "alt"] {
            let text = apply(CONFIG, mode);
            assert_eq!(read_mode(text.as_bytes()).unwrap(), mode);
            let block = window_drag_xml(mode).unwrap();
            // Last in <mouse>, after the tiling block, on its own line.
            assert!(text.contains(&format!("<!-- Tessel Tiling mouse end -->\n    {block}</mouse>")), "{text}");
            assert_eq!(text.replace(&format!("\n    {block}"), ""), CONFIG);
            // Same mode again: no change. Back to Super: the original file.
            assert_eq!(apply(&text, mode), text);
            assert_eq!(apply(&text, "super"), CONFIG);
            let other = if mode == "both" { "alt" } else { "both" };
            let switched = apply(&text, other);
            assert_eq!(read_mode(switched.as_bytes()).unwrap(), other);
            assert_eq!(switched, apply(CONFIG, other));
        }
        assert_eq!(apply(CONFIG, "super"), CONFIG);
    }

    #[test]
    fn a_super_block_of_older_versions_reads_as_super_and_is_removed() {
        let old = "<!-- Tessel window drag begin: super -->\n    <context name=\"Frame\">\n      <mousebind button=\"A-Left\" action=\"Press\"/>\n    </context>\n    <!-- Tessel window drag end -->";
        let data = CONFIG.replace("<!-- Tessel Tiling mouse end --></mouse>", &format!("<!-- Tessel Tiling mouse end -->\n    {old}</mouse>"));
        assert_eq!(read_mode(data.as_bytes()).unwrap(), "super");
        assert_eq!(apply(&data, "super"), CONFIG);
        assert_eq!(apply(&data, "alt"), apply(CONFIG, "alt"));
    }

    #[test]
    fn a_block_that_is_no_longer_last_moves_to_the_end() {
        let block = window_drag_xml("alt").unwrap();
        let first = CONFIG.replace("  <!-- Tessel Tiling mouse begin -->", &format!("    {block}\n  <!-- Tessel Tiling mouse begin -->"));
        assert_eq!(read_mode(first.as_bytes()).unwrap(), "alt");
        let text = apply(&first, "alt");
        assert!(text.ends_with(&format!("<!-- Tessel Tiling mouse end -->\n    {block}</mouse>\n  <hdrOutputs><output name=\"DP-2\"/></hdrOutputs>\n</labwc_config>\n")), "{text}");
        assert_eq!(text.matches(tessel_core::session_keys::WINDOW_DRAG_BEGIN).count(), 1);
        assert_eq!(text, apply(CONFIG, "alt"));
        assert_eq!(apply(&first, "super"), CONFIG);
    }

    #[test]
    fn indented_closing_tag_and_one_line_sections() {
        let indented = "<labwc_config>\n  <mouse>\n    <default/>\n  </mouse>\n</labwc_config>\n";
        let text = apply(indented, "both");
        assert_eq!(text, format!("<labwc_config>\n  <mouse>\n    <default/>\n    {}\n  </mouse>\n</labwc_config>\n", window_drag_xml("both").unwrap()));
        assert_eq!(apply(&text, "super"), indented);
        let line = "<labwc_config><mouse><default/></mouse></labwc_config>";
        let text = apply(line, "alt");
        assert_eq!(read_mode(text.as_bytes()).unwrap(), "alt");
        assert_eq!(apply(&text, "super"), line);
    }

    #[test]
    fn missing_or_self_closing_sections_get_labwc_defaults() {
        let expected = |mode: &str| format!("<mouse>\n    <default/>\n    {}\n  </mouse>", window_drag_xml(mode).unwrap());
        assert_eq!(apply("<labwc_config>\n  <keyboard/>\n</labwc_config>\n", "both"),
                   format!("<labwc_config>\n  <keyboard/>\n  {}\n</labwc_config>\n", expected("both")));
        assert_eq!(apply("<labwc_config/>", "alt"), format!("<labwc_config>\n  {}\n</labwc_config>", expected("alt")));
        assert_eq!(apply("<labwc_config><mouse /><x/></labwc_config>", "alt"), format!("<labwc_config>{}<x/></labwc_config>", expected("alt")));
        for data in ["<labwc_config/>", "<labwc_config><mouse/></labwc_config>"] {
            assert_eq!(read_mode(data.as_bytes()).unwrap(), "super");
            assert_eq!(apply(data, "super"), data);
        }
        // Back to Super keeps the section, with its defaults.
        let text = apply("<labwc_config><mouse/></labwc_config>", "both");
        assert_eq!(apply(&text, "super"), "<labwc_config><mouse>\n    <default/>\n  </mouse></labwc_config>");
    }

    #[test]
    fn markers_outside_the_mouse_section_are_not_the_block() {
        let block = window_drag_xml("alt").unwrap();
        let data = format!("<labwc_config><!-- {} --><mouse><default/></mouse></labwc_config>", block.replace("-->", "- ->").replace("<!--", "<!- -"));
        assert_eq!(read_mode(data.as_bytes()).unwrap(), "super");
        let outside = format!("<labwc_config>{block}<mouse><default/></mouse></labwc_config>");
        assert_eq!(read_mode(outside.as_bytes()).unwrap(), "super");
    }

    #[test]
    fn broken_blocks_unknown_modes_and_conflicts_are_rejected() {
        let block = window_drag_xml("alt").unwrap();
        for data in [format!("<labwc_config><mouse>{}</mouse></labwc_config>", block.replace("<!-- Tessel window drag end -->", "")),
                     format!("<labwc_config><mouse>{block}{block}</mouse></labwc_config>"),
                     "<labwc_config><mouse/><mouse/></labwc_config>".into(), "<oops/>".into()] {
            assert!(read_mode(data.as_bytes()).unwrap_err().is_value(), "{data}");
            assert!(with_mode(data.as_bytes(), "super", "super").is_err(), "{data}");
        }
        assert!(with_mode(CONFIG.as_bytes(), "ctrl", "super").unwrap_err().is_value());
        let error = with_mode(CONFIG.as_bytes(), "alt", "both").unwrap_err();
        assert!(error.is_runtime() && error.message().contains("changed elsewhere"));
    }
    // ---- <snapping><barrier> ----

    const SNAPPING: &str = r#"<?xml version="1.0"?>
<labwc_config>
  <mouse><default/></mouse>
  <snapping>
    <!-- mine -->
    <range inner="20" outer="10" />
    <cornerRange>40</cornerRange>
  </snapping>
  <hdrOutputs><output name="DP-2"/></hdrOutputs>
</labwc_config>
"#;

    fn barrier(data: &str, pixels: i64) -> String {
        let data = data.as_bytes();
        String::from_utf8(with_barrier(data, pixels, read_barrier(data).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn barrier_default_writes_nothing_and_each_level_round_trips() {
        for data in [SNAPPING, CONFIG] {
            assert_eq!(read_barrier(data.as_bytes()).unwrap(), BARRIER_DEFAULT);
            assert_eq!(barrier(data, BARRIER_DEFAULT), data);
            for (pixels, _) in BARRIER_CHOICES {
                let text = barrier(data, pixels);
                assert_eq!(read_barrier(text.as_bytes()).unwrap(), pixels, "{text}");
                assert_eq!(text.matches("<barrier>").count(), usize::from(pixels != BARRIER_DEFAULT), "{text}");
                // Same level again: no change. Back to the default: the original file.
                assert_eq!(barrier(&text, pixels), text);
                assert_eq!(barrier(&text, BARRIER_DEFAULT), data, "{text}");
                for (other, _) in BARRIER_CHOICES {
                    assert_eq!(barrier(&text, other), barrier(data, other));
                }
            }
        }
        assert_eq!(BARRIER_CHOICES.map(|(p, _)| p), [0, 50, 100, 200]);
    }

    #[test]
    fn barrier_keeps_the_other_snapping_children() {
        let text = barrier(SNAPPING, 200);
        assert_eq!(text, SNAPPING.replace("<cornerRange>40</cornerRange>\n", "<cornerRange>40</cornerRange>\n    <barrier>200</barrier>\n"));
        let text = barrier(&text, 0);
        assert!(text.contains("<range inner=\"20\" outer=\"10\" />\n    <cornerRange>40</cornerRange>\n    <barrier>0</barrier>\n  </snapping>"), "{text}");
        // The section stays when it holds something else.
        assert_eq!(barrier(&text, BARRIER_DEFAULT), SNAPPING);
        // A file without a section gets one, which goes again at the default.
        let text = barrier(CONFIG, 50);
        assert!(text.ends_with("</hdrOutputs>\n  <snapping>\n    <barrier>50</barrier>\n  </snapping>\n</labwc_config>\n"), "{text}");
        assert_eq!(barrier(&text, BARRIER_DEFAULT), CONFIG);
        // A user's barrier, in the middle and with another case, is replaced in place.
        let mine = SNAPPING.replace("<cornerRange>", "<Barrier> 300 </Barrier><cornerRange>");
        assert_eq!(read_barrier(mine.as_bytes()).unwrap(), 300);
        assert_eq!(barrier(&mine, 50), SNAPPING.replace("<cornerRange>", "<barrier>50</barrier><cornerRange>"));
        assert_eq!(barrier(&mine, BARRIER_DEFAULT), SNAPPING.replace("\n    <cornerRange>", "<cornerRange>"));
    }

    #[test]
    fn barrier_in_self_closing_empty_and_one_line_sections() {
        assert_eq!(barrier("<labwc_config><snapping/></labwc_config>", 0),
                   "<labwc_config><snapping>\n    <barrier>0</barrier>\n  </snapping></labwc_config>");
        assert_eq!(barrier("<labwc_config><snapping x=\"1\" /></labwc_config>", 200),
                   "<labwc_config><snapping x=\"1\">\n    <barrier>200</barrier>\n  </snapping></labwc_config>");
        assert_eq!(barrier("<labwc_config><snapping></snapping></labwc_config>", 50),
                   "<labwc_config><snapping>\n    <barrier>50</barrier></snapping></labwc_config>");
        assert_eq!(barrier("<labwc_config/>", 0), "<labwc_config>\n  <snapping>\n    <barrier>0</barrier>\n  </snapping>\n</labwc_config>");
        let line = "<labwc_config><snapping><range inner=\"5\"/></snapping></labwc_config>";
        let text = barrier(line, 200);
        assert_eq!(read_barrier(text.as_bytes()).unwrap(), 200);
        assert_eq!(barrier(&text, BARRIER_DEFAULT), line);
        // A negative value reads as off, as tessel-wc reads it.
        assert_eq!(read_barrier(b"<labwc_config><snapping><barrier>-5</barrier></snapping></labwc_config>").unwrap(), 0);
    }

    #[test]
    fn malformed_barriers_and_conflicts_are_rejected() {
        for data in ["<labwc_config><snapping><barrier>soft</barrier></snapping></labwc_config>",
                     "<labwc_config><snapping><barrier></barrier></snapping></labwc_config>",
                     "<labwc_config><snapping><barrier>50px</barrier></snapping></labwc_config>",
                     "<labwc_config><snapping><barrier><x/>5</barrier></snapping></labwc_config>",
                     "<labwc_config><snapping><barrier>5</barrier><barrier>6</barrier></snapping></labwc_config>",
                     "<labwc_config><snapping/><snapping/></labwc_config>", "<oops/>"] {
            assert!(read_barrier(data.as_bytes()).unwrap_err().is_value(), "{data}");
            assert!(with_barrier(data.as_bytes(), 0, BARRIER_DEFAULT).is_err(), "{data}");
        }
        assert!(with_barrier(SNAPPING.as_bytes(), -1, BARRIER_DEFAULT).unwrap_err().is_value());
        let error = with_barrier(SNAPPING.as_bytes(), 0, 200).unwrap_err();
        assert!(error.is_runtime() && error.message().contains("changed elsewhere"));
        // The window drag mode and the barrier are separate.
        let both = barrier(&apply(CONFIG, "alt"), 0);
        assert_eq!(read_mode(both.as_bytes()).unwrap(), "alt");
        assert_eq!(read_barrier(both.as_bytes()).unwrap(), 0);
    }
}
