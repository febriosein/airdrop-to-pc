use std::fmt;
use std::io;

use qd_security::SinkError;

use crate::secure::SecureError;
use crate::ukey2::HandshakeError;

/// Why a Quick Share connection ended early.
#[derive(Debug)]
pub enum SessionError {
    Io(io::Error),
    /// The peer stayed silent for too long.
    Timeout(&'static str),
    Handshake(HandshakeError),
    Secure(SecureError),
    Decode(&'static str),
    /// The peer broke the protocol (wrong frame for the current state).
    Protocol(String),
    Sink(SinkError),
    /// The peer declined the connection or cancelled the transfer.
    PeerCancelled,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "koneksi: {e}"),
            Self::Timeout(stage) => write!(f, "tidak ada respons saat {stage}"),
            Self::Handshake(e) => write!(f, "handshake UKEY2: {e}"),
            Self::Secure(e) => write!(f, "kanal terenkripsi: {e}"),
            Self::Decode(what) => write!(f, "gagal membaca {what}"),
            Self::Protocol(msg) => write!(f, "pelanggaran protokol: {msg}"),
            Self::Sink(e) => write!(f, "menyimpan file: {e}"),
            Self::PeerCancelled => f.write_str("dibatalkan oleh perangkat lain"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<io::Error> for SessionError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<HandshakeError> for SessionError {
    fn from(e: HandshakeError) -> Self {
        Self::Handshake(e)
    }
}

impl From<SecureError> for SessionError {
    fn from(e: SecureError) -> Self {
        Self::Secure(e)
    }
}

impl From<SinkError> for SessionError {
    fn from(e: SinkError) -> Self {
        Self::Sink(e)
    }
}

pub(crate) fn protocol(msg: impl Into<String>) -> SessionError {
    SessionError::Protocol(msg.into())
}
