//! Quick Share (formerly Nearby Share) for QuickDrop.
//!
//! Protocol references: NearDrop's PROTOCOL.md (grishka/NearDrop) and the
//! Apache-2.0 protos in google/nearby. No code from GPL implementations is used.
//!
//! Status: Fase 0 spike S0.1 — Wi-Fi LAN receive, plus a minimal sender used
//! for end-to-end tests.

pub mod endpoint;
mod error;
pub mod frames;
pub mod mdns;
pub mod proto;
pub mod receiver;
pub mod secure;
pub mod sender;
pub mod ukey2;

pub use endpoint::{DeviceType, LocalEndpoint, SERVICE_TYPE};
pub use error::SessionError;
pub use frames::ReportedOs;
pub use receiver::{
    ConsentFuture, OfferedFile, OfferedText, Receiver, ReceiverConfig, ReceiverControl,
    ReceiverEvent, ReceiverHandler, TextKind, TransferRequest,
};
pub use sender::{OutgoingFile, SendReport, send_to};
