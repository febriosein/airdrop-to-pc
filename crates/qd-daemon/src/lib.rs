//! The QuickDrop background service.
//!
//! One process runs the Quick Share receiver (Android) and the iPhone
//! bridge, keeps an activity log, holds transfers that wait for the user's
//! decision, and is controlled over the `qd-ipc` protocol by the `qd`
//! command (and later the tray application).

pub mod config;
mod hub;
mod server;

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use qd_iosbridge::{Bridge, BridgeConfig, BridgeEvent, BridgeHandle, BridgeHandler, UploadRequest};
use qd_ipc::{
    ActivityEntry, Channel, DeviceSummary, DropItemSummary, DropSummary, ErrorBody, ErrorCode,
    IphoneStatus, PROTOCOL_VERSION, PairInfo, PendingItem, QuickShareStatus, Status,
    VisibilityMode,
};
use qd_quickshare::{
    Receiver, ReceiverConfig, ReceiverControl, ReceiverEvent, ReceiverHandler, TextKind,
    TransferRequest,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tracing::warn;

pub use config::DaemonConfig;
use hub::{Details, Hub};

/// How long "ten minutes" visibility lasts.
pub const VISIBLE_WINDOW: Duration = Duration::from_secs(10 * 60);
/// How long a pairing QR code stays valid.
pub const PAIRING_WINDOW: Duration = Duration::from_secs(5 * 60);
/// How long a drop stays available when the client gives no lifetime.
pub const DEFAULT_DROP_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Longest text kept in an activity message.
const MAX_TEXT_IN_LOG: usize = 4000;

/// What a daemon needs to start.
pub struct StartOptions {
    pub config: DaemonConfig,
    /// File that keeps the paired phones.
    pub devices_path: PathBuf,
    /// Secret control clients must present.
    pub secret: String,
    /// Length of the "ten minutes" visibility window (shorter in tests).
    pub visible_window: Duration,
}

impl StartOptions {
    pub fn new(config: DaemonConfig, devices_path: PathBuf, secret: String) -> Self {
        Self {
            config,
            devices_path,
            secret,
            visible_window: VISIBLE_WINDOW,
        }
    }
}

struct Visibility {
    mode: VisibilityMode,
    until: Option<Instant>,
    /// Bumped on every change, so an old timer cannot hide a newer choice.
    generation: u64,
}

pub(crate) struct State {
    started: Instant,
    config: DaemonConfig,
    secret: String,

    visible_window: Duration,
    hub: Arc<Hub>,
    bridge: BridgeHandle,
    /// Quick Share receiver control and port, when enabled.
    receiver: Option<(ReceiverControl, u16)>,
    visibility: Mutex<Visibility>,
    shutdown: watch::Sender<bool>,
}

/// A running daemon. Dropping it stops the services.
pub struct Daemon {
    state: Arc<State>,
    tasks: Vec<JoinHandle<()>>,
}

impl Daemon {
    /// Binds the iPhone bridge and, if enabled, the Quick Share receiver,
    /// and starts serving them.
    pub async fn start(options: StartOptions) -> io::Result<Self> {
        let StartOptions {
            config,
            devices_path,
            secret,
            visible_window,
        } = options;
        let hub = Hub::new();
        let mut tasks = Vec::new();

        let mut bridge_config = BridgeConfig::with_devices(
            config.device_name.clone(),
            config.download_dir.clone(),
            devices_path,
        );
        bridge_config.bind_addr = SocketAddr::new(config.bind, config.iphone_port);
        bridge_config.confirm_uploads = config.confirm_uploads;
        bridge_config.keep_free = config.keep_free_bytes();
        if !config.mdns {
            bridge_config.hostname = None;
        }
        let bridge = Bridge::bind(bridge_config, Arc::new(IphoneEvents { hub: hub.clone() }))
            .await
            .map_err(|e| io::Error::new(e.kind(), format!("jembatan iPhone: {e}")))?;
        let bridge_handle = bridge.handle();
        tasks.push(tokio::spawn(async move {
            if let Err(e) = bridge.run().await {
                warn!("jembatan iPhone berhenti: {e}");
            }
        }));

        let receiver = if config.quick_share {
            let mut receiver_config =
                ReceiverConfig::new(config.device_name.clone(), config.download_dir.clone());
            receiver_config.bind_addr = SocketAddr::new(config.bind, 0);
            receiver_config.advertise = config.mdns;
            receiver_config.keep_free = config.keep_free_bytes();
            // Hidden until the configured visibility is applied below.
            receiver_config.visible = false;
            let receiver = Receiver::bind(receiver_config)
                .await
                .map_err(|e| io::Error::new(e.kind(), format!("Quick Share: {e}")))?;
            let control = receiver.control();
            let port = receiver.local_addr()?.port();
            let handler = Arc::new(QuickShareEvents { hub: hub.clone() });
            tasks.push(tokio::spawn(async move {
                if let Err(e) = receiver.run(handler).await {
                    warn!("penerima Quick Share berhenti: {e}");
                }
            }));
            Some((control, port))
        } else {
            None
        };

        let initial_visibility = config.visibility;
        let state = Arc::new(State {
            started: Instant::now(),
            config,
            secret,
            visible_window,
            hub,
            bridge: bridge_handle,
            receiver,
            visibility: Mutex::new(Visibility {
                mode: VisibilityMode::Off,
                until: None,
                generation: 0,
            }),
            shutdown: watch::channel(false).0,
        });
        state.hub.emit(
            Channel::Daemon,
            "started",
            format!("daemon berjalan sebagai \"{}\"", state.config.device_name),
            Details::default(),
        );
        if state.receiver.is_some() && initial_visibility != VisibilityMode::Off {
            state
                .set_visibility(initial_visibility)
                .map_err(|e| io::Error::other(e.message))?;
        }
        Ok(Self { state, tasks })
    }

    pub fn status(&self) -> Status {
        self.state.status()
    }

    /// Opens a pairing window; see [`qd_ipc::Command::Pair`].
    pub fn start_pairing(&self) -> Result<PairInfo, ErrorBody> {
        self.state.start_pairing()
    }

    /// Everything that happens from now on.
    pub fn events(&self) -> broadcast::Receiver<ActivityEntry> {
        self.state.hub.subscribe()
    }

    /// Serves one control connection until it closes.
    pub async fn serve<S>(&self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        server::serve_client(self.state.clone(), stream).await;
    }

    /// Accepts control connections on a named pipe until shutdown is
    /// requested.
    #[cfg(windows)]
    pub async fn serve_pipe(&self, mut listener: qd_ipc::pipe::PipeListener) -> io::Result<()> {
        let mut shutdown = self.state.shutdown.subscribe();
        if *shutdown.borrow() {
            return Ok(());
        }
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let pipe = accepted?;
                    let state = self.state.clone();
                    tokio::spawn(async move { server::serve_client(state, pipe).await });
                }
                _ = shutdown.changed() => return Ok(()),
            }
        }
    }

    /// Resolves once a client sent `shutdown`.
    pub async fn wait_for_shutdown(&self) {
        let mut shutdown = self.state.shutdown.subscribe();
        while !*shutdown.borrow() {
            if shutdown.changed().await.is_err() {
                return;
            }
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn error(code: ErrorCode, message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        code,
        message: message.into(),
    }
}

impl State {
    fn status(&self) -> Status {
        let quick_share = self.receiver.as_ref().map(|(_, port)| {
            let visibility = self.visibility.lock().expect("visibility lock");
            QuickShareStatus {
                port: *port,
                visibility: visibility.mode,
                visible_seconds_left: visibility
                    .until
                    .map(|until| until.saturating_duration_since(Instant::now()).as_secs()),
            }
        });
        Status {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: PROTOCOL_VERSION,
            device_name: self.config.device_name.clone(),
            uptime_seconds: self.started.elapsed().as_secs(),
            download_dir: self.config.download_dir.clone(),
            quick_share,
            iphone: IphoneStatus {
                port: self.bridge.port(),
                local_url: self.bridge.shortcut_base_url(),
                ip_urls: self.ip_urls(),
                confirm_uploads: self.config.confirm_uploads,
            },
            pending_requests: self.hub.pending_count(),
            active_drops: self.bridge.drops().len(),
            paired_devices: self.bridge.devices().len(),
            open_pages: self.bridge.listening(),
            pairing_seconds_left: self.bridge.pairing_time_left().map(|left| left.as_secs()),
        }
    }

    /// Addresses a phone on the LAN can use to reach the bridge.
    fn ip_urls(&self) -> Vec<String> {
        let port = self.bridge.port();
        if self.config.bind.is_unspecified() {
            qd_iosbridge::lan_ipv4_addrs()
                .into_iter()
                .map(|ip| format!("http://{ip}:{port}"))
                .collect()
        } else {
            vec![format!(
                "http://{}",
                SocketAddr::new(self.config.bind, port)
            )]
        }
    }

    /// Opens a pairing window and returns the addresses to show as QR codes.
    /// A new window replaces any open one, so an older QR stops working.
    fn start_pairing(&self) -> Result<PairInfo, ErrorBody> {
        let Some(code) = self.bridge.start_pairing(PAIRING_WINDOW) else {
            return Err(error(ErrorCode::Unavailable, "pairing tidak tersedia"));
        };
        let page_urls: Vec<String> = self
            .ip_urls()
            .into_iter()
            .map(|url| format!("{url}/#c={code}"))
            .collect();
        if page_urls.is_empty() {
            self.bridge.cancel_pairing();
            return Err(error(
                ErrorCode::Unavailable,
                "PC tidak punya alamat LAN; sambungkan ke Wi-Fi dulu",
            ));
        }
        self.hub.emit(
            Channel::Iphone,
            "pairing-started",
            format!(
                "menunggu iPhone memindai QR ({} menit)",
                PAIRING_WINDOW.as_secs() / 60
            ),
            Details::default(),
        );
        Ok(PairInfo {
            page_urls,
            expires_in_seconds: PAIRING_WINDOW.as_secs(),
        })
    }

    fn devices(&self) -> Vec<DeviceSummary> {
        self.bridge
            .devices()
            .into_iter()
            .map(|device| DeviceSummary {
                id: device.id,
                name: device.name,
                created_unix: device.created_unix,
                last_seen_unix: device.last_seen_unix,
            })
            .collect()
    }

    fn quick_share_status(&self) -> Option<QuickShareStatus> {
        self.status().quick_share
    }

    /// Applies a Quick Share visibility mode. Ten-minutes mode hides the
    /// receiver again when the window ends, unless the mode changed since.
    fn set_visibility(
        self: &Arc<Self>,
        mode: VisibilityMode,
    ) -> Result<QuickShareStatus, ErrorBody> {
        let Some((control, _)) = &self.receiver else {
            return Err(error(
                ErrorCode::Unavailable,
                "Quick Share dimatikan di pengaturan",
            ));
        };
        let failed = |e: io::Error| {
            error(
                ErrorCode::Failed,
                format!("gagal mengubah visibilitas: {e}"),
            )
        };
        let message = {
            let mut visibility = self.visibility.lock().expect("visibility lock");
            visibility.generation += 1;
            let generation = visibility.generation;
            match mode {
                VisibilityMode::Off => {
                    control.set_visible(false).map_err(failed)?;
                    visibility.until = None;
                }
                VisibilityMode::Always => {
                    control.set_visible(true).map_err(failed)?;
                    visibility.until = None;
                }
                VisibilityMode::TenMinutes => {
                    control.set_visible(true).map_err(failed)?;
                    let until = Instant::now() + self.visible_window;
                    visibility.until = Some(until);
                    let state = self.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep_until(until.into()).await;
                        state.end_visible_window(generation);
                    });
                }
            }
            visibility.mode = mode;
            match mode {
                VisibilityMode::Off => "Quick Share tersembunyi".to_string(),
                VisibilityMode::Always => "Quick Share terlihat (selalu)".to_string(),
                VisibilityMode::TenMinutes => format!(
                    "Quick Share terlihat selama {} menit",
                    self.visible_window.as_secs().div_ceil(60)
                ),
            }
        };
        self.hub.emit(
            Channel::QuickShare,
            "visibility",
            message,
            Details::default(),
        );
        self.quick_share_status()
            .ok_or_else(|| error(ErrorCode::Unavailable, "Quick Share tidak aktif"))
    }

    fn end_visible_window(&self, generation: u64) {
        let Some((control, _)) = &self.receiver else {
            return;
        };
        {
            let mut visibility = self.visibility.lock().expect("visibility lock");
            if visibility.generation != generation {
                return;
            }
            if let Err(e) = control.set_visible(false) {
                warn!("gagal menyembunyikan Quick Share: {e}");
            }
            visibility.mode = VisibilityMode::Off;
            visibility.until = None;
        }
        self.hub.emit(
            Channel::QuickShare,
            "visibility",
            "Quick Share tersembunyi lagi (waktu terlihat habis)".to_string(),
            Details::default(),
        );
    }

    fn drops(&self) -> Vec<DropSummary> {
        self.bridge.drops().iter().map(drop_summary).collect()
    }

    fn request_shutdown(&self) {
        self.hub.emit(
            Channel::Daemon,
            "stopping",
            "daemon berhenti atas permintaan".to_string(),
            Details::default(),
        );
        self.shutdown.send_replace(true);
    }
}

fn drop_summary(info: &qd_iosbridge::DropInfo) -> DropSummary {
    DropSummary {
        id: info.id,
        items: info
            .items
            .iter()
            .map(|item| DropItemSummary {
                name: item.name.clone(),
                size: item.size,
                downloads: item.downloads,
            })
            .collect(),
        age_seconds: info.age.as_secs(),
        expires_in_seconds: info.expires_in.map(|left| left.as_secs()),
        fetched_items: info.fetched_items(),
        confirmed: info.confirmed,
        received_by: info.received_by.clone(),
    }
}

pub(crate) fn human_size(bytes: u64) -> String {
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

fn shorten(text: &str) -> String {
    if text.chars().count() <= MAX_TEXT_IN_LOG {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX_TEXT_IN_LOG).collect();
    format!("{cut}… (dipotong)")
}

fn peer_details(peer: SocketAddr) -> Details {
    Details {
        peer: Some(peer.ip().to_string()),
        ..Details::default()
    }
}

// ---- Quick Share → hub --------------------------------------------------

struct QuickShareEvents {
    hub: Arc<Hub>,
}

impl ReceiverHandler for QuickShareEvents {
    fn on_event(&self, event: ReceiverEvent) {
        let channel = Channel::QuickShare;
        match event {
            ReceiverEvent::Connected { peer } => self.hub.emit(
                channel,
                "connected",
                format!("{} terhubung", peer.ip()),
                peer_details(peer),
            ),
            ReceiverEvent::Paired {
                peer,
                remote_name,
                pin,
            } => self.hub.emit(
                channel,
                "paired",
                format!("terhubung aman dengan \"{remote_name}\", PIN {pin}"),
                peer_details(peer),
            ),
            ReceiverEvent::FileProgress {
                peer,
                name,
                received,
                total,
            } => {
                let percent = (received * 100).checked_div(total).unwrap_or(100);
                self.hub.emit(
                    channel,
                    "progress",
                    format!(
                        "{name}: {percent}% ({} / {})",
                        human_size(received),
                        human_size(total)
                    ),
                    peer_details(peer),
                );
            }
            ReceiverEvent::FileSaved {
                peer,
                path,
                dangerous,
                motw_error,
            } => self.hub.emit(
                channel,
                "file-saved",
                saved_message(&path, None, dangerous, motw_error.as_deref()),
                Details {
                    peer: Some(peer.ip().to_string()),
                    path: Some(path),
                    ..Details::default()
                },
            ),
            ReceiverEvent::TextReceived { peer, kind, text } => {
                let label = match kind {
                    TextKind::Url => "tautan",
                    TextKind::PhoneNumber => "nomor telepon",
                    TextKind::Address => "alamat",
                    TextKind::Text | TextKind::Unknown => "teks",
                };
                self.hub.emit(
                    channel,
                    "text",
                    format!("{label} diterima: {}", shorten(&text)),
                    peer_details(peer),
                );
            }
            ReceiverEvent::Completed { peer } => self.hub.emit(
                channel,
                "completed",
                "transfer selesai".to_string(),
                peer_details(peer),
            ),
            ReceiverEvent::Declined { peer } => self.hub.emit(
                channel,
                "declined",
                "transfer ditolak".to_string(),
                peer_details(peer),
            ),
            ReceiverEvent::Failed { peer, error } => self.hub.emit(
                channel,
                "failed",
                format!("transfer gagal: {error}"),
                peer_details(peer),
            ),
        }
    }

    fn on_request(&self, request: TransferRequest) -> qd_quickshare::ConsentFuture {
        let mut items: Vec<PendingItem> = request
            .files
            .iter()
            .map(|file| PendingItem {
                name: file.name.clone(),
                size: Some(file.size),
                dangerous: file.dangerous,
            })
            .collect();
        items.extend(request.texts.iter().map(|text| PendingItem {
            name: format!("teks: {}", text.preview),
            size: Some(text.size),
            dangerous: false,
        }));
        self.hub.ask(
            Channel::QuickShare,
            request.remote_name,
            items,
            Some(request.pin),
        )
    }
}

// ---- iPhone bridge → hub ------------------------------------------------

struct IphoneEvents {
    hub: Arc<Hub>,
}

fn saved_message(
    path: &std::path::Path,
    transfer: Option<(u64, f64)>,
    dangerous: bool,
    motw_error: Option<&str>,
) -> String {
    let mut message = format!("tersimpan: {}", path.display());
    if let Some((bytes, seconds)) = transfer {
        message.push_str(&format!(" ({}", human_size(bytes)));
        if seconds > 0.05 {
            let rate = (bytes as f64 / seconds) as u64;
            message.push_str(&format!(", {}/s", human_size(rate)));
        }
        message.push(')');
    }
    if dangerous {
        message.push_str(" [!] tipe file ini bisa menjalankan program");
    }
    if let Some(e) = motw_error {
        message.push_str(&format!(" (penanda unduhan gagal ditulis: {e})"));
    }
    message
}

impl BridgeHandler for IphoneEvents {
    fn on_event(&self, event: BridgeEvent) {
        let channel = Channel::Iphone;
        match event {
            BridgeEvent::UploadStarted { peer, name, size } => {
                let size = size.map(human_size).unwrap_or_else(|| "ukuran ?".into());
                self.hub.emit(
                    channel,
                    "upload-started",
                    format!("menerima {name} ({size})"),
                    peer_details(peer),
                );
            }
            BridgeEvent::FileSaved {
                peer,
                path,
                bytes,
                duplicate: true,
                ..
            } => self.hub.emit(
                channel,
                "file-duplicate",
                format!(
                    "sudah ada, tidak disimpan lagi: {} ({})",
                    path.display(),
                    human_size(bytes)
                ),
                Details {
                    peer: Some(peer.ip().to_string()),
                    path: Some(path),
                    ..Details::default()
                },
            ),
            BridgeEvent::FileSaved {
                peer,
                path,
                bytes,
                seconds,
                dangerous,
                motw_error,
                ..
            } => self.hub.emit(
                channel,
                "file-saved",
                saved_message(
                    &path,
                    Some((bytes, seconds)),
                    dangerous,
                    motw_error.as_deref(),
                ),
                Details {
                    peer: Some(peer.ip().to_string()),
                    path: Some(path),
                    ..Details::default()
                },
            ),
            BridgeEvent::UploadFailed { peer, name, error } => self.hub.emit(
                channel,
                "failed",
                format!("unggahan {name} gagal: {error}"),
                peer_details(peer),
            ),
            BridgeEvent::UploadDeclined { peer } => self.hub.emit(
                channel,
                "declined",
                "unggahan ditolak".to_string(),
                peer_details(peer),
            ),
            BridgeEvent::TextReceived { peer, text } => self.hub.emit(
                channel,
                "text",
                format!("teks diterima: {}", shorten(&text)),
                peer_details(peer),
            ),
            BridgeEvent::DownloadStarted { peer, name, size } => self.hub.emit(
                channel,
                "download",
                format!("iPhone mengunduh {name} ({})", human_size(size)),
                peer_details(peer),
            ),
            BridgeEvent::AuthFailed { peer } => self.hub.emit(
                channel,
                "auth-failed",
                "permintaan dengan token atau kode pairing yang salah ditolak".to_string(),
                peer_details(peer),
            ),
            BridgeEvent::DevicePaired { peer, id, name } => self.hub.emit(
                channel,
                "device-paired",
                format!("\"{name}\" terhubung sebagai perangkat #{id}"),
                peer_details(peer),
            ),
            BridgeEvent::DropConfirmed { peer, id, device } => self.hub.emit(
                channel,
                "drop-confirmed",
                match device {
                    Some(name) => format!("kiriman #{id} tersimpan di \"{name}\""),
                    None => format!("kiriman #{id} tersimpan di iPhone"),
                },
                Details {
                    drop: Some(id),
                    ..peer_details(peer)
                },
            ),
            BridgeEvent::DropFetched { id } => self.hub.emit(
                channel,
                "drop-fetched",
                format!("kiriman #{id}: semua file sudah diunduh"),
                Details {
                    drop: Some(id),
                    ..Details::default()
                },
            ),
            BridgeEvent::LabReport {
                peer,
                kind,
                summary,
            } => self.hub.emit(
                channel,
                "lab",
                format!("lab {kind}: {summary}"),
                peer_details(peer),
            ),
        }
    }

    fn confirm_upload(&self, request: UploadRequest) -> qd_iosbridge::ConsentFuture {
        let item = PendingItem {
            dangerous: qd_security::is_potentially_dangerous(&request.description),
            name: request.description,
            size: request.size,
        };
        self.hub.ask(
            Channel::Iphone,
            request.peer.ip().to_string(),
            vec![item],
            None,
        )
    }
}
