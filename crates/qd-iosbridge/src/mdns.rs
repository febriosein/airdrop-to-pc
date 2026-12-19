//! Publishes a stable `.local` host name so an iPhone Shortcut can keep using
//! the same address when the PC's IP changes.

use std::collections::HashMap;

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};

/// mDNS service type of the bridge.
pub const SERVICE_TYPE: &str = "_quickdrop._tcp.local.";

/// Turns a device name into a DNS label: `DESKTOP-AB 12` → `quickdrop-desktop-ab-12`.
pub fn hostname_for(device_name: &str) -> String {
    let mut slug = String::new();
    for c in device_name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "quickdrop".to_string()
    } else {
        format!("quickdrop-{slug}")
    }
}

/// Running advertisement; unregisters when dropped.
pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertisement {
    /// Publishes `_quickdrop._tcp` and answers A queries for `<hostname>.local`.
    pub fn start(hostname: &str, instance: &str, port: u16) -> Result<Self, mdns_sd::Error> {
        let info = service_info(hostname, instance, port)?;
        let fullname = info.get_fullname().to_string();
        let daemon = ServiceDaemon::new()?;
        daemon.disable_interface(IfKind::IPv6)?;
        daemon.register(info)?;
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

fn service_info(hostname: &str, instance: &str, port: u16) -> Result<ServiceInfo, mdns_sd::Error> {
    let mut txt = HashMap::new();
    txt.insert("v".to_string(), "1".to_string());
    let instance: String = instance
        .chars()
        .filter(|c| !c.is_control() && *c != '.')
        .take(60)
        .collect();
    Ok(ServiceInfo::new(
        SERVICE_TYPE,
        &instance,
        &format!("{hostname}.local."),
        "",
        port,
        txt,
    )?
    .enable_addr_auto())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames_are_dns_safe() {
        assert_eq!(hostname_for("DESKTOP-AB12CD"), "quickdrop-desktop-ab12cd");
        assert_eq!(
            hostname_for("Laptop Kantor (Kerja)"),
            "quickdrop-laptop-kantor-kerja"
        );
        assert_eq!(hostname_for("Ü--Ö"), "quickdrop");
        assert_eq!(hostname_for(""), "quickdrop");
        assert!(hostname_for(&"a".repeat(100)).len() <= "quickdrop-".len() + 40);
    }

    #[test]
    fn service_record_is_valid() {
        let info = service_info("quickdrop-pc", "PC.Uji", 53880).unwrap();
        assert_eq!(info.get_hostname(), "quickdrop-pc.local.");
        assert_eq!(info.get_port(), 53880);
        assert_eq!(info.get_fullname(), format!("PCUji.{SERVICE_TYPE}"));
    }
}
