//! Default job options of a queue (paper size, two-sided, colour, quality):
//! decoding from Get-Printer-Attributes, encoding for CUPS-Add-Modify-Printer
//! and human labels.

use crate::ipp::Attrs;
use tessel_core::tr;

/// Supported values and the queue's current default for one option.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionChoice {
    pub supported: Vec<String>,
    pub default: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrinterOptions {
    /// PWG media names (`iso_a4_210x297mm`, `na_letter_8.5x11in`, …).
    pub media: OptionChoice,
    /// `one-sided`, `two-sided-long-edge`, `two-sided-short-edge`.
    pub sides: OptionChoice,
    /// `print-color-mode`: `color`, `monochrome`, `auto`, …
    pub color_mode: OptionChoice,
    /// `print-quality` as keywords `draft`, `normal`, `high` (IPP enums 3/4/5).
    pub quality: OptionChoice,
}

/// IPP option names in the order [`PrinterOptions`] lists them.
pub const OPTION_NAMES: [&str; 4] = ["media", "sides", "print-color-mode", "print-quality"];

/// Attributes to request with Get-Printer-Attributes.
pub const REQUESTED: [&str; 8] = ["media-supported", "media-default", "sides-supported", "sides-default",
                                  "print-color-mode-supported", "print-color-mode-default",
                                  "print-quality-supported", "print-quality-default"];

pub fn quality_keyword(value: i32) -> Option<&'static str> {
    match value {
        3 => Some("draft"),
        4 => Some("normal"),
        5 => Some("high"),
        _ => None,
    }
}

pub fn quality_enum(value: &str) -> Option<i32> {
    match value {
        "draft" | "3" => Some(3),
        "normal" | "4" => Some(4),
        "high" | "5" => Some(5),
        _ => None,
    }
}

impl PrinterOptions {
    pub fn from_attrs(attrs: &Attrs) -> Self {
        let keywords = |name: &str| OptionChoice {
            supported: attrs.strs(&format!("{name}-supported")),
            default: attrs.str(&format!("{name}-default")).filter(|v| !v.is_empty() && *v != "none").map(str::to_owned),
        };
        let quality = OptionChoice {
            supported: attrs.ints("print-quality-supported").into_iter().filter_map(quality_keyword).map(str::to_owned).collect(),
            default: attrs.int("print-quality-default").and_then(quality_keyword).map(str::to_owned)
                // Some servers report the default as a string (e.g. cupsd echoing a stored option).
                .or_else(|| attrs.str("print-quality-default").and_then(quality_enum).and_then(quality_keyword).map(str::to_owned)),
        };
        Self { media: keywords("media"), sides: keywords("sides"), color_mode: keywords("print-color-mode"), quality }
    }

    pub fn get(&self, option: &str) -> Option<&OptionChoice> {
        match option {
            "media" => Some(&self.media),
            "sides" => Some(&self.sides),
            "print-color-mode" => Some(&self.color_mode),
            "print-quality" => Some(&self.quality),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, option: &str) -> Option<&mut OptionChoice> {
        match option {
            "media" => Some(&mut self.media),
            "sides" => Some(&mut self.sides),
            "print-color-mode" => Some(&mut self.color_mode),
            "print-quality" => Some(&mut self.quality),
            _ => None,
        }
    }
}

/// How one `<option>-default` value is sent to cupsd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncodedDefault {
    Enum(i32),
    Integer(i32),
    Keyword(String),
}

/// `print-quality`/`orientation-requested`/`finishings` are enums, `copies`
/// / `number-up` integers, everything else keywords.
pub fn encode_default(option: &str, value: &str) -> Option<EncodedDefault> {
    match option {
        "print-quality" => quality_enum(value).map(EncodedDefault::Enum),
        "orientation-requested" | "finishings" => value.parse().ok().map(EncodedDefault::Enum),
        "copies" | "number-up" => value.parse().ok().map(EncodedDefault::Integer),
        _ if !value.is_empty() && !value.chars().any(char::is_control) => Some(EncodedDefault::Keyword(value.to_owned())),
        _ => None,
    }
}

fn prettify(keyword: &str) -> String {
    let words: Vec<String> = keyword.split(['-', '_']).filter(|w| !w.is_empty()).map(|word| {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => String::new(),
        }
    }).collect();
    words.join(" ")
}

/// Paper size label for a PWG 5101.1 media name.
pub fn media_label(name: &str) -> String {
    let well_known = |size: &str| -> Option<String> {
        Some(match size {
            "a0" | "a1" | "a2" | "a3" | "a4" | "a5" | "a6" | "a7" | "b4" | "b5" | "b6" | "c4" | "c5" | "c6" | "dl"
                => size.to_uppercase(),
            "letter" => tr!("Letter"),
            "legal" => tr!("Legal"),
            "executive" => tr!("Executive"),
            "ledger" => tr!("Ledger"),
            "tabloid" => tr!("Tabloid"),
            "number-10" => tr!("Envelope #10"),
            "monarch" => tr!("Envelope Monarch"),
            "index-4x6" => tr!("Photo 4×6 in"),
            "index-5x8" => tr!("Index card 5×8 in"),
            "5x7" => tr!("Photo 5×7 in"),
            "govt-letter" => tr!("Government Letter"),
            "invoice" => tr!("Statement"),
            "hagaki" => tr!("Postcard (Hagaki)"),
            "l" => tr!("Photo L"),
            _ => return None,
        })
    };
    let parts: Vec<&str> = name.split('_').collect();
    if parts.len() >= 3 {
        let class = parts[0];
        let size = parts[1..parts.len() - 1].join("_");
        let dims = parts[parts.len() - 1];
        let pretty_dims = dims.strip_suffix("mm").map(|d| (d, "mm")).or_else(|| dims.strip_suffix("in").map(|d| (d, "in")))
            .map(|(d, unit)| format!("{} {unit}", d.replace('x', "×")));
        if class == "custom" {
            return match pretty_dims {
                Some(dims) => tr!("Custom ({dims})", dims = dims),
                None => tr!("Custom"),
            };
        }
        let envelope = size.starts_with("env-") || size.contains("envelope");
        let size_key = size.strip_prefix("env-").unwrap_or(&size);
        if let Some(label) = well_known(size_key) {
            return if envelope && !matches!(size_key, "number-10" | "monarch") { tr!("Envelope {size}", size = label) } else { label };
        }
        let base = prettify(&size);
        return match pretty_dims {
            Some(dims) if !base.is_empty() => format!("{base} ({dims})"),
            Some(dims) => dims,
            None => base,
        };
    }
    if let Some(label) = well_known(&name.to_ascii_lowercase()) {
        return label;
    }
    prettify(name)
}

pub fn sides_label(value: &str) -> String {
    match value {
        "one-sided" => tr!("One-sided"),
        "two-sided-long-edge" => tr!("Two-sided (long edge)"),
        "two-sided-short-edge" => tr!("Two-sided (short edge)"),
        other => prettify(other),
    }
}

pub fn color_mode_label(value: &str) -> String {
    match value {
        "color" => tr!("Color"),
        "monochrome" | "process-monochrome" => tr!("Black and white"),
        "auto" => tr!("Automatic"),
        "auto-monochrome" => tr!("Automatic (black and white)"),
        "bi-level" | "process-bi-level" => tr!("Black and white (no gray)"),
        "highlight" => tr!("Highlight color"),
        other => prettify(other),
    }
}

pub fn quality_label(value: &str) -> String {
    match quality_enum(value) {
        Some(3) => tr!("Draft"),
        Some(4) => tr!("Normal"),
        Some(5) => tr!("High"),
        _ => prettify(value),
    }
}

/// Label for any value of one of [`OPTION_NAMES`].
pub fn option_value_label(option: &str, value: &str) -> String {
    match option {
        "media" => media_label(value),
        "sides" => sides_label(value),
        "print-color-mode" => color_mode_label(value),
        "print-quality" => quality_label(value),
        _ => prettify(value),
    }
}

pub fn option_label(option: &str) -> String {
    match option {
        "media" => tr!("Paper size"),
        "sides" => tr!("Two-sided"),
        "print-color-mode" => tr!("Color"),
        "print-quality" => tr!("Quality"),
        other => prettify(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipp::IppValue;

    #[test]
    fn media_labels() {
        assert_eq!(media_label("iso_a4_210x297mm"), "A4");
        assert_eq!(media_label("iso_a3_297x420mm"), "A3");
        assert_eq!(media_label("na_letter_8.5x11in"), "Letter");
        assert_eq!(media_label("na_legal_8.5x14in"), "Legal");
        assert_eq!(media_label("na_number-10_4.125x9.5in"), "Envelope #10");
        assert_eq!(media_label("iso_dl_110x220mm"), "DL");
        assert_eq!(media_label("na_index-4x6_4x6in"), "Photo 4×6 in");
        assert_eq!(media_label("jpn_hagaki_100x148mm"), "Postcard (Hagaki)");
        assert_eq!(media_label("iso_c5_162x229mm"), "C5");
        assert_eq!(media_label("om_small-photo_100x150mm"), "Small Photo (100×150 mm)");
        assert_eq!(media_label("custom_min_3x5in"), "Custom (3×5 in)");
        assert_eq!(media_label("A4"), "A4");
        assert_eq!(media_label("Letter"), "Letter");
        assert_eq!(media_label("photo-glossy"), "Photo Glossy");
    }

    #[test]
    fn other_labels() {
        assert_eq!(sides_label("one-sided"), "One-sided");
        assert_eq!(sides_label("two-sided-long-edge"), "Two-sided (long edge)");
        assert_eq!(sides_label("two-sided-short-edge"), "Two-sided (short edge)");
        assert_eq!(color_mode_label("monochrome"), "Black and white");
        assert_eq!(color_mode_label("color"), "Color");
        assert_eq!(color_mode_label("auto"), "Automatic");
        assert_eq!(color_mode_label("something-new"), "Something New");
        assert_eq!(quality_label("high"), "High");
        assert_eq!(quality_label("3"), "Draft");
        assert_eq!(option_value_label("print-quality", "normal"), "Normal");
        assert_eq!(option_label("media"), "Paper size");
    }

    #[test]
    fn decode_and_encode() {
        let attrs = Attrs::new()
            .with("media-supported", [IppValue::Str("iso_a4_210x297mm".into()), IppValue::Str("na_letter_8.5x11in".into())])
            .with("media-default", [IppValue::Str("iso_a4_210x297mm".into())])
            .with("sides-supported", [IppValue::Str("one-sided".into()), IppValue::Str("two-sided-long-edge".into())])
            .with("sides-default", [IppValue::Str("one-sided".into())])
            .with("print-color-mode-supported", [IppValue::Str("monochrome".into())])
            .with("print-color-mode-default", [IppValue::Str("monochrome".into())])
            .with("print-quality-supported", [IppValue::Int(3), IppValue::Int(4), IppValue::Int(5), IppValue::Int(9)])
            .with("print-quality-default", [IppValue::Int(4)]);
        let options = PrinterOptions::from_attrs(&attrs);
        assert_eq!(options.media.supported.len(), 2);
        assert_eq!(options.media.default.as_deref(), Some("iso_a4_210x297mm"));
        assert_eq!(options.sides.default.as_deref(), Some("one-sided"));
        assert_eq!(options.quality.supported, vec!["draft", "normal", "high"]);
        assert_eq!(options.quality.default.as_deref(), Some("normal"));
        assert_eq!(options.get("print-color-mode").unwrap().default.as_deref(), Some("monochrome"));
        assert!(options.get("nope").is_none());
        let empty = PrinterOptions::from_attrs(&Attrs::new().with("sides-default", [IppValue::Str("none".into())]));
        assert_eq!(empty, PrinterOptions::default());
        let string_quality = PrinterOptions::from_attrs(&Attrs::new().with("print-quality-default", [IppValue::Str("5".into())]));
        assert_eq!(string_quality.quality.default.as_deref(), Some("high"));

        assert_eq!(encode_default("print-quality", "high"), Some(EncodedDefault::Enum(5)));
        assert_eq!(encode_default("print-quality", "best"), None);
        assert_eq!(encode_default("copies", "2"), Some(EncodedDefault::Integer(2)));
        assert_eq!(encode_default("sides", "one-sided"), Some(EncodedDefault::Keyword("one-sided".into())));
        assert_eq!(encode_default("media", ""), None);
    }
}
