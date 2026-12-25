use std::path::Path;

use image::imageops::FilterType;
use image::DynamicImage;
use ort::session::Session;
use ort::value::Tensor;

use crate::error::{DdddOcrError, Result};
use crate::ocr::{build_session_from_file, build_session_from_memory};
use crate::preprocess::{decode_base64_image, load_image_from_bytes};

const DET_INPUT_SIZE: usize = 416;
const DET_PAD_VALUE: f32 = 114.0;
const DET_NMS_THR: f32 = 0.45;
const DET_SCORE_THR: f32 = 0.1;

/// YOLOX-based target detection engine (`common_det.onnx`).
pub struct DetectionEngine {
    session: Session,
}

impl DetectionEngine {
    /// Load `common_det.onnx` from disk.
    pub fn from_model_file<P: AsRef<Path>>(model_path: P, intra_threads: usize) -> Result<Self> {
        let path_ref = model_path.as_ref();
        if !path_ref.exists() {
            return Err(DdddOcrError::ModelLoad(format!(
                "detection model file not found: '{}'",
                path_ref.display()
            )));
        }
        let session = build_session_from_file(path_ref, intra_threads)?;
        Ok(Self { session })
    }

    /// Load `common_det.onnx` from in-memory bytes.
    pub fn from_model_bytes(model_bytes: &[u8], intra_threads: usize) -> Result<Self> {
        let session = build_session_from_memory(model_bytes, intra_threads)?;
        Ok(Self { session })
    }

    /// Detect bounding boxes `[x1, y1, x2, y2]` from raw encoded image bytes.
    pub fn detection_bytes(&mut self, image_bytes: &[u8]) -> Result<Vec<[i32; 4]>> {
        let img = load_image_from_bytes(image_bytes)?;
        self.detection_image(&img)
    }

    /// Detect bounding boxes `[x1, y1, x2, y2]` from base64 image data.
    pub fn detection_base64(&mut self, image_base64: &str) -> Result<Vec<[i32; 4]>> {
        let bytes = decode_base64_image(image_base64)?;
        self.detection_bytes(&bytes)
    }

    /// Detect bounding boxes `[x1, y1, x2, y2]` from an already-decoded `DynamicImage`.
    pub fn detection_image(&mut self, img: &DynamicImage) -> Result<Vec<[i32; 4]>> {
        let orig_w = img.width() as i32;
        let orig_h = img.height() as i32;
        if orig_w <= 0 || orig_h <= 0 {
            return Err(DdddOcrError::ImageProcess(
                "image width and height must be non-zero".into(),
            ));
        }

        let (tensor_data, ratio) = preprocess_yolox_bgr(img, DET_INPUT_SIZE);
        let input_name = self
            .session
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "images".to_string());
        let input_tensor =
            Tensor::from_array(([1usize, 3, DET_INPUT_SIZE, DET_INPUT_SIZE], tensor_data))?;
        let outputs = self
            .session
            .run(ort::inputs![input_name.as_str() => input_tensor])?;

        if outputs.len() == 0 {
            return Err(DdddOcrError::Inference(
                "detection model returned no output tensors".into(),
            ));
        }

        let (shape, raw) = outputs[0].try_extract_tensor::<f32>()?;
        let dims: &[i64] = shape;
        let (num_anchors, attrs) = match dims {
            [1, n, a] if *n > 0 && *a >= 6 => (*n as usize, *a as usize),
            [n, a] if *n > 0 && *a >= 6 => (*n as usize, *a as usize),
            _ => {
                return Err(DdddOcrError::Inference(format!(
                    "unexpected detection output shape {dims:?}"
                )));
            }
        };

        Ok(postprocess_yolox(
            raw,
            num_anchors,
            attrs,
            DET_INPUT_SIZE,
            ratio,
            orig_w,
            orig_h,
            DET_NMS_THR,
            DET_SCORE_THR,
        ))
    }
}

/// Letterbox resize to `(input_size, input_size)` padded with `114.0`, in OpenCV BGR CHW order.
pub fn preprocess_yolox_bgr(img: &DynamicImage, input_size: usize) -> (Vec<f32>, f32) {
    let orig_w = img.width() as f32;
    let orig_h = img.height() as f32;
    let ratio = (input_size as f32 / orig_h).min(input_size as f32 / orig_w);

    let new_w = ((orig_w * ratio) as u32).max(1).min(input_size as u32);
    let new_h = ((orig_h * ratio) as u32).max(1).min(input_size as u32);

    let resized = img
        .resize_exact(new_w, new_h, FilterType::Triangle)
        .to_rgb8();

    let plane = input_size * input_size;
    let mut data = vec![DET_PAD_VALUE; 3 * plane];
    for y in 0..new_h as usize {
        for x in 0..new_w as usize {
            let [r, g, b] = resized.get_pixel(x as u32, y as u32).0;
            let idx = y * input_size + x;
            // cv2.imdecode loads BGR order, then transpose(2, 0, 1) yields [B, G, R] planes.
            data[idx] = b as f32;
            data[plane + idx] = g as f32;
            data[2 * plane + idx] = r as f32;
        }
    }

    (data, ratio)
}

#[allow(clippy::too_many_arguments)]
pub fn postprocess_yolox(
    raw: &[f32],
    num_anchors: usize,
    attrs: usize,
    input_size: usize,
    ratio: f32,
    orig_w: i32,
    orig_h: i32,
    nms_thr: f32,
    score_thr: f32,
) -> Vec<[i32; 4]> {
    let strides = [8usize, 16, 32];
    let mut grids = Vec::with_capacity(num_anchors);
    for stride in strides {
        let hsize = input_size / stride;
        let wsize = input_size / stride;
        for gy in 0..hsize {
            for gx in 0..wsize {
                grids.push((gx as f32, gy as f32, stride as f32));
            }
        }
    }

    let count = num_anchors.min(grids.len());
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    let mut scores: Vec<f32> = Vec::new();

    for i in 0..count {
        let row = &raw[i * attrs..(i + 1) * attrs];
        let obj = row[4];
        let mut best_cls_score = f32::NEG_INFINITY;
        for &c in &row[5..attrs] {
            let s = obj * c;
            if s > best_cls_score {
                best_cls_score = s;
            }
        }
        if best_cls_score <= score_thr {
            continue;
        }

        let (gx, gy, stride) = grids[i];
        let cx = (row[0] + gx) * stride;
        let cy = (row[1] + gy) * stride;
        let w = row[2].exp() * stride;
        let h = row[3].exp() * stride;

        let x1 = (cx - w * 0.5) / ratio;
        let y1 = (cy - h * 0.5) / ratio;
        let x2 = (cx + w * 0.5) / ratio;
        let y2 = (cy + h * 0.5) / ratio;

        boxes.push([x1, y1, x2, y2]);
        scores.push(best_cls_score);
    }

    let keep = nms(&boxes, &scores, nms_thr);
    keep.into_iter()
        .map(|idx| {
            let b = boxes[idx];
            let x_min = if b[0] < 0.0 { 0 } else { b[0] as i32 };
            let y_min = if b[1] < 0.0 { 0 } else { b[1] as i32 };
            let x_max = if b[2] > orig_w as f32 {
                orig_w
            } else {
                b[2] as i32
            };
            let y_max = if b[3] > orig_h as f32 {
                orig_h
            } else {
                b[3] as i32
            };
            [x_min, y_min, x_max, y_max]
        })
        .collect()
}

/// Single-class (class-agnostic) Non-Maximum Suppression matching `ddddocr`'s `nms`.
pub fn nms(boxes: &[[f32; 4]], scores: &[f32], nms_thr: f32) -> Vec<usize> {
    let n = boxes.len();
    if n == 0 {
        return Vec::new();
    }

    let areas: Vec<f32> = boxes
        .iter()
        .map(|b| (b[2] - b[0] + 1.0) * (b[3] - b[1] + 1.0))
        .collect();

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));

    let mut keep = Vec::new();
    while !order.is_empty() {
        let i = order[0];
        keep.push(i);
        let bi = boxes[i];

        let mut remaining = Vec::with_capacity(order.len().saturating_sub(1));
        for &j in &order[1..] {
            let bj = boxes[j];
            let xx1 = bi[0].max(bj[0]);
            let yy1 = bi[1].max(bj[1]);
            let xx2 = bi[2].min(bj[2]);
            let yy2 = bi[3].min(bj[3]);

            let w = (xx2 - xx1 + 1.0).max(0.0);
            let h = (yy2 - yy1 + 1.0).max(0.0);
            let inter = w * h;
            let union = areas[i] + areas[j] - inter;
            let ovr = if union > 0.0 { inter / union } else { 0.0 };

            if ovr <= nms_thr {
                remaining.push(j);
            }
        }
        order = remaining;
    }

    keep
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn nms_suppresses_overlapping_box_and_keeps_disjoint_box() {
        let boxes = vec![
            [10.0, 10.0, 50.0, 50.0],
            [12.0, 12.0, 52.0, 52.0], // high IoU with box 0
            [100.0, 100.0, 140.0, 140.0],
        ];
        let scores = vec![0.9, 0.8, 0.7];
        assert_eq!(nms(&boxes, &scores, 0.45), vec![0, 2]);
    }

    #[test]
    fn preprocess_yolox_pads_with_114_in_bgr_order() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(208, 104, Rgb([10, 20, 30])));
        let (data, ratio) = preprocess_yolox_bgr(&img, 416);
        assert!((ratio - 2.0).abs() < 1e-5);
        assert_eq!(data.len(), 3 * 416 * 416);
        let plane = 416 * 416;
        // Top-left pixel is BGR = [30, 20, 10]
        assert_eq!(data[0], 30.0);
        assert_eq!(data[plane], 20.0);
        assert_eq!(data[2 * plane], 10.0);
        // Bottom row is padded with 114
        let padded_idx = 300 * 416 + 10;
        assert_eq!(data[padded_idx], 114.0);
    }
}
