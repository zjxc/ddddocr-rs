use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;
use std::time::Instant;

use ddddocr_rs::{
    server::run_http_server, CharsetRange, DdddOcr, DdddOcrConfig, DdddOcrError, OcrOptions,
    Result, SlideEngine,
};

fn print_usage() {
    eprintln!(
        "ddddocr-rs {} - Rust port of ddddocr

USAGE:
    ddddocr-rs serve [OPTIONS]
    ddddocr-rs ocr <IMAGE_PATH> [OPTIONS]
    ddddocr-rs detect <IMAGE_PATH> [OPTIONS]
    ddddocr-rs slide-match <TARGET_PATH> <BACKGROUND_PATH> [--simple]
    ddddocr-rs slide-comparison <TARGET_PATH> <BACKGROUND_PATH>

COMMON OPTIONS:
    --model <PATH>          Explicit OCR ONNX model path (default: auto-find common_old.onnx)
    --charset <PATH>        Custom charsets.json path (for custom trained ONNX models)
    --det-model <PATH>      Explicit YOLOX detection model path (common_det.onnx)
    --models-dir <DIR>      Directory containing ONNX models
    --beta                  Use Beta model (common.onnx + beta charset)
    --range <0-7|CHARS>     Character range preset (e.g. 6 = a-zA-Z0-9) or custom string
    --threads <N>           ONNX Runtime intra-op threads (default: 0 = auto)

OCR OPTIONS:
    --png-fix               Composite transparent PNG onto white background
    --colors <c1,c2>        Comma-separated HSV color filter presets (e.g. red,blue)
    --prob                  Output JSON with per-timestep softmax probabilities

SERVE OPTIONS:
    --host <HOST>           Bind host (default: 127.0.0.1)
    --port <PORT>           Bind port (default: 9898)
    --det                   Also load common_det.onnx for /detect endpoint
    --no-ocr                Start without loading an OCR model (slide/detect only)",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    if let Err(err) = run() {
        eprintln!("Error: {err}");
        process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return Ok(());
    }

    match args[0].as_str() {
        "serve" => cmd_serve(&args[1..]),
        "ocr" => cmd_ocr(&args[1..]),
        "detect" => cmd_detect(&args[1..]),
        "slide-match" => cmd_slide_match(&args[1..]),
        "slide-comparison" => cmd_slide_comparison(&args[1..]),
        other => Err(DdddOcrError::InvalidInput(format!(
            "unknown subcommand '{other}'. Run `ddddocr-rs --help` for usage."
        ))),
    }
}

fn next_arg<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| DdddOcrError::InvalidInput(format!("missing value after {flag}")))
}

fn cmd_serve(args: &[String]) -> Result<()> {
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 9898;
    let mut config = DdddOcrConfig::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => host = next_arg(args, &mut i, "--host")?.to_string(),
            "--port" => {
                let raw = next_arg(args, &mut i, "--port")?;
                port = raw
                    .parse::<u16>()
                    .map_err(|_| DdddOcrError::InvalidInput(format!("invalid port '{raw}'")))?;
            }
            "--model" => config.ocr_model_path = Some(PathBuf::from(next_arg(args, &mut i, "--model")?)),
            "--charset" => {
                config.custom_charset_path = Some(PathBuf::from(next_arg(args, &mut i, "--charset")?))
            }
            "--det-model" => {
                config.det = true;
                config.det_model_path = Some(PathBuf::from(next_arg(args, &mut i, "--det-model")?));
            }
            "--models-dir" => {
                config.models_dir = Some(PathBuf::from(next_arg(args, &mut i, "--models-dir")?))
            }
            "--beta" => config.beta = true,
            "--det" => config.det = true,
            "--no-ocr" => config.ocr = false,
            "--range" => {
                let raw = next_arg(args, &mut i, "--range")?;
                config.default_range = Some(CharsetRange::parse_str(raw)?);
            }
            "--threads" => {
                let raw = next_arg(args, &mut i, "--threads")?;
                config.intra_threads = raw
                    .parse::<usize>()
                    .map_err(|_| DdddOcrError::InvalidInput(format!("invalid threads '{raw}'")))?;
            }
            other => {
                return Err(DdddOcrError::InvalidInput(format!(
                    "unknown serve option '{other}'"
                )));
            }
        }
        i += 1;
    }

    let engine = DdddOcr::new(config)?;
    let addr = format!("{host}:{port}");
    run_http_server(&addr, engine)
}

fn cmd_ocr(args: &[String]) -> Result<()> {
    let mut image_path: Option<PathBuf> = None;
    let mut config = DdddOcrConfig::default();
    let mut options = OcrOptions::default();
    let mut output_prob = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--model" => config.ocr_model_path = Some(PathBuf::from(next_arg(args, &mut i, "--model")?)),
            "--charset" => {
                config.custom_charset_path = Some(PathBuf::from(next_arg(args, &mut i, "--charset")?))
            }
            "--models-dir" => {
                config.models_dir = Some(PathBuf::from(next_arg(args, &mut i, "--models-dir")?))
            }
            "--beta" => config.beta = true,
            "--png-fix" => options.png_fix = true,
            "--prob" => output_prob = true,
            "--colors" => {
                let raw = next_arg(args, &mut i, "--colors")?;
                options.colors = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
            }
            "--range" => {
                let raw = next_arg(args, &mut i, "--range")?;
                config.default_range = Some(CharsetRange::parse_str(raw)?);
            }
            "--threads" => {
                let raw = next_arg(args, &mut i, "--threads")?;
                config.intra_threads = raw
                    .parse::<usize>()
                    .map_err(|_| DdddOcrError::InvalidInput(format!("invalid threads '{raw}'")))?;
            }
            arg if arg.starts_with('-') => {
                return Err(DdddOcrError::InvalidInput(format!(
                    "unknown ocr option '{arg}'"
                )));
            }
            positional => {
                if image_path.is_none() {
                    image_path = Some(PathBuf::from(positional));
                } else {
                    return Err(DdddOcrError::InvalidInput(format!(
                        "unexpected extra argument '{positional}'"
                    )));
                }
            }
        }
        i += 1;
    }

    let img_path = image_path.ok_or_else(|| {
        DdddOcrError::InvalidInput("missing <IMAGE_PATH>. Usage: ddddocr-rs ocr <IMAGE_PATH>".into())
    })?;
    let bytes = fs::read(&img_path)?;
    let mut engine = DdddOcr::new(config)?;
    let started = Instant::now();

    if output_prob {
        let res = engine.classification_probability(&bytes, &options)?;
        println!("{}", serde_json::to_string_pretty(&res)?);
    } else {
        let text = engine.classification_with_options(&bytes, &options)?;
        println!("{text}");
        eprintln!("elapsed: {} ms", started.elapsed().as_millis());
    }
    Ok(())
}

fn cmd_detect(args: &[String]) -> Result<()> {
    let mut image_path: Option<PathBuf> = None;
    let mut config = DdddOcrConfig {
        ocr: false,
        det: true,
        ..Default::default()
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--det-model" | "--model" => {
                config.det_model_path = Some(PathBuf::from(next_arg(args, &mut i, "--det-model")?))
            }
            "--models-dir" => {
                config.models_dir = Some(PathBuf::from(next_arg(args, &mut i, "--models-dir")?))
            }
            "--threads" => {
                let raw = next_arg(args, &mut i, "--threads")?;
                config.intra_threads = raw
                    .parse::<usize>()
                    .map_err(|_| DdddOcrError::InvalidInput(format!("invalid threads '{raw}'")))?;
            }
            arg if arg.starts_with('-') => {
                return Err(DdddOcrError::InvalidInput(format!(
                    "unknown detect option '{arg}'"
                )));
            }
            positional => {
                if image_path.is_none() {
                    image_path = Some(PathBuf::from(positional));
                } else {
                    return Err(DdddOcrError::InvalidInput(format!(
                        "unexpected extra argument '{positional}'"
                    )));
                }
            }
        }
        i += 1;
    }

    let img_path = image_path.ok_or_else(|| {
        DdddOcrError::InvalidInput(
            "missing <IMAGE_PATH>. Usage: ddddocr-rs detect <IMAGE_PATH>".into(),
        )
    })?;
    let bytes = fs::read(&img_path)?;
    let mut engine = DdddOcr::new(config)?;
    let bboxes = engine.detection(&bytes)?;
    println!("{}", serde_json::to_string_pretty(&bboxes)?);
    Ok(())
}

fn cmd_slide_match(args: &[String]) -> Result<()> {
    let mut positional = Vec::new();
    let mut simple_target = false;
    for arg in args {
        match arg.as_str() {
            "--simple" => simple_target = true,
            a if a.starts_with('-') => {
                return Err(DdddOcrError::InvalidInput(format!(
                    "unknown slide-match option '{a}'"
                )));
            }
            p => positional.push(PathBuf::from(p)),
        }
    }
    if positional.len() != 2 {
        return Err(DdddOcrError::InvalidInput(
            "Usage: ddddocr-rs slide-match <TARGET_PATH> <BACKGROUND_PATH> [--simple]".into(),
        ));
    }
    let target = fs::read(&positional[0])?;
    let bg = fs::read(&positional[1])?;
    let res = SlideEngine::new().slide_match_bytes(&target, &bg, simple_target)?;
    println!("{}", serde_json::to_string_pretty(&res)?);
    Ok(())
}

fn cmd_slide_comparison(args: &[String]) -> Result<()> {
    if args.len() != 2 {
        return Err(DdddOcrError::InvalidInput(
            "Usage: ddddocr-rs slide-comparison <TARGET_PATH> <BACKGROUND_PATH>".into(),
        ));
    }
    let target = fs::read(&args[0])?;
    let bg = fs::read(&args[1])?;
    let res = SlideEngine::new().slide_comparison_bytes(&target, &bg)?;
    println!("{}", serde_json::to_string_pretty(&res)?);
    Ok(())
}
