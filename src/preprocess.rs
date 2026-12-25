use base64::Engine;
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};

use crate::color_filter::ColorFilter;
use crate::error::{DdddOcrError, Result};

/// Specification describing how an OCR model expects its input tensor to be normalized.
#[derive(Debug, Clone)]
pub enum OcrInputSpec {
    /// Official `common_old.onnx` and `common.onnx`:
    /// height = 64 (aspect-preserving Lanczos3), PIL BT.601 grayscale, `(x / 255.0 - 0.5) / 0.5`.
    Official,
    /// Custom `dddd_trainer` exported ONNX model configured via `charsets.json`.
    Custom {
        resize: [i32; 2],
        word: bool,
        channel: u32,
    },
}

/// Prepared NCHW `f32` tensor ready for ONNX Runtime.
#[derive(Debug, Clone)]
pub struct PreparedTensor {
    pub shape: [usize; 4],
    pub data: Vec<f32>,
}

/// Decode raw base64 or a `data:image/...;base64,...` data URL into raw image bytes.
pub fn decode_base64_image(input: &str) -> Result<Vec<u8>> {
    let trimmed = input.trim();
    let payload = match trimmed.find("base64,") {
        Some(idx) if trimmed.starts_with("data:") => &trimmed[idx + "base64,".len()..],
        _ => trimmed,
    };
    let cleaned: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|e| DdddOcrError::Base64(e.to_string()))
}

/// Load a `DynamicImage` from encoded PNG/JPEG/GIF/BMP/WebP/TIFF bytes.
pub fn load_image_from_bytes(bytes: &[u8]) -> Result<DynamicImage> {
    if bytes.is_empty() {
        return Err(DdddOcrError::InvalidInput("image bytes are empty".into()));
    }
    Ok(image::load_from_memory(bytes)?)
}

/// Composite an RGBA image onto a pure white background, matching PIL's
/// `png_rgba_black_preprocess` (`Image.new('RGB', size, (255, 255, 255)); bg.paste(img, (0, 0), img)`).
pub fn png_rgba_white_background(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut out = RgbImage::new(width, height);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        let alpha = a as u32;
        let inv_alpha = 255 - alpha;
        let nr = ((r as u32 * alpha + 255 * inv_alpha + 127) / 255) as u8;
        let ng = ((g as u32 * alpha + 255 * inv_alpha + 127) / 255) as u8;
        let nb = ((b as u32 * alpha + 255 * inv_alpha + 127) / 255) as u8;
        out.put_pixel(x, y, Rgb([nr, ng, nb]));
    }
    out
}

/// Convert RGB to 8-bit grayscale using Pillow's exact integer Rec.601 (`BT.601`) formula:
/// `L = (R * 19595 + G * 38470 + B * 7471 + 0x8000) >> 16`.
///
/// Note: `image::DynamicImage::to_luma8()` uses BT.709 coefficients; using Pillow's BT.601
/// formula keeps OCR inputs bit-aligned with Python `ddddocr`.
pub fn rgb_to_pil_luma(rgb: &RgbImage) -> GrayImage {
    let (width, height) = rgb.dimensions();
    let mut out = GrayImage::new(width, height);
    for (x, y, px) in rgb.enumerate_pixels() {
        let [r, g, b] = px.0;
        let luma = ((r as u32 * 19595 + g as u32 * 38470 + b as u32 * 7471 + 0x8000) >> 16) as u8;
        out.put_pixel(x, y, Luma([luma]));
    }
    out
}

/// Preprocess an image into an NCHW `f32` tensor for OCR inference.
pub fn prepare_ocr_tensor(
    img: &DynamicImage,
    spec: &OcrInputSpec,
    png_fix: bool,
    color_filter: Option<&ColorFilter>,
) -> Result<PreparedTensor> {
    let orig_w = img.width();
    let orig_h = img.height();
    if orig_w == 0 || orig_h == 0 {
        return Err(DdddOcrError::ImageProcess(
            "image width and height must be non-zero".into(),
        ));
    }

    let mut rgb = if png_fix {
        png_rgba_white_background(img)
    } else {
        img.to_rgb8()
    };

    if let Some(filter) = color_filter {
        if !filter.is_empty() {
            rgb = filter.apply(&rgb);
        }
    }

    match spec {
        OcrInputSpec::Official => {
            let target_h: u32 = 64;
            let target_w = ((orig_w as f64) * (64.0 / orig_h as f64))
                .floor()
                .max(1.0) as u32;
            let resized = DynamicImage::ImageRgb8(rgb)
                .resize_exact(target_w, target_h, FilterType::Lanczos3)
                .to_rgb8();
            let gray = rgb_to_pil_luma(&resized);

            let mut data = Vec::with_capacity((target_h * target_w) as usize);
            for y in 0..target_h {
                for x in 0..target_w {
                    let v = gray.get_pixel(x, y).0[0] as f32;
                    data.push((v / 255.0 - 0.5) / 0.5);
                }
            }
            Ok(PreparedTensor {
                shape: [1, 1, target_h as usize, target_w as usize],
                data,
            })
        }
        OcrInputSpec::Custom {
            resize,
            word,
            channel,
        } => {
            let target_h = resize[1].max(1) as u32;
            let target_w = if resize[0] == -1 {
                if *word {
                    target_h
                } else {
                    ((orig_w as f64) * (target_h as f64 / orig_h as f64))
                        .floor()
                        .max(1.0) as u32
                }
            } else {
                resize[0].max(1) as u32
            };

            let resized = DynamicImage::ImageRgb8(rgb)
                .resize_exact(target_w, target_h, FilterType::Lanczos3)
                .to_rgb8();

            if *channel == 1 {
                let gray = rgb_to_pil_luma(&resized);
                let mut data = Vec::with_capacity((target_h * target_w) as usize);
                for y in 0..target_h {
                    for x in 0..target_w {
                        let v = gray.get_pixel(x, y).0[0] as f32;
                        data.push((v / 255.0 - 0.456) / 0.224);
                    }
                }
                Ok(PreparedTensor {
                    shape: [1, 1, target_h as usize, target_w as usize],
                    data,
                })
            } else if *channel == 3 {
                let hw = (target_h * target_w) as usize;
                let mut data = vec![0.0f32; 3 * hw];
                let mean = [0.485f32, 0.456, 0.406];
                let std = [0.229f32, 0.224, 0.225];
                for y in 0..target_h {
                    for x in 0..target_w {
                        let px = resized.get_pixel(x, y).0;
                        let pos = (y * target_w + x) as usize;
                        for c in 0..3 {
                            data[c * hw + pos] = (px[c] as f32 / 255.0 - mean[c]) / std[c];
                        }
                    }
                }
                Ok(PreparedTensor {
                    shape: [1, 3, target_h as usize, target_w as usize],
                    data,
                })
            } else {
                Err(DdddOcrError::InvalidInput(format!(
                    "unsupported custom model channel count: {channel} (expected 1 or 3)"
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn decodes_raw_and_data_url_base64() {
        let raw = decode_base64_image("SGVsbG8=").unwrap();
        assert_eq!(raw, b"Hello");

        let data_url = decode_base64_image("data:image/png;base64, SGVsbG8=\n").unwrap();
        assert_eq!(data_url, b"Hello");
    }

    #[test]
    fn composites_transparent_png_onto_white() {
        let mut rgba = RgbaImage::new(2, 1);
        rgba.put_pixel(0, 0, Rgba([0, 0, 0, 0])); // fully transparent -> white
        rgba.put_pixel(1, 0, Rgba([10, 20, 30, 255])); // opaque -> unchanged
        let rgb = png_rgba_white_background(&DynamicImage::ImageRgba8(rgba));
        assert_eq!(rgb.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(rgb.get_pixel(1, 0).0, [10, 20, 30]);
    }

    #[test]
    fn official_ocr_tensor_matches_expected_shape_and_range() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(120, 32, Rgb([255, 255, 255])));
        let tensor = prepare_ocr_tensor(&img, &OcrInputSpec::Official, false, None).unwrap();
        assert_eq!(tensor.shape, [1, 1, 64, 240]);
        assert_eq!(tensor.data.len(), 64 * 240);
        assert!((tensor.data[0] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn pil_bt601_luma_matches_pillow() {
        let mut img = RgbImage::new(3, 1);
        img.put_pixel(0, 0, Rgb([255, 0, 0]));
        img.put_pixel(1, 0, Rgb([0, 255, 0]));
        img.put_pixel(2, 0, Rgb([0, 0, 255]));
        let gray = rgb_to_pil_luma(&img);
        assert_eq!(gray.get_pixel(0, 0).0[0], 76);
        assert_eq!(gray.get_pixel(1, 0).0[0], 150);
        assert_eq!(gray.get_pixel(2, 0).0[0], 29);
    }
}
