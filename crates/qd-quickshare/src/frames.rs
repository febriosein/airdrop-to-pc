//! Length-prefixed framing on the TCP stream, plus builders for the
//! OfflineFrames and sharing frames QuickDrop sends.

use std::io;

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::proto::connections::{
    self as conn,
    connection_response_frame::ResponseStatus,
    offline_frame,
    payload_transfer_frame::{self as ptf, payload_header::PayloadType},
    v1_frame::FrameType,
};
use crate::proto::sharing;

/// Largest frame accepted once the channel is encrypted.
pub const MAX_FRAME_LEN: usize = 8 * 1024 * 1024;
/// Largest frame accepted before the handshake finishes. Handshake messages are
/// small; a tight limit keeps unauthenticated peers from making us allocate.
pub const MAX_PRE_AUTH_FRAME_LEN: usize = 64 * 1024;
/// Size of file chunks we send.
pub const FILE_CHUNK_LEN: usize = 512 * 1024;
/// `PayloadChunk.flags` bit marking the final chunk.
pub const LAST_CHUNK_FLAG: i32 = 1;

/// Reads one frame: a 4-byte big-endian length followed by that many bytes.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_len: usize,
) -> io::Result<Vec<u8>> {
    let len = reader.read_u32().await? as usize;
    if len == 0 || len > max_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} outside 1..={max_len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

/// Writes one length-prefixed frame and flushes it.
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, data: &[u8]) -> io::Result<()> {
    let len = u32::try_from(data.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    writer.write_u32(len).await?;
    writer.write_all(data).await?;
    writer.flush().await
}

fn offline(v1: conn::V1Frame) -> Vec<u8> {
    conn::OfflineFrame {
        version: Some(offline_frame::Version::V1 as i32),
        v1: Some(v1),
    }
    .encode_to_vec()
}

/// OS type we report in ConnectionResponse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportedOs {
    Windows,
    Linux,
    Apple,
}

impl ReportedOs {
    fn to_proto(self) -> conn::os_info::OsType {
        match self {
            Self::Windows => conn::os_info::OsType::Windows,
            Self::Linux => conn::os_info::OsType::Linux,
            Self::Apple => conn::os_info::OsType::Apple,
        }
    }
}

pub fn connection_request(endpoint_id: &str, endpoint_name: &str, endpoint_info: &[u8]) -> Vec<u8> {
    offline(conn::V1Frame {
        r#type: Some(FrameType::ConnectionRequest as i32),
        connection_request: Some(conn::ConnectionRequestFrame {
            endpoint_id: Some(endpoint_id.to_string()),
            endpoint_name: Some(endpoint_name.to_string()),
            endpoint_info: Some(endpoint_info.to_vec()),
            nonce: Some(rand::random()),
            mediums: vec![conn::connection_request_frame::Medium::WifiLan as i32],
            keep_alive_interval_millis: Some(5_000),
            keep_alive_timeout_millis: Some(30_000),
            ..Default::default()
        }),
        ..Default::default()
    })
}

pub fn connection_response(accept: bool, os: ReportedOs) -> Vec<u8> {
    let response = if accept {
        ResponseStatus::Accept
    } else {
        ResponseStatus::Reject
    };
    offline(conn::V1Frame {
        r#type: Some(FrameType::ConnectionResponse as i32),
        connection_response: Some(conn::ConnectionResponseFrame {
            status: Some(if accept { 0 } else { 1 }),
            response: Some(response as i32),
            os_info: Some(conn::OsInfo {
                r#type: Some(os.to_proto() as i32),
            }),
            ..Default::default()
        }),
        ..Default::default()
    })
}

pub fn keep_alive(ack: bool) -> Vec<u8> {
    offline(conn::V1Frame {
        r#type: Some(FrameType::KeepAlive as i32),
        keep_alive: Some(conn::KeepAliveFrame { ack: Some(ack) }),
        ..Default::default()
    })
}

pub fn disconnection() -> Vec<u8> {
    offline(conn::V1Frame {
        r#type: Some(FrameType::Disconnection as i32),
        disconnection: Some(conn::DisconnectionFrame::default()),
        ..Default::default()
    })
}

fn payload_frame(header: ptf::PayloadHeader, chunk: ptf::PayloadChunk) -> Vec<u8> {
    offline(conn::V1Frame {
        r#type: Some(FrameType::PayloadTransfer as i32),
        payload_transfer: Some(conn::PayloadTransferFrame {
            packet_type: Some(ptf::PacketType::Data as i32),
            payload_header: Some(header),
            payload_chunk: Some(chunk),
            control_message: None,
        }),
        ..Default::default()
    })
}

/// A BYTES payload as two OfflineFrames: the data, then an empty last chunk.
pub fn bytes_payload(payload_id: i64, data: &[u8]) -> [Vec<u8>; 2] {
    let header = ptf::PayloadHeader {
        id: Some(payload_id),
        r#type: Some(PayloadType::Bytes as i32),
        total_size: Some(data.len() as i64),
        is_sensitive: Some(false),
        ..Default::default()
    };
    [
        payload_frame(
            header.clone(),
            ptf::PayloadChunk {
                flags: Some(0),
                offset: Some(0),
                body: Some(data.to_vec()),
            },
        ),
        payload_frame(
            header,
            ptf::PayloadChunk {
                flags: Some(LAST_CHUNK_FLAG),
                offset: Some(data.len() as i64),
                body: Some(Vec::new()),
            },
        ),
    ]
}

/// One chunk of a FILE payload.
pub fn file_chunk(
    payload_id: i64,
    file_name: &str,
    total: u64,
    offset: u64,
    body: &[u8],
    last: bool,
) -> Vec<u8> {
    payload_frame(
        ptf::PayloadHeader {
            id: Some(payload_id),
            r#type: Some(PayloadType::File as i32),
            total_size: Some(total as i64),
            is_sensitive: Some(false),
            file_name: Some(file_name.to_string()),
            ..Default::default()
        },
        ptf::PayloadChunk {
            flags: Some(if last { LAST_CHUNK_FLAG } else { 0 }),
            offset: Some(offset as i64),
            body: Some(body.to_vec()),
        },
    )
}

/// Serializes a sharing frame (to be sent as a BYTES payload).
pub fn sharing_frame(v1: sharing::V1Frame) -> Vec<u8> {
    sharing::Frame {
        version: Some(sharing::frame::Version::V1 as i32),
        v1: Some(v1),
    }
    .encode_to_vec()
}

pub fn paired_key_encryption() -> Vec<u8> {
    let mut secret_id_hash = vec![0u8; 6];
    let mut signed_data = vec![0u8; 72];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut secret_id_hash);
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut signed_data);
    sharing_frame(sharing::V1Frame {
        r#type: Some(sharing::v1_frame::FrameType::PairedKeyEncryption as i32),
        paired_key_encryption: Some(sharing::PairedKeyEncryptionFrame {
            secret_id_hash: Some(secret_id_hash),
            signed_data: Some(signed_data),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// We never hold the peer's paired-key certificates, so the result is UNABLE
/// (the same as an unknown contact in "Everyone" mode).
pub fn paired_key_result_unable() -> Vec<u8> {
    sharing_frame(sharing::V1Frame {
        r#type: Some(sharing::v1_frame::FrameType::PairedKeyResult as i32),
        paired_key_result: Some(sharing::PairedKeyResultFrame {
            status: Some(sharing::paired_key_result_frame::Status::Unable as i32),
        }),
        ..Default::default()
    })
}

pub fn sharing_response(status: sharing::connection_response_frame::Status) -> Vec<u8> {
    sharing_frame(sharing::V1Frame {
        r#type: Some(sharing::v1_frame::FrameType::Response as i32),
        connection_response: Some(sharing::ConnectionResponseFrame {
            status: Some(status as i32),
        }),
        ..Default::default()
    })
}

/// A random positive payload ID.
pub fn random_payload_id() -> i64 {
    rand::random::<i64>().checked_abs().unwrap_or(1).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_round_trip_and_limits() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, b"hello").await.unwrap();
        assert_eq!(read_frame(&mut b, 16).await.unwrap(), b"hello");

        write_frame(&mut a, &[0u8; 32]).await.unwrap();
        let err = read_frame(&mut b, 16).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn bytes_payload_has_last_chunk() {
        let [data, last] = bytes_payload(42, b"abc");
        let data = conn::OfflineFrame::decode(data.as_slice()).unwrap();
        let last = conn::OfflineFrame::decode(last.as_slice()).unwrap();
        let d = data.v1.unwrap().payload_transfer.unwrap();
        let l = last.v1.unwrap().payload_transfer.unwrap();
        assert_eq!(d.payload_chunk.unwrap().body(), b"abc");
        let lc = l.payload_chunk.unwrap();
        assert_eq!(lc.flags(), LAST_CHUNK_FLAG);
        assert_eq!(lc.offset(), 3);
    }
}
