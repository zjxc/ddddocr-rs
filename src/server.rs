use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::charset::CharsetRange;
use crate::color_filter::HsvRange;
use crate::error::{DdddOcrError, Result};
use crate::ocr::OcrOptions;
use crate::preprocess::decode_base64_image;
use crate::DdddOcr;

/// Live runtime statistics reported by the local HTTP OCR server.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ServerStats {
    pub request_count: u64,
    pub success_count: u64,
    pub last_text: Option<String>,
    pub last_elapsed_ms: u128,
    pub last_error: Option<String>,
}

/// Handle to a background HTTP OCR server thread that can be cleanly stopped at any time.
pub struct ServerHandle {
    bind_addr: String,
    stop_flag: Arc<AtomicBool>,
    server: Arc<Server>,
    engine: Arc<Mutex<DdddOcr>>,
    stats: Arc<Mutex<ServerStats>>,
    join_handle: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Bound listen address (e.g. `"127.0.0.1:9898"`).
    pub fn bind_addr(&self) -> &str {
        &self.bind_addr
    }

    /// Snapshot of current recognition statistics.
    pub fn stats_snapshot(&self) -> ServerStats {
        self.stats.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Run a local OCR recognition directly through the active engine (e.g. GUI test button)
    /// and record the result into [`ServerStats`].
    pub fn recognize_bytes_local(
        &self,
        image_bytes: &[u8],
        options: &OcrOptions,
    ) -> Result<(String, u128)> {
        let started = Instant::now();
        let res = {
            let mut guard = self
                .engine
                .lock()
                .map_err(|_| DdddOcrError::Server("engine lock poisoned".into()))?;
            guard.classification_with_options(image_bytes, options)
        };
        let elapsed = started.elapsed().as_millis();
        if let Ok(mut s) = self.stats.lock() {
            s.request_count += 1;
            s.last_elapsed_ms = elapsed;
            match &res {
                Ok(text) => {
                    s.success_count += 1;
                    s.last_text = Some(text.clone());
                    s.last_error = None;
                }
                Err(err) => {
                    s.last_error = Some(err.to_string());
                }
            }
        }
        res.map(|text| (text, elapsed))
    }

    /// Update the active OCR character range dynamically without restarting the server.
    pub fn set_ranges(&self, range: Option<CharsetRange>) -> Result<()> {
        let mut guard = self
            .engine
            .lock()
            .map_err(|_| DdddOcrError::Server("engine lock poisoned".into()))?;
        match range {
            Some(r) => guard.set_ranges(r),
            None => guard.clear_ranges(),
        }
    }

    /// Stop the HTTP server cleanly and release the bound TCP port.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.server.unblock();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RangeParam {
    Preset(u8),
    Text(String),
}

impl RangeParam {
    fn into_charset_range(self) -> Result<CharsetRange> {
        match self {
            RangeParam::Preset(n) => Ok(CharsetRange::Preset(n)),
            RangeParam::Text(s) => CharsetRange::parse_str(&s),
        }
    }
}

#[derive(Debug, Deserialize)]
struct OcrRequest {
    image: String,
    #[serde(default)]
    png_fix: bool,
    #[serde(default)]
    probability: bool,
    #[serde(default, alias = "colors")]
    color_filter_colors: Vec<String>,
    #[serde(default, alias = "custom_color_ranges")]
    color_filter_custom_ranges: Vec<HsvRange>,
    #[serde(default, alias = "range")]
    charset_range: Option<RangeParam>,
}

#[derive(Debug, Deserialize)]
struct SetRangesRequest {
    #[serde(default, alias = "range")]
    charset_range: Option<RangeParam>,
}

#[derive(Debug, Deserialize)]
struct DetectRequest {
    image: String,
}

#[derive(Debug, Deserialize)]
struct SlideMatchRequest {
    target_image: String,
    background_image: String,
    #[serde(default)]
    simple_target: bool,
}

#[derive(Debug, Deserialize)]
struct SlideComparisonRequest {
    target_image: String,
    background_image: String,
}

#[derive(Debug, Serialize)]
struct ApiResponse<T: Serialize> {
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    elapsed_ms: u128,
}

#[derive(Debug, Serialize)]
struct OcrTextData {
    text: String,
}

#[derive(Debug, Serialize)]
struct DetectData {
    bboxes: Vec<[i32; 4]>,
}

#[derive(Debug, Serialize)]
struct StatusData {
    service: &'static str,
    version: &'static str,
    ocr_enabled: bool,
    det_enabled: bool,
    slide_enabled: bool,
}

/// Start the local HTTP OCR server on a background thread and return a stoppable [`ServerHandle`].
pub fn start_http_server_background(
    bind_addr: &str,
    engine: DdddOcr,
    on_update: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<ServerHandle> {
    let server = Arc::new(
        Server::http(bind_addr)
            .map_err(|e| DdddOcrError::Server(format!("failed to bind {bind_addr}: {e}")))?,
    );
    let stop_flag = Arc::new(AtomicBool::new(false));
    let shared_engine = Arc::new(Mutex::new(engine));
    let shared_stats = Arc::new(Mutex::new(ServerStats::default()));

    let thread_server = Arc::clone(&server);
    let thread_stop = Arc::clone(&stop_flag);
    let thread_engine = Arc::clone(&shared_engine);
    let thread_stats = Arc::clone(&shared_stats);

    let join_handle = thread::spawn(move || {
        while !thread_stop.load(Ordering::SeqCst) {
            match thread_server.recv_timeout(Duration::from_millis(200)) {
                Ok(Some(request)) => {
                    handle_request(request, &thread_engine, &thread_stats, on_update.as_ref());
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
    });

    Ok(ServerHandle {
        bind_addr: bind_addr.to_string(),
        stop_flag,
        server,
        engine: shared_engine,
        stats: shared_stats,
        join_handle: Some(join_handle),
    })
}

/// Start a blocking local HTTP API server (default: `127.0.0.1:9898`) with CORS & Chrome PNA headers.
pub fn run_http_server(bind_addr: &str, engine: DdddOcr) -> Result<()> {
    let server = Server::http(bind_addr)
        .map_err(|e| DdddOcrError::Server(format!("failed to bind {bind_addr}: {e}")))?;
    let shared = Arc::new(Mutex::new(engine));
    let stats = Arc::new(Mutex::new(ServerStats::default()));

    println!("ddddocr-rs HTTP server listening on http://{bind_addr}");
    println!("Endpoints: GET /health, GET /status, POST /ocr, POST /detect, POST /slide-match, POST /slide-comparison, POST /set-ranges");

    for request in server.incoming_requests() {
        handle_request(request, &shared, &stats, None);
    }
    Ok(())
}

fn record_ocr_stat(
    stats: &Arc<Mutex<ServerStats>>,
    on_update: Option<&Arc<dyn Fn() + Send + Sync>>,
    result: std::result::Result<&str, &str>,
    elapsed_ms: u128,
) {
    if let Ok(mut s) = stats.lock() {
        s.request_count += 1;
        s.last_elapsed_ms = elapsed_ms;
        match result {
            Ok(text) => {
                s.success_count += 1;
                s.last_text = Some(text.to_string());
                s.last_error = None;
            }
            Err(err) => {
                s.last_error = Some(err.to_string());
            }
        }
    }
    if let Some(cb) = on_update {
        cb();
    }
}

fn handle_request(
    mut request: Request,
    shared: &Arc<Mutex<DdddOcr>>,
    stats: &Arc<Mutex<ServerStats>>,
    on_update: Option<&Arc<dyn Fn() + Send + Sync>>,
) {
    let started = Instant::now();
    let method = request.method().clone();
    let path = request.url().split('?').next().unwrap_or("/").to_string();

    if method == Method::Options {
        respond_empty(request, 204);
        return;
    }

    match (method, path.as_str()) {
        (Method::Get, "/" | "/health") => {
            respond_json(
                request,
                200,
                &ApiResponse {
                    success: true,
                    data: Some("ok"),
                    error: None,
                    elapsed_ms: started.elapsed().as_millis(),
                },
            );
        }
        (Method::Get, "/status") => {
            let guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => {
                    respond_error(request, 500, "engine lock poisoned", started);
                    return;
                }
            };
            respond_json(
                request,
                200,
                &ApiResponse {
                    success: true,
                    data: Some(StatusData {
                        service: "ddddocr-rs",
                        version: env!("CARGO_PKG_VERSION"),
                        ocr_enabled: guard.has_ocr(),
                        det_enabled: guard.has_det(),
                        slide_enabled: true,
                    }),
                    error: None,
                    elapsed_ms: started.elapsed().as_millis(),
                },
            );
        }
        (Method::Post, "/ocr") => {
            let body: OcrRequest = match read_json_body(&mut request) {
                Ok(v) => v,
                Err(e) => {
                    let msg = e.to_string();
                    record_ocr_stat(stats, on_update, Err(&msg), started.elapsed().as_millis());
                    respond_error(request, 400, &msg, started);
                    return;
                }
            };
            let charset_range = match body.charset_range {
                Some(param) => match param.into_charset_range() {
                    Ok(r) => Some(r),
                    Err(e) => {
                        let msg = e.to_string();
                        record_ocr_stat(stats, on_update, Err(&msg), started.elapsed().as_millis());
                        respond_error(request, 400, &msg, started);
                        return;
                    }
                },
                None => None,
            };
            let image_bytes = match decode_base64_image(&body.image) {
                Ok(b) => b,
                Err(e) => {
                    let msg = e.to_string();
                    record_ocr_stat(stats, on_update, Err(&msg), started.elapsed().as_millis());
                    respond_error(request, 400, &msg, started);
                    return;
                }
            };
            let opts = OcrOptions {
                png_fix: body.png_fix,
                colors: body.color_filter_colors,
                custom_color_ranges: body.color_filter_custom_ranges,
                charset_range,
            };

            let mut guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => {
                    respond_error(request, 500, "engine lock poisoned", started);
                    return;
                }
            };

            if body.probability {
                match guard.classification_probability(&image_bytes, &opts) {
                    Ok(prob) => {
                        let elapsed = started.elapsed().as_millis();
                        record_ocr_stat(stats, on_update, Ok(&prob.text), elapsed);
                        respond_json(
                            request,
                            200,
                            &ApiResponse {
                                success: true,
                                data: Some(prob),
                                error: None,
                                elapsed_ms: elapsed,
                            },
                        );
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        record_ocr_stat(stats, on_update, Err(&msg), started.elapsed().as_millis());
                        respond_error(request, 400, &msg, started);
                    }
                }
            } else {
                match guard.classification_with_options(&image_bytes, &opts) {
                    Ok(text) => {
                        let elapsed = started.elapsed().as_millis();
                        record_ocr_stat(stats, on_update, Ok(&text), elapsed);
                        respond_json(
                            request,
                            200,
                            &ApiResponse {
                                success: true,
                                data: Some(OcrTextData { text }),
                                error: None,
                                elapsed_ms: elapsed,
                            },
                        );
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        record_ocr_stat(stats, on_update, Err(&msg), started.elapsed().as_millis());
                        respond_error(request, 400, &msg, started);
                    }
                }
            }
        }
        (Method::Post, "/set-ranges") => {
            let body: SetRangesRequest = match read_json_body(&mut request) {
                Ok(v) => v,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let mut guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => {
                    respond_error(request, 500, "engine lock poisoned", started);
                    return;
                }
            };
            let res = match body.charset_range {
                Some(param) => param.into_charset_range().and_then(|r| guard.set_ranges(r)),
                None => guard.clear_ranges(),
            };
            match res {
                Ok(()) => respond_json(
                    request,
                    200,
                    &ApiResponse {
                        success: true,
                        data: Some("updated"),
                        error: None,
                        elapsed_ms: started.elapsed().as_millis(),
                    },
                ),
                Err(e) => respond_error(request, 400, &e.to_string(), started),
            }
        }
        (Method::Post, "/detect") => {
            let body: DetectRequest = match read_json_body(&mut request) {
                Ok(v) => v,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let mut guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => {
                    respond_error(request, 500, "engine lock poisoned", started);
                    return;
                }
            };
            match guard.detection_base64(&body.image) {
                Ok(bboxes) => respond_json(
                    request,
                    200,
                    &ApiResponse {
                        success: true,
                        data: Some(DetectData { bboxes }),
                        error: None,
                        elapsed_ms: started.elapsed().as_millis(),
                    },
                ),
                Err(e) => respond_error(request, 400, &e.to_string(), started),
            }
        }
        (Method::Post, "/slide-match") => {
            let body: SlideMatchRequest = match read_json_body(&mut request) {
                Ok(v) => v,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let target_bytes = match decode_base64_image(&body.target_image) {
                Ok(b) => b,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let bg_bytes = match decode_base64_image(&body.background_image) {
                Ok(b) => b,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => {
                    respond_error(request, 500, "engine lock poisoned", started);
                    return;
                }
            };
            match guard.slide_match(&target_bytes, &bg_bytes, body.simple_target) {
                Ok(res) => respond_json(
                    request,
                    200,
                    &ApiResponse {
                        success: true,
                        data: Some(res),
                        error: None,
                        elapsed_ms: started.elapsed().as_millis(),
                    },
                ),
                Err(e) => respond_error(request, 400, &e.to_string(), started),
            }
        }
        (Method::Post, "/slide-comparison") => {
            let body: SlideComparisonRequest = match read_json_body(&mut request) {
                Ok(v) => v,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let target_bytes = match decode_base64_image(&body.target_image) {
                Ok(b) => b,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let bg_bytes = match decode_base64_image(&body.background_image) {
                Ok(b) => b,
                Err(e) => {
                    respond_error(request, 400, &e.to_string(), started);
                    return;
                }
            };
            let guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => {
                    respond_error(request, 500, "engine lock poisoned", started);
                    return;
                }
            };
            match guard.slide_comparison(&target_bytes, &bg_bytes) {
                Ok(res) => respond_json(
                    request,
                    200,
                    &ApiResponse {
                        success: true,
                        data: Some(res),
                        error: None,
                        elapsed_ms: started.elapsed().as_millis(),
                    },
                ),
                Err(e) => respond_error(request, 400, &e.to_string(), started),
            }
        }
        _ => {
            respond_error(request, 404, "route not found", started);
        }
    }
}

fn read_json_body<T: for<'de> Deserialize<'de>>(request: &mut Request) -> Result<T> {
    const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;
    let mut buf = String::new();
    request
        .as_reader()
        .take(MAX_BODY_BYTES)
        .read_to_string(&mut buf)?;
    Ok(serde_json::from_str(&buf)?)
}

fn cors_headers() -> Vec<Header> {
    let pairs = [
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("Access-Control-Allow-Headers", "Content-Type"),
        ("Access-Control-Allow-Private-Network", "true"),
    ];
    pairs
        .into_iter()
        .filter_map(|(k, v)| Header::from_bytes(k.as_bytes(), v.as_bytes()).ok())
        .collect()
}

fn respond_empty(request: Request, status: u16) {
    let mut resp = Response::empty(status);
    for header in cors_headers() {
        resp = resp.with_header(header);
    }
    let _ = request.respond(resp);
}

fn respond_json<T: Serialize>(request: Request, status: u16, payload: &T) {
    let json = serde_json::to_string(payload).unwrap_or_else(|_| {
        r#"{"success":false,"error":"failed to serialize response","elapsed_ms":0}"#.to_string()
    });
    let mut resp = Response::from_string(json).with_status_code(status);
    if let Ok(ct) = Header::from_bytes(
        &b"Content-Type"[..],
        &b"application/json; charset=utf-8"[..],
    ) {
        resp = resp.with_header(ct);
    }
    for header in cors_headers() {
        resp = resp.with_header(header);
    }
    let _ = request.respond(resp);
}

fn respond_error(request: Request, status: u16, message: &str, started: Instant) {
    respond_json(
        request,
        status,
        &ApiResponse::<()> {
            success: false,
            data: None,
            error: Some(message.to_string()),
            elapsed_ms: started.elapsed().as_millis(),
        },
    );
}
