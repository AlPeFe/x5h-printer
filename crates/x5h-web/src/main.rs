//! Web front-end for the `x5h` driver.
//!
//! Blocking Bluetooth I/O runs inside `spawn_blocking` so the async runtime is
//! never stalled by a printer that is slow to answer.

use std::sync::{Arc, Mutex};

use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use x5h::{
    build_job, pair, render_text, scan, Bitmap, Dither, JobOptions, Printer, Profile, TextOptions,
};

const INDEX_HTML: &str = include_str!("../static/index.html");

type Shared = Arc<Mutex<Inner>>;

#[derive(Default)]
struct Inner {
    printer: Option<Printer>,
    address: String,
    channel: u8,
    profile: String,
    log: Vec<String>,
}

impl Inner {
    fn note(&mut self, message: impl Into<String>) {
        self.log.push(message.into());
        if self.log.len() > 300 {
            self.log.remove(0);
        }
    }

    fn connected(&self) -> bool {
        self.printer.is_some()
    }

    fn sync_log(&mut self) {
        if let Some(printer) = &self.printer {
            for line in &printer.log {
                if !self.log.contains(line) {
                    self.log.push(line.clone());
                }
            }
            while self.log.len() > 300 {
                self.log.remove(0);
            }
        }
    }
}

#[derive(Deserialize, Default, Clone)]
struct Params {
    kind: Option<String>,
    scale: Option<u32>,
    dither: Option<String>,
    invert: Option<bool>,
    rotate: Option<bool>,
    speed: Option<u8>,
    energy: Option<u16>,
    blackening: Option<u8>,
    rle: Option<bool>,
    feed: Option<bool>,
    width: Option<u16>,
    png_scale: Option<u32>,
}

impl Params {
    fn options(&self, profile: &Profile) -> JobOptions {
        let mut options = JobOptions::for_profile(profile);
        if let Some(rle) = self.rle {
            options.rle = rle && profile.rle;
        }
        if let Some(speed) = self.speed {
            options.speed = speed.clamp(1, 30);
        }
        if let Some(energy) = self.energy {
            options.energy = energy;
        }
        if let Some(level) = self.blackening {
            options.blackening = level.clamp(1, 5);
        }
        if self.feed == Some(false) {
            options.post_feed = 0;
        }
        options.is_text = self.kind.as_deref() == Some("text");
        options
    }

    fn bitmap(&self, body: &[u8], profile: &Profile) -> Result<Bitmap, String> {
        let width = self.width.unwrap_or(profile.width).clamp(64, profile.width);
        let invert = self.invert.unwrap_or(false);
        let mut bitmap = match self.kind.as_deref().unwrap_or("text") {
            "image" => Bitmap::from_image_bytes(
                body,
                width,
                Dither::parse(self.dither.as_deref().unwrap_or("fs")),
                invert,
            )
            .map_err(|e| e.to_string())?,
            _ => {
                let text = String::from_utf8_lossy(body);
                if text.trim().is_empty() {
                    return Err("el texto está vacío".into());
                }
                let opts = TextOptions {
                    scale: self.scale.unwrap_or(2).clamp(1, 6),
                    invert,
                    ..TextOptions::default()
                };
                render_text(&text, width, &opts)
            }
        };
        if self.rotate.unwrap_or(false) {
            bitmap = bitmap.rotated90();
            if bitmap.width > profile.width {
                bitmap = bitmap.centered(profile.width);
            }
        }
        Ok(bitmap)
    }
}

fn profile_by_key(key: &str) -> Profile {
    Profile::by_key(key).copied().unwrap_or(Profile::D1)
}

fn err(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "ok": false, "error": message.into() }))).into_response()
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn api_info(State(state): State<Shared>) -> Response {
    let inner = state.lock().unwrap();
    Json(json!({
        "ok": true,
        "connected": inner.connected(),
        "address": inner.address,
        "channel": inner.channel,
        "profile": inner.profile,
        "profiles": Profile::ALL.iter().map(|p| json!({
            "key": p.key,
            "name": p.name,
            "width": p.width,
            "dpi": p.dpi,
            "speed": p.speed,
            "energy": p.energy,
            "rle": p.rle,
        })).collect::<Vec<_>>(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ScanQuery {
    secs: Option<u64>,
}

async fn api_scan(Query(q): Query<ScanQuery>) -> Response {
    let secs = q.secs.unwrap_or(8);
    match tokio::task::spawn_blocking(move || scan(secs)).await {
        Ok(Ok(devices)) => Json(json!({
            "ok": true,
            "devices": devices.iter().map(|d| json!({
                "address": d.address,
                "name": d.name,
                "printer": d.is_printer,
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, e.to_string()),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct AddressBody {
    address: String,
}

async fn api_pair(Json(body): Json<AddressBody>) -> Response {
    match tokio::task::spawn_blocking(move || pair(&body.address)).await {
        Ok(Ok(message)) => Json(json!({ "ok": true, "message": message })).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, e.to_string()),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct ConnectBody {
    address: String,
    channel: Option<u8>,
    profile: Option<String>,
    name: Option<String>,
}

async fn api_connect(State(state): State<Shared>, Json(body): Json<ConnectBody>) -> Response {
    let profile = body
        .profile
        .as_deref()
        .map(profile_by_key)
        .or_else(|| body.name.as_deref().map(Profile::from_advertised_name).copied())
        .unwrap_or(Profile::D1);
    let address = body.address.clone();
    let channel = body.channel.unwrap_or(0);

    // Drop any previous link first: the printer accepts a single RFCOMM client.
    {
        let mut inner = state.lock().unwrap();
        if inner.printer.take().is_some() {
            inner.log.push("cerrando conexión previa".into());
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    let result = tokio::task::spawn_blocking(move || {
        if channel == 0 {
            Printer::connect_auto(&address, profile).map(|p| (p, 0u8))
        } else {
            Printer::connect(&address, channel, profile).map(|p| (p, channel))
        }
    })
    .await;

    match result {
        Ok(Ok((printer, requested))) => {
            let used = if requested == 0 {
                printer.channel()
            } else {
                requested
            };
            let mut inner = state.lock().unwrap();
            inner.address = body.address;
            inner.channel = used;
            inner.profile = profile.key.to_string();
            inner.log.push(format!("conectado canal {used}"));
            inner.printer = Some(printer);
            Json(json!({ "ok": true, "channel": used, "profile": profile.key })).into_response()
        }
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, e.to_string()),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn api_disconnect(State(state): State<Shared>) -> Response {
    let mut inner = state.lock().unwrap();
    let had = inner.printer.take().is_some();
    inner.sync_log();
    inner.log.push("desconectado".into());
    Json(json!({ "ok": true, "was_connected": had })).into_response()
}

async fn api_status(State(state): State<Shared>) -> Response {
    let shared = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut inner = shared.lock().unwrap();
        let Some(printer) = inner.printer.as_mut() else {
            return Err("no hay impresora conectada".to_string());
        };
        let replies = printer.query_state().map_err(|e| e.to_string())?;
        inner.sync_log();
        Ok(replies
            .into_iter()
            .map(|r| json!({ "opcode": r.opcode, "flags": r.flags, "payload": x5h::hex(&r.payload) }))
            .collect::<Vec<_>>())
    })
    .await;

    match result {
        Ok(Ok(replies)) => Json(json!({ "ok": true, "replies": replies })).into_response(),
        Ok(Err(message)) => err(StatusCode::BAD_REQUEST, message),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn api_preview(State(state): State<Shared>, Query(params): Query<Params>, body: Bytes) -> Response {
    let profile = {
        let inner = state.lock().unwrap();
        profile_by_key(&inner.profile)
    };
    match params.bitmap(&body, &profile) {
        Ok(bitmap) => match bitmap.to_png(params.png_scale.unwrap_or(1)) {
            Ok(png) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "image/png"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                png,
            )
                .into_response(),
            Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        },
        Err(message) => err(StatusCode::BAD_REQUEST, message),
    }
}

async fn api_print(State(state): State<Shared>, Query(params): Query<Params>, body: Bytes) -> Response {
    let shared = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut inner = shared.lock().unwrap();
        let profile_key = inner.profile.clone();
        let profile = profile_by_key(&profile_key);
        let bitmap = params.bitmap(&body, &profile)?;
        let options = params.options(&profile);
        let job = build_job(&bitmap, &options, &profile);
        let Some(printer) = inner.printer.as_mut() else {
            return Err("no hay impresora conectada".to_string());
        };
        printer.set_options(options);
        printer
            .send(&job)
            .map_err(|e| e.to_string())
            .map(|_| (bitmap.width, bitmap.height, job.len()))
    })
    .await;

    match result {
        Ok(Ok((width, height, bytes))) => {
            let mut inner = state.lock().unwrap();
            inner.sync_log();
            Json(json!({ "ok": true, "width": width, "height": height, "bytes": bytes }))
                .into_response()
        }
        Ok(Err(message)) => err(StatusCode::BAD_REQUEST, message),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct FeedQuery {
    steps: Option<u8>,
}

async fn api_feed(State(state): State<Shared>, Query(q): Query<FeedQuery>) -> Response {
    let shared = state.clone();
    let steps = q.steps.unwrap_or(4);
    let result = tokio::task::spawn_blocking(move || {
        let mut inner = shared.lock().unwrap();
        let Some(printer) = inner.printer.as_mut() else {
            return Err("no hay impresora conectada".to_string());
        };
        printer.feed(steps).map_err(|e| e.to_string())?;
        inner.sync_log();
        Ok(steps)
    })
    .await;

    match result {
        Ok(Ok(steps)) => Json(json!({ "ok": true, "steps": steps })).into_response(),
        Ok(Err(message)) => err(StatusCode::BAD_REQUEST, message),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn api_log(State(state): State<Shared>) -> Response {
    let mut inner = state.lock().unwrap();
    inner.sync_log();
    Json(json!({ "ok": true, "log": inner.log.clone() })).into_response()
}

async fn api_hex(State(state): State<Shared>, body: String) -> Response {
    let shared = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut inner = shared.lock().unwrap();
        let Some(printer) = inner.printer.as_mut() else {
            return Err("no hay impresora conectada".to_string());
        };
        printer.send_hex(&body).map_err(|e| e.to_string())
    })
    .await;

    match result {
        Ok(Ok(sent)) => Json(json!({ "ok": true, "sent": sent })).into_response(),
        Ok(Err(message)) => err(StatusCode::BAD_REQUEST, message),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[tokio::main]
async fn main() {
    let addr = std::env::var("X5H_BIND").unwrap_or_else(|_| "0.0.0.0:8899".into());
    let default_mac =
        std::env::var("X5H_ADDR").unwrap_or_else(|_| "00:00:00:04:5A:EA".to_string());

    let state: Shared = Arc::new(Mutex::new(Inner {
        printer: None,
        address: default_mac,
        channel: 0,
        profile: "d1".into(),
        log: vec!["servidor iniciado".into()],
    }));

    let app = Router::new()
        .route("/", get(index))
        .route("/api/info", get(api_info))
        .route("/api/scan", get(api_scan))
        .route("/api/pair", post(api_pair))
        .route("/api/connect", post(api_connect))
        .route("/api/disconnect", post(api_disconnect))
        .route("/api/status", get(api_status))
        .route("/api/preview", post(api_preview))
        .route("/api/print", post(api_print))
        .route("/api/feed", post(api_feed))
        .route("/api/log", get(api_log))
        .route("/api/hex", post(api_hex))
        .with_state(state);

    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("no se pudo escuchar en {addr}: {e}");
            std::process::exit(1);
        }
    };
    println!("x5h-web escuchando en http://{addr}");
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("servidor detenido: {e}");
    }
}
