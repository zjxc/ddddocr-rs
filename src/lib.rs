//! `ddddocr-rs`: A fast, low-footprint Rust port of `ddddocr`.
//!
//! Includes:
//! - OCR text recognition (`common_old.onnx`, `common.onnx`, and custom `dddd_trainer` ONNX models)
//! - Embedded official 8,210-character charsets (Old & Beta) + `0..=7` / custom character range filtering
//! - Exact Pillow BT.601 grayscale + Lanczos3 + normalization preprocessing & PNG RGBA white compositing
//! - Pure-Rust OpenCV-compatible HSV color filtering
//! - YOLOX object detection (`common_det.onnx`)
//! - Pure-Rust slide captcha matching (`slide_match` & `slide_comparison`, no OpenCV C++ required)
//! - Built-in local HTTP API server for browser extension / local tool integration

pub mod charset;
pub mod color_filter;
pub mod detection;
pub mod error;
pub mod ocr;
pub mod preprocess;
pub mod server;
pub mod slide;

use std::path::{Path, PathBuf};

pub use charset::{BuiltinCharset, CharsetManager, CharsetRange, CustomCharsetConfig};
pub use color_filter::{ColorFilter, HsvRange};
pub use detection::DetectionEngine;
pub use error::{DdddOcrError, Result};
pub use ocr::{OcrEngine, OcrOptions, ProbabilityResult};
pub use slide::{SlideComparisonResult, SlideEngine, SlideMatchResult};

/// Configuration builder for constructing a unified [`DdddOcr`] instance.
#[derive(Debug, Clone)]
pub struct DdddOcrConfig {
    /// Enable OCR engine (default: `true`).
    pub ocr: bool,
    /// Enable YOLOX object detection engine (default: `false`).
    pub det: bool,
    /// Use Beta OCR model (`common.onnx`) instead of default Old model (`common_old.onnx`).
    pub beta: bool,
    /// Optional explicit OCR model path (overrides auto-discovery).
    pub ocr_model_path: Option<PathBuf>,
    /// Optional explicit custom `charsets.json` path (used with custom ONNX model).
    pub custom_charset_path: Option<PathBuf>,
    /// Optional explicit detection model path (`common_det.onnx`).
    pub det_model_path: Option<PathBuf>,
    /// Optional directory to search for default ONNX models.
    pub models_dir: Option<PathBuf>,
    /// ONNX Runtime intra-op CPU thread count (`0` = runtime default).
    pub intra_threads: usize,
    /// Optional default OCR character range restriction (e.g. `CharsetRange::Preset(6)`).
    pub default_range: Option<CharsetRange>,
}

impl Default for DdddOcrConfig {
    fn default() -> Self {
        Self {
            ocr: true,
            det: false,
            beta: false,
            ocr_model_path: None,
            custom_charset_path: None,
            det_model_path: None,
            models_dir: None,
            intra_threads: 0,
            default_range: None,
        }
    }
}

/// High-level facade mirroring Python `ddddocr.DdddOcr`.
pub struct DdddOcr {
    ocr_engine: Option<OcrEngine>,
    det_engine: Option<DetectionEngine>,
    slide_engine: SlideEngine,
}

impl DdddOcr {
    /// Construct a [`DdddOcr`] instance from [`DdddOcrConfig`].
    pub fn new(config: DdddOcrConfig) -> Result<Self> {
        let ocr_engine = if config.ocr {
            let mut engine = match (&config.ocr_model_path, &config.custom_charset_path) {
                (Some(model_path), Some(charset_path)) => {
                    OcrEngine::from_custom_files(model_path, charset_path, config.intra_threads)?
                }
                (Some(model_path), None) => {
                    let variant = if config.beta {
                        BuiltinCharset::Beta
                    } else {
                        BuiltinCharset::Old
                    };
                    OcrEngine::from_model_file(model_path, variant, config.intra_threads)?
                }
                (None, Some(_)) => {
                    return Err(DdddOcrError::InvalidInput(
                        "custom_charset_path requires ocr_model_path to be set".into(),
                    ));
                }
                (None, None) => {
                    let filename = if config.beta {
                        "common.onnx"
                    } else {
                        "common_old.onnx"
                    };
                    let variant = if config.beta {
                        BuiltinCharset::Beta
                    } else {
                        BuiltinCharset::Old
                    };
                    let resolved = resolve_model_path(filename, config.models_dir.as_deref())?;
                    OcrEngine::from_model_file(resolved, variant, config.intra_threads)?
                }
            };

            if let Some(range) = config.default_range {
                engine.set_ranges(range)?;
            }
            Some(engine)
        } else {
            None
        };

        let det_engine = if config.det {
            let path = match config.det_model_path {
                Some(p) => p,
                None => resolve_model_path("common_det.onnx", config.models_dir.as_deref())?,
            };
            Some(DetectionEngine::from_model_file(
                path,
                config.intra_threads,
            )?)
        } else {
            None
        };

        Ok(Self {
            ocr_engine,
            det_engine,
            slide_engine: SlideEngine::new(),
        })
    }

    pub fn has_ocr(&self) -> bool {
        self.ocr_engine.is_some()
    }

    pub fn has_det(&self) -> bool {
        self.det_engine.is_some()
    }

    /// Restrict OCR decoding to a preset (`0..=7`) or custom character subset.
    pub fn set_ranges(&mut self, range: CharsetRange) -> Result<()> {
        self.ocr_mut()?.set_ranges(range)
    }

    /// Clear OCR character range restriction.
    pub fn clear_ranges(&mut self) -> Result<()> {
        self.ocr_mut()?.clear_ranges();
        Ok(())
    }

    /// Recognize text from raw image bytes using default options.
    pub fn classification(&mut self, image_bytes: &[u8]) -> Result<String> {
        self.ocr_mut()?.classification_bytes(image_bytes)
    }

    /// Recognize text from raw image bytes with custom options (`png_fix`, color filter, range).
    pub fn classification_with_options(
        &mut self,
        image_bytes: &[u8],
        options: &OcrOptions,
    ) -> Result<String> {
        self.ocr_mut()?
            .classification_with_options(image_bytes, options)
    }

    /// Recognize text from base64 image data.
    pub fn classification_base64(
        &mut self,
        image_base64: &str,
        options: &OcrOptions,
    ) -> Result<String> {
        self.ocr_mut()?
            .classification_base64(image_base64, options)
    }

    /// Recognize text and return full per-timestep softmax probability matrix.
    pub fn classification_probability(
        &mut self,
        image_bytes: &[u8],
        options: &OcrOptions,
    ) -> Result<ProbabilityResult> {
        self.ocr_mut()?
            .classification_probability(image_bytes, options)
    }

    /// Detect bounding boxes `[x1, y1, x2, y2]` from raw image bytes.
    pub fn detection(&mut self, image_bytes: &[u8]) -> Result<Vec<[i32; 4]>> {
        self.det_mut()?.detection_bytes(image_bytes)
    }

    /// Detect bounding boxes `[x1, y1, x2, y2]` from base64 image data.
    pub fn detection_base64(&mut self, image_base64: &str) -> Result<Vec<[i32; 4]>> {
        self.det_mut()?.detection_base64(image_base64)
    }

    /// Match slider puzzle piece against background image.
    pub fn slide_match(
        &self,
        target_bytes: &[u8],
        background_bytes: &[u8],
        simple_target: bool,
    ) -> Result<SlideMatchResult> {
        self.slide_engine
            .slide_match_bytes(target_bytes, background_bytes, simple_target)
    }

    /// Locate slider notch by comparing notched image against clean background.
    pub fn slide_comparison(
        &self,
        target_bytes: &[u8],
        background_bytes: &[u8],
    ) -> Result<SlideComparisonResult> {
        self.slide_engine
            .slide_comparison_bytes(target_bytes, background_bytes)
    }

    fn ocr_mut(&mut self) -> Result<&mut OcrEngine> {
        self.ocr_engine
            .as_mut()
            .ok_or_else(|| DdddOcrError::InvalidInput("OCR engine is not enabled".into()))
    }

    fn det_mut(&mut self) -> Result<&mut DetectionEngine> {
        self.det_engine
            .as_mut()
            .ok_or_else(|| DdddOcrError::InvalidInput("detection engine is not enabled".into()))
    }
}

/// Resolve an official ONNX model path by checking explicit `models_dir`, environment variable
/// `DDDDOCR_MODELS_DIR`, `./models/<name>`, `./<name>`, and `<exe_dir>/models/<name>`.
pub fn resolve_model_path(filename: &str, models_dir: Option<&Path>) -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = models_dir {
        candidates.push(dir.join(filename));
    }
    if let Ok(env_dir) = std::env::var("DDDDOCR_MODELS_DIR") {
        if !env_dir.trim().is_empty() {
            candidates.push(PathBuf::from(env_dir).join(filename));
        }
    }
    candidates.push(PathBuf::from("models").join(filename));
    candidates.push(PathBuf::from(filename));
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join("models").join(filename));
            candidates.push(exe_dir.join(filename));
        }
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    let searched = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(DdddOcrError::ModelLoad(format!(
        "could not locate model '{filename}'; searched: [{searched}]. Run scripts/download_models.ps1 or pass --model"
    )))
}
