//! The test patterns of `hdr-pattern` (src/bin/hdr-pattern.rs): what each field
//! shows, in 10-bit XRGB2101010 pixels, and how its value is adjusted. Kept apart
//! from the Wayland client so the pictures can be tested without a compositor.

/// The fields `hdr-pattern` is run with (contracts/tessel-hdr-calibration.md §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Black,
    Peak,
    FullFrame,
    White,
    SdrSrgb,
    Sdr709,
}

impl Field {
    pub fn parse(text: &str) -> Option<Field> {
        Some(match text {
            "black" => Field::Black,
            "peak" => Field::Peak,
            "fullFrame" => Field::FullFrame,
            "white" => Field::White,
            "sdr-srgb" => Field::SdrSrgb,
            "sdr-709" => Field::Sdr709,
            _ => return None,
        })
    }

    pub fn is_reference(self) -> bool {
        matches!(self, Field::SdrSrgb | Field::Sdr709)
    }

    /// The `encoding` of the result, as the window expects it.
    pub fn encoding(self) -> &'static str {
        match self {
            Field::SdrSrgb => "SRGB-10",
            Field::Sdr709 => "BT709-BT1886-10",
            _ => "BT2020-PQ-10",
        }
    }

    /// The range of the window's spin button for this field.
    pub fn range(self) -> (f64, f64) {
        match self {
            Field::Black => (0.0, 19.0),
            Field::Peak => (40.0, 10000.0),
            Field::FullFrame => (20.0, 10000.0),
            Field::White => (20.0, 500.0),
            Field::SdrSrgb | Field::Sdr709 => (20.0, 500.0),
        }
    }

    fn step(self) -> f64 {
        match self {
            Field::Black => 0.005,
            Field::Peak | Field::FullFrame => 10.0,
            Field::White => 5.0,
            Field::SdrSrgb | Field::Sdr709 => 0.0,
        }
    }

    /// `value` moved by `steps` (negative: down), within the range. Big steps
    /// (Page Up/Down) are ten small ones. The reference patterns do not adjust.
    pub fn adjust(self, value: f64, steps: f64) -> f64 {
        let (low, high) = self.range();
        let moved = value + self.step() * steps;
        // Thousandths for black, whole steps otherwise: no float drift in the result.
        let rounded = if self == Field::Black { (moved * 1000.0).round() / 1000.0 } else { (moved / self.step()).round() * self.step() };
        if self.is_reference() { value } else { rounded.clamp(low, high) }
    }

    pub fn title(self) -> &'static str {
        match self {
            Field::Black => "Black level",
            Field::Peak => "Peak brightness",
            Field::FullFrame => "Full-screen brightness",
            Field::White => "SDR white",
            Field::SdrSrgb => "sRGB reference",
            Field::Sdr709 => "Rec.709 reference",
        }
    }

    /// What to look for, then the keys.
    pub fn instructions(self) -> [&'static str; 2] {
        match self {
            Field::Black => ["Lower the value until the square in the middle just disappears into the black around it.",
                             "Arrows or wheel: adjust · Page Up/Down: faster · Enter: accept · Escape: cancel · H: hide"],
            Field::Peak => ["Raise the value until the square in the middle just disappears into the bright frame around it.",
                            "Arrows or wheel: adjust · Page Up/Down: faster · Enter: accept · Escape: cancel · H: hide"],
            Field::FullFrame => ["Raise the value until the square in the middle just disappears into the bright screen around it.",
                                 "Arrows or wheel: adjust · Page Up/Down: faster · Enter: accept · Escape: cancel · H: hide"],
            Field::White => ["Set the square to the brightness that white paper or a white web page should have.",
                             "Arrows or wheel: adjust · Page Up/Down: faster · Enter: accept · Escape: cancel · H: hide"],
            Field::SdrSrgb | Field::Sdr709 => ["SDR colours at the applied SDR white: white, red, green, blue and a grey ramp.",
                                               "Enter: close · Escape: cancel · H: hide"],
        }
    }
}

/// Space between the help panel and the screen's bottom edge.
pub const HELP_MARGIN: u32 = 20;

/// Height of the help panel (title and two lines of instructions).
pub fn help_panel_height(height: u32) -> u32 {
    130u32.min(height / 3)
}

/// The band at the bottom of the screen the help panel covers; patterns keep
/// what is to be judged above it.
pub fn help_band(height: u32) -> u32 {
    help_panel_height(height) + 2 * HELP_MARGIN
}

/// SMPTE ST 2084 (PQ): the 10-bit full-range code of a luminance in nits.
pub fn pq_code(nits: f64) -> u32 {
    let (m1, m2) = (2610.0 / 16384.0, 2523.0 / 4096.0 * 128.0);
    let (c1, c2, c3) = (3424.0 / 4096.0, 2413.0 / 4096.0 * 32.0, 2392.0 / 4096.0 * 32.0);
    let y: f64 = (nits / 10000.0).clamp(0.0, 1.0);
    let p = y.powf(m1);
    let signal = ((c1 + c2 * p) / (1.0 + c3 * p)).powf(m2);
    (signal * 1023.0).round().clamp(0.0, 1023.0) as u32
}

/// An XRGB2101010 pixel.
pub fn pixel(r: u32, g: u32, b: u32) -> u32 {
    (r.min(1023) << 20) | (g.min(1023) << 10) | b.min(1023)
}

fn grey(code: u32) -> u32 {
    pixel(code, code, code)
}

/// A rectangle (x, y, width, height) centred in a `width`×`height` picture,
/// its side `fraction` of the shorter edge.
fn centred_square(width: u32, height: u32, fraction: f64) -> (u32, u32, u32, u32) {
    let side = ((f64::from(width.min(height)) * fraction).round() as u32).max(2);
    ((width.saturating_sub(side)) / 2, (height.saturating_sub(side)) / 2, side, side)
}

fn fill(pixels: &mut [u32], width: u32, rect: (u32, u32, u32, u32), value: u32) {
    let (x, y, w, h) = rect;
    for row in y..y + h {
        let start = (row * width + x) as usize;
        if let Some(line) = pixels.get_mut(start..start + w as usize) {
            line.fill(value);
        }
    }
}

/// The picture of `field` at `nits`, `width`×`height` XRGB2101010 pixels, row by row.
/// The value under test always covers the middle of the screen.
pub fn render(field: Field, nits: f64, width: u32, height: u32) -> Vec<u32> {
    let mut pixels = vec![0u32; (width * height) as usize];
    let patch = grey(pq_code(nits));
    match field {
        // The square on true black.
        Field::Black => fill(&mut pixels, width, centred_square(width, height, 0.4), patch),
        // A small window (no full-screen dimming): a 10000 nit frame around the square.
        Field::Peak => {
            fill(&mut pixels, width, centred_square(width, height, 0.5), grey(1023));
            fill(&mut pixels, width, centred_square(width, height, 0.25), patch);
        }
        // The whole screen at 10000 nits around the square.
        Field::FullFrame => {
            pixels.fill(grey(1023));
            fill(&mut pixels, width, centred_square(width, height, 0.4), patch);
        }
        // The square on a dim (5 nit) surround, as a white page would be seen.
        Field::White => {
            pixels.fill(grey(pq_code(5.0)));
            fill(&mut pixels, width, centred_square(width, height, 0.4), patch);
        }
        // White, red, green and blue around the middle, a grey ramp above.
        Field::SdrSrgb | Field::Sdr709 => {
            pixels.fill(grey(0));
            let (x, y, side, _) = centred_square(width, height, 0.5);
            let half = side / 2;
            fill(&mut pixels, width, (x, y, half, half), grey(1023));
            fill(&mut pixels, width, (x + half, y, side - half, half), pixel(1023, 0, 0));
            fill(&mut pixels, width, (x, y + half, half, side - half), pixel(0, 1023, 0));
            fill(&mut pixels, width, (x + half, y + half, side - half, side - half), pixel(0, 0, 1023));
            // The ramp is above the square: the help panel is at the bottom.
            let ramp_height = height / 12;
            let ramp_top = y.saturating_sub(height / 40 + ramp_height);
            let (ramp_left, ramp_width) = (width / 10, width - width / 5);
            for step in 0..16u32 {
                let left = ramp_left + ramp_width * step / 16;
                let right = ramp_left + ramp_width * (step + 1) / 16;
                fill(&mut pixels, width, (left, ramp_top, right - left, ramp_height), grey(1023 * step / 15));
            }
        }
    }
    pixels
}

/// Draws `overlay` (premultiplied ARGB32 rows of `overlay_width`, the help text)
/// into `pixels` at (`left`, `top`): on a black panel, the text at `text_code`.
pub fn draw_overlay(pixels: &mut [u32], width: u32, overlay: &[u8], overlay_width: u32, overlay_height: u32, stride: usize,
                    left: u32, top: u32, text_code: u32) {
    for row in 0..overlay_height {
        let y = top + row;
        for column in 0..overlay_width {
            let x = left + column;
            if x >= width {
                break;
            }
            let Some(target) = pixels.get_mut((y * width + x) as usize) else { return };
            // Little-endian premultiplied ARGB32: B G R A. Text is white, so any channel is its coverage.
            let coverage = u32::from(overlay[row as usize * stride + column as usize * 4 + 1]);
            *target = grey(text_code * coverage / 255);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(pixels: &[u32], width: u32, x: u32, y: u32) -> u32 {
        pixels[(y * width + x) as usize]
    }

    #[test]
    fn pq_codes_follow_st_2084() {
        assert_eq!(pq_code(0.0), 0);
        assert_eq!(pq_code(10000.0), 1023);
        // The compositor's test server checks 400 nits as code 668.
        assert_eq!(pq_code(400.0), 668);
        assert_eq!(pq_code(100.0), 520);
        assert_eq!(pq_code(1000.0), 769);
        assert!(pq_code(0.05) > 0);
    }

    #[test]
    fn the_value_under_test_covers_the_middle_of_every_pattern() {
        for field in [Field::Black, Field::Peak, Field::FullFrame, Field::White] {
            let pixels = render(field, 400.0, 1280, 720);
            // The point the compositor's test server reads.
            assert_eq!(at(&pixels, 1280, 680, 400) & 1023, 668, "{field:?}");
            assert_eq!(at(&pixels, 1280, 640, 360), grey(668), "{field:?}");
        }
        let peak = render(Field::Peak, 400.0, 1280, 720);
        assert_eq!(at(&peak, 1280, 470, 190), grey(1023), "the bright frame");
        assert_eq!(at(&peak, 1280, 10, 10), 0, "black outside the window");
        let full = render(Field::FullFrame, 400.0, 1280, 720);
        assert_eq!(at(&full, 1280, 10, 10), grey(1023));
        let black = render(Field::Black, 0.1, 1280, 720);
        assert_eq!(at(&black, 1280, 10, 10), 0);
        assert_eq!(at(&black, 1280, 640, 360), grey(pq_code(0.1)));
    }

    #[test]
    fn the_help_panel_covers_nothing_to_be_judged() {
        // The help panel sits at the bottom centre; what is judged stays above it.
        for (width, height) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160), (1920, 1200), (3440, 1440), (1280, 1024)] {
            let band_top = height - help_band(height);
            for field in [Field::Black, Field::Peak, Field::FullFrame, Field::White] {
                let pixels = render(field, 400.0, width, height);
                let patch = grey(pq_code(400.0));
                for y in band_top..height {
                    assert_ne!(at(&pixels, width, width / 2, y), patch, "{field:?} {width}x{height} row {y}");
                }
            }
            for field in [Field::SdrSrgb, Field::Sdr709] {
                let pixels = render(field, 100.0, width, height);
                for y in band_top..height {
                    for x in (0..width).step_by(7) {
                        assert_eq!(at(&pixels, width, x, y), 0, "{field:?} {width}x{height} ({x}, {y})");
                    }
                }
                // The ramp is still there, above the square.
                let above_square = (height - width.min(height) / 2) / 2 - height / 40 - 2;
                assert_ne!(at(&pixels, width, width - width / 10 - 2, above_square), 0, "{width}x{height} ramp");
            }
        }
    }

    #[test]
    fn the_sdr_references_show_full_colours() {
        for field in [Field::SdrSrgb, Field::Sdr709] {
            let pixels = render(field, 203.0, 1280, 720);
            // The test server expects full blue there.
            assert_eq!(at(&pixels, 1280, 680, 400), 1023);
            assert_eq!(at(&pixels, 1280, 600, 300), grey(1023));
            assert_eq!(at(&pixels, 1280, 680, 300), pixel(1023, 0, 0));
            assert_eq!(at(&pixels, 1280, 600, 400), pixel(0, 1023, 0));
        }
        // Odd and tiny sizes draw without panicking.
        for (w, h) in [(1, 1), (3, 2), (641, 359), (3840, 2160)] {
            assert_eq!(render(Field::SdrSrgb, 203.0, w, h).len(), (w * h) as usize);
            assert_eq!(render(Field::Peak, 203.0, w, h).len(), (w * h) as usize);
        }
    }

    #[test]
    fn values_move_in_steps_within_the_window_s_ranges() {
        assert_eq!(Field::Peak.adjust(400.0, 1.0), 410.0);
        assert_eq!(Field::Peak.adjust(400.0, -10.0), 300.0);
        assert_eq!(Field::Peak.adjust(45.0, -1.0), 40.0);
        assert_eq!(Field::Peak.adjust(9995.0, 10.0), 10000.0);
        assert_eq!(Field::White.adjust(203.0, 1.0), 210.0, "back on the step grid");
        assert_eq!(Field::White.adjust(500.0, 1.0), 500.0);
        assert_eq!(Field::Black.adjust(0.1, 1.0), 0.105);
        assert_eq!(Field::Black.adjust(0.0, -1.0), 0.0);
        assert_eq!(Field::FullFrame.adjust(20.0, -1.0), 20.0);
        assert_eq!(Field::SdrSrgb.adjust(203.0, 5.0), 203.0);
    }

    #[test]
    fn fields_and_encodings_match_the_window() {
        for (name, encoding) in [("black", "BT2020-PQ-10"), ("peak", "BT2020-PQ-10"), ("fullFrame", "BT2020-PQ-10"),
                                 ("white", "BT2020-PQ-10"), ("sdr-srgb", "SRGB-10"), ("sdr-709", "BT709-BT1886-10")] {
            assert_eq!(Field::parse(name).unwrap().encoding(), encoding);
        }
        assert_eq!(Field::parse("Peak"), None);
    }

    #[test]
    fn the_overlay_is_drawn_inside_the_picture_only() {
        let mut pixels = vec![grey(1023); 20 * 10];
        // A 4×2 overlay: full coverage in its first column, none elsewhere.
        let mut overlay = vec![0u8; 4 * 4 * 2];
        for row in 0..2 {
            overlay[row * 16..row * 16 + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
        draw_overlay(&mut pixels, 20, &overlay, 4, 2, 16, 18, 8, 520);
        assert_eq!(pixels[8 * 20 + 18], grey(520));
        assert_eq!(pixels[8 * 20 + 19], 0, "the panel is black");
        assert_eq!(pixels[9 * 20 + 18], grey(520));
        assert_eq!(pixels[7 * 20 + 18], grey(1023), "untouched outside");
    }
}
