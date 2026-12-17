//! Embedded Penpot backend (replaces JVM + PostgreSQL + Redis).
//!
//! One `axum` server per Tauri app: static frontend, generated `/js/config.js`,
//! Transit RPC at `/api/main/methods/:name` (and the legacy
//! `/api/rpc/command/:name`), media assets at `/assets/...` and real-time
//! notifications at `/ws/notifications`.

pub mod file_ops;
pub mod media;
pub mod rpc;
pub mod s3;
pub mod shapes;
pub mod store;
pub mod stubs;
pub mod tokens;
pub mod transit;
pub mod ws;

use axum::body::Bytes;
use axum::extract::{FromRequest, Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use dashmap::DashMap;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tower_http::cors::{AllowOrigin, CorsLayer};

use rpc::RpcError;
use store::Store;
use transit::Tv;

#[derive(Clone, Debug)]
pub struct WsEvent {
    pub topic: String,
    pub message: Tv,
}

pub struct AppState {
    pub store: Arc<Store>,
    pub locks: DashMap<String, Arc<Mutex<()>>>,
    pub events: broadcast::Sender<WsEvent>,
    pub public_uri: String,
    pub static_dir: PathBuf,
}

impl AppState {
    pub fn file_lock(&self, id: &str) -> Arc<Mutex<()>> {
        self.locks
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn publish(&self, topic: &str, message: Tv) {
        let _ = self.events.send(WsEvent {
            topic: topic.to_string(),
            message,
        });
    }
}

/// Handle returned by [`start`]. Call [`BackendHandle::stop`] to shut down.
pub struct BackendHandle {
    pub port: u16,
    pub public_uri: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl BackendHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Start the backend on a free `127.0.0.1:0` port in its own runtime thread.
pub fn start(static_dir: PathBuf, db_path: PathBuf, assets_dir: PathBuf) -> Result<BackendHandle, String> {
    let store = Store::open(&db_path, &assets_dir).map_err(|e| format!("open store: {}", e))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}", e))?;
    let (addr_tx, addr_rx) = std::sync::mpsc::channel::<Result<(u16, String), String>>();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let bind_host = std::env::var("PENPOT_BIND").unwrap_or_else(|_| "127.0.0.1".to_string());
    let bind_port: u16 = std::env::var("PENPOT_PORT")
        .or_else(|_| std::env::var("PORT"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let join = std::thread::Builder::new()
        .name("penpot-backend".into())
        .spawn(move || {
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::bind((bind_host.as_str(), bind_port)).await {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = addr_tx.send(Err(format!("bind: {}", e)));
                        return;
                    }
                };
                let port = match listener.local_addr() {
                    Ok(a) => a.port(),
                    Err(e) => {
                        let _ = addr_tx.send(Err(format!("local_addr: {}", e)));
                        return;
                    }
                };
                let public_uri = std::env::var("PENPOT_PUBLIC_URI")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("http://127.0.0.1:{}", port));
                let state = Arc::new(AppState {
                    store: Arc::new(store),
                    locks: DashMap::new(),
                    events: broadcast::channel(512).0,
                    public_uri: public_uri.clone(),
                    static_dir,
                });
                let app = router(state);
                let _ = addr_tx.send(Ok((port, public_uri)));
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = shutdown_rx.await;
                    })
                    .await;
            });
        })
        .map_err(|e| format!("spawn backend thread: {}", e))?;

    let (port, public_uri) = match addr_rx.recv_timeout(Duration::from_secs(15)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(e),
        Err(e) => return Err(format!("backend did not start: {}", e)),
    };
    Ok(BackendHandle {
        port,
        public_uri,
        shutdown: Some(shutdown_tx),
        join: Some(join),
    })
}

fn build_cors() -> CorsLayer {
    if let Ok(origins) = std::env::var("PENPOT_CORS_ORIGINS") {
        let list: Vec<String> = origins.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if !list.is_empty() {
            let allowed: Vec<header::HeaderValue> = list.iter().filter_map(|s| header::HeaderValue::from_str(s).ok()).collect();
            return CorsLayer::new()
                .allow_origin(AllowOrigin::list(allowed))
                .allow_methods(tower_http::cors::AllowMethods::mirror_request())
                .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
                .allow_credentials(true);
        }
    }
    CorsLayer::permissive()
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/main/methods/{name}", any(rpc_handler))
        .route("/api/rpc/command/{name}", any(rpc_handler))
        .route("/ws/notifications", get(ws::ws_handler))
        .route("/assets/by-id/{id}", get(asset_by_id))
        .route("/assets/by-file-media-id/{id}", get(asset_by_file_media_id))
        .route("/js/config.js", get(config_js))
        .route("/readyz", get(readyz))
        .route("/api/export", any(export_unavailable))
        .route("/api/export/{*path}", any(export_unavailable))
        .fallback(static_handler)
        .layer(build_cors())
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Config & readiness
// ---------------------------------------------------------------------------

async fn readyz(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    format!("ok {}", state.public_uri)
}

async fn export_unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        r#"{"type":"error","code":"exporter-unavailable","message":"The exporter service is not bundled in this build; export via webview rendering is planned"}"#,
    )
        .into_response()
}

async fn config_js(State(state): State<Arc<AppState>>) -> Response {
    let body = format!(
        "// Frontend configuration (generated by Penpot Desktop)\n\
         var penpotFlags = \"disable-email-verification disable-secure-session-cookies disable-google-fonts-provider disable-dashboard-templates-section\";\n\
         var penpotPublicURI = \"{}\";\n",
        state.public_uri
    );
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store, no-cache, max-age=0"),
        ],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// RPC
// ---------------------------------------------------------------------------

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(raw: &str) -> Tv {
    let mut map = Tv::Map(vec![]);
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode(k);
        let v = percent_decode(v);
        if let Some((_, values)) = grouped.iter_mut().find(|(name, _)| *name == k) {
            values.push(v);
        } else {
            grouped.push((k, vec![v]));
        }
    }
    for (k, values) in grouped {
        let value = if values.len() == 1 {
            transit::decode_str(&values[0]).unwrap_or_else(|_| Tv::Str(values[0].clone()))
        } else {
            Tv::Arr(
                values
                    .iter()
                    .map(|v| transit::decode_str(v).unwrap_or_else(|_| Tv::Str(v.clone())))
                    .collect(),
            )
        };
        map.set(&k, value);
    }
    map
}

fn wants_plain_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| {
            let ct = ct.to_ascii_lowercase();
            ct.starts_with("application/json") && !ct.contains("transit")
        })
        .unwrap_or(false)
}

fn encode_response(tv: &Tv, plain_json: bool) -> Response {
    if plain_json {
        (
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            Json(transit::encode_plain_json(tv)).into_response().into_body(),
        )
            .into_response()
    } else {
        (
            [(header::CONTENT_TYPE, "application/transit+json; charset=utf-8")],
            transit::encode_str(tv),
        )
            .into_response()
    }
}

fn error_response(err: RpcError, plain_json: bool) -> Response {
    let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = encode_response(&err.body, plain_json);
    *resp.status_mut() = status;
    resp
}

async fn rpc_handler(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    method: Method,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Response {
    let _ = query;
    let plain_json = wants_plain_json(&headers);
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Multipart upload (upload-file-media-object)
    if method == Method::POST && content_type.starts_with("multipart/form-data") {
        let is_upload = name == "upload-file-media-object";
        let multipart = match Multipart::from_request(request, &state).await {
            Ok(m) => m,
            Err(e) => {
                return error_response(
                    RpcError::validation("media-validation", &format!("invalid multipart body: {}", e)),
                    plain_json,
                )
            }
        };
        if !is_upload {
            return error_response(
                RpcError::validation("params-validation", "multipart is only supported for media uploads"),
                plain_json,
            );
        }
        return handle_media_upload(state, multipart).await;
    }

    let params = if method == Method::GET || method == Method::HEAD {
        let raw = request.uri().query().unwrap_or("");
        parse_query(raw)
    } else {
        let body = match axum::body::to_bytes(request.into_body(), 64 * 1024 * 1024).await {
            Ok(b) => b,
            Err(e) => {
                return error_response(
                    RpcError::validation("params-validation", &format!("cannot read body: {}", e)),
                    plain_json,
                )
            }
        };
        if body.is_empty() {
            Tv::Map(vec![])
        } else {
            let text = String::from_utf8_lossy(&body);
            match transit::decode_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[backend] bad request body for {}: {}", name, e);
                    return error_response(
                        RpcError::validation("params-validation", &format!("invalid request body: {}", e)),
                        plain_json,
                    );
                }
            }
        }
    };

    let result = if name == "create-file-media-object-from-url" {
        rpc::handle_url_import(&state, &params).await
    } else {
        rpc::dispatch(&state, &name, &params)
    };
    match result {
        Ok(tv) => {
            let no_content = matches!(
                name.as_str(),
                "update-comment"
                    | "update-comment-thread"
                    | "update-comment-thread-status"
                    | "update-comment-thread-position"
                    | "update-comment-thread-frame"
                    | "mark-all-threads-as-read"
                    | "delete-comment"
                    | "delete-comment-thread"
            ) && tv.is_null();
            if no_content {
                return Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(axum::body::Body::empty())
                    .unwrap();
            }
            let mut resp = encode_response(&tv, plain_json);
            if matches!(name.as_str(), "login-with-password" | "register-profile") {
                let cookie = if state.public_uri.starts_with("https://") {
                    "auth-token=local-session-token; Path=/; HttpOnly; Secure; SameSite=None"
                } else {
                    "auth-token=local-session-token; Path=/; HttpOnly; SameSite=Lax"
                };
                if let Ok(v) = header::HeaderValue::from_str(cookie) {
                    resp.headers_mut().insert(header::SET_COOKIE, v);
                }
            }
            resp
        }
        Err(err) => error_response(err, plain_json),
    }
}

async fn handle_media_upload(state: Arc<AppState>, mut multipart: Multipart) -> Response {
    let mut file_id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut id: Option<String> = None;
    let mut is_local = true;
    let mut bytes: Option<Vec<u8>> = None;

    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                let field_name = field.name().unwrap_or("").to_string();
                match field_name.as_str() {
                    "content" => {
                        let fname = field.file_name().map(|s| s.to_string());
                        match field.bytes().await {
                            Ok(b) => {
                                bytes = Some(b.to_vec());
                                if name.is_none() {
                                    name = fname;
                                }
                            }
                            Err(e) => {
                                return error_response(
                                    RpcError::validation("media-validation", &format!("cannot read upload: {}", e)),
                                    false,
                                )
                            }
                        }
                    }
                    "file-id" | "name" | "id" | "is-local" => {
                        let value = match field.text().await {
                            Ok(v) => v,
                            Err(e) => {
                                return error_response(
                                    RpcError::validation("media-validation", &format!("cannot read field: {}", e)),
                                    false,
                                )
                            }
                        };
                        match field_name.as_str() {
                            "file-id" => file_id = Some(value),
                            "name" => name = Some(value),
                            "id" => {
                                if !value.is_empty() {
                                    id = Some(value)
                                }
                            }
                            "is-local" => is_local = value != "false" && value != "0",
                            _ => {}
                        }
                    }
                    _ => {
                        let _ = field.bytes().await;
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                return error_response(
                    RpcError::validation("media-validation", &format!("invalid multipart body: {}", e)),
                    false,
                )
            }
        }
    }

    let Some(file_id) = file_id else {
        return error_response(RpcError::validation("params-validation", "missing `file-id`"), false);
    };
    let Some(bytes) = bytes else {
        return error_response(RpcError::validation("media-validation", "missing `content`"), false);
    };
    let name = name.unwrap_or_else(|| "image".to_string());

    // The file must exist.
    match state.store.file(&file_id) {
        Ok(Some(_)) => {}
        Ok(None) => return error_response(RpcError::not_found("file not found"), false),
        Err(e) => return error_response(RpcError::internal(e), false),
    }

    match rpc::finish_upload(&state, &file_id, &name, is_local, id, bytes) {
        Ok(tv) => encode_response(&tv, false),
        Err(e) => error_response(e, false),
    }
}

// ---------------------------------------------------------------------------
// Assets
// ---------------------------------------------------------------------------

async fn serve_blob(state: &Arc<AppState>, storage_id: &str) -> Response {
    match state.store.read_blob(storage_id) {
        Ok(Some((mtype, path))) => match tokio::fs::read(&path).await {
            Ok(bytes) => (
                [
                    (header::CONTENT_TYPE, mtype),
                    (header::CACHE_CONTROL, "public, max-age=31536000, immutable".to_string()),
                ],
                bytes,
            )
                .into_response(),
            Err(e) => (StatusCode::NOT_FOUND, format!("asset not readable: {}", e)).into_response(),
        },
        _ => (StatusCode::NOT_FOUND, "asset not found").into_response(),
    }
}

async fn asset_by_id(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    serve_blob(&state, &id).await
}

async fn asset_by_file_media_id(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.media(&id) {
        Ok(Some(media)) => serve_blob(&state, &media.media_id).await,
        _ => (StatusCode::NOT_FOUND, "media not found").into_response(),
    }
}

// ---------------------------------------------------------------------------
// Static frontend
// ---------------------------------------------------------------------------

fn mime_for(path: &FsPath) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        Some("txt") | Some("xml") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn static_handler(State(state): State<Arc<AppState>>, method: Method, request: Request) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response();
    }
    let raw_path = request.uri().path();
    let decoded = percent_decode(raw_path);
    let rel = decoded.trim_start_matches('/');
    if rel.split('/').any(|seg| seg == "..") || rel.contains('\\') {
        return (StatusCode::BAD_REQUEST, "bad path").into_response();
    }

    let candidate = if rel.is_empty() { state.static_dir.join("index.html") } else { state.static_dir.join(rel) };
    if candidate.is_file() {
        return match tokio::fs::read(&candidate).await {
            Ok(bytes) => (
                [(header::CONTENT_TYPE, mime_for(&candidate))],
                bytes,
            )
                .into_response(),
            Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
        };
    }

    // SPA fallback: extension-less paths get index.html.
    let looks_like_file = FsPath::new(rel).extension().is_some();
    if !looks_like_file {
        let index = state.static_dir.join("index.html");
        if let Ok(bytes) = tokio::fs::read(&index).await {
            return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], bytes).into_response();
        }
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// `axum::body::Bytes` is referenced to keep the import used if handlers grow.
#[allow(dead_code)]
fn _bytes_marker(_: Bytes) {}

/// Listen address helper for tests / logging.
pub fn local_addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}
