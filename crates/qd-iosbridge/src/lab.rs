//! Experimental `/lab` routes for the iOS device spikes (docs/rencana-ios.md
//! §16). Only mounted when [`crate::BridgeConfig::lab`] is set.
//!
//! What the lab lets a phone prove in one session:
//! - which credentials survive "Add to Home Screen" (cookie, start URL);
//! - whether chunked, resumable uploads survive a locked screen;
//! - what format files really arrive in (HEIC or JPEG, HEVC or H.264);
//! - whether Shortcuts can be configured through a deep link and reach the
//!   PC by its `.local` name.
//!
//! Results are appended as JSON lines to the configured file. Nothing here is
//! a stable API: paths and shapes will change when the real v2 API is built.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head, post};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use qd_security::{IncomingFile, SinkError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tracing::warn;

use super::{
    ApiError, BridgeEvent, MAX_UPLOAD, Shared, WRITE_BATCH, authorize, generate_token, join_error,
    report_saved,
};

const LAB_HTML: &str = include_str!("../web/lab.html");
const LAB_JS: &str = include_str!("../web/lab.js");
const GUIDE_JS: &str = include_str!("../web/guide.js");
const LAB_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
                       connect-src 'self'; img-src 'self' data:; media-src 'self'; \
                       form-action 'none'; frame-ancestors 'none'; base-uri 'none'";

/// Chunk size suggested to the page.
const LAB_CHUNK: u64 = 8 * 1024 * 1024;
const MAX_SESSIONS: usize = 8;
const SESSION_IDLE: Duration = Duration::from_secs(30 * 60);
/// Lines written to the results file per run.
const MAX_RESULTS: usize = 5000;
const MAX_RANGE_NOTES: usize = 30;
const MAX_HOME_PROBES: usize = 200;
const MAX_PAGE_NOTES: usize = 200;
const MAX_LISTED: usize = 200;

const UPLOAD_OFFSET: &str = "upload-offset";
const UPLOAD_LENGTH: &str = "upload-length";

/// State of one lab run.
pub(crate) struct LabState {
    results_path: PathBuf,
    /// Value of the `qd_lab` cookie for this run.
    cookie: String,
    /// `?k=` credential for this run (Home Screen start URL, test Shortcuts).
    key: String,
    uploads: Mutex<HashMap<String, UploadSlot>>,
    received: Mutex<Vec<ReceivedFile>>,
    results_written: AtomicUsize,
    ranges_noted: AtomicUsize,
    home_probes: AtomicUsize,
    pages_noted: AtomicUsize,
    append_lock: tokio::sync::Mutex<()>,
}

struct UploadSlot {
    /// `None` while a PATCH is writing to it.
    file: Option<IncomingFile>,
    name: String,
    size: u64,
    offset: u64,
    started: Instant,
    last_activity: Instant,
}

#[derive(Debug, Clone, Serialize)]
struct ReceivedFile {
    name: String,
    bytes: u64,
    seconds: f64,
    via: &'static str,
    format: &'static str,
    detail: Option<String>,
    user_agent: String,
}

/// Which credentials a request carried, before any were injected.
#[derive(Debug, Clone, Copy, Default)]
struct Seen {
    bearer: bool,
    cookie: bool,
    key: bool,
}

impl LabState {
    pub(crate) fn new(results_path: PathBuf) -> Self {
        Self {
            results_path,
            cookie: generate_token(),
            key: generate_token(),
            uploads: Mutex::new(HashMap::new()),
            received: Mutex::new(Vec::new()),
            results_written: AtomicUsize::new(0),
            ranges_noted: AtomicUsize::new(0),
            home_probes: AtomicUsize::new(0),
            pages_noted: AtomicUsize::new(0),
            append_lock: tokio::sync::Mutex::new(()),
        }
    }

    fn seen(&self, headers: &HeaderMap, query: Option<&str>) -> Seen {
        let matches = |candidate: &str, secret: &str| {
            bool::from(candidate.as_bytes().ct_eq(secret.as_bytes()))
        };
        let cookie = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().strip_prefix("qd_lab="))
            .any(|v| matches(v, &self.cookie));
        let key = query
            .unwrap_or_default()
            .split('&')
            .filter_map(|pair| pair.strip_prefix("k="))
            .any(|v| matches(v, &self.key));
        Seen {
            bearer: headers.contains_key(header::AUTHORIZATION),
            cookie,
            key,
        }
    }

    /// Tells the UI and appends one JSON line to the results file.
    async fn append(
        &self,
        state: &Shared,
        peer: SocketAddr,
        kind: &str,
        summary: String,
        data: Value,
    ) {
        state.handler.on_event(BridgeEvent::LabReport {
            peer,
            kind: kind.to_string(),
            summary: summary.clone(),
        });
        if self.results_written.fetch_add(1, Ordering::Relaxed) >= MAX_RESULTS {
            return;
        }
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = json!({
            "t": seconds,
            "peer": peer.ip().to_string(),
            "kind": kind,
            "summary": summary,
            "data": data,
        })
        .to_string();
        let path = self.results_path.clone();
        let _guard = self.append_lock.lock().await;
        let written = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            writeln!(file, "{line}")
        })
        .await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(e)) => warn!("gagal menulis hasil lab: {e}"),
            Err(e) => warn!("gagal menulis hasil lab: {e}"),
        }
    }

    /// Records that a client asked for a byte range (first few only; video
    /// players send many).
    pub(crate) fn note_range(
        &self,
        state: &Shared,
        peer: SocketAddr,
        name: &str,
        range: &str,
        headers: &HeaderMap,
    ) {
        if self.ranges_noted.fetch_add(1, Ordering::Relaxed) >= MAX_RANGE_NOTES {
            return;
        }
        let range = clean(range, 60);
        let summary = format!("{name}: Range {range}");
        let data = json!({ "name": name, "range": range, "user_agent": user_agent(headers) });
        let state = state.clone();
        tokio::spawn(async move {
            if let Some(lab) = &state.lab {
                lab.append(&state, peer, "range", summary, data).await;
            }
        });
    }
}

pub(crate) fn add_routes(router: Router<Shared>, state: Shared) -> Router<Shared> {
    router
        .route("/lab", get(page))
        .route("/lab/lab.js", get(script))
        .route("/lab/guide.js", get(guide))
        .route("/lab/whoami", get(whoami))
        .route("/lab/setup", post(setup))
        .route(
            "/lab/home-probe",
            post(home_probe).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/lab/report",
            post(report).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/lab/echo", get(echo))
        .route("/lab/received", get(received))
        .route(
            "/lab/uploads",
            post(create_upload).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/lab/uploads/{id}",
            head(upload_offset)
                .patch(upload_chunk)
                .delete(cancel_upload),
        )
        // Applies to every route added so far, including the normal API: in
        // lab mode the cookie or `?k=` stands in for the bearer token.
        .layer(middleware::from_fn_with_state(state, credentials))
}

async fn credentials(State(state): State<Shared>, mut request: Request, next: Next) -> Response {
    if let Some(lab) = &state.lab {
        let seen = lab.seen(request.headers(), request.uri().query());
        if (seen.cookie || seen.key) && !seen.bearer {
            // Only a bridge with a shared token has something to stand in for.
            let shared = state.config.token.as_deref().unwrap_or_default();
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {shared}")) {
                request.headers_mut().insert(header::AUTHORIZATION, value);
            }
        }
        request.extensions_mut().insert(seen);
    }
    next.run(request).await
}

fn lab(state: &Shared) -> Result<&LabState, ApiError> {
    state.lab.as_ref().ok_or(ApiError::NotFound)
}

fn clean(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

fn user_agent(headers: &HeaderMap) -> String {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|v| clean(v, 200))
        .unwrap_or_default()
}

fn host(headers: &HeaderMap) -> String {
    headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|v| clean(v, 100))
        .unwrap_or_default()
}

fn yes_no(value: bool) -> &'static str {
    if value { "ya" } else { "tidak" }
}

// ---- page and probes ----------------------------------------------------

async fn page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, LAB_CSP),
        ],
        LAB_HTML,
    )
        .into_response()
}

async fn script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        LAB_JS,
    )
        .into_response()
}

async fn guide() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        GUIDE_JS,
    )
        .into_response()
}

/// The main page with the on-screen test guide added. Also records that a
/// phone asked for the page (first few only; no credentials are needed).
pub(crate) async fn guided_page(
    state: &Shared,
    peer: SocketAddr,
    headers: &HeaderMap,
    page: &str,
) -> String {
    if let Some(lab) = &state.lab {
        if lab.pages_noted.fetch_add(1, Ordering::Relaxed) < MAX_PAGE_NOTES {
            let data = json!({ "user_agent": user_agent(headers) });
            lab.append(state, peer, "halaman", "halaman utama diminta".into(), data)
                .await;
        }
    }
    page.replace(
        "</body>",
        "  <script src=\"/lab/guide.js\"></script>\n</body>",
    )
}

/// `GET /lab/whoami` (no credentials needed): what this request carried.
async fn whoami(
    State(state): State<Shared>,
    Extension(seen): Extension<Seen>,
    headers: HeaderMap,
) -> Json<Value> {
    Json(json!({
        "bearer": seen.bearer,
        "cookie": seen.cookie,
        "key": seen.key,
        "host": host(&headers),
        "user_agent": user_agent(&headers),
        "device": state.config.device_name,
    }))
}

/// `POST /lab/setup`: sets the lab cookie and reveals the `?k=` credential.
async fn setup(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize(&state, &headers, peer)?;
    let lab = lab(&state)?;
    let cookie = format!(
        "qd_lab={}; Max-Age=2592000; Path=/; HttpOnly; SameSite=Strict",
        lab.cookie
    );
    let mut response = Json(json!({ "key": lab.key })).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    Ok(response)
}

#[derive(Deserialize)]
struct HomeProbe {
    mode: String,
    standalone: bool,
    local_token: bool,
    local_mark: bool,
}

/// `POST /lab/home-probe`: what a page opened from the Home Screen still has.
/// Takes no credentials on purpose (the point is to see which ones are
/// missing); the body is a fixed set of flags and the count is capped.
async fn home_probe(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(seen): Extension<Seen>,
    headers: HeaderMap,
    Json(probe): Json<HomeProbe>,
) -> Result<StatusCode, ApiError> {
    let lab = lab(&state)?;
    if lab.home_probes.fetch_add(1, Ordering::Relaxed) >= MAX_HOME_PROBES {
        return Err(ApiError::TooManyAttempts);
    }
    let mode = clean(&probe.mode, 8);
    let signed_in = seen.cookie || seen.key || probe.local_token;
    let summary = format!(
        "varian {mode}: web app={}, cookie={}, kredensial URL={}, token localStorage={}, penanda localStorage={} -> {}",
        yes_no(probe.standalone),
        yes_no(seen.cookie),
        yes_no(seen.key),
        yes_no(probe.local_token),
        yes_no(probe.local_mark),
        if signed_in {
            "TETAP MASUK"
        } else {
            "TIDAK masuk"
        },
    );
    let data = json!({
        "mode": mode,
        "standalone": probe.standalone,
        "cookie": seen.cookie,
        "url_key": seen.key,
        "local_token": probe.local_token,
        "local_mark": probe.local_mark,
        "host": host(&headers),
        "user_agent": user_agent(&headers),
    });
    lab.append(&state, peer, "home-probe", summary, data).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Report {
    kind: String,
    summary: String,
    #[serde(default)]
    data: Value,
}

/// `POST /lab/report`: a result from the lab page.
async fn report(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Report>,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &headers, peer)?;
    let lab = lab(&state)?;
    let kind = clean(&body.kind, 40);
    lab.append(&state, peer, &kind, clean(&body.summary, 300), body.data)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EchoQuery {
    via: Option<String>,
}

/// `GET /lab/echo?k=…&via=…`: called by the test Shortcut to prove it ran and
/// which host name it could reach.
async fn echo(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(query): Query<EchoQuery>,
    headers: HeaderMap,
) -> Result<String, ApiError> {
    authorize(&state, &headers, peer)?;
    let lab = lab(&state)?;
    let via = clean(query.via.as_deref().unwrap_or("?"), 20);
    let reached = host(&headers);
    let summary = format!("panggilan diterima lewat {reached} (uji: {via})");
    let data = json!({ "via": via, "host": reached, "user_agent": user_agent(&headers) });
    lab.append(&state, peer, "echo", summary, data).await;
    Ok("OK - QuickDrop lab menerima panggilan ini".to_string())
}

/// `GET /lab/received`: files received in this run, with detected formats.
async fn received(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize(&state, &headers, peer)?;
    let files = lab(&state)?.received.lock().expect("received lock").clone();
    Ok(Json(json!({ "files": files })))
}

/// Inspects a saved upload, lists it under "received" and offers it back for
/// download (so the phone can test the PC → iPhone direction with it).
pub(crate) async fn record_upload(
    state: &Shared,
    peer: SocketAddr,
    path: PathBuf,
    bytes: u64,
    seconds: f64,
    via: &'static str,
    headers: &HeaderMap,
) {
    let Some(lab) = &state.lab else {
        return;
    };
    let inspect_path = path.clone();
    let facts = tokio::task::spawn_blocking(move || inspect_file(&inspect_path))
        .await
        .unwrap_or(FileFacts::UNKNOWN);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let entry = ReceivedFile {
        name: name.clone(),
        bytes,
        seconds,
        via,
        format: facts.format,
        detail: facts.detail,
        user_agent: user_agent(headers),
    };
    {
        let mut received = lab.received.lock().expect("received lock");
        if received.len() >= MAX_LISTED {
            received.remove(0);
        }
        received.push(entry.clone());
    }
    {
        let mut outbox = state.outbox.lock().expect("outbox lock");
        if outbox.drop_count() < MAX_LISTED {
            outbox.add(vec![(name.clone(), path, bytes)], None);
        }
    }
    let rate = if seconds > 0.0 {
        bytes as f64 / seconds / (1024.0 * 1024.0)
    } else {
        0.0
    };
    let detail = entry
        .detail
        .as_deref()
        .map(|d| format!(" ({d})"))
        .unwrap_or_default();
    let summary = format!(
        "{name}: {bytes} byte, {}{detail}, lewat {via}, {rate:.1} MB/s",
        entry.format
    );
    let data = serde_json::to_value(&entry).unwrap_or(Value::Null);
    lab.append(state, peer, "upload", summary, data).await;
}

// ---- resumable upload ---------------------------------------------------

#[derive(Deserialize)]
struct CreateUpload {
    name: String,
    size: u64,
}

fn offset_response(status: StatusCode, offset: u64, size: u64) -> Response {
    let mut response = status.into_response();
    let headers = response.headers_mut();
    headers.insert(UPLOAD_OFFSET, HeaderValue::from(offset));
    headers.insert(UPLOAD_LENGTH, HeaderValue::from(size));
    response
}

/// `POST /lab/uploads`: starts an upload of a known size.
async fn create_upload(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<CreateUpload>,
) -> Result<Response, ApiError> {
    authorize(&state, &headers, peer)?;
    let lab = lab(&state)?;
    if body.size > MAX_UPLOAD {
        return Err(ApiError::TooLarge);
    }
    let (name, size) = (body.name, body.size);
    let dir = state.config.download_dir.clone();
    let create_name = name.clone();
    let file = tokio::task::spawn_blocking(move || IncomingFile::create(&dir, &create_name, size))
        .await
        .map_err(join_error)?
        .map_err(|e| ApiError::Internal(format!("gagal membuat file: {e}")))?;

    let id = generate_token();
    {
        let mut uploads = lab.uploads.lock().expect("uploads lock");
        uploads
            .retain(|_, slot| slot.file.is_none() || slot.last_activity.elapsed() < SESSION_IDLE);
        while uploads.len() >= MAX_SESSIONS {
            let oldest = uploads
                .iter()
                .filter(|(_, slot)| slot.file.is_some())
                .min_by_key(|(_, slot)| slot.last_activity)
                .map(|(id, _)| id.clone());
            match oldest {
                Some(oldest) => uploads.remove(&oldest),
                None => return Err(ApiError::TooManyAttempts),
            };
        }
        let now = Instant::now();
        uploads.insert(
            id.clone(),
            UploadSlot {
                file: Some(file),
                name: name.clone(),
                size,
                offset: 0,
                started: now,
                last_activity: now,
            },
        );
    }
    state.handler.on_event(BridgeEvent::UploadStarted {
        peer,
        name,
        size: Some(size),
    });
    let body = json!({ "id": id, "offset": 0, "chunk_size": LAB_CHUNK });
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// `HEAD /lab/uploads/{id}`: how many bytes the PC has, to resume from.
async fn upload_offset(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize(&state, &headers, peer)?;
    let uploads = lab(&state)?.uploads.lock().expect("uploads lock");
    let slot = uploads.get(&id).ok_or(ApiError::NotFound)?;
    if slot.file.is_none() {
        // A chunk is still being written; ask again shortly.
        return Ok(StatusCode::LOCKED.into_response());
    }
    Ok(offset_response(StatusCode::OK, slot.offset, slot.size))
}

/// `DELETE /lab/uploads/{id}`: abandons an upload.
async fn cancel_upload(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &headers, peer)?;
    let removed = lab(&state)?
        .uploads
        .lock()
        .expect("uploads lock")
        .remove(&id);
    // Dropping the slot deletes its temporary file.
    removed
        .map(|_| StatusCode::NO_CONTENT)
        .ok_or(ApiError::NotFound)
}

struct ChunkJob {
    file: IncomingFile,
    name: String,
    size: u64,
    started: Instant,
}

/// `PATCH /lab/uploads/{id}` with `Upload-Offset`: appends one chunk.
///
/// 204 = chunk stored, 200 = file complete, 409 = wrong offset (the correct
/// one is in `Upload-Offset`), 423 = another chunk is still being written.
async fn upload_chunk(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    authorize(&state, &headers, peer)?;
    let lab = lab(&state)?;
    let claimed: u64 = headers
        .get(UPLOAD_OFFSET)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| ApiError::BadRequest("header Upload-Offset wajib".into()))?;
    let job = {
        let mut uploads = lab.uploads.lock().expect("uploads lock");
        let slot = uploads.get_mut(&id).ok_or(ApiError::NotFound)?;
        if slot.offset != claimed && slot.file.is_some() {
            return Ok(offset_response(
                StatusCode::CONFLICT,
                slot.offset,
                slot.size,
            ));
        }
        let Some(file) = slot.file.take() else {
            return Ok(StatusCode::LOCKED.into_response());
        };
        ChunkJob {
            file,
            name: slot.name.clone(),
            size: slot.size,
            started: slot.started,
        }
    };
    // Detached on purpose: when the phone drops the connection (screen
    // locked, app switched), hyper drops this handler. The task still stores
    // the bytes that arrived and hands the file back, so the upload resumes.
    let task = tokio::spawn(write_chunk(state.clone(), id, job, body, peer, headers));
    task.await.map_err(join_error)?
}

/// Writes `buffer` at the end of the file. After an I/O error the file is
/// dropped (deleting its temporary file): a failed write leaves it in an
/// unknown state, so the upload cannot be resumed.
async fn flush(file: &mut Option<IncomingFile>, buffer: &mut Vec<u8>) -> Result<(), ApiError> {
    let Some(mut open) = file.take() else {
        return Err(ApiError::Internal("sesi unggah sudah ditutup".into()));
    };
    let mut data = std::mem::take(buffer);
    let (open, data, result) = tokio::task::spawn_blocking(move || {
        let offset = open.written();
        let result = open.write_chunk(offset, &data);
        data.clear();
        (open, data, result)
    })
    .await
    .map_err(join_error)?;
    *buffer = data;
    match result {
        Ok(()) => {
            *file = Some(open);
            Ok(())
        }
        // Rejected before anything was written; the session stays usable.
        Err(SinkError::TooLarge { .. }) => {
            *file = Some(open);
            Err(ApiError::TooLarge)
        }
        Err(e) => Err(e.into()),
    }
}

async fn write_chunk(
    state: Shared,
    id: String,
    job: ChunkJob,
    body: Body,
    peer: SocketAddr,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let ChunkJob {
        file,
        name,
        size,
        started,
    } = job;
    let mut file = Some(file);
    let mut buffer = Vec::with_capacity(WRITE_BATCH);
    let mut failure: Option<ApiError> = None;
    let mut stream = body.into_data_stream();
    while let Some(next) = stream.next().await {
        match next {
            Ok(bytes) => {
                buffer.extend_from_slice(&bytes);
                if buffer.len() >= WRITE_BATCH {
                    if let Err(e) = flush(&mut file, &mut buffer).await {
                        failure = Some(e);
                        break;
                    }
                }
            }
            Err(e) => {
                failure = Some(ApiError::BadRequest(format!("chunk terputus: {e}")));
                break;
            }
        }
    }
    // Keep whatever arrived before the connection dropped.
    if !buffer.is_empty() && file.is_some() {
        if let Err(e) = flush(&mut file, &mut buffer).await {
            failure.get_or_insert(e);
        }
    }

    let Some(lab) = &state.lab else {
        return Err(ApiError::NotFound);
    };
    let Some(file) = file else {
        lab.uploads.lock().expect("uploads lock").remove(&id);
        let error = failure.unwrap_or_else(|| ApiError::Internal("penulisan gagal".into()));
        state.handler.on_event(BridgeEvent::UploadFailed {
            peer,
            name,
            error: format!("{error:?}"),
        });
        return Err(error);
    };

    let written = file.written();
    if failure.is_none() && written == size {
        lab.uploads.lock().expect("uploads lock").remove(&id);
        let finished = tokio::task::spawn_blocking(move || file.finish())
            .await
            .map_err(join_error)??;
        let seconds = started.elapsed().as_secs_f64();
        let saved = report_saved(&state, peer, finished, written, seconds, "chunk", &headers).await;
        let body = json!({ "done": true, "name": saved.name, "bytes": saved.bytes });
        return Ok(Json(body).into_response());
    }

    {
        let mut uploads = lab.uploads.lock().expect("uploads lock");
        if let Some(slot) = uploads.get_mut(&id) {
            slot.file = Some(file);
            slot.offset = written;
            slot.last_activity = Instant::now();
        }
        // Otherwise it was cancelled meanwhile; dropping `file` cleans up.
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(offset_response(StatusCode::NO_CONTENT, written, size)),
    }
}

// ---- file inspection ----------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileFacts {
    format: &'static str,
    detail: Option<String>,
}

impl FileFacts {
    const UNKNOWN: Self = Self {
        format: "tidak dikenal",
        detail: None,
    };
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// File format from the first bytes.
fn sniff_format(head: &[u8]) -> &'static str {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "JPEG";
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "PNG";
    }
    if head.starts_with(b"GIF8") {
        return "GIF";
    }
    if head.starts_with(b"%PDF") {
        return "PDF";
    }
    if head.starts_with(b"PK\x03\x04") {
        return "ZIP";
    }
    if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        return "TIFF/DNG";
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return "WebP";
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return match &head[8..12] {
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" | b"msf1" => {
                "HEIC/HEIF"
            }
            b"avif" | b"avis" => "AVIF",
            b"qt  " => "MOV (QuickTime)",
            b"M4A " => "M4A (audio)",
            _ => "MP4",
        };
    }
    let sample = &head[..head.len().min(512)];
    if !sample.is_empty() && !sample.contains(&0) && std::str::from_utf8(sample).is_ok() {
        return "teks";
    }
    "tidak dikenal"
}

/// Video codecs whose sample-entry codes appear in `bytes`. A hint only: the
/// codes are searched as raw bytes, not parsed from the container.
fn codec_hints(bytes: &[u8]) -> Vec<&'static str> {
    let mut hints = Vec::new();
    if contains(bytes, b"hvc1") || contains(bytes, b"hev1") {
        hints.push("HEVC");
    }
    if contains(bytes, b"avc1") {
        hints.push("H.264");
    }
    if contains(bytes, b"dvh1") || contains(bytes, b"dvhe") {
        hints.push("Dolby Vision");
    }
    if [b"apch", b"apcn", b"apcs", b"apco", b"ap4h"]
        .iter()
        .any(|code| contains(bytes, *code))
    {
        hints.push("ProRes");
    }
    hints
}

/// Format and a few facts about a received file, from its first megabyte
/// (and, for video, its last few megabytes, where iPhones may put the index).
fn inspect_file(path: &Path) -> FileFacts {
    const HEAD: u64 = 1024 * 1024;
    const TAIL: u64 = 4 * 1024 * 1024;

    let Ok(mut file) = std::fs::File::open(path) else {
        return FileFacts::UNKNOWN;
    };
    let mut head = Vec::new();
    if (&file).take(HEAD).read_to_end(&mut head).is_err() {
        return FileFacts::UNKNOWN;
    }
    let format = sniff_format(&head);
    let detail = match format {
        "JPEG" => {
            let exif = contains(&head[..head.len().min(64 * 1024)], b"Exif\0\0");
            Some(if exif { "EXIF ada" } else { "tanpa EXIF" }.to_string())
        }
        "MOV (QuickTime)" | "MP4" => {
            let mut searched = head;
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            if len > HEAD {
                let start = len.saturating_sub(TAIL).max(HEAD);
                if file.seek(SeekFrom::Start(start)).is_ok() {
                    let _ = (&file).take(TAIL).read_to_end(&mut searched);
                }
            }
            let hints = codec_hints(&searched);
            Some(if hints.is_empty() {
                "codec tidak terdeteksi".to_string()
            } else {
                format!("indikasi codec: {}", hints.join(" + "))
            })
        }
        _ => None,
    };
    FileFacts { format, detail }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_from_magic_bytes() {
        assert_eq!(sniff_format(&[0xFF, 0xD8, 0xFF, 0xE1]), "JPEG");
        assert_eq!(sniff_format(b"\x89PNG\r\n\x1a\n...."), "PNG");
        assert_eq!(sniff_format(b"\0\0\0\x18ftypheic\0\0\0\0"), "HEIC/HEIF");
        assert_eq!(
            sniff_format(b"\0\0\0\x14ftypqt  \0\0\0\0"),
            "MOV (QuickTime)"
        );
        assert_eq!(sniff_format(b"\0\0\0\x18ftypmp42\0\0\0\0"), "MP4");
        assert_eq!(sniff_format(b"%PDF-1.7"), "PDF");
        assert_eq!(sniff_format("halo dunia é".as_bytes()), "teks");
        assert_eq!(sniff_format(&[0, 1, 2, 3]), "tidak dikenal");
        assert_eq!(sniff_format(&[]), "tidak dikenal");
        assert_eq!(sniff_format(b"\0\0\0\x18ftyp"), "tidak dikenal");
    }

    #[test]
    fn codec_hints_from_sample_entries() {
        assert_eq!(codec_hints(b"....stsd....hvc1...."), vec!["HEVC"]);
        assert_eq!(
            codec_hints(b"..avc1..dvh1.."),
            vec!["H.264", "Dolby Vision"]
        );
        assert!(codec_hints(b"nothing here").is_empty());
    }

    #[test]
    fn inspects_files_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = dir.path().join("a.jpg");
        std::fs::write(
            &jpeg,
            [&[0xFF, 0xD8, 0xFF, 0xE1, 0, 16][..], b"Exif\0\0rest"].concat(),
        )
        .unwrap();
        assert_eq!(
            inspect_file(&jpeg),
            FileFacts {
                format: "JPEG",
                detail: Some("EXIF ada".into())
            }
        );

        // Codec code only in the tail of a file larger than the head window.
        let mov = dir.path().join("b.mov");
        let mut bytes = b"\0\0\0\x14ftypqt  \0\0\0\0".to_vec();
        bytes.resize(2 * 1024 * 1024, 0);
        bytes.extend_from_slice(b"moov....hvc1");
        std::fs::write(&mov, bytes).unwrap();
        assert_eq!(
            inspect_file(&mov).detail.as_deref(),
            Some("indikasi codec: HEVC")
        );

        assert_eq!(
            inspect_file(&dir.path().join("missing")),
            FileFacts::UNKNOWN
        );
    }

    #[test]
    fn credentials_are_matched_exactly() {
        let lab = LabState::new(PathBuf::from("unused.jsonl"));
        let mut headers = HeaderMap::new();
        assert!(!lab.seen(&headers, None).cookie);

        let cookie = format!("theme=dark; qd_lab={}; other=1", lab.cookie);
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        let seen = lab.seen(&headers, Some(&format!("via=x&k={}", lab.key)));
        assert!(seen.cookie && seen.key && !seen.bearer);

        headers.insert(header::COOKIE, HeaderValue::from_static("qd_lab=tebakan"));
        let seen = lab.seen(&headers, Some("k=tebakan&ak=1"));
        assert!(!seen.cookie && !seen.key);

        // A prefix of the real key must not match.
        let prefix = &lab.key[..lab.key.len() - 1];
        assert!(!lab.seen(&headers, Some(&format!("k={prefix}"))).key);
    }

    #[test]
    fn clean_strips_control_characters_and_truncates() {
        assert_eq!(clean("a\nb\tc\u{7}", 10), "abc");
        assert_eq!(clean("héllo", 3), "hél");
    }
}
