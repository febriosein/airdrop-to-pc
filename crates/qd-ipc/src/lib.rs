//! Control protocol between the QuickDrop daemon and its clients (the `qd`
//! command now, the tray application later).
//!
//! One JSON object per line over a per-user named pipe. The protocol itself
//! ([`protocol`], [`Client`]) works over any byte stream, so it is tested and
//! fuzzed without a pipe.

mod client;
mod framing;
pub mod paths;
#[cfg(windows)]
pub mod pipe;
pub mod protocol;

pub use client::{Client, ClientError};
pub use framing::{LineError, MAX_LINE, read_line, write_line};
pub use protocol::*;
