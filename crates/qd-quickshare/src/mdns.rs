//! Advertising the receiver over mDNS so Android's Quick Share sheet finds it.

use std::collections::HashMap;
use std::net::IpAddr;

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};

use crate::endpoint::{LocalEndpoint, SERVICE_TYPE};

/// A running mDNS advertisement. Unregisters when dropped.
pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
    hostname: String,
}

impl Advertisement {
    /// Publishes `_FC9F5ED42C8A._tcp` for `endpoint` on `port`.
    ///
    /// With `ip = None` every IPv4 address of the PC is announced. IPv6 is not
    /// announced because the listener is IPv4-only. Pass `ip` to announce a
    /// single address (useful when VPN or virtual adapters confuse the phone).
    pub fn start(
        endpoint: &LocalEndpoint,
        port: u16,
        ip: Option<IpAddr>,
    ) -> Result<Self, mdns_sd::Error> {
        let info = service_info(endpoint, port, ip)?;
        let fullname = info.get_fullname().to_string();
        let hostname = info.get_hostname().to_string();

        let daemon = ServiceDaemon::new()?;
        daemon.disable_interface(IfKind::IPv6)?;
        daemon.register(info)?;
        Ok(Self {
            daemon,
            fullname,
            hostname,
        })
    }

    /// Full mDNS service name, e.g. `I0FCQ0T8n14AAA._FC9F5ED42C8A._tcp.local.`.
    pub fn fullname(&self) -> &str {
        &self.fullname
    }

    pub fn hostname(&self) -> &str {
        &self.hostname
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

fn service_info(
    endpoint: &LocalEndpoint,
    port: u16,
    ip: Option<IpAddr>,
) -> Result<ServiceInfo, mdns_sd::Error> {
    let hostname = format!("quickdrop-{}.local.", endpoint.id().to_ascii_lowercase());
    let mut txt = HashMap::new();
    txt.insert("n".to_string(), endpoint.txt_record_n());
    let instance = endpoint.mdns_instance_name();
    Ok(match ip {
        Some(ip) => ServiceInfo::new(SERVICE_TYPE, &instance, &hostname, ip, port, txt)?,
        None => {
            ServiceInfo::new(SERVICE_TYPE, &instance, &hostname, "", port, txt)?.enable_addr_auto()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::DeviceType;

    // Builds the record without opening sockets (no firewall prompt in tests).
    #[test]
    fn service_record_is_valid() {
        let endpoint = LocalEndpoint::new("PC Uji", DeviceType::Laptop);
        let info = service_info(&endpoint, 51234, None).unwrap();
        assert_eq!(info.get_type(), SERVICE_TYPE);
        assert_eq!(
            info.get_fullname(),
            format!("{}.{SERVICE_TYPE}", endpoint.mdns_instance_name())
        );
        assert_eq!(info.get_port(), 51234);
        assert_eq!(
            info.get_property_val_str("n"),
            Some(endpoint.txt_record_n().as_str())
        );
        assert!(info.get_hostname().starts_with("quickdrop-"));

        let fixed = service_info(&endpoint, 1, Some("192.168.1.10".parse().unwrap())).unwrap();
        assert!(
            fixed
                .get_addresses()
                .iter()
                .any(|a| a.to_string() == "192.168.1.10")
        );
    }
}
