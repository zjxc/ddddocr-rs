use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::DynamicImage;
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use serde::{Deserialize, Serialize};

use crate::charset::{BuiltinCharset, CharsetManager, CharsetRange};
use crate::color_filter::{ColorFilter, HsvRange};
use crate::error::{DdddOcrError, Result};
use crate::preprocess::{
    decode_base64_image, load_image_from_bytes, prepare_ocr_tensor, OcrInputSpec,
};

/// Per-call options for OCR recognition.
#[derive(Debug, Clone, Default)]
pub struct OcrOptions {
    /// Composite transparent PNG RGBA pixels onto a white background before OCR.
    pub png_fix: bool,
    /// Optional built-in HSV color filter names (e.g. `["red", "blue"]`).
    pub colors: Vec<String>,
    /// Optional custom HSV color ranges (OpenCV scale: H 0..=180, S 0..=255, V 0..=255).
    pub custom_color_ranges: Vec<HsvRange>,
    /// Optional per-call character range override (does not mutate the engine's default range).
    pub charset_range: Option<CharsetRange>,
}

/// Full probability output matching `classification(..., probability=True)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbabilityResult {
    pub text: String,
    pub charsets: Vec<String>,
    pub probability: Vec<Vec<f32>>,
}

/// OCR recognition engine powered by ONNX Runtime (`ort`).
pub struct OcrEngine {
    session: Session,
    charset_manager: CharsetManager,
    input_spec: OcrInputSpec,
    is_custom_model: bool,
}

impl OcrEngine {
    /// Load an official `ddddocr` OCR ONNX model (`common_old.onnx` or `common.onnx`) from disk.
    pub fn from_model_file<P: AsRef<Path>>(
        model_path: P,
        variant: BuiltinCharset,
        intra_threads: usize,
    ) -> Result<Self> {
        let path_ref = model_path.as_ref();
        if !path_ref.exists() {
            return Err(DdddOcrError::ModelLoad(format!(
                "OCR model file not found: '{}'",
                path_ref.display()
            )));
        }
        let session = build_session_from_file(path_ref, intra_threads)?;
        let charset_manager = CharsetManager::from_builtin(variant)?;
        Ok(Self {
            session,
            charset_manager,
            input_spec: OcrInputSpec::Official,
            is_custom_model: false,
        })
    }

    /// Load an official `ddddocr` OCR ONNX model from in-memory bytes (e.g. `include_bytes!`).
    pub fn from_model_bytes(
        model_bytes: &[u8],
        variant: BuiltinCharset,
        intra_threads: usize,
    ) -> Result<Self> {
        let session = build_session_from_memory(model_bytes, intra_threads)?;
        let charset_manager = CharsetManager::from_builtin(variant)?;
        Ok(Self {
            session,
            charset_manager,
            input_spec: OcrInputSpec::Official,
            is_custom_model: false,
        })
    }

    /// Load a custom `dddd_trainer` exported ONNX model + `charsets.json`.
    pub fn from_custom_files<P: AsRef<Path>, Q: AsRef<Path>>(
        model_path: P,
        charset_path: Q,
        intra_threads: usize,
    ) -> Result<Self> {
        let model_ref = model_path.as_ref();
        if !model_ref.exists() {
            return Err(DdddOcrError::ModelLoad(format!(
                "custom OCR model file not found: '{}'",
                model_ref.display()
            )));
        }
        let (charset_manager, config) = CharsetManager::from_custom_json_file(charset_path)?;
        let session = build_session_from_file(model_ref, intra_threads)?;
        Ok(Self {
            session,
            charset_manager,
            input_spec: OcrInputSpec::Custom {
                resize: config.image,
                word: config.word,
                channel: config.channel,
            },
            is_custom_model: true,
        })
    }

    /// Set the default character range restriction (`0..=7` preset or custom string/list).
    pub fn set_ranges(&mut self, range: CharsetRange) -> Result<()> {
        self.charset_manager.set_ranges(range)
    }

    /// Clear the default character range restriction.
    pub fn clear_ranges(&mut self) {
        self.charset_manager.clear_ranges();
    }

    /// Access the underlying charset manager.
    pub fn charset_manager(&self) -> &CharsetManager {
        &self.charset_manager
    }

    /// Recognize captcha text from raw encoded image bytes using default options.
    pub fn classification_bytes(&mut self, image_bytes: &[u8]) -> Result<String> {
        self.classification_with_options(image_bytes, &OcrOptions::default())
    }

    /// Recognize captcha text from a base64 string (raw base64 or `data:image/...;base64,...`).
    pub fn classification_base64(
        &mut self,
        image_base64: &str,
        options: &OcrOptions,
    ) -> Result<String> {
        let bytes = decode_base64_image(image_base64)?;
        self.classification_with_options(&bytes, options)
    }

    /// Recognize captcha text from encoded image bytes with full options.
    pub fn classification_with_options(
        &mut self,
        image_bytes: &[u8],
        options: &OcrOptions,
    ) -> Result<String> {
        let img = load_image_from_bytes(image_bytes)?;
        self.classification_image(&img, options)
    }

    /// Recognize captcha text from an already-decoded `DynamicImage`.
    pub fn classification_image(
        &mut self,
        img: &DynamicImage,
        options: &OcrOptions,
    ) -> Result<String> {
        let color_filter = build_optional_color_filter(options)?;
        let prepared =
            prepare_ocr_tensor(img, &self.input_spec, options.png_fix, color_filter.as_ref())?;

        // Resolve effective charset manager (optional per-call override).
        let override_mgr = match &options.charset_range {
            Some(range) => {
                let mut tmp = self.charset_manager.clone();
                tmp.set_ranges(range.clone())?;
                Some(tmp)
            }
            None => None,
        };
        let active_mgr = override_mgr.as_ref().unwrap_or(&self.charset_manager);

        let input_name = self
            .session
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "input1".to_string());
        let input_tensor = Tensor::from_array((prepared.shape, prepared.data))?;
        let outputs = self
            .session
            .run(ort::inputs![input_name.as_str() => input_tensor])?;

        if outputs.len() == 0 {
            return Err(DdddOcrError::Inference(
                "OCR model returned no output tensors".into(),
            ));
        }

        let output_val = &outputs[0];

        // Official models (and logit-based custom models) output f32 logits.
        if let Ok((shape, logits)) = output_val.try_extract_tensor::<f32>() {
            let dims: &[i64] = shape;
            let (seq_len, num_classes) = infer_logit_layout(dims, logits.len())?;
            return Ok(decode_ctc_logits(logits, seq_len, num_classes, active_mgr));
        }

        // Some custom `dddd_trainer` ONNX exports already include ArgMax and output i64/i32 indices.
        if let Ok((_shape, indices)) = output_val.try_extract_tensor::<i64>() {
            return Ok(decode_ctc_indices(
                indices.iter().map(|&v| v.max(0) as usize),
                active_mgr,
                self.is_custom_model && matches!(self.input_spec, OcrInputSpec::Custom { word: true, .. }),
            ));
        }
        if let Ok((_shape, indices)) = output_val.try_extract_tensor::<i32>() {
            return Ok(decode_ctc_indices(
                indices.iter().map(|&v| v.max(0) as usize),
                active_mgr,
                self.is_custom_model && matches!(self.input_spec, OcrInputSpec::Custom { word: true, .. }),
            ));
        }

        Err(DdddOcrError::Inference(
            "unsupported OCR output tensor element type (expected f32, i64, or i32)".into(),
        ))
    }

    /// Recognize captcha text and return the per-timestep softmax probability matrix
    /// (matching Python `classification(..., probability=True)`).
    pub fn classification_probability(
        &mut self,
        image_bytes: &[u8],
        options: &OcrOptions,
    ) -> Result<ProbabilityResult> {
        if self.is_custom_model {
            return Err(DdddOcrError::InvalidInput(
                "probability output is only supported for official logit-based OCR models".into(),
            ));
        }

        let img = load_image_from_bytes(image_bytes)?;
        let color_filter = build_optional_color_filter(options)?;
        let prepared =
            prepare_ocr_tensor(&img, &self.input_spec, options.png_fix, color_filter.as_ref())?;

        let override_mgr = match &options.charset_range {
            Some(range) => {
                let mut tmp = self.charset_manager.clone();
                tmp.set_ranges(range.clone())?;
                Some(tmp)
            }
            None => None,
        };
        let active_mgr = override_mgr.as_ref().unwrap_or(&self.charset_manager);

        let input_name = self
            .session
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "input1".to_string());
        let input_tensor = Tensor::from_array((prepared.shape, prepared.data))?;
        let outputs = self
            .session
            .run(ort::inputs![input_name.as_str() => input_tensor])?;

        if outputs.len() == 0 {
            return Err(DdddOcrError::Inference(
                "OCR model returned no output tensors".into(),
            ));
        }

        let (shape, logits) = outputs[0].try_extract_tensor::<f32>()?;
        let dims: &[i64] = shape;
        let (seq_len, num_classes) = infer_logit_layout(dims, logits.len())?;

        let text = decode_ctc_logits(logits, seq_len, num_classes, active_mgr);
        let probability = compute_timestep_probabilities(logits, seq_len, num_classes, active_mgr);
        let charsets = active_mgr.active_chars().to_vec();

        Ok(ProbabilityResult {
            text,
            charsets,
            probability,
        })
    }
}

static ORT_INIT: OnceLock<()> = OnceLock::new();

#[cfg(target_os = "windows")]
const ORT_DYLIB_NAME: &str = "onnxruntime.dll";
#[cfg(target_os = "macos")]
const ORT_DYLIB_NAME: &str = "libonnxruntime.dylib";
#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
const ORT_DYLIB_NAME: &str = "libonnxruntime.so";

fn find_ort_dylib() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    let mut candidates = Vec::new();
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join(ORT_DYLIB_NAME));
            candidates.push(exe_dir.join("models").join(ORT_DYLIB_NAME));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("models").join(ORT_DYLIB_NAME));
                if let Some(grandparent) = parent.parent() {
                    candidates.push(grandparent.join("models").join(ORT_DYLIB_NAME));
                }
            }
        }
    }
    candidates.push(PathBuf::from(ORT_DYLIB_NAME));
    candidates.push(PathBuf::from("models").join(ORT_DYLIB_NAME));
    if let Ok(models_dir) = std::env::var("DDDDOCR_MODELS_DIR") {
        if !models_dir.trim().is_empty() {
            candidates.push(PathBuf::from(models_dir).join(ORT_DYLIB_NAME));
        }
    }

    candidates.into_iter().find(|p| p.is_file())
}

pub(crate) fn ensure_ort_initialized() -> Result<()> {
    if ORT_INIT.get().is_some() {
        return Ok(());
    }
    let dylib = find_ort_dylib().ok_or_else(|| {
        DdddOcrError::ModelLoad(format!(
            "could not find '{ORT_DYLIB_NAME}'. Run scripts/download_models.ps1 or set ORT_DYLIB_PATH"
        ))
    })?;
    let path_str = dylib.to_string_lossy().into_owned();
    ort::init_from(&path_str)
        .commit()
        .map_err(|e| DdddOcrError::ModelLoad(format!("failed to load '{path_str}': {e}")))?;
    let _ = ORT_INIT.set(());
    Ok(())
}

pub(crate) fn build_session_from_file(path: &Path, intra_threads: usize) -> Result<Session> {
    ensure_ort_initialized()?;
    let mut builder =
        Session::builder()?.with_optimization_level(GraphOptimizationLevel::Level3)?;
    if intra_threads > 0 {
        builder = builder.with_intra_threads(intra_threads)?;
    }
    builder
        .commit_from_file(path)
        .map_err(|e| DdddOcrError::ModelLoad(format!("'{}': {e}", path.display())))
}

pub(crate) fn build_session_from_memory(bytes: &[u8], intra_threads: usize) -> Result<Session> {
    ensure_ort_initialized()?;
    let mut builder =
        Session::builder()?.with_optimization_level(GraphOptimizationLevel::Level3)?;
    if intra_threads > 0 {
        builder = builder.with_intra_threads(intra_threads)?;
    }
    builder
        .commit_from_memory(bytes)
        .map_err(|e| DdddOcrError::ModelLoad(e.to_string()))
}

fn build_optional_color_filter(options: &OcrOptions) -> Result<Option<ColorFilter>> {
    if options.colors.is_empty() && options.custom_color_ranges.is_empty() {
        return Ok(None);
    }
    Ok(Some(ColorFilter::new(
        &options.colors,
        &options.custom_color_ranges,
    )?))
}

/// Infer `(seq_len, num_classes)` from ONNX OCR output shape `[T, 1, C]`, `[1, T, C]`, or `[T, C]`.
pub fn infer_logit_layout(dims: &[i64], total_len: usize) -> Result<(usize, usize)> {
    match dims {
        [t, 1, c] if *t > 0 && *c > 0 => Ok((*t as usize, *c as usize)),
        [1, t, c] if *t > 0 && *c > 0 => Ok((*t as usize, *c as usize)),
        [t, c] if *t > 0 && *c > 0 => Ok((*t as usize, *c as usize)),
        _ => Err(DdddOcrError::Inference(format!(
            "unexpected OCR logits shape {dims:?} (elements={total_len})"
        ))),
    }
}

/// Greedy CTC decoder over flat `[seq_len, num_classes]` logits with optional charset range mask.
pub fn decode_ctc_logits(
    logits: &[f32],
    seq_len: usize,
    num_classes: usize,
    charset_manager: &CharsetManager,
) -> String {
    let mut out = String::new();
    let mut last_idx: usize = 0;

    if charset_manager.has_range_filter() {
        let valid = charset_manager.valid_indices();
        for t in 0..seq_len {
            let row = &logits[t * num_classes..(t + 1) * num_classes];
            let mut best_pos = 0usize;
            let mut best_score = f32::NEG_INFINITY;
            for (pos, &class_idx) in valid.iter().enumerate() {
                if let Some(&score) = row.get(class_idx) {
                    if score > best_score {
                        best_score = score;
                        best_pos = pos;
                    }
                }
            }
            if best_pos == last_idx {
                continue;
            }
            last_idx = best_pos;
            if best_pos != 0 {
                out.push_str(charset_manager.index_to_char(valid[best_pos]));
            }
        }
    } else {
        for t in 0..seq_len {
            let row = &logits[t * num_classes..(t + 1) * num_classes];
            let mut best_idx = 0usize;
            let mut best_score = f32::NEG_INFINITY;
            for (idx, &score) in row.iter().enumerate() {
                if score > best_score {
                    best_score = score;
                    best_idx = idx;
                }
            }
            if best_idx == last_idx {
                continue;
            }
            last_idx = best_idx;
            if best_idx != 0 {
                out.push_str(charset_manager.index_to_char(best_idx));
            }
        }
    }

    out
}

/// Greedy CTC (or direct word-mode) decoding over pre-argmaxed class indices.
pub fn decode_ctc_indices<I: IntoIterator<Item = usize>>(
    indices: I,
    charset_manager: &CharsetManager,
    word_mode: bool,
) -> String {
    let mut out = String::new();
    if word_mode {
        for idx in indices {
            out.push_str(charset_manager.index_to_char(idx));
        }
        return out;
    }

    let mut last_idx = 0usize;
    for idx in indices {
        if idx == last_idx {
            continue;
        }
        last_idx = idx;
        if idx != 0 {
            out.push_str(charset_manager.index_to_char(idx));
        }
    }
    out
}

/// Compute numerically stable per-timestep softmax probabilities, slicing to `valid_indices` when filtered.
pub fn compute_timestep_probabilities(
    logits: &[f32],
    seq_len: usize,
    num_classes: usize,
    charset_manager: &CharsetManager,
) -> Vec<Vec<f32>> {
    let mut result = Vec::with_capacity(seq_len);
    let filtered = charset_manager.has_range_filter();
    let valid = charset_manager.valid_indices();

    for t in 0..seq_len {
        let row = &logits[t * num_classes..(t + 1) * num_classes];
        let max_v = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut exps = Vec::with_capacity(num_classes);
        let mut sum = 0.0f32;
        for &v in row {
            let e = (v - max_v).exp();
            sum += e;
            exps.push(e);
        }
        let inv_sum = if sum > 0.0 { 1.0 / sum } else { 0.0 };

        if filtered {
            let sliced = valid
                .iter()
                .map(|&idx| exps.get(idx).copied().unwrap_or(0.0) * inv_sum)
                .collect();
            result.push(sliced);
        } else {
            result.push(exps.into_iter().map(|e| e * inv_sum).collect());
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_decodes_repeats_and_blanks_correctly() {
        let mgr = CharsetManager::from_vec(vec![
            "".into(),
            "a".into(),
            "b".into(),
            "3".into(),
            "汉".into(),
        ]);
        // Sequence of argmax classes: [1('a'), 1('a'), 0(''), 1('a'), 2('b'), 3('3')] -> "aab3"
        let logits: Vec<f32> = vec![
            0.0, 5.0, 0.0, 0.0, 0.0, // a
            0.0, 4.0, 0.0, 0.0, 0.0, // a (collapsed)
            5.0, 0.0, 0.0, 0.0, 0.0, // blank
            0.0, 4.0, 0.0, 0.0, 0.0, // a (emitted after blank)
            0.0, 0.0, 5.0, 0.0, 0.0, // b
            0.0, 0.0, 0.0, 5.0, 0.0, // 3
        ];
        assert_eq!(decode_ctc_logits(&logits, 6, 5, &mgr), "aab3");
    }

    #[test]
    fn ctc_range_filter_suppresses_out_of_range_chinese_char() {
        let mut mgr = CharsetManager::from_vec(vec![
            "".into(),
            "a".into(),
            "b".into(),
            "3".into(),
            "汉".into(),
        ]);
        mgr.set_ranges(CharsetRange::Preset(6)).unwrap();

        // Step 0 prefers '汉' (idx 4) strongly, second choice is 'a' (idx 1)
        // Step 1 prefers '3' (idx 3)
        let logits: Vec<f32> = vec![
            0.0, 3.0, 1.0, 0.5, 9.0, // filtered -> 'a'
            0.0, 0.1, 0.2, 4.0, 0.0, // filtered -> '3'
        ];
        assert_eq!(decode_ctc_logits(&logits, 2, 5, &mgr), "a3");

        let probs = compute_timestep_probabilities(&logits, 2, 5, &mgr);
        assert_eq!(probs.len(), 2);
        assert_eq!(probs[0].len(), 4); // blank + a, b, 3
        assert!(probs[0][1] > probs[0][2]);
    }
}
