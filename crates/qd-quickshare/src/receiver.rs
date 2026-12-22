//! Receiving files from Android over Quick Share (Wi-Fi LAN).
//!
//! Connection flow (receiver side):
//! 1. plaintext `ConnectionRequest`, UKEY2 (ClientInit → ServerInit →
//!    ClientFinished), plaintext `ConnectionResponse` both ways;
//! 2. from then on **every** frame must be a valid SecureMessage with the next
//!    sequence number, otherwise the connection is dropped;
//! 3. paired-key exchange (always "UNABLE": we act as an unknown contact),
//!    `Introduction`, user consent, then file/text payloads.
//!
//! Nothing is written to disk before the user accepts.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prost::Message;
use qd_security::{IncomingFile, SinkError, is_potentially_dangerous, sanitize_file_name};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, MissedTickBehavior, timeout};
use tracing::{debug, warn};

use crate::endpoint::{DeviceType, LocalEndpoint, parse_endpoint_info};
use crate::error::{SessionError, protocol};
use crate::frames::{
    self, LAST_CHUNK_FLAG, MAX_FRAME_LEN, MAX_PRE_AUTH_FRAME_LEN, ReportedOs, read_frame,
    write_frame,
};
use crate::mdns::Advertisement;
use crate::proto::connections::{
    self as conn,
    connection_response_frame::ResponseStatus,
    payload_transfer_frame::{PacketType, control_message::EventType, payload_header::PayloadType},
    v1_frame::FrameType,
};
use crate::proto::sharing::{
    self, connection_response_frame::Status as ShareStatus, text_metadata,
    v1_frame::FrameType as ShareType,
};
use crate::secure::{Role, SecureChannel};
use crate::ukey2::ServerHandshake;

/// Time allowed for each handshake step.
const HANDSHAKE_STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Close the connection after this long without any frame from the peer.
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// Treat an unanswered transfer request as declined after this long.
const CONSENT_TIMEOUT: Duration = Duration::from_secs(60);
/// Send our own keep-alive when we have been quiet this long.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// After finishing, wait this long for the peer to close before we do.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Largest BYTES payload (control frames and shared text).
const MAX_BYTES_PAYLOAD: u64 = 1024 * 1024;
/// Most BYTES payloads that may be half-received at once.
const MAX_OPEN_BYTE_PAYLOADS: usize = 16;
/// Most files + texts in one transfer.
const MAX_ITEMS: usize = 1000;
/// Largest single file accepted (1 TiB).
const MAX_FILE_SIZE: u64 = 1 << 40;
/// Free space left alone on the download folder's volume by default.
pub const DEFAULT_KEEP_FREE: u64 = 1024 * 1024 * 1024;
/// Emit progress at most once per this many bytes.
const PROGRESS_STEP: u64 = 1024 * 1024;

/// Receiver settings.
#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// Name shown in the Android share sheet.
    pub device_name: String,
    pub device_type: DeviceType,
    /// Where accepted files are saved.
    pub download_dir: PathBuf,
    /// OS reported to the sender in ConnectionResponse.
    pub reported_os: ReportedOs,
    /// Address to listen on. Port 0 picks a free port.
    pub bind_addr: SocketAddr,
    /// Advertise over mDNS (off for tests).
    pub advertise: bool,
    /// Announce only this address in mDNS instead of every IPv4 address.
    pub advertise_ip: Option<IpAddr>,
    /// Most connections handled at the same time.
    pub max_connections: usize,
    /// Free space to leave alone on the download folder's volume. A transfer
    /// that would cut into it is refused before the user is asked.
    pub keep_free: u64,
    /// Start visible (advertised and accepting connections). Change it later
    /// through [`ReceiverControl`].
    pub visible: bool,
}

impl ReceiverConfig {
    pub fn new(device_name: impl Into<String>, download_dir: impl Into<PathBuf>) -> Self {
        Self {
            device_name: device_name.into(),
            device_type: DeviceType::Laptop,
            download_dir: download_dir.into(),
            reported_os: ReportedOs::Windows,
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            advertise: true,
            advertise_ip: None,
            max_connections: 4,
            keep_free: DEFAULT_KEEP_FREE,
            visible: true,
        }
    }
}

/// Switches a running receiver between visible and hidden.
///
/// Hidden means the mDNS advertisement is withdrawn and new connections are
/// dropped. Transfers that are already running continue.
#[derive(Clone)]
pub struct ReceiverControl {
    inner: Arc<ControlInner>,
}

struct ControlInner {
    visible: AtomicBool,
    advertisement: Mutex<Option<Advertisement>>,
    endpoint: LocalEndpoint,
    port: u16,
    advertise: bool,
    advertise_ip: Option<IpAddr>,
}

impl ReceiverControl {
    pub fn is_visible(&self) -> bool {
        self.inner.visible.load(Ordering::SeqCst)
    }

    pub fn set_visible(&self, visible: bool) -> io::Result<()> {
        let mut advertisement = self.inner.advertisement.lock().expect("advertisement lock");
        if !visible {
            *advertisement = None;
        } else if self.inner.advertise && advertisement.is_none() {
            let started = Advertisement::start(
                &self.inner.endpoint,
                self.inner.port,
                self.inner.advertise_ip,
            )
            .map_err(io::Error::other)?;
            *advertisement = Some(started);
        }
        self.inner.visible.store(visible, Ordering::SeqCst);
        Ok(())
    }

    /// mDNS service name and host name while advertised.
    pub fn advertised_names(&self) -> Option<(String, String)> {
        self.inner
            .advertisement
            .lock()
            .expect("advertisement lock")
            .as_ref()
            .map(|ad| (ad.fullname().to_string(), ad.hostname().to_string()))
    }
}

/// Kind of shared text, from the sender's metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Text,
    Url,
    Address,
    PhoneNumber,
    Unknown,
}

impl From<text_metadata::Type> for TextKind {
    fn from(t: text_metadata::Type) -> Self {
        match t {
            text_metadata::Type::Text => Self::Text,
            text_metadata::Type::Url => Self::Url,
            text_metadata::Type::Address => Self::Address,
            text_metadata::Type::PhoneNumber => Self::PhoneNumber,
            text_metadata::Type::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OfferedFile {
    /// Already sanitized; this is the name the file will be saved under
    /// (a counter is added if it is taken).
    pub name: String,
    pub size: u64,
    pub mime_type: String,
    /// The file type can run code when opened.
    pub dangerous: bool,
}

#[derive(Debug, Clone)]
pub struct OfferedText {
    /// Sender-provided preview, cleaned of control characters.
    pub preview: String,
    pub kind: TextKind,
    pub size: u64,
}

/// What the sender wants to send. Shown to the user for consent.
#[derive(Debug, Clone)]
pub struct TransferRequest {
    pub peer: SocketAddr,
    pub remote_name: String,
    /// Must match the PIN on the sender's screen.
    pub pin: String,
    pub files: Vec<OfferedFile>,
    pub texts: Vec<OfferedText>,
    /// Wi-Fi credentials in the offer; these are never applied.
    pub ignored_wifi_credentials: usize,
}

impl TransferRequest {
    pub fn total_file_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// Progress and results, for the UI.
#[derive(Debug, Clone)]
pub enum ReceiverEvent {
    Connected {
        peer: SocketAddr,
    },
    Paired {
        peer: SocketAddr,
        remote_name: String,
        pin: String,
    },
    FileProgress {
        peer: SocketAddr,
        name: String,
        received: u64,
        total: u64,
    },
    FileSaved {
        peer: SocketAddr,
        path: PathBuf,
        dangerous: bool,
        motw_error: Option<String>,
    },
    TextReceived {
        peer: SocketAddr,
        kind: TextKind,
        text: String,
    },
    /// Every offered item arrived.
    Completed {
        peer: SocketAddr,
    },
    /// We declined (user said no, timed out, or nothing supported was offered).
    Declined {
        peer: SocketAddr,
    },
    Failed {
        peer: SocketAddr,
        error: String,
    },
}

/// Resolves to `true` to accept the transfer.
pub type ConsentFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Implemented by the UI (or CLI) driving the receiver.
pub trait ReceiverHandler: Send + Sync + 'static {
    fn on_event(&self, event: ReceiverEvent);
    /// Ask the user. Unanswered requests are declined after 60 seconds.
    fn on_request(&self, request: TransferRequest) -> ConsentFuture;
}

/// A bound, advertised Quick Share receiver.
pub struct Receiver {
    listener: TcpListener,
    endpoint: LocalEndpoint,
    config: ReceiverConfig,
    control: ReceiverControl,
}

impl Receiver {
    /// Opens the TCP listener and, if configured to start visible, starts the
    /// mDNS advertisement.
    pub async fn bind(config: ReceiverConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(config.bind_addr).await?;
        let port = listener.local_addr()?.port();
        let endpoint = LocalEndpoint::new(&config.device_name, config.device_type);
        let control = ReceiverControl {
            inner: Arc::new(ControlInner {
                visible: AtomicBool::new(false),
                advertisement: Mutex::new(None),
                endpoint: endpoint.clone(),
                port,
                advertise: config.advertise,
                advertise_ip: config.advertise_ip,
            }),
        };
        control.set_visible(config.visible)?;
        Ok(Self {
            listener,
            endpoint,
            config,
            control,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn endpoint(&self) -> &LocalEndpoint {
        &self.endpoint
    }

    /// Handle for changing visibility while the receiver runs.
    pub fn control(&self) -> ReceiverControl {
        self.control.clone()
    }

    /// Accepts connections until the listener fails. Each connection runs in
    /// its own task.
    pub async fn run(self, handler: Arc<dyn ReceiverHandler>) -> io::Result<()> {
        let Self {
            listener,
            config,
            control,
            ..
        } = self;
        let limit = Arc::new(Semaphore::new(config.max_connections));
        let shared = Arc::new(Shared { config, handler });

        loop {
            let (stream, peer) = listener.accept().await?;
            if !control.is_visible() {
                debug!(%peer, "tersembunyi, koneksi ditolak");
                continue;
            }
            let Ok(permit) = limit.clone().try_acquire_owned() else {
                warn!(%peer, "terlalu banyak koneksi, ditolak");
                continue;
            };
            if let Err(e) = stream.set_nodelay(true) {
                debug!(%peer, "set_nodelay gagal: {e}");
            }
            let shared = shared.clone();
            tokio::spawn(async move {
                shared.handler.on_event(ReceiverEvent::Connected { peer });
                let event = match handle_connection(stream, peer, &shared).await {
                    Ok(Outcome::Completed) => ReceiverEvent::Completed { peer },
                    Ok(Outcome::Declined) => ReceiverEvent::Declined { peer },
                    Ok(Outcome::NoSpace { needed, available }) => ReceiverEvent::Failed {
                        peer,
                        error: format!(
                            "ruang disk tidak cukup: butuh {}, tersedia {}",
                            megabytes(needed),
                            megabytes(available)
                        ),
                    },
                    Err(e) => ReceiverEvent::Failed {
                        peer,
                        error: e.to_string(),
                    },
                };
                shared.handler.on_event(event);
                drop(permit);
            });
        }
    }
}

struct Shared {
    config: ReceiverConfig,
    handler: Arc<dyn ReceiverHandler>,
}

type BoxRead = Box<dyn AsyncRead + Unpin + Send>;
type BoxWrite = Box<dyn AsyncWrite + Unpin + Send>;

/// Runs one receiving session over any byte stream, without a listener or
/// mDNS. Used by tests and fuzzing; real connections go through
/// [`Receiver::run`].
#[doc(hidden)]
pub async fn serve_connection<S>(
    stream: S,
    peer: SocketAddr,
    config: ReceiverConfig,
    handler: Arc<dyn ReceiverHandler>,
) -> Result<(), SessionError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let shared = Shared { config, handler };
    handle_connection(stream, peer, &shared).await.map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Completed,
    Declined,
    /// Refused because the download folder's volume is too full.
    NoSpace {
        needed: u64,
        available: u64,
    },
}

async fn read_pre_auth(rd: &mut BoxRead, stage: &'static str) -> Result<Vec<u8>, SessionError> {
    timeout(
        HANDSHAKE_STEP_TIMEOUT,
        read_frame(rd, MAX_PRE_AUTH_FRAME_LEN),
    )
    .await
    .map_err(|_| SessionError::Timeout(stage))?
    .map_err(SessionError::from)
}

fn decode_v1(raw: &[u8], expected: FrameType) -> Result<conn::V1Frame, SessionError> {
    let frame =
        conn::OfflineFrame::decode(raw).map_err(|_| SessionError::Decode("OfflineFrame"))?;
    let v1 = frame.v1.ok_or(SessionError::Decode("V1Frame"))?;
    if v1.r#type() != expected {
        return Err(protocol(format!(
            "menunggu {expected:?}, menerima {:?}",
            v1.r#type()
        )));
    }
    Ok(v1)
}

async fn handle_connection<S>(
    stream: S,
    peer: SocketAddr,
    shared: &Shared,
) -> Result<Outcome, SessionError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (rd, wr) = tokio::io::split(stream);
    let mut rd: BoxRead = Box::new(rd);
    let mut wr: BoxWrite = Box::new(wr);

    let request = decode_v1(
        &read_pre_auth(&mut rd, "ConnectionRequest").await?,
        FrameType::ConnectionRequest,
    )?
    .connection_request
    .ok_or(SessionError::Decode("ConnectionRequestFrame"))?;
    let remote_name = parse_endpoint_info(request.endpoint_info())
        .and_then(|info| info.name)
        .or_else(|| {
            let name = request.endpoint_name().trim();
            (!name.is_empty()).then(|| name.chars().filter(|c| !c.is_control()).collect())
        })
        .unwrap_or_else(|| "Perangkat tanpa nama".to_string());
    debug!(%peer, %remote_name, "ConnectionRequest diterima");

    let client_init = read_pre_auth(&mut rd, "UKEY2 ClientInit").await?;
    let (handshake, server_init) = match ServerHandshake::accept_client_init(&client_init) {
        Ok(v) => v,
        Err(e) => {
            let _ = write_frame(&mut wr, &e.to_alert_message()).await;
            return Err(e.into());
        }
    };
    write_frame(&mut wr, &server_init).await?;

    let client_finish = read_pre_auth(&mut rd, "UKEY2 ClientFinished").await?;
    let keys = match handshake.accept_client_finish(&client_finish) {
        Ok(keys) => keys,
        Err(e) => {
            let _ = write_frame(&mut wr, &e.to_alert_message()).await;
            return Err(e.into());
        }
    };
    let pin = keys.pin();

    let response = decode_v1(
        &read_pre_auth(&mut rd, "ConnectionResponse").await?,
        FrameType::ConnectionResponse,
    )?
    .connection_response
    .ok_or(SessionError::Decode("ConnectionResponseFrame"))?;
    if response.response() != ResponseStatus::Accept {
        return Err(SessionError::PeerCancelled);
    }
    write_frame(
        &mut wr,
        &frames::connection_response(true, shared.config.reported_os),
    )
    .await?;

    shared.handler.on_event(ReceiverEvent::Paired {
        peer,
        remote_name: remote_name.clone(),
        pin: pin.clone(),
    });

    let session = Session {
        peer,
        remote_name,
        pin,
        shared,
        channel: SecureChannel::new(&keys, Role::Server),
        wr,
        last_sent: Instant::now(),
        got_key_encryption: false,
        phase: Phase::Pairing,
        byte_payloads: HashMap::new(),
        files: HashMap::new(),
        texts: HashMap::new(),
        ignored_payloads: HashSet::new(),
        remaining: 0,
    };
    session.run(rd).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Exchanging paired-key frames, waiting for Introduction.
    Pairing,
    /// Introduction received, the user is deciding.
    AwaitingConsent,
    /// Accepted; payloads may arrive.
    Receiving,
}

enum Step {
    Continue,
    AskUser(TransferRequest),
    Done(Outcome),
}

struct FileSlot {
    name: String,
    size: u64,
    writer: Option<IncomingFile>,
    done: bool,
    last_reported: u64,
}

struct Session<'a> {
    peer: SocketAddr,
    remote_name: String,
    pin: String,
    shared: &'a Shared,
    channel: SecureChannel,
    wr: BoxWrite,
    last_sent: Instant,
    got_key_encryption: bool,
    phase: Phase,
    byte_payloads: HashMap<i64, Vec<u8>>,
    files: HashMap<i64, FileSlot>,
    texts: HashMap<i64, TextKind>,
    ignored_payloads: HashSet<i64>,
    remaining: usize,
}

/// Runs blocking disk work off the async threads.
fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, SessionError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| SessionError::Io(io::Error::other(e)))
}

async fn reader_task(mut rd: BoxRead, tx: mpsc::Sender<io::Result<Vec<u8>>>) {
    loop {
        let result = read_frame(&mut rd, MAX_FRAME_LEN).await;
        let failed = result.is_err();
        if tx.send(result).await.is_err() || failed {
            break;
        }
    }
}

impl Session<'_> {
    async fn run(mut self, rd: BoxRead) -> Result<Outcome, SessionError> {
        // Frames are read in their own task so that waiting for the user (or a
        // keep-alive tick) never cancels a half-read frame.
        let (tx, mut rx) = mpsc::channel(8);
        let reader = tokio::spawn(reader_task(rd, tx));
        let result = self.drive(&mut rx).await;

        if result.is_ok() {
            // Let the peer read our last frames and close first; dropping a
            // socket with unread data would reset the connection.
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut self.wr).await;
            let _ = timeout(CLOSE_GRACE, async { while rx.recv().await.is_some() {} }).await;
        }
        reader.abort();
        result
    }

    async fn drive(
        &mut self,
        rx: &mut mpsc::Receiver<io::Result<Vec<u8>>>,
    ) -> Result<Outcome, SessionError> {
        self.send_sharing(frames::paired_key_encryption()).await?;

        let mut consent: Option<ConsentFuture> = None;
        let mut keep_alive = tokio::time::interval(KEEP_ALIVE_INTERVAL);
        keep_alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Measured from the last frame *received*. Our own keep-alives must
        // not extend it, or a peer that goes silent but keeps the connection
        // open would hold a connection slot forever.
        let mut last_received = Instant::now();

        loop {
            // `biased`: a decision the user already made is applied before the
            // next queued frame is looked at, so the outcome does not depend on
            // which branch tokio happens to poll first.
            let step = tokio::select! {
                biased;
                accepted = async { consent.as_mut().expect("guarded by is_some").await }, if consent.is_some() => {
                    consent = None;
                    self.on_decision(accepted).await?
                }
                message = rx.recv() => {
                    let raw = match message {
                        None => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
                        Some(result) => result?,
                    };
                    last_received = Instant::now();
                    let plain = self.channel.open(&raw)?;
                    self.on_frame(&plain).await?
                }
                _ = keep_alive.tick() => {
                    if self.last_sent.elapsed() >= KEEP_ALIVE_INTERVAL {
                        self.send_offline(frames::keep_alive(false)).await?;
                    }
                    Step::Continue
                }
                _ = tokio::time::sleep_until(last_received + IDLE_TIMEOUT) => {
                    return Err(SessionError::Timeout("menunggu data"));
                }
            };
            match step {
                Step::Continue => {}
                Step::AskUser(request) => {
                    let ask = self.shared.handler.on_request(request);
                    consent = Some(Box::pin(async move {
                        timeout(CONSENT_TIMEOUT, ask).await.unwrap_or(false)
                    }));
                }
                Step::Done(outcome) => return Ok(outcome),
            }
        }
    }

    async fn send_offline(&mut self, frame: Vec<u8>) -> Result<(), SessionError> {
        let sealed = self.channel.seal(&frame)?;
        write_frame(&mut self.wr, &sealed).await?;
        self.last_sent = Instant::now();
        Ok(())
    }

    async fn send_sharing(&mut self, frame: Vec<u8>) -> Result<(), SessionError> {
        for part in frames::bytes_payload(frames::random_payload_id(), &frame) {
            self.send_offline(part).await?;
        }
        Ok(())
    }

    async fn on_decision(&mut self, accepted: bool) -> Result<Step, SessionError> {
        if !accepted {
            self.send_sharing(frames::sharing_response(ShareStatus::Reject))
                .await?;
            self.send_offline(frames::disconnection()).await?;
            return Ok(Step::Done(Outcome::Declined));
        }
        self.send_sharing(frames::sharing_response(ShareStatus::Accept))
            .await?;
        self.phase = Phase::Receiving;
        self.finish_if_done().await
    }

    async fn finish_if_done(&mut self) -> Result<Step, SessionError> {
        if self.phase != Phase::Receiving || self.remaining > 0 {
            return Ok(Step::Continue);
        }
        self.send_offline(frames::disconnection()).await?;
        Ok(Step::Done(Outcome::Completed))
    }

    async fn on_frame(&mut self, plain: &[u8]) -> Result<Step, SessionError> {
        let frame =
            conn::OfflineFrame::decode(plain).map_err(|_| SessionError::Decode("OfflineFrame"))?;
        let v1 = frame.v1.ok_or(SessionError::Decode("V1Frame"))?;
        match v1.r#type() {
            FrameType::PayloadTransfer => {
                let payload = v1
                    .payload_transfer
                    .ok_or(SessionError::Decode("PayloadTransferFrame"))?;
                self.on_payload(payload).await
            }
            FrameType::KeepAlive => {
                let is_ack = v1.keep_alive.and_then(|k| k.ack).unwrap_or(false);
                if !is_ack {
                    self.send_offline(frames::keep_alive(true)).await?;
                }
                Ok(Step::Continue)
            }
            FrameType::Disconnection => {
                if self.phase == Phase::Receiving && self.remaining == 0 {
                    Ok(Step::Done(Outcome::Completed))
                } else {
                    Err(SessionError::PeerCancelled)
                }
            }
            FrameType::BandwidthUpgradeNegotiation => {
                debug!(peer = %self.peer, "bandwidth upgrade diabaikan (hanya Wi-Fi LAN)");
                Ok(Step::Continue)
            }
            other => Err(protocol(format!(
                "frame {other:?} tidak diharapkan setelah handshake"
            ))),
        }
    }

    async fn on_payload(
        &mut self,
        payload: conn::PayloadTransferFrame,
    ) -> Result<Step, SessionError> {
        match payload.packet_type() {
            PacketType::Data => {}
            PacketType::Control => {
                let event = payload.control_message.map(|c| c.event());
                if matches!(
                    event,
                    Some(EventType::PayloadCanceled | EventType::PayloadError)
                ) {
                    return Err(SessionError::PeerCancelled);
                }
                return Ok(Step::Continue);
            }
            PacketType::UnknownPacketType => return Err(protocol("packet type tidak dikenal")),
        }
        let header = payload
            .payload_header
            .ok_or(SessionError::Decode("PayloadHeader"))?;
        let chunk = payload
            .payload_chunk
            .ok_or(SessionError::Decode("PayloadChunk"))?;
        let id = header.id();
        let last = chunk.flags() & LAST_CHUNK_FLAG != 0;
        let offset = u64::try_from(chunk.offset()).map_err(|_| protocol("offset negatif"))?;
        let total = u64::try_from(header.total_size()).map_err(|_| protocol("ukuran negatif"))?;
        let body = chunk.body.unwrap_or_default();
        match header.r#type() {
            PayloadType::Bytes => self.on_bytes(id, total, offset, body, last).await,
            PayloadType::File => self.on_file_chunk(id, total, offset, body, last).await,
            other => Err(protocol(format!("payload {other:?} tidak didukung"))),
        }
    }

    async fn on_bytes(
        &mut self,
        id: i64,
        total: u64,
        offset: u64,
        body: Vec<u8>,
        last: bool,
    ) -> Result<Step, SessionError> {
        if total > MAX_BYTES_PAYLOAD {
            return Err(protocol("payload BYTES terlalu besar"));
        }
        if !self.byte_payloads.contains_key(&id)
            && self.byte_payloads.len() >= MAX_OPEN_BYTE_PAYLOADS
        {
            return Err(protocol("terlalu banyak payload BYTES terbuka"));
        }
        let buffer = self.byte_payloads.entry(id).or_default();
        if offset != buffer.len() as u64 {
            return Err(protocol("chunk BYTES tidak berurutan"));
        }
        if buffer.len() as u64 + body.len() as u64 > total {
            return Err(protocol("chunk BYTES melebihi ukuran"));
        }
        buffer.extend_from_slice(&body);
        if !last {
            return Ok(Step::Continue);
        }
        let data = self.byte_payloads.remove(&id).unwrap_or_default();

        if self.ignored_payloads.remove(&id) {
            return Ok(Step::Continue);
        }
        if let Some(kind) = self.texts.get(&id).copied() {
            if self.phase != Phase::Receiving {
                return Err(protocol("teks dikirim sebelum disetujui"));
            }
            self.texts.remove(&id);
            self.remaining -= 1;
            self.shared.handler.on_event(ReceiverEvent::TextReceived {
                peer: self.peer,
                kind,
                text: String::from_utf8_lossy(&data).into_owned(),
            });
            return self.finish_if_done().await;
        }
        self.on_sharing_frame(&data).await
    }

    async fn on_file_chunk(
        &mut self,
        id: i64,
        total: u64,
        offset: u64,
        body: Vec<u8>,
        last: bool,
    ) -> Result<Step, SessionError> {
        if self.phase != Phase::Receiving {
            return Err(protocol("file dikirim sebelum disetujui"));
        }
        let slot = self
            .files
            .get_mut(&id)
            .ok_or_else(|| protocol("payload file tidak dikenal"))?;
        if slot.done {
            return Err(protocol("data untuk file yang sudah selesai"));
        }
        if total != slot.size {
            return Err(protocol("ukuran file berbeda dari Introduction"));
        }
        // Disk work runs on the blocking pool, so a slow disk cannot stall
        // other sessions on this runtime thread. On an error the writer is
        // dropped there, which deletes the temporary file.
        let existing = slot.writer.take();
        let dir = self.shared.config.download_dir.clone();
        let (name, size) = (slot.name.clone(), slot.size);
        let (writer, written) = blocking(move || -> Result<(IncomingFile, u64), SinkError> {
            let mut writer = match existing {
                Some(writer) => writer,
                None => IncomingFile::create(&dir, &name, size)?,
            };
            writer.write_chunk(offset, &body)?;
            let written = writer.written();
            Ok((writer, written))
        })
        .await??;

        if written - slot.last_reported >= PROGRESS_STEP || last {
            slot.last_reported = written;
            self.shared.handler.on_event(ReceiverEvent::FileProgress {
                peer: self.peer,
                name: slot.name.clone(),
                received: written,
                total: slot.size,
            });
        }
        if !last {
            slot.writer = Some(writer);
            return Ok(Step::Continue);
        }

        let finished = blocking(move || writer.finish()).await??;
        slot.done = true;
        self.remaining -= 1;
        let dangerous = finished
            .path
            .file_name()
            .is_some_and(|n| is_potentially_dangerous(&n.to_string_lossy()));
        self.shared.handler.on_event(ReceiverEvent::FileSaved {
            peer: self.peer,
            path: finished.path,
            dangerous,
            motw_error: finished.motw_error.map(|e| e.to_string()),
        });
        self.finish_if_done().await
    }

    async fn on_sharing_frame(&mut self, data: &[u8]) -> Result<Step, SessionError> {
        let frame =
            sharing::Frame::decode(data).map_err(|_| SessionError::Decode("sharing Frame"))?;
        let v1 = frame.v1.ok_or(SessionError::Decode("sharing V1Frame"))?;
        match v1.r#type() {
            ShareType::PairedKeyEncryption => {
                if !self.got_key_encryption {
                    self.got_key_encryption = true;
                    self.send_sharing(frames::paired_key_result_unable())
                        .await?;
                }
                Ok(Step::Continue)
            }
            ShareType::PairedKeyResult => Ok(Step::Continue),
            ShareType::Introduction => {
                if self.phase != Phase::Pairing || !self.got_key_encryption {
                    return Err(protocol("Introduction di luar urutan"));
                }
                let intro = v1
                    .introduction
                    .ok_or(SessionError::Decode("IntroductionFrame"))?;
                self.on_introduction(intro).await
            }
            ShareType::Cancel => Err(SessionError::PeerCancelled),
            other => {
                debug!(peer = %self.peer, ?other, "frame sharing diabaikan");
                Ok(Step::Continue)
            }
        }
    }

    async fn on_introduction(
        &mut self,
        intro: sharing::IntroductionFrame,
    ) -> Result<Step, SessionError> {
        let item_count = intro.file_metadata.len()
            + intro.text_metadata.len()
            + intro.wifi_credentials_metadata.len();
        if item_count > MAX_ITEMS {
            return Err(protocol(format!("terlalu banyak item ({item_count})")));
        }

        let mut seen = HashSet::new();
        let mut files = Vec::with_capacity(intro.file_metadata.len());
        for meta in &intro.file_metadata {
            let id = meta.payload_id();
            let size = u64::try_from(meta.size())
                .ok()
                .filter(|s| *s <= MAX_FILE_SIZE)
                .ok_or_else(|| protocol("ukuran file tidak valid"))?;
            if !seen.insert(id) {
                return Err(protocol("payload ID ganda"));
            }
            let name = sanitize_file_name(meta.name());
            files.push(OfferedFile {
                dangerous: is_potentially_dangerous(&name),
                name: name.clone(),
                size,
                mime_type: meta
                    .mime_type()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(100)
                    .collect(),
            });
            self.files.insert(
                id,
                FileSlot {
                    name,
                    size,
                    writer: None,
                    done: false,
                    last_reported: 0,
                },
            );
        }

        let mut texts = Vec::with_capacity(intro.text_metadata.len());
        for meta in &intro.text_metadata {
            let id = meta.payload_id();
            if !seen.insert(id) {
                return Err(protocol("payload ID ganda"));
            }
            let kind = TextKind::from(meta.r#type());
            texts.push(OfferedText {
                preview: meta
                    .text_title()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(200)
                    .collect(),
                kind,
                size: u64::try_from(meta.size()).unwrap_or(0),
            });
            self.texts.insert(id, kind);
        }

        for meta in &intro.wifi_credentials_metadata {
            if !seen.insert(meta.payload_id()) {
                return Err(protocol("payload ID ganda"));
            }
            self.ignored_payloads.insert(meta.payload_id());
        }

        if files.is_empty() && texts.is_empty() {
            self.send_sharing(frames::sharing_response(
                ShareStatus::UnsupportedAttachmentType,
            ))
            .await?;
            self.send_offline(frames::disconnection()).await?;
            return Ok(Step::Done(Outcome::Declined));
        }

        // Refuse what cannot fit before bothering the user with it.
        let needed = files.iter().fold(0u64, |sum, f| sum.saturating_add(f.size));
        let dir = self.shared.config.download_dir.clone();
        let keep_free = self.shared.config.keep_free;
        let space = blocking(move || qd_security::ensure_space(&dir, needed, keep_free)).await?;
        if let Err(SinkError::NoSpace { needed, available }) = space {
            self.send_sharing(frames::sharing_response(ShareStatus::NotEnoughSpace))
                .await?;
            self.send_offline(frames::disconnection()).await?;
            return Ok(Step::Done(Outcome::NoSpace { needed, available }));
        }

        self.remaining = files.len() + texts.len();
        self.phase = Phase::AwaitingConsent;
        Ok(Step::AskUser(TransferRequest {
            peer: self.peer,
            remote_name: self.remote_name.clone(),
            pin: self.pin.clone(),
            files,
            texts,
            ignored_wifi_credentials: intro.wifi_credentials_metadata.len(),
        }))
    }
}
