//! Minimal Quick Share sender (the Android side of the protocol).
//!
//! Spike quality: it sends in-memory files to a known address. It exists to
//! test the receiver end to end without a phone, and is the starting point for
//! "send from PC" in Fase 2.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use prost::Message;
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::timeout;

use crate::endpoint::{DeviceType, LocalEndpoint};
use crate::error::{SessionError, protocol};
use crate::frames::{
    self, FILE_CHUNK_LEN, LAST_CHUNK_FLAG, MAX_FRAME_LEN, MAX_PRE_AUTH_FRAME_LEN, ReportedOs,
    read_frame, write_frame,
};
use crate::proto::connections::{
    self as conn, connection_response_frame::ResponseStatus,
    payload_transfer_frame::payload_header::PayloadType, v1_frame::FrameType,
};
use crate::proto::sharing::{
    self, connection_response_frame::Status as ShareStatus, v1_frame::FrameType as ShareType,
};
use crate::secure::{Role, SecureChannel};
use crate::ukey2::ClientHandshake;

const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait for the receiver to accept.
const CONSENT_WAIT: Duration = Duration::from_secs(90);

/// A file to send, held in memory.
#[derive(Debug, Clone)]
pub struct OutgoingFile {
    pub name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

impl OutgoingFile {
    pub fn new(name: impl Into<String>, data: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            mime_type: "application/octet-stream".into(),
            data,
        }
    }
}

/// Result of a send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendReport {
    /// PIN computed on this side; must match the receiver's.
    pub pin: String,
    pub accepted: bool,
    /// The receiver refused because its disk is too full.
    pub not_enough_space: bool,
}

struct Link {
    rd: OwnedReadHalf,
    wr: OwnedWriteHalf,
    channel: SecureChannel,
    partial: HashMap<i64, Vec<u8>>,
}

impl Link {
    async fn send_offline(&mut self, frame: Vec<u8>) -> Result<(), SessionError> {
        let sealed = self.channel.seal(&frame)?;
        write_frame(&mut self.wr, &sealed).await?;
        Ok(())
    }

    async fn send_sharing(&mut self, frame: Vec<u8>) -> Result<(), SessionError> {
        for part in frames::bytes_payload(frames::random_payload_id(), &frame) {
            self.send_offline(part).await?;
        }
        Ok(())
    }

    /// Next frame that is not a keep-alive (keep-alives are answered here).
    async fn recv_offline(&mut self, wait: Duration) -> Result<conn::V1Frame, SessionError> {
        loop {
            let raw = timeout(wait, read_frame(&mut self.rd, MAX_FRAME_LEN))
                .await
                .map_err(|_| SessionError::Timeout("menunggu penerima"))??;
            let plain = self.channel.open(&raw)?;
            let frame = conn::OfflineFrame::decode(plain.as_slice())
                .map_err(|_| SessionError::Decode("OfflineFrame"))?;
            let v1 = frame.v1.ok_or(SessionError::Decode("V1Frame"))?;
            if v1.r#type() == FrameType::KeepAlive {
                if !v1.keep_alive.and_then(|k| k.ack).unwrap_or(false) {
                    self.send_offline(frames::keep_alive(true)).await?;
                }
                continue;
            }
            return Ok(v1);
        }
    }

    /// Next complete sharing frame.
    async fn recv_sharing(&mut self, wait: Duration) -> Result<sharing::V1Frame, SessionError> {
        loop {
            let v1 = self.recv_offline(wait).await?;
            match v1.r#type() {
                FrameType::PayloadTransfer => {}
                FrameType::Disconnection => return Err(SessionError::PeerCancelled),
                other => return Err(protocol(format!("frame {other:?} tidak diharapkan"))),
            }
            let payload = v1
                .payload_transfer
                .ok_or(SessionError::Decode("PayloadTransferFrame"))?;
            let (Some(header), Some(chunk)) = (payload.payload_header, payload.payload_chunk)
            else {
                continue;
            };
            if header.r#type() != PayloadType::Bytes {
                return Err(protocol("penerima mengirim payload non-BYTES"));
            }
            let buffer = self.partial.entry(header.id()).or_default();
            buffer.extend_from_slice(chunk.body());
            if chunk.flags() & LAST_CHUNK_FLAG == 0 {
                continue;
            }
            let data = self.partial.remove(&header.id()).unwrap_or_default();
            let frame = sharing::Frame::decode(data.as_slice())
                .map_err(|_| SessionError::Decode("sharing Frame"))?;
            return frame.v1.ok_or(SessionError::Decode("sharing V1Frame"));
        }
    }
}

/// Sends `files` and `texts` to the Quick Share receiver at `addr`.
pub async fn send_to(
    addr: SocketAddr,
    sender_name: &str,
    files: Vec<OutgoingFile>,
    texts: Vec<String>,
) -> Result<SendReport, SessionError> {
    let stream = TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;
    let (mut rd, mut wr) = stream.into_split();
    let me = LocalEndpoint::new(sender_name, DeviceType::Phone);

    write_frame(
        &mut wr,
        &frames::connection_request(me.id(), me.name(), me.endpoint_info()),
    )
    .await?;

    let (handshake, client_init) = ClientHandshake::start();
    write_frame(&mut wr, &client_init).await?;
    let server_init = timeout(STEP_TIMEOUT, read_frame(&mut rd, MAX_PRE_AUTH_FRAME_LEN))
        .await
        .map_err(|_| SessionError::Timeout("UKEY2 ServerInit"))??;
    let (client_finish, keys) = handshake.accept_server_init(&server_init)?;
    write_frame(&mut wr, &client_finish).await?;

    write_frame(
        &mut wr,
        &frames::connection_response(true, ReportedOs::Linux),
    )
    .await?;
    let raw = timeout(STEP_TIMEOUT, read_frame(&mut rd, MAX_PRE_AUTH_FRAME_LEN))
        .await
        .map_err(|_| SessionError::Timeout("ConnectionResponse"))??;
    let response = conn::OfflineFrame::decode(raw.as_slice())
        .ok()
        .and_then(|f| f.v1)
        .and_then(|v1| v1.connection_response)
        .ok_or(SessionError::Decode("ConnectionResponse"))?;
    if response.response() != ResponseStatus::Accept {
        return Err(SessionError::PeerCancelled);
    }

    let pin = keys.pin();
    let mut link = Link {
        rd,
        wr,
        channel: SecureChannel::new(&keys, Role::Client),
        partial: HashMap::new(),
    };

    link.send_sharing(frames::paired_key_encryption()).await?;
    let (mut got_encryption, mut got_result) = (false, false);
    while !(got_encryption && got_result) {
        let frame = link.recv_sharing(STEP_TIMEOUT).await?;
        match frame.r#type() {
            ShareType::PairedKeyEncryption if !got_encryption => {
                got_encryption = true;
                link.send_sharing(frames::paired_key_result_unable())
                    .await?;
            }
            ShareType::PairedKeyResult => got_result = true,
            _ => {}
        }
    }

    let file_ids: Vec<i64> = files.iter().map(|_| frames::random_payload_id()).collect();
    let text_ids: Vec<i64> = texts.iter().map(|_| frames::random_payload_id()).collect();
    let introduction = sharing::IntroductionFrame {
        file_metadata: files
            .iter()
            .zip(&file_ids)
            .map(|(file, id)| sharing::FileMetadata {
                name: Some(file.name.clone()),
                payload_id: Some(*id),
                size: Some(file.data.len() as i64),
                mime_type: Some(file.mime_type.clone()),
                id: Some(frames::random_payload_id()),
                ..Default::default()
            })
            .collect(),
        text_metadata: texts
            .iter()
            .zip(&text_ids)
            .map(|(text, id)| sharing::TextMetadata {
                text_title: Some(text.chars().take(50).collect()),
                r#type: Some(
                    if text.starts_with("http://") || text.starts_with("https://") {
                        sharing::text_metadata::Type::Url as i32
                    } else {
                        sharing::text_metadata::Type::Text as i32
                    },
                ),
                payload_id: Some(*id),
                size: Some(text.len() as i64),
                id: Some(frames::random_payload_id()),
            })
            .collect(),
        ..Default::default()
    };
    link.send_sharing(frames::sharing_frame(sharing::V1Frame {
        r#type: Some(ShareType::Introduction as i32),
        introduction: Some(introduction),
        ..Default::default()
    }))
    .await?;

    let status = loop {
        let frame = match link.recv_sharing(CONSENT_WAIT).await {
            Ok(frame) => frame,
            Err(SessionError::PeerCancelled) => break ShareStatus::Reject,
            Err(e) => return Err(e),
        };
        if frame.r#type() == ShareType::Response {
            break frame
                .connection_response
                .map(|r| r.status())
                .unwrap_or(ShareStatus::Unknown);
        }
    };
    if status != ShareStatus::Accept {
        return Ok(SendReport {
            pin,
            accepted: false,
            not_enough_space: status == ShareStatus::NotEnoughSpace,
        });
    }

    for (text, id) in texts.iter().zip(&text_ids) {
        for part in frames::bytes_payload(*id, text.as_bytes()) {
            link.send_offline(part).await?;
        }
    }
    for (file, id) in files.iter().zip(&file_ids) {
        let total = file.data.len() as u64;
        let mut offset = 0u64;
        for chunk in file.data.chunks(FILE_CHUNK_LEN) {
            link.send_offline(frames::file_chunk(
                *id, &file.name, total, offset, chunk, false,
            ))
            .await?;
            offset += chunk.len() as u64;
        }
        link.send_offline(frames::file_chunk(*id, &file.name, total, total, &[], true))
            .await?;
    }

    // The receiver says goodbye once everything arrived.
    loop {
        match link.recv_offline(STEP_TIMEOUT).await {
            Ok(frame) if frame.r#type() == FrameType::Disconnection => break,
            Ok(_) => continue,
            Err(SessionError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
    }
    Ok(SendReport {
        pin,
        accepted: true,
        not_enough_space: false,
    })
}
