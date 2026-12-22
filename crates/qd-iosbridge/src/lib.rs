//! HTTP bridge for iPhone/iPad, using only what iOS ships with:
//! - **Shortcuts** in the share sheet upload with `POST /api/v1/upload`
//!   (multipart) or `PUT /api/v1/upload/{name}` (raw body);
//! - **Safari** opens the page from a QR code to upload, send text and
//!   download files the PC shares.
//!
//! Every API call needs the pairing token (`Authorization: Bearer <token>`).
//! The token reaches the phone in the QR code's URL fragment, which browsers
//! never send to the server. Downloads use per-file random keys that are only
//! revealed to authenticated callers.
//!
//! Status: Fase 0 spikes S0.2 / S0.3. Plain HTTP on the LAN; see PLAN.md §5.
//!
//! With [`BridgeConfig::lab`] set, experimental `/lab` routes are added for
//! the iOS spikes in docs/rencana-ios.md §16. They are not part of the API.

mod devices;
mod drops;
mod lab;
pub mod mdns;
mod outbox;
pub mod range;
mod uploads;
mod zip;

use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path as UrlPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router, middleware};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::StreamExt;
use qd_security::{FinishOptions, FinishedFile, IncomingFile, SinkError, is_potentially_dangerous};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio_util::io::ReaderStream;
use tracing::warn;

pub use devices::{DeviceInfo, MAX_DEVICES};
use devices::{DeviceStore, RedeemError};
pub use mdns::hostname_for;
use outbox::Outbox;
pub use outbox::{DropInfo, DropItem, DropState};
use range::{ByteRange, parse_range};
use uploads::UploadStore;
pub use uploads::{CHUNK_SIZE as UPLOAD_CHUNK_SIZE, PARTIAL_DIR};

/// Fixed default port, so a Shortcut configured once keeps working.
pub const DEFAULT_PORT: u16 = 53880;
/// Largest single upload.
pub const MAX_UPLOAD: u64 = 64 * 1024 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
/// Bytes buffered before each disk write.
pub(crate) const WRITE_BATCH: usize = 1024 * 1024;
/// Free space left alone on the download folder's volume by default.
pub const DEFAULT_KEEP_FREE: u64 = 1024 * 1024 * 1024;
/// Failed logins from one IP before it is locked out.
const AUTH_FAILURE_LIMIT: u32 = 10;
const AUTH_LOCKOUT: Duration = Duration::from_secs(5 * 60);
/// How often "last seen" times of paired devices are written to disk and
/// abandoned uploads are cleaned up.
const HOUSEKEEPING_INTERVAL: Duration = Duration::from_secs(60);

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE_CSS: &str = include_str!("../web/style.css");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self' data:; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";

/// A new random pairing token (128 bits, base64url).
pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// IPv4 addresses on the LAN that a phone could reach (no loopback or
/// link-local), most likely ones first.
pub fn lan_ipv4_addrs() -> Vec<Ipv4Addr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut addrs: Vec<(bool, Ipv4Addr)> = interfaces
        .iter()
        .filter_map(|iface| match iface.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() => {
                let virtual_adapter = ["vEthernet", "VirtualBox", "VMware", "WSL", "Hyper-V"]
                    .iter()
                    .any(|v| iface.name.contains(v));
                Some((virtual_adapter, ip))
            }
            _ => None,
        })
        .collect();
    addrs.sort_by_key(|(is_virtual, ip)| (*is_virtual, !ip.is_private()));
    addrs.into_iter().map(|(_, ip)| ip).collect()
}

/// Bridge settings.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub device_name: String,
    pub download_dir: PathBuf,
    /// One token shared by every phone (`qd bridge`, spikes and the lab).
    /// `None` when phones are paired one by one through `devices`.
    pub token: Option<String>,
    /// File of paired devices. Enables per-device pairing
    /// (`POST /api/v2/pair`) and revocation.
    pub devices: Option<PathBuf>,
    pub bind_addr: SocketAddr,
    /// mDNS host name without `.local` (see [`hostname_for`]); `None` disables mDNS.
    pub hostname: Option<String>,
    /// Ask the user before each upload. Off by default: holding the token
    /// means the phone was paired by scanning the QR code on this PC.
    pub confirm_uploads: bool,
    /// Files the phone may download.
    pub outbox: Vec<PathBuf>,
    /// Free space to leave alone on the download folder's volume. Uploads
    /// that would cut into it are refused (HTTP 507).
    pub keep_free: u64,
    /// Enables the experimental `/lab` routes and appends their results
    /// (JSON lines) to this file. For device spikes only.
    pub lab: Option<PathBuf>,
}

impl BridgeConfig {
    /// A bridge where every phone uses the same `token`.
    pub fn new(
        device_name: impl Into<String>,
        download_dir: impl Into<PathBuf>,
        token: impl Into<String>,
    ) -> Self {
        let device_name = device_name.into();
        Self {
            hostname: Some(hostname_for(&device_name)),
            device_name,
            download_dir: download_dir.into(),
            token: Some(token.into()),
            devices: None,
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT),
            confirm_uploads: false,
            keep_free: DEFAULT_KEEP_FREE,
            outbox: Vec::new(),
            lab: None,
        }
    }

    /// A bridge where each phone is paired on its own and gets its own
    /// token, kept in the file `devices`. There is no shared token.
    pub fn with_devices(
        device_name: impl Into<String>,
        download_dir: impl Into<PathBuf>,
        devices: impl Into<PathBuf>,
    ) -> Self {
        let mut config = Self::new(device_name, download_dir, String::new());
        config.token = None;
        config.devices = Some(devices.into());
        config
    }
}

/// What happened, for the UI.
#[derive(Debug, Clone)]
pub enum BridgeEvent {
    UploadStarted {
        peer: SocketAddr,
        name: String,
        size: Option<u64>,
    },
    FileSaved {
        peer: SocketAddr,
        path: PathBuf,
        bytes: u64,
        seconds: f64,
        dangerous: bool,
        /// The folder already had this exact file; no new copy was made.
        duplicate: bool,
        motw_error: Option<String>,
    },
    UploadFailed {
        peer: SocketAddr,
        name: String,
        error: String,
    },
    UploadDeclined {
        peer: SocketAddr,
    },
    TextReceived {
        peer: SocketAddr,
        text: String,
    },
    DownloadStarted {
        peer: SocketAddr,
        name: String,
        size: u64,
    },
    AuthFailed {
        peer: SocketAddr,
    },
    /// A phone exchanged a pairing code for its own token.
    DevicePaired {
        peer: SocketAddr,
        id: u64,
        name: String,
    },
    /// Every file of a drop has been sent in full at least once.
    DropFetched {
        id: u64,
    },
    /// A phone said it saved the drop.
    DropConfirmed {
        peer: SocketAddr,
        id: u64,
        /// Name of the paired device, if it is one.
        device: Option<String>,
    },
    /// A result recorded by the lab page or a lab probe.
    LabReport {
        peer: SocketAddr,
        kind: String,
        summary: String,
    },
}

/// Shown to the user when `confirm_uploads` is on.
#[derive(Debug, Clone)]
pub struct UploadRequest {
    pub peer: SocketAddr,
    /// File name when known (raw uploads), otherwise a description.
    pub description: String,
    /// From Content-Length; for multipart this includes form overhead.
    pub size: Option<u64>,
}

pub type ConsentFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

pub trait BridgeHandler: Send + Sync + 'static {
    fn on_event(&self, event: BridgeEvent);
    /// Only called when `confirm_uploads` is on.
    fn confirm_upload(&self, request: UploadRequest) -> ConsentFuture;
}

struct AppState {
    config: BridgeConfig,
    handler: Arc<dyn BridgeHandler>,
    /// Files the phone may download.
    outbox: Mutex<Outbox>,
    /// Requests for the list of drops that are waiting for news.
    waiters: drops::Waiters,
    /// Paired devices, when per-device pairing is on.
    devices: Option<DeviceStore>,
    /// Resumable uploads, including ones left by an earlier run.
    uploads: UploadStore,
    /// Names this PC may be addressed by (see [`check_host`]).
    allowed_hosts: Vec<String>,
    auth_failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    port: u16,
    lab: Option<lab::LabState>,
}

type Shared = Arc<AppState>;

/// `(name, path, size)` for each path, which must all be existing files.
fn describe_files(paths: &[PathBuf]) -> io::Result<Vec<(String, PathBuf, u64)>> {
    paths
        .iter()
        .map(|path| {
            let meta = std::fs::metadata(path)
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
            if !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} bukan file", path.display()),
                ));
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            Ok((name, path.clone(), meta.len()))
        })
        .collect()
}

/// Controls a running bridge: what it offers to phones.
#[derive(Clone)]
pub struct BridgeHandle {
    state: Shared,
}

impl BridgeHandle {
    /// Offers `paths` to phones as one drop. `ttl = None` keeps it until it
    /// is removed.
    pub fn add_drop(&self, paths: &[PathBuf], ttl: Option<Duration>) -> io::Result<DropInfo> {
        if paths.is_empty() || paths.len() > outbox::MAX_DROP_ITEMS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("satu kiriman berisi 1–{} file", outbox::MAX_DROP_ITEMS),
            ));
        }
        let files = describe_files(paths)?;
        let mut outbox = self.state.outbox.lock().expect("outbox lock");
        outbox.purge_expired();
        if outbox.drop_count() >= outbox::MAX_DROPS {
            return Err(io::Error::other(
                "terlalu banyak kiriman aktif; hapus yang lama dulu",
            ));
        }
        let id = outbox.add(files, ttl);
        Ok(outbox.info(id).expect("drop was just added"))
    }

    /// Active drops, newest first.
    pub fn drops(&self) -> Vec<DropInfo> {
        let mut outbox = self.state.outbox.lock().expect("outbox lock");
        outbox.purge_expired();
        outbox.infos()
    }

    /// Requests for the list of drops that are waiting for news right now:
    /// roughly, the phones that have the QuickDrop page open.
    pub fn listening(&self) -> usize {
        self.state.waiters.count()
    }

    /// Withdraws a drop. Returns `false` if there is no such drop.
    pub fn remove_drop(&self, id: u64) -> bool {
        self.state.outbox.lock().expect("outbox lock").remove(id)
    }

    pub fn port(&self) -> u16 {
        self.state.port
    }

    /// `http://<hostname>.local:<port>`, the address to put in Shortcuts.
    pub fn shortcut_base_url(&self) -> Option<String> {
        shortcut_base_url(&self.state)
    }

    /// Whether this bridge pairs phones one by one.
    pub fn supports_pairing(&self) -> bool {
        self.state.devices.is_some()
    }

    /// Starts accepting a new one-time pairing code for `ttl` (replacing any
    /// earlier one) and returns it. `None` if the bridge uses a shared token.
    pub fn start_pairing(&self, ttl: Duration) -> Option<String> {
        self.state
            .devices
            .as_ref()
            .map(|devices| devices.start_pairing(ttl))
    }

    /// Stops accepting the current pairing code. Returns whether one was
    /// active.
    pub fn cancel_pairing(&self) -> bool {
        self.state
            .devices
            .as_ref()
            .is_some_and(DeviceStore::cancel_pairing)
    }

    /// Time left on the current pairing code.
    pub fn pairing_time_left(&self) -> Option<Duration> {
        self.state.devices.as_ref()?.pairing_time_left()
    }

    /// Paired devices, oldest first.
    pub fn devices(&self) -> Vec<DeviceInfo> {
        self.state
            .devices
            .as_ref()
            .map(DeviceStore::list)
            .unwrap_or_default()
    }

    /// Un-pairs a device; its token stops working at once. `Ok(None)` if
    /// there is no such device.
    pub fn revoke_device(&self, id: u64) -> io::Result<Option<DeviceInfo>> {
        match &self.state.devices {
            Some(devices) => devices.revoke(id),
            None => Ok(None),
        }
    }
}

/// A bound bridge, ready to [`Bridge::run`].
pub struct Bridge {
    listener: TcpListener,
    state: Shared,
    advertisement: Option<mdns::Advertisement>,
}

impl Bridge {
    pub async fn bind(config: BridgeConfig, handler: Arc<dyn BridgeHandler>) -> io::Result<Self> {
        let mut outbox = Outbox::default();
        if !config.outbox.is_empty() {
            outbox.add(describe_files(&config.outbox)?, None);
        }

        let listener = TcpListener::bind(config.bind_addr).await?;
        let port = listener.local_addr()?.port();
        let advertisement = match &config.hostname {
            Some(hostname) => Some(
                mdns::Advertisement::start(hostname, &config.device_name, port)
                    .map_err(io::Error::other)?,
            ),
            None => None,
        };
        let lab = config.lab.clone().map(lab::LabState::new);
        let devices = match &config.devices {
            Some(path) => Some(DeviceStore::load(path)?),
            None => None,
        };
        let download_dir = config.download_dir.clone();
        let uploads = tokio::task::spawn_blocking(move || UploadStore::open(&download_dir))
            .await
            .map_err(io::Error::other)?;
        let allowed_hosts = allowed_host_names(&config);
        let state = Arc::new(AppState {
            config,
            handler,
            outbox: Mutex::new(outbox),
            waiters: drops::Waiters::default(),
            devices,
            uploads,
            allowed_hosts,
            auth_failures: Mutex::new(HashMap::new()),
            port,
            lab,
        });
        Ok(Self {
            listener,
            state,
            advertisement,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// `http://<hostname>.local:<port>`, the address to put in Shortcuts.
    pub fn shortcut_base_url(&self) -> Option<String> {
        shortcut_base_url(&self.state)
    }

    /// Handle that stays usable while the bridge runs.
    pub fn handle(&self) -> BridgeHandle {
        BridgeHandle {
            state: self.state.clone(),
        }
    }

    /// Serves until the listener fails.
    pub async fn run(self) -> io::Result<()> {
        let _advertisement = self.advertisement;
        // Now and then: writes "last seen" times of paired devices, deletes
        // resumable uploads nobody came back for, and withdraws drops whose
        // time is up.
        let state = self.state.clone();
        let housekeeping = tokio::spawn(async move {
            let mut tick = tokio::time::interval(HOUSEKEEPING_INTERVAL);
            loop {
                tick.tick().await;
                state.outbox.lock().expect("outbox lock").purge_expired();
                let state = state.clone();
                let flushed = tokio::task::spawn_blocking(move || {
                    state.uploads.purge();
                    state.devices.as_ref().map(DeviceStore::flush)
                })
                .await;
                if let Ok(Some(Err(e))) = flushed {
                    warn!("gagal menyimpan daftar perangkat: {e}");
                }
            }
        });
        let served = axum::serve(
            self.listener,
            router(self.state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
        housekeeping.abort();
        served
    }
}

fn shortcut_base_url(state: &AppState) -> Option<String> {
    state
        .config
        .hostname
        .as_ref()
        .map(|h| format!("http://{h}.local:{}", state.port))
}

fn router(state: Shared) -> Router {
    let upload_limit = || DefaultBodyLimit::max(MAX_UPLOAD as usize);
    let text_limit = || DefaultBodyLimit::max(MAX_TEXT);
    let router = Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style_css))
        .route("/api/v1/info", get(info))
        .route("/api/v2/hello", get(hello))
        .route(
            "/api/v2/pair",
            post(pair).layer(DefaultBodyLimit::max(4096)),
        )
        // Simple uploads; v2 differs from v1 only in its error format.
        .route(
            "/api/v1/upload",
            post(upload_multipart).layer(upload_limit()),
        )
        .route(
            "/api/v2/items",
            post(upload_multipart).layer(upload_limit()),
        )
        .route("/api/v1/upload/{name}", put(upload_raw))
        .route("/api/v2/items/{name}", put(upload_raw))
        .route("/api/v1/text", post(receive_text).layer(text_limit()))
        .route("/api/v2/text", post(receive_text).layer(text_limit()))
        .route("/api/v1/outbox", get(list_outbox))
        .route("/d/{key}/{name}", get(download));
    let router = drops::add_routes(uploads::add_routes(router));
    let router = if state.lab.is_some() {
        lab::add_routes(router, state.clone())
    } else {
        router
    };
    // The last layer added runs first: headers on everything, then the v2
    // error format (also for a refused host), then the host check.
    router
        .layer(middleware::from_fn_with_state(state.clone(), check_host))
        .layer(middleware::from_fn(v2_errors))
        .layer(middleware::map_response(security_headers))
        .with_state(state)
}

async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

// ---- errors -------------------------------------------------------------

#[derive(Debug)]
pub(crate) enum ApiError {
    Unauthorized,
    TooManyAttempts,
    Declined,
    TooLarge,
    BadRequest(String),
    NotFound,
    Internal(String),
    /// The download folder's volume cannot take the file. `needed == 0`
    /// means the disk filled up while writing.
    NoSpace {
        needed: u64,
        available: u64,
    },
    /// A chunk was sent for the wrong position; `offset` is the right one.
    OffsetMismatch {
        offset: u64,
        size: u64,
    },
    /// Another request is still writing to the same upload.
    Busy,
    TooManyUploads,
    /// The request was addressed to a host name that is not this PC's.
    BadHost,
}

/// Stable code and message of a failed request, kept on the response so
/// that `/api/v2` can present it in its own format.
#[derive(Debug, Clone)]
struct ErrorInfo {
    code: &'static str,
    message: String,
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

impl ApiError {
    /// An I/O failure; a full disk gets its own status.
    pub(crate) fn from_io(context: &str, error: &io::Error) -> Self {
        if error.kind() == io::ErrorKind::StorageFull {
            Self::NoSpace {
                needed: 0,
                available: 0,
            }
        } else {
            Self::Internal(format!("{context}: {error}"))
        }
    }

    fn parts(&self) -> (StatusCode, &'static str, String) {
        match self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "token tidak valid".to_string(),
            ),
            Self::TooManyAttempts => (
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_attempts",
                "terlalu banyak percobaan gagal, coba lagi nanti".to_string(),
            ),
            Self::Declined => (
                StatusCode::FORBIDDEN,
                "declined",
                "ditolak di PC".to_string(),
            ),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                "file terlalu besar".to_string(),
            ),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", m.clone()),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "not_found",
                "tidak ditemukan".to_string(),
            ),
            Self::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, "internal", m.clone()),
            Self::NoSpace { needed: 0, .. } => (
                StatusCode::INSUFFICIENT_STORAGE,
                "insufficient_storage",
                "ruang disk di PC penuh".to_string(),
            ),
            Self::NoSpace { needed, available } => (
                StatusCode::INSUFFICIENT_STORAGE,
                "insufficient_storage",
                format!(
                    "ruang disk di PC tidak cukup: butuh {}, tersedia {}",
                    human_bytes(*needed),
                    human_bytes(*available)
                ),
            ),
            Self::OffsetMismatch { offset, .. } => (
                StatusCode::CONFLICT,
                "offset_mismatch",
                format!("PC sudah menerima {offset} byte; lanjutkan dari sana"),
            ),
            Self::Busy => (
                StatusCode::LOCKED,
                "busy",
                "unggahan ini sedang ditulis oleh permintaan lain".to_string(),
            ),
            Self::TooManyUploads => (
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_uploads",
                "terlalu banyak unggahan yang belum selesai".to_string(),
            ),
            Self::BadHost => (
                StatusCode::MISDIRECTED_REQUEST,
                "bad_host",
                "alamat yang dipakai bukan alamat PC ini".to_string(),
            ),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.parts();
        let mut response = (status, Json(serde_json::json!({ "error": message }))).into_response();
        if let Self::OffsetMismatch { offset, size } = self {
            let headers = response.headers_mut();
            headers.insert("upload-offset", HeaderValue::from(offset));
            headers.insert("upload-length", HeaderValue::from(size));
        }
        response
            .extensions_mut()
            .insert(ErrorInfo { code, message });
        response
    }
}

impl From<SinkError> for ApiError {
    fn from(e: SinkError) -> Self {
        match e {
            SinkError::TooLarge { .. } => Self::TooLarge,
            SinkError::NoSpace { needed, available } => Self::NoSpace { needed, available },
            SinkError::Io(e) => Self::from_io("gagal menulis file", &e),
            other => Self::Internal(other.to_string()),
        }
    }
}

pub(crate) fn join_error(e: tokio::task::JoinError) -> ApiError {
    ApiError::Internal(format!("tugas penulisan gagal: {e}"))
}

fn generic_error(status: StatusCode) -> ErrorInfo {
    let (code, message) = match status {
        StatusCode::NOT_FOUND => ("not_found", "tidak ditemukan"),
        StatusCode::METHOD_NOT_ALLOWED => ("method_not_allowed", "metode tidak didukung"),
        StatusCode::PAYLOAD_TOO_LARGE => ("too_large", "terlalu besar"),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            ("unsupported_media_type", "Content-Type tidak didukung")
        }
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            ("bad_request", "permintaan tidak valid")
        }
        status if status.is_server_error() => ("internal", "kesalahan di PC"),
        _ => ("error", "permintaan gagal"),
    };
    ErrorInfo {
        code,
        message: message.to_string(),
    }
}

/// Presents every error of `/api/v2` as
/// `{"error": {"code": "...", "message": "..."}}`: a stable code for
/// Shortcuts and a message for people. `/api/v1` keeps `{"error": "..."}`.
async fn v2_errors(request: Request, next: Next) -> Response {
    let v2 = request.uri().path().starts_with("/api/v2/");
    let response = next.run(request).await;
    if !v2 {
        return response;
    }
    let status = response.status();
    let info = match response.extensions().get::<ErrorInfo>() {
        Some(info) => info.clone(),
        None if status.is_client_error() || status.is_server_error() => generic_error(status),
        None => return response,
    };
    let (mut parts, _) = response.into_parts();
    let body = serde_json::json!({
        "error": { "code": info.code, "message": info.message }
    })
    .to_string();
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(body))
}

// ---- host check ---------------------------------------------------------

/// Names this PC may be addressed by, lower case.
fn allowed_host_names(config: &BridgeConfig) -> Vec<String> {
    let mut names = vec!["localhost".to_string()];
    let mut add = |name: &str| {
        let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            return;
        }
        for candidate in [format!("{name}.local"), name] {
            if !names.contains(&candidate) {
                names.push(candidate);
            }
        }
    };
    if let Some(hostname) = &config.hostname {
        add(hostname);
    }
    for variable in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(value) = std::env::var(variable) {
            add(&value);
        }
    }
    names
}

/// Whether a `Host` header value names this PC: a numeric address, or one
/// of `names`. The port is ignored.
fn host_allowed(names: &[String], host: &str) -> bool {
    let host = host.trim();
    let digits = |port: &str| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split_once(']').is_some_and(|(address, port)| {
            address.parse::<Ipv6Addr>().is_ok()
                && (port.is_empty() || port.strip_prefix(':').is_some_and(digits))
        });
    }
    let name = match host.rsplit_once(':') {
        Some((name, port)) if digits(port) => name,
        Some(_) => return false,
        None => host,
    };
    if name.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    names.contains(&name)
}

/// Refuses requests addressed to a name that is not this PC's.
///
/// A web page on another site can point its own domain at this PC's address
/// ("DNS rebinding") and so reach the bridge from the user's browser as if
/// it were the same site. Such requests carry the attacker's domain in
/// `Host`. Numeric addresses cannot be rebound and are always accepted.
async fn check_host(State(state): State<Shared>, request: Request, next: Next) -> Response {
    let allowed = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| request.uri().authority().map(|a| a.as_str()))
        .is_some_and(|host| host_allowed(&state.allowed_hosts, host));
    if allowed {
        next.run(request).await
    } else {
        ApiError::BadHost.into_response()
    }
}

// ---- disk space and file times ------------------------------------------

/// Refuses an upload of `needed` bytes unless the download folder's volume
/// can take it while keeping the configured reserve free and leaving room
/// for the resumable uploads already promised.
pub(crate) fn check_space(state: &AppState, needed: u64) -> Result<(), ApiError> {
    // If the free space cannot be read, a full disk shows up as a write
    // error instead.
    let Ok(available) = qd_security::available_space(&state.config.download_dir) else {
        return Ok(());
    };
    let usable = available
        .saturating_sub(state.config.keep_free)
        .saturating_sub(state.uploads.reserved());
    if needed > usable {
        return Err(ApiError::NoSpace {
            needed,
            available: usable,
        });
    }
    Ok(())
}

/// A client-supplied modification time (milliseconds since 1970), if it is
/// plausible: 1980 or later and at most a day ahead of this PC's clock.
pub(crate) fn modified_time(ms: u64) -> Option<SystemTime> {
    const YEAR_1980_MS: u64 = 315_532_800_000;
    let time = UNIX_EPOCH.checked_add(Duration::from_millis(ms))?;
    let latest = SystemTime::now() + Duration::from_secs(24 * 60 * 60);
    (ms >= YEAR_1980_MS && time <= latest).then_some(time)
}

/// How simple uploads are put in place: with the time from `X-QD-Modified`
/// (milliseconds since 1970), and without a second copy of a file the
/// folder already has.
fn finish_options(headers: &HeaderMap) -> FinishOptions {
    FinishOptions {
        modified: headers
            .get("x-qd-modified")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .and_then(modified_time),
        skip_duplicate: true,
    }
}

// ---- auth ---------------------------------------------------------------

/// Who an authorized request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Caller {
    /// Holder of the shared token.
    Shared,
    /// A paired device, by id.
    Device(u64),
}

/// Refuses callers from an address with too many recent failures.
fn check_lockout(state: &AppState, peer: SocketAddr) -> Result<(), ApiError> {
    let ip = peer.ip();
    let mut failures = state.auth_failures.lock().expect("auth lock");
    if let Some((count, since)) = failures.get(&ip).copied() {
        if since.elapsed() >= AUTH_LOCKOUT {
            failures.remove(&ip);
        } else if count >= AUTH_FAILURE_LIMIT {
            return Err(ApiError::TooManyAttempts);
        }
    }
    Ok(())
}

/// Counts a wrong token or pairing code against the caller's address.
fn record_failure(state: &AppState, peer: SocketAddr) {
    let ip = peer.ip();
    {
        let mut failures = state.auth_failures.lock().expect("auth lock");
        let entry = failures.entry(ip).or_insert((0, Instant::now()));
        entry.0 += 1;
        if entry.0 == AUTH_FAILURE_LIMIT {
            warn!(%ip, "terlalu banyak percobaan salah, IP dikunci 5 menit");
        }
    }
    state.handler.on_event(BridgeEvent::AuthFailed { peer });
}

fn authorize(state: &AppState, headers: &HeaderMap, peer: SocketAddr) -> Result<Caller, ApiError> {
    check_lockout(state, peer)?;
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    if let Some(shared) = &state.config.token {
        if bool::from(provided.as_bytes().ct_eq(shared.as_bytes())) {
            return Ok(Caller::Shared);
        }
    }
    if let Some(device) = state
        .devices
        .as_ref()
        .and_then(|devices| devices.authenticate(provided))
    {
        return Ok(Caller::Device(device.id));
    }
    record_failure(state, peer);
    Err(ApiError::Unauthorized)
}

#[derive(serde::Deserialize)]
struct PairRequest {
    code: String,
    #[serde(default)]
    name: String,
}

/// `POST /api/v2/pair`: exchanges the one-time code from the QR for this
/// device's own token. Takes no other credential.
async fn pair(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(request): Json<PairRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state.devices.is_none() {
        return Err(ApiError::NotFound);
    }
    check_lockout(&state, peer)?;
    let task_state = state.clone();
    // Redeeming writes the device file.
    let redeemed = tokio::task::spawn_blocking(move || {
        task_state
            .devices
            .as_ref()
            .map(|devices| devices.redeem(&request.code, &request.name))
    })
    .await
    .map_err(join_error)?;
    match redeemed {
        Some(Ok((device, token))) => {
            state.handler.on_event(BridgeEvent::DevicePaired {
                peer,
                id: device.id,
                name: device.name.clone(),
            });
            Ok(Json(serde_json::json!({
                "device_id": device.id,
                "device_name": device.name,
                "token": token,
                "pc_name": state.config.device_name,
            })))
        }
        Some(Err(RedeemError::Full)) => Err(ApiError::BadRequest(format!(
            "sudah ada {MAX_DEVICES} perangkat terhubung; cabut salah satu di PC"
        ))),
        Some(Err(RedeemError::Invalid)) | None => {
            record_failure(&state, peer);
            Err(ApiError::Unauthorized)
        }
    }
}

async fn confirm(state: &AppState, request: UploadRequest) -> Result<(), ApiError> {
    if !state.config.confirm_uploads {
        return Ok(());
    }
    let peer = request.peer;
    let ask = state.handler.confirm_upload(request);
    let accepted = tokio::time::timeout(Duration::from_secs(60), ask)
        .await
        .unwrap_or(false);
    if accepted {
        Ok(())
    } else {
        state.handler.on_event(BridgeEvent::UploadDeclined { peer });
        Err(ApiError::Declined)
    }
}

// ---- static page --------------------------------------------------------

async fn index(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let page = if state.lab.is_some() {
        Cow::Owned(lab::guided_page(&state, peer, &headers, INDEX_HTML).await)
    } else {
        Cow::Borrowed(INDEX_HTML)
    };
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, CSP),
        ],
        page,
    )
        .into_response()
}

async fn app_js() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn style_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        STYLE_CSS,
    )
        .into_response()
}

#[derive(Serialize)]
struct InfoResponse {
    name: String,
    shortcut_url: Option<String>,
    ip_urls: Vec<String>,
    confirm_uploads: bool,
    /// The caller's device id, when it is a paired device.
    device_id: Option<u64>,
}

async fn info(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<InfoResponse>, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    Ok(Json(InfoResponse {
        name: state.config.device_name.clone(),
        shortcut_url: shortcut_base_url(&state),
        ip_urls: lan_ipv4_addrs()
            .into_iter()
            .map(|ip| format!("http://{ip}:{}", state.port))
            .collect(),
        confirm_uploads: state.config.confirm_uploads,
        device_id: match caller {
            Caller::Device(id) => Some(id),
            Caller::Shared => None,
        },
    }))
}

/// `GET /api/v2/hello`: who this is and what it can do. Meant as the first
/// call of a client: quick, and it tells a wrong token from a wrong address.
async fn hello(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    Ok(Json(serde_json::json!({
        "name": state.config.device_name,
        "version": env!("CARGO_PKG_VERSION"),
        "api": 2,
        "device_id": match caller {
            Caller::Device(id) => Some(id),
            Caller::Shared => None,
        },
        "features": [
            "resumable-upload",
            "range-download",
            "file-times",
            "duplicate-detection",
            "drops",
            "drop-ack",
            "zip-download",
        ],
        "upload": {
            "chunk_size": uploads::CHUNK_SIZE,
            "max_size": MAX_UPLOAD,
        },
        "shortcut_url": shortcut_base_url(&state),
        "confirm_uploads": state.config.confirm_uploads,
    })))
}

// ---- uploads ------------------------------------------------------------

/// Streams an upload to disk through [`IncomingFile`], writing on the
/// blocking pool in 1 MB batches.
struct Saver {
    file: Option<IncomingFile>,
    buffer: Vec<u8>,
}

impl Saver {
    async fn create(dir: PathBuf, name: String, size: Option<u64>) -> Result<Self, ApiError> {
        let file = tokio::task::spawn_blocking(move || match size {
            Some(size) => IncomingFile::create(&dir, &name, size),
            None => IncomingFile::create_with_limit(&dir, &name, MAX_UPLOAD),
        })
        .await
        .map_err(join_error)?
        .map_err(|e| ApiError::Internal(format!("gagal membuat file: {e}")))?;
        Ok(Self {
            file: Some(file),
            buffer: Vec::with_capacity(WRITE_BATCH),
        })
    }

    async fn push(&mut self, data: &[u8]) -> Result<(), ApiError> {
        self.buffer.extend_from_slice(data);
        if self.buffer.len() >= WRITE_BATCH {
            self.flush().await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), ApiError> {
        let mut file = self.file.take().expect("file present until finish");
        let mut buffer = std::mem::take(&mut self.buffer);
        let (file, buffer, result) = tokio::task::spawn_blocking(move || {
            let offset = file.written();
            let result = file.write_chunk(offset, &buffer);
            buffer.clear();
            (file, buffer, result)
        })
        .await
        .map_err(join_error)?;
        result?;
        self.file = Some(file);
        self.buffer = buffer;
        Ok(())
    }

    async fn finish(mut self, options: FinishOptions) -> Result<(FinishedFile, u64), ApiError> {
        if !self.buffer.is_empty() {
            self.flush().await?;
        }
        let file = self.file.take().expect("file present until finish");
        let bytes = file.written();
        let finished = tokio::task::spawn_blocking(move || file.finish_with(options))
            .await
            .map_err(join_error)??;
        Ok((finished, bytes))
    }
}

#[derive(Serialize)]
struct SavedFile {
    name: String,
    bytes: u64,
    /// The PC already had this exact file; no new copy was made.
    duplicate: bool,
}

#[derive(Serialize)]
struct UploadResponse {
    saved: Vec<SavedFile>,
    texts: usize,
}

/// Announces a saved file. In lab mode it is also inspected, recorded and
/// offered back for download (`via` says which upload path delivered it).
pub(crate) async fn report_saved(
    state: &Shared,
    peer: SocketAddr,
    finished: FinishedFile,
    bytes: u64,
    seconds: f64,
    via: &'static str,
    headers: &HeaderMap,
) -> SavedFile {
    let name = finished
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let duplicate = finished.duplicate;
    state.handler.on_event(BridgeEvent::FileSaved {
        peer,
        dangerous: is_potentially_dangerous(&name),
        duplicate,
        path: finished.path.clone(),
        bytes,
        seconds,
        motw_error: finished.motw_error.map(|e| e.to_string()),
    });
    if state.lab.is_some() {
        lab::record_upload(state, peer, finished.path, bytes, seconds, via, headers).await;
    }
    SavedFile {
        name,
        bytes,
        duplicate,
    }
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
}

/// `PUT /api/v1/upload/{name}` with the file as the raw body (Safari page,
/// or a Shortcut with "Request Body: File").
async fn upload_raw(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(name): UrlPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<UploadResponse>, ApiError> {
    authorize(&state, &headers, peer)?;
    let size = content_length(&headers);
    if size.is_some_and(|s| s > MAX_UPLOAD) {
        return Err(ApiError::TooLarge);
    }
    // Without a length, at least refuse when the reserve is already used up.
    check_space(&state, size.unwrap_or(1))?;
    confirm(
        &state,
        UploadRequest {
            peer,
            description: name.clone(),
            size,
        },
    )
    .await?;

    state.handler.on_event(BridgeEvent::UploadStarted {
        peer,
        name: name.clone(),
        size,
    });
    let started = Instant::now();
    let result: Result<(FinishedFile, u64), ApiError> = async {
        let mut saver =
            Saver::create(state.config.download_dir.clone(), name.clone(), size).await?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ApiError::BadRequest(format!("upload terputus: {e}")))?;
            saver.push(&chunk).await?;
        }
        saver.finish(finish_options(&headers)).await
    }
    .await;

    match result {
        Ok((finished, bytes)) => {
            let seconds = started.elapsed().as_secs_f64();
            Ok(Json(UploadResponse {
                saved: vec![
                    report_saved(&state, peer, finished, bytes, seconds, "raw", &headers).await,
                ],
                texts: 0,
            }))
        }
        Err(e) => {
            state.handler.on_event(BridgeEvent::UploadFailed {
                peer,
                name,
                error: format!("{e:?}"),
            });
            Err(e)
        }
    }
}

/// `POST /api/v1/upload` as multipart/form-data (a Shortcut with
/// "Request Body: Form"). Parts with a file name are saved; parts named
/// `text` are treated as shared text.
async fn upload_multipart(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<UploadResponse>, ApiError> {
    authorize(&state, &headers, peer)?;
    // The length includes form overhead, which makes this check a little strict.
    check_space(&state, content_length(&headers).unwrap_or(1))?;
    confirm(
        &state,
        UploadRequest {
            peer,
            description: "kiriman dari Pintasan".to_string(),
            size: content_length(&headers),
        },
    )
    .await?;

    let mut response = UploadResponse {
        saved: Vec::new(),
        texts: 0,
    };
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(format!("multipart rusak: {e}")))?
    {
        if let Some(file_name) = field.file_name().map(str::to_string) {
            state.handler.on_event(BridgeEvent::UploadStarted {
                peer,
                name: file_name.clone(),
                size: None,
            });
            let started = Instant::now();
            let result: Result<(FinishedFile, u64), ApiError> = async {
                let mut saver =
                    Saver::create(state.config.download_dir.clone(), file_name.clone(), None)
                        .await?;
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|e| ApiError::BadRequest(format!("upload terputus: {e}")))?
                {
                    saver.push(&chunk).await?;
                }
                saver.finish(finish_options(&headers)).await
            }
            .await;
            match result {
                Ok((finished, bytes)) => response.saved.push(
                    report_saved(
                        &state,
                        peer,
                        finished,
                        bytes,
                        started.elapsed().as_secs_f64(),
                        "multipart",
                        &headers,
                    )
                    .await,
                ),
                Err(e) => {
                    state.handler.on_event(BridgeEvent::UploadFailed {
                        peer,
                        name: file_name,
                        error: format!("{e:?}"),
                    });
                    return Err(e);
                }
            }
        } else if field.name() == Some("text") {
            let text = field
                .text()
                .await
                .map_err(|e| ApiError::BadRequest(format!("teks rusak: {e}")))?;
            if text.len() > MAX_TEXT {
                return Err(ApiError::TooLarge);
            }
            state
                .handler
                .on_event(BridgeEvent::TextReceived { peer, text });
            response.texts += 1;
        }
    }
    if response.saved.is_empty() && response.texts == 0 {
        return Err(ApiError::BadRequest("tidak ada file atau teks".into()));
    }
    Ok(Json(response))
}

/// `POST /api/v1/text` with a text/plain body (shared text or URL).
async fn receive_text(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    text: String,
) -> Result<Json<UploadResponse>, ApiError> {
    authorize(&state, &headers, peer)?;
    if text.trim().is_empty() {
        return Err(ApiError::BadRequest("teks kosong".into()));
    }
    state
        .handler
        .on_event(BridgeEvent::TextReceived { peer, text });
    Ok(Json(UploadResponse {
        saved: Vec::new(),
        texts: 1,
    }))
}

// ---- downloads ----------------------------------------------------------

/// Read buffer for files sent to a phone.
pub(crate) const DOWNLOAD_BUFFER: usize = 1024 * 1024;

#[derive(Serialize)]
struct OutboxEntry {
    name: String,
    size: u64,
    /// Absolute URL, usable directly by Shortcuts and Safari.
    url: String,
}

#[derive(Serialize)]
struct OutboxResponse {
    files: Vec<OutboxEntry>,
}

/// The host the phone used to reach the bridge, for links it can follow.
pub(crate) fn link_host(state: &AppState, headers: &HeaderMap) -> String {
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|h| {
            h.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
        })
        .map(str::to_string)
        .unwrap_or_else(|| format!("127.0.0.1:{}", state.port))
}

/// The link that `key` unlocks. The name is only there for the phone, which
/// saves the download under it.
pub(crate) fn download_url(host: &str, key: &str, name: &str) -> String {
    format!("http://{host}/d/{key}/{}", percent_encode(name))
}

async fn list_outbox(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<OutboxResponse>, ApiError> {
    authorize(&state, &headers, peer)?;
    let host = link_host(&state, &headers);
    let mut outbox = state.outbox.lock().expect("outbox lock");
    outbox.purge_expired();
    // Newest drop first; within a drop, the order the files were given.
    let files: Vec<OutboxEntry> = outbox
        .listing()
        .into_iter()
        .map(|(key, file)| OutboxEntry {
            name: file.name.clone(),
            size: file.size,
            url: download_url(&host, key, &file.name),
        })
        .collect();
    Ok(Json(OutboxResponse { files }))
}

/// What a download key unlocks.
enum Unlocked {
    File {
        name: String,
        path: PathBuf,
    },
    /// A whole drop as one archive.
    Archive(u64),
}

/// `GET /d/{key}/{name}`: one shared file, or a whole drop as an archive.
/// A file supports a single byte range, so Safari can play video from the
/// link and downloads can resume.
async fn download(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath((key, _name)): UrlPath<(String, String)>,
    request_headers: HeaderMap,
) -> Result<Response, ApiError> {
    let unlocked = {
        let mut outbox = state.outbox.lock().expect("outbox lock");
        outbox.purge_expired();
        match outbox.file(&key) {
            Some(file) => Unlocked::File {
                name: file.name.clone(),
                path: file.path.clone(),
            },
            None => Unlocked::Archive(outbox.archive(&key).ok_or(ApiError::NotFound)?),
        }
    };
    let (name, path) = match unlocked {
        Unlocked::File { name, path } => (name, path),
        Unlocked::Archive(id) => return drops::archive(&state, peer, id).await,
    };
    let mut file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError::NotFound)?;
    let size = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(format!("gagal membaca file: {e}")))?
        .len();

    let range_header = request_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let range = range_header.map_or(ByteRange::Full, |v| parse_range(v, size));
    if let (Some(lab), Some(value)) = (&state.lab, range_header) {
        lab.note_range(&state, peer, &name, value, &request_headers);
    }

    let (status, start, length) = match range {
        ByteRange::Full => (StatusCode::OK, 0, size),
        ByteRange::Partial { start, end } => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        ByteRange::Unsatisfiable => {
            let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{size}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            return Ok(response);
        }
    };
    if start > 0 {
        file.seek(io::SeekFrom::Start(start))
            .await
            .map_err(|e| ApiError::Internal(format!("gagal membaca file: {e}")))?;
    }

    let reader = ReaderStream::with_capacity(file.take(length), DOWNLOAD_BUFFER);
    // Only the whole file counts as fetching it. Video players probe with
    // small ranges (Safari starts with bytes=0-1) and then stream in pieces;
    // that is a preview, not a saved copy.
    let body = if start == 0 && length == size {
        state.handler.on_event(BridgeEvent::DownloadStarted {
            peer,
            name: name.clone(),
            size,
        });
        let fetched = {
            let state = state.clone();
            move || {
                let done = state
                    .outbox
                    .lock()
                    .expect("outbox lock")
                    .note_download(&key);
                if let Some(id) = done {
                    state.handler.on_event(BridgeEvent::DropFetched { id });
                }
            }
        };
        if size == 0 {
            // Nothing to send, so nothing to wait for.
            fetched();
            Body::empty()
        } else {
            Body::from_stream(drops::when_sent(reader, length, fetched))
        }
    } else {
        Body::from_stream(reader)
    };

    let disposition = format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback(&name),
        percent_encode(&name)
    );
    let mut response = body.into_response();
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(mime_for(&name)),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if status == StatusCode::PARTIAL_CONTENT {
        let content_range = format!("bytes {start}-{}/{size}", start + length - 1);
        if let Ok(value) = HeaderValue::from_str(&content_range) {
            headers.insert(header::CONTENT_RANGE, value);
        }
    }
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn ascii_fallback(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn mime_for(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "m4v" => "video/x-m4v",
        "heif" => "image/heif",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "pdf" => "application/pdf",
        "txt" => "text/plain; charset=utf-8",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding_and_fallback() {
        assert_eq!(percent_encode("Foto 1.jpg"), "Foto%201.jpg");
        assert_eq!(percent_encode("é"), "%C3%A9");
        assert_eq!(ascii_fallback("Résumé \"x\".pdf"), "R_sum_ _x_.pdf");
    }

    #[test]
    fn tokens_are_random_and_url_safe() {
        let a = generate_token();
        let b = generate_token();
        assert_ne!(a, b);
        assert_eq!(a.len(), 22);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }
}
