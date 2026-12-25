use thiserror::Error;

/// Unified error type for `ddddocr-rs`.
#[derive(Debug, Error)]
pub enum DdddOcrError {
    #[error("failed to load model: {0}")]
    ModelLoad(String),

    #[error("ONNX runtime inference error: {0}")]
    Inference(String),

    #[error("image processing error: {0}")]
    ImageProcess(String),

    #[error("invalid base64 image data: {0}")]
    Base64(String),

    #[error("invalid input parameter: {0}")]
    InvalidInput(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("HTTP server error: {0}")]
    Server(String),
}

impl From<ort::Error> for DdddOcrError {
    fn from(err: ort::Error) -> Self {
        Self::Inference(err.to_string())
    }
}

impl From<image::ImageError> for DdddOcrError {
    fn from(err: image::ImageError) -> Self {
        Self::ImageProcess(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, DdddOcrError>;
