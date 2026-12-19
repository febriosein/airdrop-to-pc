//! Endpoint identity: the 4-character endpoint ID, the "endpoint info" blob
//! with device type and name, and how both appear in mDNS.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;

/// mDNS service type: `_` + hex of the first 6 bytes of SHA-256("NearbySharing").
pub const SERVICE_TYPE: &str = "_FC9F5ED42C8A._tcp.local.";

/// First 3 bytes of SHA-256("NearbySharing"), part of the mDNS instance name.
const SERVICE_ID_HASH: [u8; 3] = [0xFC, 0x9F, 0x5E];
/// Prefix byte of the mDNS instance name (PCP marker used by Nearby).
const PCP_BYTE: u8 = 0x23;
/// Longest device name we put in our own endpoint info, in bytes. Keeps the
/// base64 TXT value well under the 255-byte TXT string limit.
const MAX_OWN_NAME_BYTES: usize = 64;
const ENDPOINT_ID_CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Device type carried in bits 1-3 of the first endpoint-info byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceType {
    Unknown = 0,
    Phone = 1,
    Tablet = 2,
    Laptop = 3,
}

impl DeviceType {
    fn from_bits(bits: u8) -> Self {
        match bits {
            1 => Self::Phone,
            2 => Self::Tablet,
            3 => Self::Laptop,
            _ => Self::Unknown,
        }
    }
}

/// Our own identity for one run of the receiver or sender.
#[derive(Debug, Clone)]
pub struct LocalEndpoint {
    id: [u8; 4],
    name: String,
    device_type: DeviceType,
    info: Vec<u8>,
}

impl LocalEndpoint {
    /// Creates an endpoint with a fresh random ID (rotated every run, so the
    /// device cannot be tracked by its ID).
    pub fn new(name: &str, device_type: DeviceType) -> Self {
        let mut rng = rand::thread_rng();
        let id: [u8; 4] =
            std::array::from_fn(|_| ENDPOINT_ID_CHARS[rng.gen_range(0..ENDPOINT_ID_CHARS.len())]);
        let name = truncate_utf8(name.trim(), MAX_OWN_NAME_BYTES).to_string();

        let mut info = Vec::with_capacity(18 + name.len());
        // version (3 bits) = 0 | visible (1 bit) = 0 | device type (3 bits) | reserved
        info.push((device_type as u8) << 1);
        let mut random = [0u8; 16];
        rng.fill(&mut random);
        info.extend_from_slice(&random);
        info.push(name.len() as u8);
        info.extend_from_slice(name.as_bytes());

        Self {
            id,
            name,
            device_type,
            info,
        }
    }

    pub fn id(&self) -> &str {
        std::str::from_utf8(&self.id).expect("endpoint ID is ASCII")
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn device_type(&self) -> DeviceType {
        self.device_type
    }

    /// Raw endpoint info, sent in ConnectionRequest and (base64) in mDNS TXT `n`.
    pub fn endpoint_info(&self) -> &[u8] {
        &self.info
    }

    /// mDNS instance name: base64url of `0x23 | endpoint ID | FC 9F 5E | 00 00`.
    pub fn mdns_instance_name(&self) -> String {
        let mut bytes = Vec::with_capacity(10);
        bytes.push(PCP_BYTE);
        bytes.extend_from_slice(&self.id);
        bytes.extend_from_slice(&SERVICE_ID_HASH);
        bytes.extend_from_slice(&[0, 0]);
        URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Value of the mDNS TXT key `n`.
    pub fn txt_record_n(&self) -> String {
        URL_SAFE_NO_PAD.encode(&self.info)
    }
}

/// What a remote device says about itself in its endpoint info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEndpointInfo {
    pub device_type: DeviceType,
    pub name: Option<String>,
}

/// Parses a peer's endpoint info. The name is optional (hidden devices omit it).
pub fn parse_endpoint_info(info: &[u8]) -> Option<RemoteEndpointInfo> {
    let first = *info.first()?;
    let device_type = DeviceType::from_bits((first >> 1) & 0x07);
    let name = info.get(17).and_then(|&len| {
        let bytes = info.get(18..18 + len as usize)?;
        let name = String::from_utf8_lossy(bytes);
        let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
        (!cleaned.trim().is_empty()).then_some(cleaned)
    });
    Some(RemoteEndpointInfo { device_type, name })
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    use super::*;

    #[test]
    fn endpoint_info_round_trip() {
        let ep = LocalEndpoint::new("Laptop Kantor", DeviceType::Laptop);
        assert_eq!(ep.endpoint_info()[0], 0x06);
        let parsed = parse_endpoint_info(ep.endpoint_info()).unwrap();
        assert_eq!(parsed.device_type, DeviceType::Laptop);
        assert_eq!(parsed.name.as_deref(), Some("Laptop Kantor"));
    }

    #[test]
    fn instance_name_layout() {
        let ep = LocalEndpoint::new("x", DeviceType::Laptop);
        let decoded = URL_SAFE_NO_PAD.decode(ep.mdns_instance_name()).unwrap();
        assert_eq!(decoded.len(), 10);
        assert_eq!(decoded[0], 0x23);
        assert_eq!(&decoded[1..5], ep.id().as_bytes());
        assert_eq!(&decoded[5..], &[0xFC, 0x9F, 0x5E, 0, 0]);
    }

    #[test]
    fn long_names_are_truncated_on_char_boundary() {
        let ep = LocalEndpoint::new(&"é".repeat(100), DeviceType::Laptop);
        assert!(ep.name().len() <= MAX_OWN_NAME_BYTES);
        assert!(ep.txt_record_n().len() < 255);
    }

    #[test]
    fn parse_tolerates_truncated_info() {
        assert_eq!(parse_endpoint_info(&[]), None);
        let short = parse_endpoint_info(&[0x02]).unwrap();
        assert_eq!(short.device_type, DeviceType::Phone);
        assert_eq!(short.name, None);
        let mut lying = vec![0x02; 17];
        lying.push(200); // claims a 200-byte name that is not there
        assert_eq!(parse_endpoint_info(&lying).unwrap().name, None);
    }
}
