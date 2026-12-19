//! "Mode langsung" (spike S0.7): the PC hosts its own WPA2 access point through
//! Wi-Fi Direct's legacy mode, so a phone can connect without a router and all
//! traffic is encrypted at the Wi-Fi layer.
//!
//! The phone joins by scanning a standard Wi-Fi QR code
//! (`WIFI:T:WPA;S:<ssid>;P:<passphrase>;;`), which the iOS and Android camera
//! apps understand.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use rand::Rng;

#[cfg(windows)]
mod winrt;
#[cfg(windows)]
pub use winrt::Hotspot;

/// Characters for generated SSIDs and passphrases (no look-alikes like 0/O, 1/l).
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz";

fn random_string(len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

/// A fresh SSID (`DIRECT-QD-xxxx`) and a 16-character passphrase (~90 bits).
pub fn random_credentials() -> (String, String) {
    (format!("DIRECT-QD-{}", random_string(4)), random_string(16))
}

/// Escapes `\ ; , : "` as the Wi-Fi QR format requires.
fn escape_qr_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Text for a Wi-Fi join QR code.
pub fn wifi_qr_payload(ssid: &str, passphrase: &str) -> String {
    format!(
        "WIFI:T:WPA;S:{};P:{};;",
        escape_qr_field(ssid),
        escape_qr_field(passphrase)
    )
}

/// Validates credentials against WPA2 limits.
pub fn validate_credentials(ssid: &str, passphrase: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("SSID harus 1–32 byte".into());
    }
    if !(8..=63).contains(&passphrase.len()) {
        return Err("passphrase harus 8–63 karakter".into());
    }
    Ok(())
}

/// Windows gives the hotspot adapter an address in 192.168.137.0/24 (Internet
/// Connection Sharing range). Waits up to `timeout` for it to appear.
pub fn wait_for_hotspot_ip(timeout: Duration) -> Option<Ipv4Addr> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(interfaces) = if_addrs::get_if_addrs() {
            for iface in interfaces {
                if let std::net::IpAddr::V4(ip) = iface.ip() {
                    let ics_range = ip.octets()[..3] == [192, 168, 137];
                    let direct_adapter = iface.name.contains("Wi-Fi Direct")
                        || iface.name.starts_with("Local Area Connection*");
                    if ics_range || (direct_adapter && !ip.is_link_local()) {
                        return Some(ip);
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_credentials_are_valid() {
        let (ssid, pass) = random_credentials();
        assert!(ssid.starts_with("DIRECT-QD-"));
        assert_eq!(pass.len(), 16);
        validate_credentials(&ssid, &pass).unwrap();
        assert_ne!(random_credentials().1, pass);
    }

    #[test]
    fn qr_payload_escapes_special_characters() {
        assert_eq!(
            wifi_qr_payload("DIRECT-QD-AB12", "abc;def:g\\h"),
            r"WIFI:T:WPA;S:DIRECT-QD-AB12;P:abc\;def\:g\\h;;"
        );
    }

    #[test]
    fn credential_limits() {
        assert!(validate_credentials("x", "1234567").is_err());
        assert!(validate_credentials(&"x".repeat(33), "12345678").is_err());
        assert!(validate_credentials("ok", "12345678").is_ok());
    }
}
