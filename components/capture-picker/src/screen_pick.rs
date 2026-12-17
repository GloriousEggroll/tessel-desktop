//! `tessel-capture-picker --pick-color` and `--select-area`: the Screenshot portal's own
//! screen colour picker and area selection (xdg-desktop-portal-tessel's PickColor and
//! interactive Screenshot). This file holds the parts without GTK: arguments, the frozen
//! screen images, the pointer → physical pixel mapping and the output formats.
//! The overlay itself is `screen_pick_ui.rs`.
//!
//! Exit status: 0 picked/selected (one line on stdout), 1 cancelled, 2 error.

use std::path::PathBuf;

pub const EXIT_PICKED: i32 = 0;
pub const EXIT_CANCELLED: i32 = 1;
pub const EXIT_ERROR: i32 = 2;

/// Seconds after which an untouched overlay cancels itself (like capture's area selection).
pub const TIMEOUT_SECONDS: u32 = 120;

/// Physical pixels on each side of the magnifier (odd: the picked pixel is the centre).
pub const MAGNIFIER_PIXELS: i32 = 11;

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    /// Print `R G B` (0–255) of the pixel the user clicks.
    PickColor,
    /// Print `X,Y WxH` (global logical layout, slurp's format); with `png`, also write the
    /// selected part of the frozen screen there.
    SelectArea { png: Option<PathBuf> },
}

/// `None`: not a screen mode (the dmenu chooser handles the arguments).
pub fn parse_args(args: &[String]) -> Option<Result<Mode, String>> {
    let first = args.first()?;
    match first.as_str() {
        "--pick-color" => Some(if args.len() == 1 { Ok(Mode::PickColor) } else { Err("--pick-color takes no arguments".into()) }),
        "--select-area" => Some(match &args[1..] {
            [] => Ok(Mode::SelectArea { png: None }),
            [flag, path] if flag == "--png" && !path.is_empty() => Ok(Mode::SelectArea { png: Some(PathBuf::from(path)) }),
            _ => Err("usage: --select-area [--png FILE]".into()),
        }),
        _ => None,
    }
}

/// An 8-bit RGB image (one output, frozen before the overlay appears).
#[derive(Clone, Debug, PartialEq)]
pub struct Frozen {
    pub width: u32,
    pub height: u32,
    /// Rows of `width * 3` bytes, no padding.
    pub rgb: Vec<u8>,
}

impl Frozen {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = (y as usize * self.width as usize + x as usize) * 3;
        Some([self.rgb[index], self.rgb[index + 1], self.rgb[index + 2]])
    }

    /// The `(x, y, w, h)` part (already clamped by the caller).
    pub fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Frozen {
        let (x, y) = (x.min(self.width), y.min(self.height));
        let width = width.min(self.width - x);
        let height = height.min(self.height - y);
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for row in y..y + height {
            let start = (row as usize * self.width as usize + x as usize) * 3;
            rgb.extend_from_slice(&self.rgb[start..start + width as usize * 3]);
        }
        Frozen { width, height, rgb }
    }
}

fn ppm_token<'a>(data: &'a [u8], position: &mut usize) -> Option<&'a [u8]> {
    loop {
        while *position < data.len() && data[*position].is_ascii_whitespace() {
            *position += 1;
        }
        if *position < data.len() && data[*position] == b'#' {
            while *position < data.len() && data[*position] != b'\n' {
                *position += 1;
            }
            continue;
        }
        break;
    }
    let start = *position;
    while *position < data.len() && !data[*position].is_ascii_whitespace() {
        *position += 1;
    }
    (start < *position).then(|| &data[start..*position])
}

/// A binary PPM (`P6`), as `grim -t ppm` writes it. 16-bit samples are reduced to 8 bits.
pub fn parse_ppm(data: &[u8]) -> Result<Frozen, String> {
    let mut position = 0;
    let number = |position: &mut usize| -> Result<u32, String> {
        let token = ppm_token(data, position).ok_or("truncated PPM header")?;
        std::str::from_utf8(token).ok().and_then(|text| text.parse().ok()).ok_or_else(|| "invalid PPM header".to_owned())
    };
    if ppm_token(data, &mut position) != Some(b"P6") {
        return Err("not a binary PPM image".into());
    }
    let (width, height, max) = (number(&mut position)?, number(&mut position)?, number(&mut position)?);
    if width == 0 || height == 0 || max == 0 || max > 65535 {
        return Err("invalid PPM size".into());
    }
    position += 1; // the single whitespace byte after maxval
    let samples = width as usize * height as usize * 3;
    let wide = max > 255;
    let needed = samples * if wide { 2 } else { 1 };
    let body = data.get(position..position + needed).ok_or("truncated PPM image")?;
    let rgb = if wide {
        body.chunks_exact(2).map(|pair| ((u16::from_be_bytes([pair[0], pair[1]]) as u32 * 255 + max / 2) / max) as u8).collect()
    } else if max == 255 {
        body.to_vec()
    } else {
        body.iter().map(|&value| ((value as u32 * 255 + max / 2) / max) as u8).collect()
    };
    Ok(Frozen { width, height, rgb })
}

/// The physical pixel under logical point `(x, y)` of a monitor `logical` in size whose frozen
/// image is `image` pixels (fractional scales: 853 logical → 1280 physical at 1.5).
pub fn physical_pixel(x: f64, y: f64, logical: (i32, i32), image: (u32, u32)) -> (u32, u32) {
    let axis = |value: f64, logical: i32, physical: u32| -> u32 {
        if logical <= 0 || physical == 0 {
            return 0;
        }
        let scaled = (value * physical as f64 / logical as f64).floor();
        scaled.clamp(0.0, (physical - 1) as f64) as u32
    };
    (axis(x, logical.0, image.0), axis(y, logical.1, image.1))
}

/// The logical rectangle `(x, y, w, h)` physical pixel `(px, py)` covers.
pub fn pixel_bounds(px: u32, py: u32, logical: (i32, i32), image: (u32, u32)) -> (f64, f64, f64, f64) {
    let sx = logical.0 as f64 / image.0.max(1) as f64;
    let sy = logical.1 as f64 / image.1.max(1) as f64;
    (px as f64 * sx, py as f64 * sy, sx, sy)
}

/// The `grim -s` factor that makes `grim -o` return exactly the output's physical pixels:
/// grim truncates `logical × factor`, and a factor that is not the output's own ratio resamples.
/// The physical size is the logical size times GDK's (fractional) scale, rounded.
pub fn grim_scale(logical_width: i32, scale: f64) -> f64 {
    let logical = logical_width.max(1) as f64;
    let physical = (logical * scale.max(0.01)).round().max(1.0);
    (physical + 0.001) / logical
}

/// `R G B` for the portal.
pub fn format_rgb(color: [u8; 3]) -> String {
    format!("{} {} {}", color[0], color[1], color[2])
}

/// `#RRGGBB` for the label beside the swatch.
pub fn format_hex(color: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

/// A logical selection `(x, y, w, h)` local to a monitor at `origin` → slurp's `X,Y WxH`.
pub fn format_area(origin: (i32, i32), rectangle: (f64, f64, f64, f64)) -> String {
    let (x, y, w, h) = rectangle;
    let (left, top) = (x.round() as i64, y.round() as i64);
    let (right, bottom) = ((x + w).round() as i64, (y + h).round() as i64);
    format!("{},{} {}x{}", origin.0 as i64 + left, origin.1 as i64 + top, (right - left).max(1), (bottom - top).max(1))
}

/// A logical selection → the physical crop `(x, y, w, h)` of the frozen image, at least 1×1.
pub fn crop_rectangle(rectangle: (f64, f64, f64, f64), logical: (i32, i32), image: (u32, u32)) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = rectangle;
    let sx = image.0 as f64 / logical.0.max(1) as f64;
    let sy = image.1 as f64 / logical.1.max(1) as f64;
    let clamp = |value: f64, limit: u32| value.round().clamp(0.0, limit as f64) as u32;
    let (left, top) = (clamp(x * sx, image.0.saturating_sub(1)), clamp(y * sy, image.1.saturating_sub(1)));
    let right = clamp((x + w) * sx, image.0).max(left + 1);
    let bottom = clamp((y + h) * sy, image.1).max(top + 1);
    (left, top, right - left, bottom - top)
}

/// Where a `size` box beside the pointer goes so it stays inside the monitor: below right of
/// the pointer, flipped to the other side when it would leave the monitor.
pub fn box_origin(pointer: (f64, f64), size: (f64, f64), monitor: (i32, i32), gap: f64) -> (f64, f64) {
    let place = |pointer: f64, size: f64, limit: f64| -> f64 {
        let after = pointer + gap;
        let value = if after + size <= limit { after } else { pointer - gap - size };
        value.clamp(0.0, (limit - size).max(0.0))
    };
    (place(pointer.0, size.0, monitor.0 as f64), place(pointer.1, size.1, monitor.1 as f64))
}

/// The pixel after an arrow key: one physical pixel (or `step`), kept inside the image.
pub fn moved_pixel(pixel: (u32, u32), delta: (i32, i32), image: (u32, u32)) -> (u32, u32) {
    let axis = |value: u32, delta: i32, limit: u32| (value as i64 + delta as i64).clamp(0, limit.saturating_sub(1) as i64) as u32;
    (axis(pixel.0, delta.0, image.0), axis(pixel.1, delta.1, image.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn arguments() {
        assert_eq!(parse_args(&args(&[])), None);
        assert_eq!(parse_args(&args(&["--other"])), None);
        assert_eq!(parse_args(&args(&["--pick-color"])), Some(Ok(Mode::PickColor)));
        assert!(matches!(parse_args(&args(&["--pick-color", "x"])), Some(Err(_))));
        assert_eq!(parse_args(&args(&["--select-area"])), Some(Ok(Mode::SelectArea { png: None })));
        assert_eq!(parse_args(&args(&["--select-area", "--png", "/run/x.png"])),
                   Some(Ok(Mode::SelectArea { png: Some("/run/x.png".into()) })));
        assert!(matches!(parse_args(&args(&["--select-area", "--png"])), Some(Err(_))));
        assert!(matches!(parse_args(&args(&["--select-area", "--png", ""])), Some(Err(_))));
    }

    #[test]
    fn ppm_images() {
        let mut data = b"P6\n# grim\n2 1\n255\n".to_vec();
        data.extend_from_slice(&[1, 2, 3, 250, 251, 252]);
        let image = parse_ppm(&data).unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixel(1, 0), Some([250, 251, 252]));
        assert_eq!(image.pixel(2, 0), None);
        let mut wide = b"P6 1 1 65535\n".to_vec();
        wide.extend_from_slice(&[0xff, 0xff, 0x80, 0x00, 0x00, 0x00]);
        assert_eq!(parse_ppm(&wide).unwrap().rgb, vec![255, 128, 0]);
        assert_eq!(parse_ppm(b"P6 1 1 15\n\x0f\x00\x08").unwrap().rgb, vec![255, 0, 136]);
        assert!(parse_ppm(b"P6 2 2 255\n\x00").is_err());
        assert!(parse_ppm(b"P5 1 1 255\n\x00").is_err());
        assert!(parse_ppm(b"P6 0 1 255\n").is_err());
    }

    #[test]
    fn pointer_to_physical_pixel() {
        // Scale 1.
        assert_eq!(physical_pixel(10.0, 20.0, (1280, 720), (1280, 720)), (10, 20));
        assert_eq!(physical_pixel(10.99, 20.5, (1280, 720), (1280, 720)), (10, 20));
        // Scale 1.5 (1280×720 physical, 853×480 logical in tessel-wc).
        assert_eq!(physical_pixel(0.0, 0.0, (853, 480), (1280, 720)), (0, 0));
        assert_eq!(physical_pixel(1.0, 1.0, (853, 480), (1280, 720)), (1, 1));
        assert_eq!(physical_pixel(100.5, 200.25, (853, 480), (1280, 720)), (150, 300));
        assert_eq!(physical_pixel(852.99, 479.99, (853, 480), (1280, 720)), (1279, 719));
        // Scale 2 and beyond the edges.
        assert_eq!(physical_pixel(10.75, 0.25, (960, 540), (1920, 1080)), (21, 0));
        assert_eq!(physical_pixel(-3.0, 9999.0, (960, 540), (1920, 1080)), (0, 1079));
        let (x, y, w, h) = pixel_bounds(150, 300, (853, 480), (1280, 720));
        assert!((x - 99.96).abs() < 0.01 && (y - 200.0).abs() < 0.01 && (w - 0.666).abs() < 0.01 && (h - 0.666).abs() < 0.01);
        // Its centre maps back to it.
        assert_eq!(physical_pixel(x + w / 2.0, y + h / 2.0, (853, 480), (1280, 720)), (150, 300));
    }

    #[test]
    fn grim_scale_gives_the_physical_size() {
        // grim: image width = (int)(logical × factor).
        for (logical, scale, physical) in [(853, 1.5, 1280), (1280, 1.0, 1280), (960, 2.0, 1920), (1536, 1.25, 1920), (2194, 1.75, 3840)] {
            let factor = grim_scale(logical, scale);
            assert_eq!((logical as f64 * factor) as i64, physical, "{logical} at {scale}");
            assert!((factor - physical as f64 / logical as f64).abs() < 1e-5);
        }
    }

    #[test]
    fn formats() {
        assert_eq!(format_rgb([208, 32, 64]), "208 32 64");
        assert_eq!(format_hex([208, 32, 64]), "#D02040");
        assert_eq!(format_hex([0, 10, 255]), "#000AFF");
        assert_eq!(format_area((1280, 0), (10.4, 20.6, 100.0, 50.2)), "1290,21 100x50");
        assert_eq!(format_area((0, 0), (0.0, 0.0, 853.0, 480.0)), "0,0 853x480");
        assert_eq!(format_area((-1920, 0), (5.0, 5.0, 0.2, 0.2)), "-1915,5 1x1");
    }

    #[test]
    fn crops() {
        assert_eq!(crop_rectangle((0.0, 0.0, 853.0, 480.0), (853, 480), (1280, 720)), (0, 0, 1280, 720));
        assert_eq!(crop_rectangle((100.0, 50.0, 200.0, 100.0), (853, 480), (1280, 720)), (150, 75, 300, 150));
        assert_eq!(crop_rectangle((10.0, 10.0, 20.0, 20.0), (1280, 720), (1280, 720)), (10, 10, 20, 20));
        assert_eq!(crop_rectangle((1279.9, 719.9, 50.0, 50.0), (1280, 720), (1280, 720)), (1279, 719, 1, 1));
        let image = Frozen { width: 3, height: 2, rgb: (0..18).collect() };
        let part = image.crop(1, 1, 2, 1);
        assert_eq!((part.width, part.height, part.rgb), (2, 1, vec![12, 13, 14, 15, 16, 17]));
        assert_eq!(image.crop(2, 0, 9, 9).width, 1);
    }

    #[test]
    fn boxes_stay_inside_the_monitor() {
        assert_eq!(box_origin((100.0, 100.0), (150.0, 180.0), (1280, 720), 20.0), (120.0, 120.0));
        assert_eq!(box_origin((1270.0, 710.0), (150.0, 180.0), (1280, 720), 20.0), (1100.0, 510.0));
        assert_eq!(box_origin((5.0, 700.0), (150.0, 180.0), (160, 720), 20.0), (0.0, 500.0));
        assert_eq!(box_origin((50.0, 50.0), (500.0, 180.0), (300, 720), 20.0), (0.0, 70.0));
    }

    #[test]
    fn arrow_keys_move_one_physical_pixel() {
        assert_eq!(moved_pixel((10, 10), (1, 0), (1280, 720)), (11, 10));
        assert_eq!(moved_pixel((0, 0), (-1, -1), (1280, 720)), (0, 0));
        assert_eq!(moved_pixel((1279, 719), (10, 10), (1280, 720)), (1279, 719));
    }
}
