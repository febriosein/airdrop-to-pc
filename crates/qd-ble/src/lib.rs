//! Bluetooth LE for QuickDrop (spike S0.4).
//!
//! - [`classify`]: what kind of advertisement a device sent (pure, testable);
//! - on Windows, [`scan`] listens through WinRT and
//!   [`try_publish_service_data`] checks whether Windows lets an app publish a
//!   given service-data advertisement (e.g. Quick Share's `0xFE2C`).

pub mod classify;
#[cfg(windows)]
mod winrt;

#[cfg(windows)]
pub use winrt::{PublishReport, ScanSession, scan, try_publish_service_data};

/// One received advertisement.
#[derive(Debug, Clone, Default)]
pub struct Advertisement {
    /// 48-bit Bluetooth address (often random and rotating).
    pub address: u64,
    pub rssi: i16,
    pub local_name: String,
    /// (company ID, data after the company ID)
    pub manufacturer_data: Vec<(u16, Vec<u8>)>,
    /// (AD type, data) for every section, including manufacturer data.
    pub sections: Vec<(u8, Vec<u8>)>,
}

/// Service data bytes that, according to open-source Quick Share
/// implementations, make nearby Android phones expose their Quick Share mDNS
/// service. Followed by 10 random bytes. **Unverified**: spike S0.4 checks it.
pub const QUICK_SHARE_FAST_INIT_PREFIX: [u8; 14] = [
    0xFC, 0x12, 0x8E, 0x01, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
