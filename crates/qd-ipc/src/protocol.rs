//! Messages of the control protocol (version 1).
//!
//! Client → daemon, one per line: `{"id": 7, "cmd": "status"}`.
//! Daemon → client: `{"id": 7, "ok": {...}}` or
//! `{"id": 7, "error": {"code": "not-found", "message": "..."}}`.
//! After `subscribe`, the daemon also sends `{"event": {...}}` lines.
//!
//! The first command on a connection must be `hello`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bumped on incompatible changes. Adding fields or commands does not bump it.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Command {
    /// Must come first. `secret` is the content of the daemon's secret file.
    Hello {
        protocol: u32,
        secret: String,
    },
    Status,
    /// Starts a pairing window and returns the QR addresses for it. The
    /// addresses hold a one-time code: whoever opens one first is paired.
    Pair,
    /// Ends the pairing window early.
    PairCancel,
    /// Paired devices.
    Devices,
    /// Un-pairs a device; its token stops working at once.
    DeviceRevoke {
        device: u64,
    },
    Activity {
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Transfers waiting for the user's decision.
    Pending,
    Accept {
        request: u64,
    },
    Reject {
        request: u64,
    },
    /// Offer files to paired phones (PC → iPhone).
    Push {
        paths: Vec<PathBuf>,
        #[serde(default)]
        ttl_seconds: Option<u64>,
    },
    Drops,
    DropRemove {
        drop: u64,
    },
    /// Quick Share visibility.
    Visibility {
        mode: VisibilityMode,
    },
    /// Turns the connection into an event stream.
    Subscribe,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Ok(Value),
    Error(ErrorBody),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// For people, in the user's language.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    BadRequest,
    Unauthorized,
    UnsupportedProtocol,
    NotFound,
    Unavailable,
    Failed,
}

/// An event line (`{"event": ...}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventLine {
    pub event: ActivityEntry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VisibilityMode {
    Off,
    /// Visible for ten minutes, then back to off.
    TenMinutes,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Channel {
    QuickShare,
    Iphone,
    Daemon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub protocol: u32,
    pub device_name: String,
    pub uptime_seconds: u64,
    pub download_dir: PathBuf,
    /// `None` when Quick Share is turned off in the configuration.
    pub quick_share: Option<QuickShareStatus>,
    pub iphone: IphoneStatus,
    pub pending_requests: usize,
    pub active_drops: usize,
    pub paired_devices: usize,
    /// Requests of phones waiting for news about drops right now: roughly,
    /// the QuickDrop pages that are open.
    #[serde(default)]
    pub open_pages: usize,
    /// Seconds left in an open pairing window.
    pub pairing_seconds_left: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickShareStatus {
    pub port: u16,
    pub visibility: VisibilityMode,
    /// Seconds until visibility ends (ten-minutes mode only).
    pub visible_seconds_left: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IphoneStatus {
    pub port: u16,
    /// `http://<name>.local:<port>`, when mDNS is on.
    pub local_url: Option<String>,
    pub ip_urls: Vec<String>,
    pub confirm_uploads: bool,
}

/// An open pairing window. The addresses hold a one-time code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairInfo {
    /// Page addresses with the code in the fragment, best first. For QR codes.
    pub page_urls: Vec<String>,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: u64,
    pub name: String,
    pub created_unix: u64,
    pub last_seen_unix: u64,
}

/// One thing that happened. Also the payload of event lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub seq: u64,
    pub unix_time: u64,
    pub channel: Channel,
    /// Stable identifier for programs, e.g. `file-saved`, `request`.
    pub kind: String,
    /// For people.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRequest {
    pub id: u64,
    pub channel: Channel,
    /// Device name or address.
    pub from: String,
    pub items: Vec<PendingItem>,
    /// Quick Share PIN, to compare with the phone's screen.
    pub pin: Option<String>,
    pub age_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingItem {
    pub name: String,
    pub size: Option<u64>,
    /// The file type can run code when opened.
    pub dangerous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropSummary {
    pub id: u64,
    pub items: Vec<DropItemSummary>,
    pub age_seconds: u64,
    pub expires_in_seconds: Option<u64>,
    pub fetched_items: usize,
    /// A phone said it saved the drop.
    #[serde(default)]
    pub confirmed: bool,
    /// Names of the paired devices that said so.
    #[serde(default)]
    pub received_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropItemSummary {
    pub name: String,
    pub size: u64,
    pub downloads: u32,
}

/// Parses one request line. `Err` carries a message for the error response.
pub fn parse_request(line: &[u8]) -> Result<Request, String> {
    serde_json::from_slice(line).map_err(|e| format!("permintaan tidak valid: {e}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn requests_use_flat_kebab_case_json() {
        let request = Request {
            id: 3,
            command: Command::DropRemove { drop: 9 },
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value, json!({"id": 3, "cmd": "drop-remove", "drop": 9}));
        assert_eq!(
            parse_request(value.to_string().as_bytes()).unwrap(),
            request
        );

        let parsed = parse_request(br#"{"id":1,"cmd":"visibility","mode":"ten-minutes"}"#).unwrap();
        assert_eq!(
            parsed.command,
            Command::Visibility {
                mode: VisibilityMode::TenMinutes
            }
        );
        // Optional fields may be left out; unknown fields are ignored.
        let parsed =
            parse_request(br#"{"id":2,"cmd":"push","paths":["C:\\a.txt"],"x":1}"#).unwrap();
        assert_eq!(
            parsed.command,
            Command::Push {
                paths: vec![PathBuf::from("C:\\a.txt")],
                ttl_seconds: None
            }
        );
    }

    #[test]
    fn bad_requests_are_rejected_with_a_message() {
        for bad in [
            &b""[..],
            b"bukan json",
            b"{}",
            br#"{"id":1}"#,
            br#"{"id":1,"cmd":"tidak-ada"}"#,
            br#"{"id":"satu","cmd":"status"}"#,
            br#"{"id":1,"cmd":"accept"}"#,
            br#"[1,2,3]"#,
        ] {
            assert!(
                parse_request(bad).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn responses_are_ok_or_error() {
        let ok = Response {
            id: 5,
            outcome: Outcome::Ok(json!({"n": 1})),
        };
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({"id": 5, "ok": {"n": 1}})
        );

        let error = Response {
            id: 6,
            outcome: Outcome::Error(ErrorBody {
                code: ErrorCode::NotFound,
                message: "tidak ada".into(),
            }),
        };
        let text = serde_json::to_string(&error).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"id": 6, "error": {"code": "not-found", "message": "tidak ada"}})
        );
        let back: Response = serde_json::from_str(&text).unwrap();
        assert!(matches!(back.outcome, Outcome::Error(body) if body.code == ErrorCode::NotFound));
    }
}
