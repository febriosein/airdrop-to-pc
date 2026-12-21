//! Fuzzing a whole receiving session.
//!
//! The fuzzer plays the sending phone over an in-memory pipe. With
//! [`Script::Secure`] it completes a real UKEY2 handshake and then sends
//! arbitrary *encrypted* frames, which is where the CISPA paper (2026) found
//! pre-auth and wrapper-bypass bugs in other Quick Share implementations.
//! With [`Script::PreAuth`] it sends arbitrary frames instead of a handshake.
//!
//! Invariants checked after every run: no panic, no hang (time is virtual and
//! auto-advances), no `.qdpart` left behind, and every saved name is safe.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use arbitrary::{Arbitrary, Unstructured};
use prost::Message;
use qd_quickshare::frames::{self, MAX_PRE_AUTH_FRAME_LEN, ReportedOs, read_frame, write_frame};
use qd_quickshare::proto::connections::{
    self as conn, offline_frame, payload_transfer_frame as ptf, v1_frame::FrameType,
};
use qd_quickshare::proto::sharing;
use qd_quickshare::receiver::serve_connection;
use qd_quickshare::secure::{Role, SecureChannel};
use qd_quickshare::ukey2::ClientHandshake;
use qd_quickshare::{
    ConsentFuture, DeviceType, LocalEndpoint, ReceiverConfig, ReceiverEvent, ReceiverHandler,
    TransferRequest,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

#[derive(Arbitrary, Debug, Clone)]
pub struct FuzzSession {
    /// What the "user" answers when asked to accept.
    pub accept: bool,
    /// After the script, keep the connection open and silent instead of
    /// closing it. The receiver must still end the session (idle timeout).
    pub hold_open: bool,
    pub sender_name: String,
    pub script: Script,
}

#[derive(Arbitrary, Debug, Clone)]
pub enum Script {
    /// Raw frames before (instead of) a handshake.
    PreAuth(Vec<Vec<u8>>),
    /// A real handshake, then these frames.
    Secure(Vec<FuzzFrame>),
}

#[derive(Arbitrary, Debug, Clone)]
pub enum FuzzFrame {
    /// Arbitrary plaintext, encrypted correctly.
    Raw(Vec<u8>),
    /// Arbitrary bytes written without encryption.
    Unsealed(Vec<u8>),
    KeepAlive(bool),
    Disconnection,
    Payload {
        file: bool,
        id: u8,
        total: i64,
        offset: i64,
        last: bool,
        body: Vec<u8>,
    },
    Control {
        id: u8,
        event: i32,
    },
    /// A sharing frame delivered as a complete BYTES payload.
    Sharing {
        id: u8,
        frame: FuzzSharing,
    },
}

#[derive(Arbitrary, Debug, Clone)]
pub enum FuzzSharing {
    PairedKeyEncryption,
    PairedKeyResult,
    Introduction {
        /// (name, size, payload id)
        files: Vec<(String, i64, u8)>,
        /// (title, kind, size, payload id)
        texts: Vec<(String, i32, i64, u8)>,
        /// payload ids
        wifi: Vec<u8>,
    },
    Cancel,
    Raw(Vec<u8>),
}

thread_local! {
    // Virtual time: timeouts fire as soon as both sides are idle, so a stuck
    // session ends immediately instead of waiting for real seconds.
    static RUNTIME: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("tokio runtime");
}

/// Fuzz entry point.
pub fn quickshare_session(data: &[u8]) {
    if let Ok(session) = FuzzSession::arbitrary_take_rest(Unstructured::new(data)) {
        run_session(session);
    }
}

/// Runs one session and checks the invariants. Returns the names of the
/// files left in the download folder.
/// Runs a future on the harness runtime (virtual time).
pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    RUNTIME.with(|rt| rt.block_on(future))
}

pub fn run_session(session: FuzzSession) -> Vec<String> {
    RUNTIME.with(|rt| rt.block_on(run(session)))
}

struct Handler {
    accept: bool,
}

impl ReceiverHandler for Handler {
    fn on_event(&self, _event: ReceiverEvent) {}

    fn on_request(&self, _request: TransferRequest) -> ConsentFuture {
        let accept = self.accept;
        Box::pin(async move { accept })
    }
}

async fn run(session: FuzzSession) -> Vec<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut config = ReceiverConfig::new("Fuzz PC", dir.path());
    config.advertise = false;
    let (client, server) = tokio::io::duplex(256 * 1024);
    let peer: SocketAddr = ([127, 0, 0, 1], 9).into();
    let handler = Arc::new(Handler {
        accept: session.accept,
    });

    let server = serve_connection(server, peer, config, handler);
    let client = drive(
        client,
        session.sender_name,
        session.script,
        session.hold_open,
    );
    let _ = tokio::join!(server, client);
    check_download_dir(dir.path())
}

fn check_download_dir(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).expect("read download dir") {
        let name = entry
            .expect("dir entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.ends_with(".qdpart"),
            "temporary file left behind: {name}"
        );
        crate::check_saved_name(&name);
        names.push(name);
    }
    names.sort();
    names
}

async fn drain(mut rd: ReadHalf<DuplexStream>) {
    let mut buf = vec![0u8; 64 * 1024];
    while let Ok(n) = rd.read(&mut buf).await {
        if n == 0 {
            break;
        }
    }
}

/// Ends the client's sending side. Dropping a `WriteHalf` alone does not close
/// a split stream, so shut it down explicitly, unless the script holds the
/// connection open on purpose.
async fn finish(
    mut wr: WriteHalf<DuplexStream>,
    hold_open: bool,
    drainer: tokio::task::JoinHandle<()>,
) {
    if !hold_open {
        let _ = wr.shutdown().await;
    }
    // Returns once the receiver closes its side.
    let _ = drainer.await;
    drop(wr);
}

async fn drive(stream: DuplexStream, sender_name: String, script: Script, hold_open: bool) {
    let (mut rd, mut wr) = tokio::io::split(stream);
    match script {
        Script::PreAuth(raw_frames) => {
            let drainer = tokio::spawn(drain(rd));
            for frame in raw_frames {
                if write_frame(&mut wr, &frame).await.is_err() {
                    break;
                }
            }
            finish(wr, hold_open, drainer).await;
        }
        Script::Secure(fuzz_frames) => {
            let mut channel = handshake(&mut rd, &mut wr, &sender_name).await;
            let drainer = tokio::spawn(drain(rd));
            'frames: for frame in fuzz_frames {
                for (seal, bytes) in to_wire(frame) {
                    let out = if seal {
                        match channel.seal(&bytes) {
                            Ok(sealed) => sealed,
                            Err(_) => break 'frames,
                        }
                    } else {
                        bytes
                    };
                    if write_frame(&mut wr, &out).await.is_err() {
                        break 'frames;
                    }
                }
            }
            finish(wr, hold_open, drainer).await;
        }
    }
}

/// A well-behaved client handshake. The receiver must always accept it.
async fn handshake(
    rd: &mut ReadHalf<DuplexStream>,
    wr: &mut WriteHalf<DuplexStream>,
    sender_name: &str,
) -> SecureChannel {
    let me = LocalEndpoint::new(sender_name, DeviceType::Phone);
    write_frame(
        wr,
        &frames::connection_request(me.id(), me.name(), me.endpoint_info()),
    )
    .await
    .expect("send ConnectionRequest");
    let (handshake, client_init) = ClientHandshake::start();
    write_frame(wr, &client_init)
        .await
        .expect("send ClientInit");
    let server_init = read_frame(rd, MAX_PRE_AUTH_FRAME_LEN)
        .await
        .expect("receiver must answer a valid ClientInit");
    let (client_finish, keys) = handshake
        .accept_server_init(&server_init)
        .expect("receiver's ServerInit must be valid");
    write_frame(wr, &client_finish)
        .await
        .expect("send ClientFinished");
    write_frame(wr, &frames::connection_response(true, ReportedOs::Linux))
        .await
        .expect("send ConnectionResponse");
    read_frame(rd, MAX_PRE_AUTH_FRAME_LEN)
        .await
        .expect("receiver must send ConnectionResponse");
    SecureChannel::new(&keys, Role::Client)
}

fn offline(v1: conn::V1Frame) -> Vec<u8> {
    conn::OfflineFrame {
        version: Some(offline_frame::Version::V1 as i32),
        v1: Some(v1),
    }
    .encode_to_vec()
}

/// (encrypt?, bytes) for each frame to write.
fn to_wire(frame: FuzzFrame) -> Vec<(bool, Vec<u8>)> {
    match frame {
        FuzzFrame::Raw(bytes) => vec![(true, bytes)],
        FuzzFrame::Unsealed(bytes) => vec![(false, bytes)],
        FuzzFrame::KeepAlive(ack) => vec![(true, frames::keep_alive(ack))],
        FuzzFrame::Disconnection => vec![(true, frames::disconnection())],
        FuzzFrame::Payload {
            file,
            id,
            total,
            offset,
            last,
            body,
        } => {
            let kind = if file {
                ptf::payload_header::PayloadType::File
            } else {
                ptf::payload_header::PayloadType::Bytes
            };
            vec![(
                true,
                offline(conn::V1Frame {
                    r#type: Some(FrameType::PayloadTransfer as i32),
                    payload_transfer: Some(conn::PayloadTransferFrame {
                        packet_type: Some(ptf::PacketType::Data as i32),
                        payload_header: Some(ptf::PayloadHeader {
                            id: Some(i64::from(id)),
                            r#type: Some(kind as i32),
                            total_size: Some(total),
                            ..Default::default()
                        }),
                        payload_chunk: Some(ptf::PayloadChunk {
                            flags: Some(i32::from(last)),
                            offset: Some(offset),
                            body: Some(body),
                        }),
                        control_message: None,
                    }),
                    ..Default::default()
                }),
            )]
        }
        FuzzFrame::Control { id, event } => vec![(
            true,
            offline(conn::V1Frame {
                r#type: Some(FrameType::PayloadTransfer as i32),
                payload_transfer: Some(conn::PayloadTransferFrame {
                    packet_type: Some(ptf::PacketType::Control as i32),
                    payload_header: Some(ptf::PayloadHeader {
                        id: Some(i64::from(id)),
                        ..Default::default()
                    }),
                    payload_chunk: None,
                    control_message: Some(ptf::ControlMessage {
                        event: Some(event),
                        offset: Some(0),
                    }),
                }),
                ..Default::default()
            }),
        )],
        FuzzFrame::Sharing { id, frame } => {
            let bytes = sharing_bytes(frame);
            frames::bytes_payload(i64::from(id), &bytes)
                .into_iter()
                .map(|part| (true, part))
                .collect()
        }
    }
}

fn sharing_bytes(frame: FuzzSharing) -> Vec<u8> {
    use sharing::v1_frame::FrameType as Share;
    match frame {
        FuzzSharing::PairedKeyEncryption => frames::paired_key_encryption(),
        FuzzSharing::PairedKeyResult => frames::paired_key_result_unable(),
        FuzzSharing::Cancel => frames::sharing_frame(sharing::V1Frame {
            r#type: Some(Share::Cancel as i32),
            ..Default::default()
        }),
        FuzzSharing::Raw(bytes) => bytes,
        FuzzSharing::Introduction { files, texts, wifi } => {
            frames::sharing_frame(sharing::V1Frame {
                r#type: Some(Share::Introduction as i32),
                introduction: Some(sharing::IntroductionFrame {
                    file_metadata: files
                        .into_iter()
                        .map(|(name, size, id)| sharing::FileMetadata {
                            name: Some(name),
                            size: Some(size),
                            payload_id: Some(i64::from(id)),
                            ..Default::default()
                        })
                        .collect(),
                    text_metadata: texts
                        .into_iter()
                        .map(|(title, kind, size, id)| sharing::TextMetadata {
                            text_title: Some(title),
                            r#type: Some(kind),
                            size: Some(size),
                            payload_id: Some(i64::from(id)),
                            id: None,
                        })
                        .collect(),
                    wifi_credentials_metadata: wifi
                        .into_iter()
                        .map(|id| sharing::WifiCredentialsMetadata {
                            payload_id: Some(i64::from(id)),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            })
        }
    }
}
