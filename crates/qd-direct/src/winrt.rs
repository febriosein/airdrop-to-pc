//! Wi-Fi Direct legacy access point through WinRT
//! (Windows.Devices.WiFiDirect.WiFiDirectAdvertisementPublisher).

use std::sync::mpsc;

use windows::Devices::WiFiDirect::{
    WiFiDirectAdvertisementListenStateDiscoverability, WiFiDirectAdvertisementPublisher,
    WiFiDirectAdvertisementPublisherStatus, WiFiDirectAdvertisementPublisherStatusChangedEventArgs,
    WiFiDirectError,
};
use windows::Foundation::TypedEventHandler;
use windows::Security::Credentials::PasswordCredential;
use windows::core::{HSTRING, Ref, Result};

fn status_name(status: WiFiDirectAdvertisementPublisherStatus) -> &'static str {
    match status {
        WiFiDirectAdvertisementPublisherStatus::Created => "Created",
        WiFiDirectAdvertisementPublisherStatus::Started => "Started",
        WiFiDirectAdvertisementPublisherStatus::Stopped => "Stopped",
        WiFiDirectAdvertisementPublisherStatus::Aborted => "Aborted",
        _ => "Unknown",
    }
}

fn error_name(error: WiFiDirectError) -> &'static str {
    match error {
        WiFiDirectError::Success => "Success",
        WiFiDirectError::RadioNotAvailable => "RadioNotAvailable (Wi-Fi mati?)",
        WiFiDirectError::ResourceInUse => "ResourceInUse (hotspot lain aktif?)",
        _ => "Unknown",
    }
}

/// A running hotspot. Stops when dropped.
pub struct Hotspot {
    publisher: WiFiDirectAdvertisementPublisher,
    events: mpsc::Receiver<(String, String)>,
}

impl Hotspot {
    /// Starts a WPA2 access point with the given SSID and passphrase.
    pub fn start(ssid: &str, passphrase: &str) -> Result<Self> {
        let publisher = WiFiDirectAdvertisementPublisher::new()?;
        let advertisement = publisher.Advertisement()?;
        advertisement.SetListenStateDiscoverability(
            WiFiDirectAdvertisementListenStateDiscoverability::Normal,
        )?;
        advertisement.SetIsAutonomousGroupOwnerEnabled(true)?;

        let legacy = advertisement.LegacySettings()?;
        legacy.SetIsEnabled(true)?;
        legacy.SetSsid(&HSTRING::from(ssid))?;
        let credential = PasswordCredential::new()?;
        credential.SetPassword(&HSTRING::from(passphrase))?;
        legacy.SetPassphrase(&credential)?;

        let (tx, events) = mpsc::channel();
        publisher.StatusChanged(&TypedEventHandler::new(
            move |_publisher: Ref<WiFiDirectAdvertisementPublisher>,
                  args: Ref<WiFiDirectAdvertisementPublisherStatusChangedEventArgs>| {
                let args = args.ok()?;
                let _ = tx.send((
                    status_name(args.Status()?).to_string(),
                    error_name(args.Error()?).to_string(),
                ));
                Ok(())
            },
        ))?;
        publisher.Start()?;
        Ok(Self { publisher, events })
    }

    pub fn status(&self) -> String {
        self.publisher
            .Status()
            .map(|s| status_name(s).to_string())
            .unwrap_or_else(|e| format!("error: {e}"))
    }

    /// Status changes since the last call: (status, error).
    pub fn take_events(&self) -> Vec<(String, String)> {
        self.events.try_iter().collect()
    }
}

impl Drop for Hotspot {
    fn drop(&mut self) {
        let _ = self.publisher.Stop();
    }
}
