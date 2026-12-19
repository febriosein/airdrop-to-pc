//! Radio spike tools: `qd ble-scan`, `qd ble-publish-test` (S0.4) and
//! `qd hotspot` (S0.7).

#[derive(clap::Args)]
pub struct BleScanArgs {
    /// Lama scan, dalam detik
    #[arg(long, default_value_t = 30)]
    seconds: u64,
}

#[derive(clap::Args)]
pub struct BlePublishArgs {
    /// Lama iklan dipancarkan, dalam detik
    #[arg(long, default_value_t = 10)]
    seconds: u64,
    /// Payload service data FE2C dalam hex (default: prefix fast-init Quick Share + 10 byte acak)
    #[arg(long)]
    payload_hex: Option<String>,
}

#[derive(clap::Args)]
pub struct HotspotArgs {
    /// SSID (default: DIRECT-QD-xxxx acak)
    #[arg(long)]
    ssid: Option<String>,
    /// Passphrase WPA2, 8–63 karakter (default: acak 16 karakter)
    #[arg(long)]
    passphrase: Option<String>,
}

#[cfg(windows)]
pub use imp::{ble_publish_test, ble_scan, hotspot};

#[cfg(not(windows))]
pub fn ble_scan(_: BleScanArgs) -> anyhow::Result<()> {
    anyhow::bail!("ble-scan hanya tersedia di Windows")
}
#[cfg(not(windows))]
pub fn ble_publish_test(_: BlePublishArgs) -> anyhow::Result<()> {
    anyhow::bail!("ble-publish-test hanya tersedia di Windows")
}
#[cfg(not(windows))]
pub async fn hotspot(_: HotspotArgs) -> anyhow::Result<()> {
    anyhow::bail!("hotspot hanya tersedia di Windows")
}

fn parse_hex(text: &str) -> anyhow::Result<Vec<u8>> {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':')
        .collect();
    if clean.len() % 2 != 0 {
        anyhow::bail!("hex harus berjumlah genap");
    }
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).map_err(Into::into))
        .collect()
}

#[cfg(windows)]
mod imp {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use anyhow::Context;
    use qd_ble::classify::{Kind, UUID_GOOGLE_NEARBY, classify};

    use super::{BlePublishArgs, BleScanArgs, HotspotArgs, parse_hex};

    pub fn ble_scan(args: BleScanArgs) -> anyhow::Result<()> {
        let (tx, rx) = mpsc::channel();
        let session = qd_ble::scan(tx).context("gagal memulai scan BLE (Bluetooth mati?)")?;
        std::thread::sleep(Duration::from_millis(500));
        println!("Status scanner: {}", session.status());
        println!("Scan BLE selama {} detik ...", args.seconds);
        println!(
            "Tips: buka panel AirDrop di iPhone, dan panel Quick Share di Android, selama scan.\n"
        );

        let deadline = Instant::now() + Duration::from_secs(args.seconds);
        let mut adverts = 0usize;
        let mut devices = HashSet::new();
        let mut by_kind: BTreeMap<Kind, (HashSet<u64>, usize, i16)> = BTreeMap::new();
        while Instant::now() < deadline {
            let Ok(adv) = rx.recv_timeout(Duration::from_millis(250)) else {
                continue;
            };
            adverts += 1;
            devices.insert(adv.address);
            for kind in classify(&adv) {
                let entry = by_kind.entry(kind).or_insert((HashSet::new(), 0, i16::MIN));
                let new_device = entry.0.insert(adv.address);
                entry.1 += 1;
                entry.2 = entry.2.max(adv.rssi);
                let notable = matches!(kind, Kind::AppleAirDrop | Kind::GoogleNearby);
                if new_device && notable {
                    println!("  terlihat: {} (RSSI {} dBm)", kind.label(), adv.rssi);
                }
            }
        }
        drop(session);

        println!(
            "\n=== Ringkasan: {adverts} iklan dari {} alamat ===",
            devices.len()
        );
        if by_kind.is_empty() {
            println!("Tidak ada iklan Apple/Google/Microsoft/Samsung yang dikenali.");
        }
        for (kind, (addresses, count, best_rssi)) in &by_kind {
            println!(
                "  {:<52} {:>3} alamat, {:>5} iklan, RSSI terkuat {best_rssi} dBm",
                kind.label(),
                addresses.len(),
                count
            );
        }
        println!(
            "\nCatatan: alamat BLE Apple & Android diacak dan berganti, jadi jumlah alamat ≠ jumlah perangkat."
        );
        Ok(())
    }

    pub fn ble_publish_test(args: BlePublishArgs) -> anyhow::Result<()> {
        let payload = match &args.payload_hex {
            Some(hex) => parse_hex(hex)?,
            None => {
                let mut payload = qd_ble::QUICK_SHARE_FAST_INIT_PREFIX.to_vec();
                payload.extend((0..10).map(|_| rand::random::<u8>()));
                payload
            }
        };
        println!(
            "Memancarkan service data 0x{UUID_GOOGLE_NEARBY:04X} ({} byte) selama {} detik ...",
            payload.len(),
            args.seconds
        );
        let report = qd_ble::try_publish_service_data(
            UUID_GOOGLE_NEARBY,
            &payload,
            Duration::from_secs(args.seconds),
        )
        .context("WinRT menolak membuat publisher")?;

        if let Some(e) = &report.start_error {
            println!("Start() ditolak Windows: {e}");
        }
        println!("Status akhir: {}", report.status);
        if let Some(e) = &report.error {
            println!("Error dari StatusChanged: {e}");
        }
        if report.allowed() {
            println!("\nHASIL: Windows MENGIZINKAN publish service data FE2C.");
        } else {
            println!("\nHASIL: Windows TIDAK mengizinkan publish ini (lihat detail di atas).");
        }
        Ok(())
    }

    pub async fn hotspot(args: HotspotArgs) -> anyhow::Result<()> {
        let (default_ssid, default_pass) = qd_direct::random_credentials();
        let ssid = args.ssid.unwrap_or(default_ssid);
        let passphrase = args.passphrase.unwrap_or(default_pass);
        qd_direct::validate_credentials(&ssid, &passphrase).map_err(anyhow::Error::msg)?;

        let hotspot = qd_direct::Hotspot::start(&ssid, &passphrase).context(
            "gagal memulai hotspot Wi-Fi Direct (Wi-Fi mati, atau adapter tidak mendukung?)",
        )?;
        std::thread::sleep(Duration::from_secs(1));
        println!("Status hotspot: {}", hotspot.status());
        for (status, error) in hotspot.take_events() {
            println!("  perubahan status: {status} ({error})");
        }

        println!("\nHotspot QuickDrop");
        println!("  SSID       : {ssid}");
        println!("  Passphrase : {passphrase}");
        println!("\nPindai QR ini dengan Kamera iPhone/Android untuk bergabung ke hotspot:");
        crate::print_qr(&qd_direct::wifi_qr_payload(&ssid, &passphrase));

        let ip =
            tokio::task::spawn_blocking(|| qd_direct::wait_for_hotspot_ip(Duration::from_secs(15)))
                .await
                .unwrap_or(None);
        match ip {
            Some(ip) => {
                println!("Alamat PC di hotspot: {ip}");
                println!("Di terminal lain jalankan:  qd bridge --ip {ip}");
            }
            None => println!(
                "Alamat PC di hotspot belum terlihat (biasanya 192.168.137.1 setelah ada perangkat bergabung)."
            ),
        }
        println!("\nTekan Ctrl+C untuk mematikan hotspot.\n");

        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => break,
                _ = ticker.tick() => {
                    for (status, error) in hotspot.take_events() {
                        println!("  perubahan status: {status} ({error})");
                    }
                }
            }
        }
        drop(hotspot);
        println!("Hotspot dimatikan.");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_hex;

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("FC 12:8e").unwrap(), vec![0xFC, 0x12, 0x8E]);
        assert!(parse_hex("ABC").is_err());
        assert!(parse_hex("zz").is_err());
    }
}
