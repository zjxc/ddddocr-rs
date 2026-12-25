use image::{Rgb, RgbImage};
use serde::{Deserialize, Serialize};

use crate::error::{DdddOcrError, Result};

/// Inclusive HSV range using OpenCV's scale:
/// - `H`: `0..=180` (half-degrees)
/// - `S`: `0..=255`
/// - `V`: `0..=255`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HsvRange {
    pub lower: [u8; 3],
    pub upper: [u8; 3],
}

impl HsvRange {
    pub const fn new(lower: [u8; 3], upper: [u8; 3]) -> Self {
        Self { lower, upper }
    }

    #[inline]
    pub fn contains(&self, hsv: [u8; 3]) -> bool {
        hsv[0] >= self.lower[0]
            && hsv[0] <= self.upper[0]
            && hsv[1] >= self.lower[1]
            && hsv[1] <= self.upper[1]
            && hsv[2] >= self.lower[2]
            && hsv[2] <= self.upper[2]
    }
}

/// HSV color filter matching `ddddocr`'s `ColorFilter` / `color_filter`.
/// Pixels matching any configured HSV range are preserved; all other pixels become white.
#[derive(Debug, Clone, Default)]
pub struct ColorFilter {
    ranges: Vec<HsvRange>,
}

impl ColorFilter {
    /// Build a filter from preset color names (`red`, `blue`, `green`, `yellow`, `orange`,
    /// `purple`, `pink`, `brown`, `cyan`, `black`, `white`, `gray`) and/or custom HSV ranges.
    pub fn new(colors: &[String], custom_ranges: &[HsvRange]) -> Result<Self> {
        let mut ranges = Vec::new();
        for name in colors {
            let preset = preset_ranges(name).ok_or_else(|| {
                DdddOcrError::InvalidInput(format!(
                    "unsupported color preset '{name}', supported: red, blue, green, yellow, orange, purple, pink, brown, cyan, black, white, gray"
                ))
            })?;
            ranges.extend_from_slice(preset);
        }
        ranges.extend_from_slice(custom_ranges);
        Ok(Self { ranges })
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Apply the HSV filter to an RGB image, replacing non-matching pixels with white `(255, 255, 255)`.
    pub fn apply(&self, img: &RgbImage) -> RgbImage {
        if self.ranges.is_empty() {
            return img.clone();
        }
        let (width, height) = img.dimensions();
        let mut out = RgbImage::from_pixel(width, height, Rgb([255, 255, 255]));
        for (x, y, pixel) in img.enumerate_pixels() {
            let hsv = rgb_to_opencv_hsv(pixel.0[0], pixel.0[1], pixel.0[2]);
            if self.ranges.iter().any(|r| r.contains(hsv)) {
                out.put_pixel(x, y, *pixel);
            }
        }
        out
    }
}

/// Built-in HSV presets matching `ddddocr` (OpenCV H:0..180, S:0..255, V:0..255).
pub fn preset_ranges(name: &str) -> Option<&'static [HsvRange]> {
    const RED: &[HsvRange] = &[
        HsvRange::new([0, 50, 50], [10, 255, 255]),
        HsvRange::new([170, 50, 50], [180, 255, 255]),
    ];
    const BLUE: &[HsvRange] = &[HsvRange::new([100, 50, 50], [130, 255, 255])];
    const GREEN: &[HsvRange] = &[HsvRange::new([40, 50, 50], [80, 255, 255])];
    const YELLOW: &[HsvRange] = &[HsvRange::new([20, 50, 50], [40, 255, 255])];
    const ORANGE: &[HsvRange] = &[HsvRange::new([10, 50, 50], [20, 255, 255])];
    const PURPLE: &[HsvRange] = &[HsvRange::new([130, 50, 50], [170, 255, 255])];
    const PINK: &[HsvRange] = &[HsvRange::new([140, 50, 50], [170, 255, 255])];
    const BROWN: &[HsvRange] = &[HsvRange::new([0, 50, 50], [20, 255, 150])];
    const CYAN: &[HsvRange] = &[HsvRange::new([80, 50, 50], [100, 255, 255])];
    const BLACK: &[HsvRange] = &[HsvRange::new([0, 0, 0], [180, 255, 50])];
    const WHITE: &[HsvRange] = &[HsvRange::new([0, 0, 200], [180, 30, 255])];
    const GRAY: &[HsvRange] = &[HsvRange::new([0, 0, 50], [180, 30, 200])];

    match name.to_ascii_lowercase().as_str() {
        "red" => Some(RED),
        "blue" => Some(BLUE),
        "green" => Some(GREEN),
        "yellow" => Some(YELLOW),
        "orange" => Some(ORANGE),
        "purple" => Some(PURPLE),
        "pink" => Some(PINK),
        "brown" => Some(BROWN),
        "cyan" => Some(CYAN),
        "black" => Some(BLACK),
        "white" => Some(WHITE),
        "gray" | "grey" => Some(GRAY),
        _ => None,
    }
}

/// Convert 8-bit RGB to OpenCV's 8-bit HSV (`H` in `0..=180`, `S` in `0..=255`, `V` in `0..=255`).
#[inline]
pub fn rgb_to_opencv_hsv(r: u8, g: u8, b: u8) -> [u8; 3] {
    let rf = r as f32;
    let gf = g as f32;
    let bf = b as f32;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let v = max.round() as u8;
    let s = if max == 0.0 {
        0
    } else {
        ((delta / max) * 255.0).round().clamp(0.0, 255.0) as u8
    };

    let mut h_deg = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f32::EPSILON {
        60.0 * ((gf - bf) / delta)
    } else if (max - gf).abs() < f32::EPSILON {
        120.0 + 60.0 * ((bf - rf) / delta)
    } else {
        240.0 + 60.0 * ((rf - gf) / delta)
    };

    if h_deg < 0.0 {
        h_deg += 360.0;
    }

    let h = (h_deg / 2.0).round().clamp(0.0, 180.0) as u8;
    [h, s, v]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_primary_colors_to_opencv_hsv() {
        assert_eq!(rgb_to_opencv_hsv(255, 0, 0), [0, 255, 255]);
        assert_eq!(rgb_to_opencv_hsv(0, 255, 0), [60, 255, 255]);
        assert_eq!(rgb_to_opencv_hsv(0, 0, 255), [120, 255, 255]);
        assert_eq!(rgb_to_opencv_hsv(0, 0, 0), [0, 0, 0]);
        assert_eq!(rgb_to_opencv_hsv(255, 255, 255), [0, 0, 255]);
    }

    #[test]
    fn keeps_matching_color_and_whitens_background() {
        let mut img = RgbImage::new(2, 1);
        img.put_pixel(0, 0, Rgb([255, 0, 0]));
        img.put_pixel(1, 0, Rgb([0, 0, 255]));

        let filter = ColorFilter::new(&["red".into()], &[]).unwrap();
        let filtered = filter.apply(&img);
        assert_eq!(filtered.get_pixel(0, 0).0, [255, 0, 0]);
        assert_eq!(filtered.get_pixel(1, 0).0, [255, 255, 255]);
    }
}
