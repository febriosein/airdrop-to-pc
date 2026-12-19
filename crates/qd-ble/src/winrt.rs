//! WinRT implementation (Windows.Devices.Bluetooth.Advertisement).

use std::sync::mpsc;
use std::time::Duration;

use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementDataSection, BluetoothLEAdvertisementPublisher,
    BluetoothLEAdvertisementPublisherStatus,
    BluetoothLEAdvertisementPublisherStatusChangedEventArgs,
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStatus, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::BluetoothError;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::core::{Ref, Result};

use crate::Advertisement;
use crate::classify::AD_SERVICE_DATA_UUID16;

fn buffer_bytes(buffer: &IBuffer) -> Result<Vec<u8>> {
    let len = buffer.Length()? as usize;
    let reader = DataReader::FromBuffer(buffer)?;
    let mut out = vec![0u8; len];
    reader.ReadBytes(&mut out)?;
    Ok(out)
}

fn to_advertisement(args: &BluetoothLEAdvertisementReceivedEventArgs) -> Result<Advertisement> {
    let adv = args.Advertisement()?;
    let mut manufacturer_data = Vec::new();
    for md in adv.ManufacturerData()? {
        manufacturer_data.push((md.CompanyId()?, buffer_bytes(&md.Data()?)?));
    }
    let mut sections = Vec::new();
    for section in adv.DataSections()? {
        sections.push((section.DataType()?, buffer_bytes(&section.Data()?)?));
    }
    Ok(Advertisement {
        address: args.BluetoothAddress()?,
        rssi: args.RawSignalStrengthInDBm()?,
        local_name: adv.LocalName()?.to_string_lossy(),
        manufacturer_data,
        sections,
    })
}

fn watcher_status_name(status: BluetoothLEAdvertisementWatcherStatus) -> &'static str {
    match status {
        BluetoothLEAdvertisementWatcherStatus::Created => "Created",
        BluetoothLEAdvertisementWatcherStatus::Started => "Started",
        BluetoothLEAdvertisementWatcherStatus::Stopping => "Stopping",
        BluetoothLEAdvertisementWatcherStatus::Stopped => "Stopped",
        BluetoothLEAdvertisementWatcherStatus::Aborted => {
            "Aborted (Bluetooth mati atau tidak mendukung LE?)"
        }
        _ => "Unknown",
    }
}

fn publisher_status_name(status: BluetoothLEAdvertisementPublisherStatus) -> &'static str {
    match status {
        BluetoothLEAdvertisementPublisherStatus::Created => "Created",
        BluetoothLEAdvertisementPublisherStatus::Waiting => "Waiting",
        BluetoothLEAdvertisementPublisherStatus::Started => "Started",
        BluetoothLEAdvertisementPublisherStatus::Stopping => "Stopping",
        BluetoothLEAdvertisementPublisherStatus::Stopped => "Stopped",
        BluetoothLEAdvertisementPublisherStatus::Aborted => "Aborted",
        _ => "Unknown",
    }
}

/// A running scan. Stops when dropped.
pub struct ScanSession {
    watcher: BluetoothLEAdvertisementWatcher,
}

impl ScanSession {
    pub fn status(&self) -> String {
        self.watcher
            .Status()
            .map(|s| watcher_status_name(s).to_string())
            .unwrap_or_else(|e| format!("error: {e}"))
    }
}

impl Drop for ScanSession {
    fn drop(&mut self) {
        let _ = self.watcher.Stop();
    }
}

/// Starts an active scan; every advertisement is sent to `tx`.
pub fn scan(tx: mpsc::Sender<Advertisement>) -> Result<ScanSession> {
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;
    watcher.Received(&TypedEventHandler::new(
        move |_watcher: Ref<BluetoothLEAdvertisementWatcher>,
              args: Ref<BluetoothLEAdvertisementReceivedEventArgs>| {
            if let Ok(adv) = to_advertisement(args.ok()?) {
                let _ = tx.send(adv);
            }
            Ok(())
        },
    ))?;
    watcher.Start()?;
    Ok(ScanSession { watcher })
}

/// Outcome of a publish attempt.
#[derive(Debug, Clone)]
pub struct PublishReport {
    /// Error thrown by `Start()` itself (e.g. a disallowed section type).
    pub start_error: Option<String>,
    /// Status after holding the advertisement.
    pub status: String,
    /// Error reported through StatusChanged, if any.
    pub error: Option<String>,
}

impl PublishReport {
    pub fn allowed(&self) -> bool {
        self.start_error.is_none() && self.error.is_none() && self.status == "Started"
    }
}

/// Publishes 16-bit-UUID service data for `hold`, then stops, and reports
/// whether Windows accepted it.
pub fn try_publish_service_data(
    uuid16: u16,
    payload: &[u8],
    hold: Duration,
) -> Result<PublishReport> {
    let publisher = BluetoothLEAdvertisementPublisher::new()?;
    let mut bytes = uuid16.to_le_bytes().to_vec();
    bytes.extend_from_slice(payload);
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bytes)?;
    let section = BluetoothLEAdvertisementDataSection::Create(
        AD_SERVICE_DATA_UUID16,
        &writer.DetachBuffer()?,
    )?;
    publisher
        .Advertisement()?
        .DataSections()?
        .Append(&section)?;

    let (tx, rx) = mpsc::channel();
    publisher.StatusChanged(&TypedEventHandler::new(
        move |_publisher: Ref<BluetoothLEAdvertisementPublisher>,
              args: Ref<BluetoothLEAdvertisementPublisherStatusChangedEventArgs>| {
            let args = args.ok()?;
            let _ = tx.send(args.Error()?);
            Ok(())
        },
    ))?;

    if let Err(e) = publisher.Start() {
        return Ok(PublishReport {
            start_error: Some(e.to_string()),
            status: "Created".into(),
            error: None,
        });
    }
    std::thread::sleep(hold);
    let status = publisher_status_name(publisher.Status()?).to_string();
    let error = rx
        .try_iter()
        .find(|e| *e != BluetoothError::Success)
        .map(|e| format!("BluetoothError({})", e.0));
    let _ = publisher.Stop();
    Ok(PublishReport {
        start_error: None,
        status,
        error,
    })
}
