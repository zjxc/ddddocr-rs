use std::collections::VecDeque;

use image::{DynamicImage, GrayImage, Luma, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::error::{DdddOcrError, Result};
use crate::preprocess::{decode_base64_image, load_image_from_bytes, rgb_to_pil_luma};

/// Result of `SlideEngine::slide_match`, matching `ddddocr`'s dictionary fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlideMatchResult {
    pub target_x: i32,
    pub target_y: i32,
    pub target: [i32; 4],
}

/// Result of `SlideEngine::slide_comparison`, matching `ddddocr`'s dictionary fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlideComparisonResult {
    pub target: [i32; 2],
}

/// Pure-Rust slide captcha engine (no OpenCV C++ dependency required).
#[derive(Debug, Default, Clone, Copy)]
pub struct SlideEngine;

impl SlideEngine {
    pub fn new() -> Self {
        Self
    }

    /// Match a slider puzzle piece against a background image using alpha-cropping,
    /// Canny edge detection (`100, 200`), and `TM_CCOEFF_NORMED` template matching.
    pub fn slide_match_bytes(
        &self,
        target_bytes: &[u8],
        background_bytes: &[u8],
        simple_target: bool,
    ) -> Result<SlideMatchResult> {
        let target_img = load_image_from_bytes(target_bytes)?;
        let bg_img = load_image_from_bytes(background_bytes)?;
        self.slide_match_images(&target_img, &bg_img, simple_target)
    }

    /// Base64 wrapper around [`Self::slide_match_bytes`].
    pub fn slide_match_base64(
        &self,
        target_base64: &str,
        background_base64: &str,
        simple_target: bool,
    ) -> Result<SlideMatchResult> {
        let target_bytes = decode_base64_image(target_base64)?;
        let background_bytes = decode_base64_image(background_base64)?;
        self.slide_match_bytes(&target_bytes, &background_bytes, simple_target)
    }

    /// Match decoded images directly.
    pub fn slide_match_images(
        &self,
        target_img: &DynamicImage,
        background_img: &DynamicImage,
        simple_target: bool,
    ) -> Result<SlideMatchResult> {
        let (cropped_target, target_x, target_y) = if simple_target {
            (target_img.clone(), 0i32, 0i32)
        } else {
            match crop_non_transparent_target(&target_img.to_rgba8()) {
                Some((crop, tx, ty)) => (DynamicImage::ImageRgba8(crop), tx as i32, ty as i32),
                None => (target_img.clone(), 0i32, 0i32),
            }
        };

        let bg_gray = rgb_to_pil_luma(&background_img.to_rgb8());
        let tgt_gray = rgb_to_pil_luma(&cropped_target.to_rgb8());

        if tgt_gray.width() == 0
            || tgt_gray.height() == 0
            || tgt_gray.width() > bg_gray.width()
            || tgt_gray.height() > bg_gray.height()
        {
            return Err(DdddOcrError::ImageProcess(format!(
                "slider target ({}x{}) does not fit within background ({}x{})",
                tgt_gray.width(),
                tgt_gray.height(),
                bg_gray.width(),
                bg_gray.height()
            )));
        }

        let bg_edges = canny_edges(&bg_gray, 100.0, 200.0);
        let tgt_edges = canny_edges(&tgt_gray, 100.0, 200.0);

        let (best_x, best_y) = match_template_ccoeff_normed(&bg_edges, &tgt_edges);
        let w = tgt_edges.width() as i32;
        let h = tgt_edges.height() as i32;

        Ok(SlideMatchResult {
            target_x,
            target_y,
            target: [best_x as i32, best_y as i32, best_x as i32 + w, best_y as i32 + h],
        })
    }

    /// Locate the notch by comparing a notched image (`target`) against the clean full background (`background`).
    pub fn slide_comparison_bytes(
        &self,
        target_bytes: &[u8],
        background_bytes: &[u8],
    ) -> Result<SlideComparisonResult> {
        let target_img = load_image_from_bytes(target_bytes)?;
        let bg_img = load_image_from_bytes(background_bytes)?;
        self.slide_comparison_images(&target_img, &bg_img)
    }

    /// Base64 wrapper around [`Self::slide_comparison_bytes`].
    pub fn slide_comparison_base64(
        &self,
        target_base64: &str,
        background_base64: &str,
    ) -> Result<SlideComparisonResult> {
        let target_bytes = decode_base64_image(target_base64)?;
        let background_bytes = decode_base64_image(background_base64)?;
        self.slide_comparison_bytes(&target_bytes, &background_bytes)
    }

    /// Exact port of `ddddocr`'s `slide_comparison` pixel difference scanner.
    pub fn slide_comparison_images(
        &self,
        target_img: &DynamicImage,
        background_img: &DynamicImage,
    ) -> Result<SlideComparisonResult> {
        let target = target_img.to_rgb8();
        let bg = background_img.to_rgb8();

        let width = target.width().min(bg.width());
        let height = target.height().min(bg.height());
        if width == 0 || height == 0 {
            return Err(DdddOcrError::ImageProcess(
                "comparison images must have non-zero dimensions".into(),
            ));
        }

        let mut start_x: i32 = 0;
        let mut start_y: i32 = 0;

        for x in 0..width {
            let mut count = 0usize;
            for y in 0..height {
                let p_bg = bg.get_pixel(x, y).0;
                let p_tg = target.get_pixel(x, y).0;
                let diff = p_bg[0].abs_diff(p_tg[0]) > 80
                    || p_bg[1].abs_diff(p_tg[1]) > 80
                    || p_bg[2].abs_diff(p_tg[2]) > 80;
                if diff {
                    count += 1;
                }
                if count >= 5 && start_y == 0 {
                    start_y = (y as i32) - 5;
                }
            }
            if count >= 5 {
                start_x = (x as i32) + 2;
                break;
            }
        }

        Ok(SlideComparisonResult {
            target: [start_x, start_y],
        })
    }
}

/// Crop the non-transparent bounding box (`alpha > 0`) of a slider piece PNG.
pub fn crop_non_transparent_target(rgba: &RgbaImage) -> Option<(RgbaImage, u32, u32)> {
    let (w, h) = rgba.dimensions();
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for y in 0..h {
        for x in 0..w {
            if rgba.get_pixel(x, y).0[3] > 0 {
                found = true;
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }

    if !found || max_x < min_x || max_y < min_y {
        return None;
    }

    let crop_w = max_x - min_x + 1;
    let crop_h = max_y - min_y + 1;
    let mut cropped = RgbaImage::new(crop_w, crop_h);
    for cy in 0..crop_h {
        for cx in 0..crop_w {
            cropped.put_pixel(cx, cy, *rgba.get_pixel(min_x + cx, min_y + cy));
        }
    }
    Some((cropped, min_x, min_y))
}

/// Pure-Rust Canny edge detector (5x5 Gaussian blur -> Sobel 3x3 -> NMS -> double-threshold hysteresis).
pub fn canny_edges(gray: &GrayImage, low_threshold: f32, high_threshold: f32) -> GrayImage {
    let w = gray.width() as usize;
    let h = gray.height() as usize;
    if w < 3 || h < 3 {
        return GrayImage::new(gray.width(), gray.height());
    }

    // 1. Separable 5x5 Gaussian kernel [1, 4, 6, 4, 1] / 16
    let mut tmp = vec![0.0f32; w * h];
    let mut blurred = vec![0.0f32; w * h];
    let k: [f32; 5] = [1.0, 4.0, 6.0, 4.0, 1.0];

    for y in 0..h {
        for x in 0..w {
            let mut sum = 0.0f32;
            for (i, &weight) in k.iter().enumerate() {
                let sx = (x as isize + i as isize - 2).clamp(0, w as isize - 1) as usize;
                sum += gray.get_pixel(sx as u32, y as u32).0[0] as f32 * weight;
            }
            tmp[y * w + x] = sum / 16.0;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0.0f32;
            for (i, &weight) in k.iter().enumerate() {
                let sy = (y as isize + i as isize - 2).clamp(0, h as isize - 1) as usize;
                sum += tmp[sy * w + x] * weight;
            }
            blurred[y * w + x] = sum / 16.0;
        }
    }

    // 2. Sobel gradients (L1 magnitude matches OpenCV default L2gradient=false)
    let mut mag = vec![0.0f32; w * h];
    let mut dir = vec![0u8; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let tl = blurred[(y - 1) * w + (x - 1)];
            let tc = blurred[(y - 1) * w + x];
            let tr = blurred[(y - 1) * w + (x + 1)];
            let ml = blurred[y * w + (x - 1)];
            let mr = blurred[y * w + (x + 1)];
            let bl = blurred[(y + 1) * w + (x - 1)];
            let bc = blurred[(y + 1) * w + x];
            let br = blurred[(y + 1) * w + (x + 1)];

            let gx = -tl + tr - 2.0 * ml + 2.0 * mr - bl + br;
            let gy = -tl - 2.0 * tc - tr + bl + 2.0 * bc + br;
            mag[y * w + x] = gx.abs() + gy.abs();

            let mut angle = gy.atan2(gx).to_degrees();
            if angle < 0.0 {
                angle += 180.0;
            }
            dir[y * w + x] = if !(22.5..157.5).contains(&angle) {
                0 // horizontal
            } else if angle < 67.5 {
                1 // 45 deg
            } else if angle < 112.5 {
                2 // vertical
            } else {
                3 // 135 deg
            };
        }
    }

    // 3. Non-maximum suppression + double thresholding
    let mut state = vec![0u8; w * h]; // 0 = none, 1 = weak, 2 = strong
    let mut queue = VecDeque::new();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let idx = y * w + x;
            let m = mag[idx];
            if m < low_threshold {
                continue;
            }
            let (n1, n2) = match dir[idx] {
                0 => (mag[y * w + (x - 1)], mag[y * w + (x + 1)]),
                1 => (mag[(y - 1) * w + (x - 1)], mag[(y + 1) * w + (x + 1)]),
                2 => (mag[(y - 1) * w + x], mag[(y + 1) * w + x]),
                _ => (mag[(y - 1) * w + (x + 1)], mag[(y + 1) * w + (x - 1)]),
            };
            if m >= n1 && m >= n2 {
                if m >= high_threshold {
                    state[idx] = 2;
                    queue.push_back((x, y));
                } else {
                    state[idx] = 1;
                }
            }
        }
    }

    // 4. Hysteresis edge tracking
    while let Some((x, y)) = queue.pop_front() {
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx <= 0 || ny <= 0 || nx >= (w as isize - 1) || ny >= (h as isize - 1) {
                    continue;
                }
                let nidx = ny as usize * w + nx as usize;
                if state[nidx] == 1 {
                    state[nidx] = 2;
                    queue.push_back((nx as usize, ny as usize));
                }
            }
        }
    }

    let mut out = GrayImage::new(gray.width(), gray.height());
    for y in 0..h {
        for x in 0..w {
            if state[y * w + x] == 2 {
                out.put_pixel(x as u32, y as u32, Luma([255]));
            }
        }
    }
    out
}

/// Normalized cross-correlation template matching (`cv2.TM_CCOEFF_NORMED`) using
/// integral images for O(1) patch mean/variance computation.
pub fn match_template_ccoeff_normed(image: &GrayImage, template: &GrayImage) -> (u32, u32) {
    let iw = image.width() as usize;
    let ih = image.height() as usize;
    let tw = template.width() as usize;
    let th = template.height() as usize;

    let n = (tw * th) as f64;
    let mut t_vals = Vec::with_capacity(tw * th);
    let mut t_sum = 0.0f64;
    for y in 0..th {
        for x in 0..tw {
            let v = template.get_pixel(x as u32, y as u32).0[0] as f64;
            t_sum += v;
            t_vals.push(v);
        }
    }
    let t_mean = t_sum / n;
    let mut t_zero_mean = Vec::with_capacity(tw * th);
    let mut t_norm_sq = 0.0f64;
    for v in t_vals {
        let d = v - t_mean;
        t_norm_sq += d * d;
        t_zero_mean.push(d);
    }

    if t_norm_sq <= 1e-12 {
        return (0, 0);
    }

    // Flat image buffer + integral images for sum(I) and sum(I^2)
    let mut i_vals = vec![0.0f64; iw * ih];
    let stride = iw + 1;
    let mut int_sum = vec![0.0f64; (ih + 1) * stride];
    let mut int_sq = vec![0.0f64; (ih + 1) * stride];

    for y in 0..ih {
        let mut row_sum = 0.0f64;
        let mut row_sq = 0.0f64;
        for x in 0..iw {
            let v = image.get_pixel(x as u32, y as u32).0[0] as f64;
            i_vals[y * iw + x] = v;
            row_sum += v;
            row_sq += v * v;
            let curr = (y + 1) * stride + (x + 1);
            let above = y * stride + (x + 1);
            int_sum[curr] = int_sum[above] + row_sum;
            int_sq[curr] = int_sq[above] + row_sq;
        }
    }

    let rect_sum = |table: &[f64], x: usize, y: usize| -> f64 {
        let x2 = x + tw;
        let y2 = y + th;
        table[y2 * stride + x2] - table[y * stride + x2] - table[y2 * stride + x]
            + table[y * stride + x]
    };

    let mut best_score = f64::NEG_INFINITY;
    let mut best_x = 0usize;
    let mut best_y = 0usize;

    let max_y = ih - th;
    let max_x = iw - tw;
    for y in 0..=max_y {
        for x in 0..=max_x {
            let sum_i = rect_sum(&int_sum, x, y);
            let sum_sq_i = rect_sum(&int_sq, x, y);
            let var_i = (sum_sq_i - (sum_i * sum_i) / n).max(0.0);
            let denom = (t_norm_sq * var_i).sqrt();
            if denom <= 1e-12 {
                continue;
            }

            // Because sum(t_zero_mean) == 0, sum((I - mean_I) * t') == sum(I * t').
            let mut numer = 0.0f64;
            for ty in 0..th {
                let i_row = &i_vals[(y + ty) * iw + x..(y + ty) * iw + x + tw];
                let t_row = &t_zero_mean[ty * tw..(ty + 1) * tw];
                for tx in 0..tw {
                    numer += i_row[tx] * t_row[tx];
                }
            }

            let score = numer / denom;
            if score > best_score {
                best_score = score;
                best_x = x;
                best_y = y;
            }
        }
    }

    (best_x as u32, best_y as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba};

    #[test]
    fn crops_non_transparent_slider_piece() {
        let mut rgba = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
        for y in 4..12 {
            for x in 6..15 {
                rgba.put_pixel(x, y, Rgba([200, 100, 50, 255]));
            }
        }
        let (crop, tx, ty) = crop_non_transparent_target(&rgba).unwrap();
        assert_eq!((tx, ty), (6, 4));
        assert_eq!(crop.dimensions(), (9, 8));
    }

    #[test]
    fn slide_comparison_detects_notch_offset() {
        let bg = RgbImage::from_pixel(60, 40, Rgb([200, 200, 200]));
        let mut notched = bg.clone();
        for y in 12..24 {
            for x in 25..37 {
                notched.put_pixel(x, y, Rgb([20, 20, 20]));
            }
        }
        let engine = SlideEngine::new();
        let res = engine
            .slide_comparison_images(
                &DynamicImage::ImageRgb8(notched),
                &DynamicImage::ImageRgb8(bg),
            )
            .unwrap();
        assert_eq!(res.target, [27, 11]);
    }

    #[test]
    fn template_match_locates_embedded_edge_pattern() {
        let mut bg = GrayImage::from_pixel(50, 40, Luma([0]));
        let mut tpl = GrayImage::from_pixel(10, 10, Luma([0]));
        for i in 0..10 {
            tpl.put_pixel(i, 0, Luma([255]));
            tpl.put_pixel(i, 9, Luma([255]));
            tpl.put_pixel(0, i, Luma([255]));
            tpl.put_pixel(9, i, Luma([255]));
        }
        for y in 0..10 {
            for x in 0..10 {
                bg.put_pixel(23 + x, 14 + y, *tpl.get_pixel(x, y));
            }
        }
        assert_eq!(match_template_ccoeff_normed(&bg, &tpl), (23, 14));
    }
}
