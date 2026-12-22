//! `qd daemon` and the commands that control a running daemon over its
//! named pipe (`qd status`, `qd pair`, `qd push`, ...).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use clap::ValueEnum;
use qd_daemon::{Daemon, DaemonConfig, StartOptions};
use qd_ipc::paths::{config_path, data_dir, new_secret, read_secret, secret_path, write_secret};
use qd_ipc::pipe::{PipeListener, connect, pipe_name};
use qd_ipc::{
    ActivityEntry, Client, ClientError, Command, DeviceSummary, DropSummary, PairInfo,
    PendingRequest, QuickShareStatus, Status, VisibilityMode,
};
use serde_json::Value;
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::sync::broadcast::error::RecvError;

use crate::human_size;

#[derive(Clone, Copy, ValueEnum)]
pub enum VisibilityArg {
    /// Tersembunyi: Android tidak bisa menemukan PC
    Off,
    /// Terlihat 10 menit, lalu tersembunyi lagi
    #[value(name = "10min")]
    TenMinutes,
    /// Selalu terlihat
    Always,
}

impl From<VisibilityArg> for VisibilityMode {
    fn from(arg: VisibilityArg) -> Self {
        match arg {
            VisibilityArg::Off => Self::Off,
            VisibilityArg::TenMinutes => Self::TenMinutes,
            VisibilityArg::Always => Self::Always,
        }
    }
}

#[derive(clap::Args)]
pub struct DaemonArgs {
    /// File pengaturan (default: %APPDATA%\QuickDrop\config.toml)
    #[arg(long)]
    config: Option<PathBuf>,
    /// Nama PC yang tampil di ponsel (menimpa pengaturan)
    #[arg(long)]
    name: Option<String>,
    /// Folder penyimpanan (menimpa pengaturan)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Visibilitas Quick Share saat mulai (menimpa pengaturan)
    #[arg(long, value_enum)]
    visibility: Option<VisibilityArg>,
    /// Jangan jalankan penerima Quick Share
    #[arg(long)]
    no_quickshare: bool,
    /// Jangan umumkan lewat mDNS
    #[arg(long)]
    no_mdns: bool,
    /// Hanya dengarkan di alamat ini, mis. 127.0.0.1 (untuk pengujian)
    #[arg(long)]
    bind: Option<std::net::IpAddr>,
}

#[derive(clap::Args)]
pub struct PushArgs {
    /// File yang ditawarkan ke iPhone
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Simpan kiriman sampai dihapus (default: kedaluwarsa setelah 24 jam)
    #[arg(long)]
    keep: bool,
}

#[derive(clap::Args)]
pub struct DevicesArgs {
    /// Cabut perangkat dengan nomor ini
    #[arg(long)]
    revoke: Option<u64>,
}

#[derive(clap::Args)]
pub struct DropsArgs {
    /// Tarik kiriman dengan nomor ini
    #[arg(long)]
    remove: Option<u64>,
}

#[derive(clap::Args)]
pub struct ActivityArgs {
    /// Jumlah entri terakhir yang ditampilkan
    #[arg(long, default_value_t = 20)]
    limit: u32,
    /// Tetap berjalan dan tampilkan peristiwa baru
    #[arg(long)]
    follow: bool,
}

fn visibility_label(mode: VisibilityMode) -> &'static str {
    match mode {
        VisibilityMode::Off => "tersembunyi",
        VisibilityMode::TenMinutes => "terlihat (10 menit)",
        VisibilityMode::Always => "terlihat (selalu)",
    }
}

fn duration_label(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} dtk"),
        60..3600 => format!("{} mnt", seconds / 60),
        _ => format!("{} jam {} mnt", seconds / 3600, seconds % 3600 / 60),
    }
}

fn print_status(status: &Status) {
    println!("QuickDrop {} — \"{}\"", status.version, status.device_name);
    println!(
        "  Berjalan        : {}",
        duration_label(status.uptime_seconds)
    );
    println!("  Folder          : {}", status.download_dir.display());
    match &status.quick_share {
        Some(quick_share) => {
            let left = quick_share
                .visible_seconds_left
                .map(|s| format!(", sisa {}", duration_label(s)))
                .unwrap_or_default();
            println!(
                "  Quick Share     : {}{left} (port {})",
                visibility_label(quick_share.visibility),
                quick_share.port
            );
        }
        None => println!("  Quick Share     : dimatikan"),
    }
    let address = status
        .iphone
        .local_url
        .as_deref()
        .or(status.iphone.ip_urls.first().map(String::as_str))
        .unwrap_or("(tidak ada alamat LAN)");
    println!("  Jembatan iPhone : {address}");
    println!("  Menunggu jawaban: {} permintaan", status.pending_requests);
    println!("  Kiriman aktif   : {}", status.active_drops);
    println!("  iPhone terhubung: {} perangkat", status.paired_devices);
    println!("  Halaman terbuka : {}", status.open_pages);
}

fn print_event(event: &ActivityEntry) {
    println!("{}", event.message);
    if event.kind == "request" {
        if let Some(id) = event.request {
            println!("  → terima: qd accept {id}    tolak: qd reject {id}");
        }
    }
}

/// `qd daemon`: runs the service in this terminal until Ctrl+C or `qd stop`.
pub async fn run_daemon(args: DaemonArgs) -> anyhow::Result<()> {
    // Take the pipe first: it is what makes a second daemon impossible, and
    // nothing below may disturb one that is already running.
    let listener = PipeListener::bind(&pipe_name()).map_err(|e| {
        anyhow!("daemon sudah berjalan untuk pengguna ini (lihat: qd status) [{e}]")
    })?;

    let path = args.config.unwrap_or_else(config_path);
    let mut config = DaemonConfig::load_or_create(&path).map_err(|e| anyhow!(e))?;
    if let Some(name) = args.name {
        config.device_name = name;
    }
    if let Some(out) = args.out {
        config.download_dir = std::path::absolute(&out).unwrap_or(out);
    }
    if let Some(visibility) = args.visibility {
        config.visibility = visibility.into();
    }
    if args.no_quickshare {
        config.quick_share = false;
    }
    if let Some(bind) = args.bind {
        config.bind = bind;
    }
    if args.no_mdns {
        config.mdns = false;
    }

    let secret = new_secret();
    write_secret(&secret_path(), &secret).context("gagal menulis rahasia kendali")?;

    let devices = data_dir().join("devices.json");
    let daemon = Daemon::start(StartOptions::new(config, devices, secret))
        .await
        .context("daemon gagal dimulai (port jembatan iPhone sudah dipakai, atau daftar perangkat rusak?)")?;

    print_status(&daemon.status());
    println!("  Pengaturan      : {}", path.display());
    println!();
    if daemon
        .status()
        .quick_share
        .is_some_and(|q| q.visibility == VisibilityMode::Off)
    {
        println!("Quick Share tersembunyi. Agar Android bisa menemukan PC: qd visibility 10min");
    }
    println!("Hubungkan iPhone: qd pair      Kirim ke iPhone: qd push <file>");
    println!("Tekan Ctrl+C (atau jalankan `qd stop`) untuk berhenti.\n");

    let mut events = daemon.events();
    let printer = tokio::spawn(async move {
        let mut last_progress = Instant::now() - Duration::from_secs(60);
        loop {
            match events.recv().await {
                Ok(event) if event.kind == "progress" => {
                    // At most one progress line every two seconds.
                    if last_progress.elapsed() >= Duration::from_secs(2) {
                        last_progress = Instant::now();
                        print_event(&event);
                    }
                }
                Ok(event) if event.kind == "started" => {}
                Ok(event) => print_event(&event),
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    tokio::select! {
        served = daemon.serve_pipe(listener) => served.context("pipa kendali berhenti")?,
        _ = daemon.wait_for_shutdown() => {}
        _ = tokio::signal::ctrl_c() => println!("\nBerhenti."),
    }
    // Give the printer a moment to show the last events.
    tokio::time::sleep(Duration::from_millis(100)).await;
    printer.abort();
    Ok(())
}

async fn client() -> anyhow::Result<Client<NamedPipeClient>> {
    let pipe = connect(&pipe_name()).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow!("daemon tidak berjalan. Jalankan dulu di terminal lain: qd daemon")
        } else {
            anyhow!("gagal menghubungi daemon: {e}")
        }
    })?;
    let secret = read_secret(&secret_path()).context("gagal membaca rahasia kendali")?;
    Client::connect(pipe, &secret).await.map_err(|e| match e {
        ClientError::Daemon { message, .. } => {
            anyhow!("daemon menolak koneksi: {message}. Coba jalankan ulang daemon.")
        }
        other => anyhow!(other),
    })
}

pub async fn status() -> anyhow::Result<()> {
    let status: Status = client().await?.call(Command::Status).await?;
    print_status(&status);
    Ok(())
}

/// `qd pair`: shows a one-time QR code and waits until a phone uses it, the
/// code expires, or the user presses Ctrl+C (which cancels the code).
pub async fn pair() -> anyhow::Result<()> {
    // Watch for the result before the window opens, so it cannot be missed.
    let mut watcher = client().await?;
    let _: Value = watcher.call(Command::Subscribe).await?;
    let mut control = client().await?;
    let info: PairInfo = control.call(Command::Pair).await?;
    let Some(page) = info.page_urls.first() else {
        bail!("PC tidak punya alamat LAN. Sambungkan ke Wi-Fi dulu.");
    };
    println!("Pindai QR ini dengan Kamera iPhone (Wi-Fi yang sama):");
    crate::print_qr(page);
    println!("Atau buka manual: {page}\n");
    println!(
        "QR ini hanya bisa dipakai sekali dan berlaku {}. Menunggu iPhone… (Ctrl+C untuk batal)",
        duration_label(info.expires_in_seconds)
    );

    let paired = async {
        while let Some(event) = watcher.next_event().await? {
            if event.kind == "device-paired" {
                return Ok::<_, ClientError>(Some(event.message));
            }
        }
        Ok(None)
    };
    tokio::select! {
        result = paired => match result? {
            Some(message) => println!("\nBerhasil: {message}."),
            None => println!("\nDaemon berhenti sebelum ada iPhone yang terhubung."),
        },
        _ = tokio::time::sleep(Duration::from_secs(info.expires_in_seconds)) => {
            println!("\nQR kedaluwarsa tanpa dipakai. Jalankan `qd pair` lagi bila perlu.");
        }
        _ = tokio::signal::ctrl_c() => {
            let _: Value = control.call(Command::PairCancel).await?;
            println!("\nDibatalkan. QR tadi tidak berlaku lagi.");
        }
    }
    Ok(())
}

pub async fn devices(args: DevicesArgs) -> anyhow::Result<()> {
    let mut client = client().await?;
    if let Some(id) = args.revoke {
        let _: Value = client.call(Command::DeviceRevoke { device: id }).await?;
        println!("Perangkat #{id} dicabut. Token-nya tidak berlaku lagi.");
        return Ok(());
    }
    let devices: Vec<DeviceSummary> = client.call(Command::Devices).await?;
    if devices.is_empty() {
        println!("Belum ada perangkat terhubung. Hubungkan iPhone dengan: qd pair");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for device in &devices {
        println!(
            "#{} \"{}\" — terhubung {} lalu, terakhir terlihat {} lalu",
            device.id,
            device.name,
            duration_label(now.saturating_sub(device.created_unix)),
            duration_label(now.saturating_sub(device.last_seen_unix)),
        );
    }
    if !devices.is_empty() {
        println!("\nCabut perangkat: qd devices --revoke <nomor>");
    }
    Ok(())
}

fn print_drop(drop: &DropSummary) {
    let expiry = match drop.expires_in_seconds {
        Some(seconds) => format!("kedaluwarsa dalam {}", duration_label(seconds)),
        None => "sampai dihapus".to_string(),
    };
    let state = if drop.confirmed {
        match drop.received_by.as_slice() {
            [] => "tersimpan di iPhone".to_string(),
            names => format!("tersimpan di {}", names.join(", ")),
        }
    } else if drop.fetched_items == drop.items.len() {
        "sudah diunduh".to_string()
    } else if drop.fetched_items == 0 {
        "menunggu".to_string()
    } else {
        format!("diunduh {}/{}", drop.fetched_items, drop.items.len())
    };
    println!("#{} — {state}, {expiry}", drop.id);
    for item in &drop.items {
        println!("    {} ({})", item.name, human_size(item.size));
    }
}

pub async fn push(args: PushArgs) -> anyhow::Result<()> {
    // The daemon has its own working directory, so send absolute paths.
    let paths = args
        .files
        .iter()
        .map(|path| std::path::absolute(path).with_context(|| format!("{}", path.display())))
        .collect::<Result<Vec<_>, _>>()?;
    let mut daemon = client().await?;
    // Pages that are open now show the drop at once. Asked before the push,
    // because the push is what answers their waiting requests. An older
    // daemon does not say; then the general hint is right.
    let open_pages = daemon
        .call::<Status>(Command::Status)
        .await
        .map_or(0, |status| status.open_pages);
    let drop: DropSummary = daemon
        .call(Command::Push {
            paths,
            ttl_seconds: args.keep.then_some(0),
        })
        .await?;
    println!("Kiriman siap diambil iPhone:");
    print_drop(&drop);
    if open_pages > 0 {
        println!(
            "\nHalaman QuickDrop sedang terbuka di iPhone: kiriman ini langsung muncul di sana."
        );
    } else {
        println!("\nDi iPhone: buka halaman QuickDrop, atau jalankan Pintasan \"Ambil dari PC\".");
    }
    Ok(())
}

pub async fn drops(args: DropsArgs) -> anyhow::Result<()> {
    let mut client = client().await?;
    if let Some(id) = args.remove {
        let _: Value = client.call(Command::DropRemove { drop: id }).await?;
        println!("Kiriman #{id} ditarik.");
        return Ok(());
    }
    let drops: Vec<DropSummary> = client.call(Command::Drops).await?;
    if drops.is_empty() {
        println!("Tidak ada kiriman aktif.");
    }
    drops.iter().for_each(print_drop);
    Ok(())
}

pub async fn pending() -> anyhow::Result<()> {
    let pending: Vec<PendingRequest> = client().await?.call(Command::Pending).await?;
    if pending.is_empty() {
        println!("Tidak ada permintaan yang menunggu.");
    }
    for request in &pending {
        let pin = request
            .pin
            .as_ref()
            .map(|pin| format!(", PIN {pin}"))
            .unwrap_or_default();
        println!(
            "#{} dari \"{}\"{pin} ({} lalu)",
            request.id,
            request.from,
            duration_label(request.age_seconds)
        );
        for item in &request.items {
            let size = item.size.map(human_size).unwrap_or_else(|| "?".into());
            let warning = if item.dangerous {
                "  [!] bisa menjalankan program"
            } else {
                ""
            };
            println!("    {} ({size}){warning}", item.name);
        }
        println!(
            "  → terima: qd accept {0}    tolak: qd reject {0}",
            request.id
        );
    }
    Ok(())
}

pub async fn decide(request: u64, accept: bool) -> anyhow::Result<()> {
    let command = if accept {
        Command::Accept { request }
    } else {
        Command::Reject { request }
    };
    let _: Value = client().await?.call(command).await?;
    println!(
        "Permintaan #{request} {}.",
        if accept { "diterima" } else { "ditolak" }
    );
    Ok(())
}

pub async fn visibility(mode: VisibilityArg) -> anyhow::Result<()> {
    let status: QuickShareStatus = client()
        .await?
        .call(Command::Visibility { mode: mode.into() })
        .await?;
    let left = status
        .visible_seconds_left
        .map(|s| format!(", sisa {}", duration_label(s)))
        .unwrap_or_default();
    println!("Quick Share: {}{left}", visibility_label(status.visibility));
    Ok(())
}

pub async fn activity(args: ActivityArgs) -> anyhow::Result<()> {
    let mut client = client().await?;
    let entries: Vec<ActivityEntry> = client
        .call(Command::Activity {
            limit: Some(args.limit),
        })
        .await?;
    entries.iter().for_each(print_event);
    if !args.follow {
        return Ok(());
    }
    let _: Value = client.call(Command::Subscribe).await?;
    while let Some(event) = client.next_event().await? {
        if event.kind != "progress" {
            print_event(&event);
        }
    }
    println!("Daemon berhenti.");
    Ok(())
}

pub async fn stop() -> anyhow::Result<()> {
    let _: Value = client().await?.call(Command::Shutdown).await?;
    println!("Daemon diminta berhenti.");
    Ok(())
}
