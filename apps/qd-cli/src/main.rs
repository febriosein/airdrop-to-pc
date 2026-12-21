//! `qd` — QuickDrop development CLI for the Fase 0 spikes.

mod bridge;
#[cfg(windows)]
mod daemon;
mod mdns_sniff;
mod radio;

use std::collections::HashMap;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use clap::{Parser, Subcommand, ValueEnum};
use qd_quickshare::{
    ConsentFuture, OutgoingFile, Receiver, ReceiverConfig, ReceiverEvent, ReceiverHandler,
    ReportedOs, TextKind, TransferRequest,
};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "qd",
    version,
    about = "QuickDrop — CLI pengembangan (spike Fase 0)"
)]
struct Cli {
    /// Tampilkan log debug protokol
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Terima file dari Android lewat Quick Share (Wi-Fi yang sama)
    Receive(ReceiveArgs),
    /// Kirim file ke penerima Quick Share di alamat tertentu (untuk pengujian)
    Send(SendArgs),
    /// Jembatan untuk iPhone/iPad: Pintasan (Shortcut) dan halaman web via QR
    Bridge(bridge::BridgeArgs),
    /// [S0.5] Dengarkan mDNS di LAN: apakah AirDrop iPhone memakai Wi-Fi biasa?
    MdnsSniff(mdns_sniff::SniffArgs),
    /// [S0.4] Scan iklan Bluetooth LE (AirDrop, Quick Share, dll.)
    BleScan(radio::BleScanArgs),
    /// [S0.4] Uji apakah Windows mengizinkan publish service data Quick Share (FE2C)
    BlePublishTest(radio::BlePublishArgs),
    /// [S0.7] Hotspot Wi-Fi Direct dari PC untuk mode tanpa router
    Hotspot(radio::HotspotArgs),
    /// Jalankan layanan QuickDrop (Quick Share + jembatan iPhone) di terminal ini
    #[cfg(windows)]
    Daemon(daemon::DaemonArgs),
    /// Status daemon yang sedang berjalan
    #[cfg(windows)]
    Status,
    /// Tampilkan QR sekali pakai untuk menghubungkan iPhone ke daemon
    #[cfg(windows)]
    Pair,
    /// Daftar iPhone yang terhubung, atau cabut salah satunya
    #[cfg(windows)]
    Devices(daemon::DevicesArgs),
    /// Tawarkan file ke iPhone (PC → iPhone)
    #[cfg(windows)]
    Push(daemon::PushArgs),
    /// Daftar kiriman untuk iPhone, atau tarik satu kiriman
    #[cfg(windows)]
    Drops(daemon::DropsArgs),
    /// Permintaan transfer yang menunggu jawaban
    #[cfg(windows)]
    Pending,
    /// Terima permintaan transfer
    #[cfg(windows)]
    Accept {
        /// Nomor permintaan (lihat: qd pending)
        request: u64,
    },
    /// Tolak permintaan transfer
    #[cfg(windows)]
    Reject {
        /// Nomor permintaan (lihat: qd pending)
        request: u64,
    },
    /// Atur apakah Android bisa menemukan PC lewat Quick Share
    #[cfg(windows)]
    Visibility {
        #[arg(value_enum)]
        mode: daemon::VisibilityArg,
    },
    /// Riwayat kejadian di daemon
    #[cfg(windows)]
    Activity(daemon::ActivityArgs),
    /// Hentikan daemon
    #[cfg(windows)]
    Stop,
}

#[derive(clap::Args)]
struct ReceiveArgs {
    /// Nama yang muncul di Android (default: nama komputer)
    #[arg(long)]
    name: Option<String>,
    /// Folder penyimpanan (default: Downloads\QuickDrop)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Port TCP (0 = pilih otomatis)
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Umumkan hanya alamat IPv4 ini di mDNS (bila ada VPN/adapter virtual)
    #[arg(long)]
    ip: Option<IpAddr>,
    /// OS yang dilaporkan ke pengirim. Coba `linux` bila transfer macet.
    #[arg(long, value_enum, default_value_t = OsArg::Windows)]
    os: OsArg,
    /// Terima semua transfer tanpa bertanya (hanya untuk pengujian)
    #[arg(long)]
    auto_accept: bool,
    /// Jangan iklankan lewat mDNS (Android tidak akan menemukan PC)
    #[arg(long)]
    no_mdns: bool,
}

#[derive(clap::Args)]
struct SendArgs {
    /// Alamat penerima, mis. 192.168.1.10:51234
    #[arg(long)]
    to: SocketAddr,
    /// Nama pengirim
    #[arg(long, default_value = "QuickDrop CLI")]
    name: String,
    /// Teks/URL yang ikut dikirim (boleh berulang)
    #[arg(long)]
    text: Vec<String>,
    /// File yang dikirim
    files: Vec<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum OsArg {
    Windows,
    Linux,
    Apple,
}

impl From<OsArg> for ReportedOs {
    fn from(os: OsArg) -> Self {
        match os {
            OsArg::Windows => Self::Windows,
            OsArg::Linux => Self::Linux,
            OsArg::Apple => Self::Apple,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let default_filter = if cli.verbose {
        "qd_quickshare=debug,qd_iosbridge=debug,qd_daemon=debug,warn"
    } else {
        "warn"
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter)),
        )
        .with_target(false)
        .init();

    match cli.command {
        Command::Receive(args) => receive(args).await,
        Command::Send(args) => send(args).await,
        Command::Bridge(args) => bridge::run(args, default_download_dir()).await,
        Command::MdnsSniff(args) => {
            tokio::task::spawn_blocking(move || mdns_sniff::run(args)).await?
        }
        Command::BleScan(args) => {
            tokio::task::spawn_blocking(move || radio::ble_scan(args)).await?
        }
        Command::BlePublishTest(args) => {
            tokio::task::spawn_blocking(move || radio::ble_publish_test(args)).await?
        }
        Command::Hotspot(args) => radio::hotspot(args).await,
        #[cfg(windows)]
        Command::Daemon(args) => daemon::run_daemon(args).await,
        #[cfg(windows)]
        Command::Status => daemon::status().await,
        #[cfg(windows)]
        Command::Pair => daemon::pair().await,
        #[cfg(windows)]
        Command::Devices(args) => daemon::devices(args).await,
        #[cfg(windows)]
        Command::Push(args) => daemon::push(args).await,
        #[cfg(windows)]
        Command::Drops(args) => daemon::drops(args).await,
        #[cfg(windows)]
        Command::Pending => daemon::pending().await,
        #[cfg(windows)]
        Command::Accept { request } => daemon::decide(request, true).await,
        #[cfg(windows)]
        Command::Reject { request } => daemon::decide(request, false).await,
        #[cfg(windows)]
        Command::Visibility { mode } => daemon::visibility(mode).await,
        #[cfg(windows)]
        Command::Activity(args) => daemon::activity(args).await,
        #[cfg(windows)]
        Command::Stop => daemon::stop().await,
    }
}

/// Prints a QR code with Unicode half blocks (light modules drawn, so it reads
/// correctly on the usual dark terminal background).
pub(crate) fn print_qr(data: &str) {
    use qrcode::QrCode;
    use qrcode::render::unicode;
    match QrCode::new(data.as_bytes()) {
        Ok(code) => println!(
            "{}",
            code.render::<unicode::Dense1x2>()
                .dark_color(unicode::Dense1x2::Light)
                .light_color(unicode::Dense1x2::Dark)
                .build()
        ),
        Err(e) => println!("(QR gagal dibuat: {e})"),
    }
}

fn default_download_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join("Downloads").join("QuickDrop"))
        .unwrap_or_else(|| PathBuf::from("QuickDrop"))
}

async fn receive(args: ReceiveArgs) -> anyhow::Result<()> {
    let name = args
        .name
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "PC QuickDrop".to_string());
    let out = args.out.unwrap_or_else(default_download_dir);

    let mut config = ReceiverConfig::new(name.clone(), out.clone());
    config.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), args.port);
    config.reported_os = args.os.into();
    config.advertise = !args.no_mdns;
    config.advertise_ip = args.ip;

    let receiver = Receiver::bind(config)
        .await
        .context("gagal membuka port atau memulai mDNS")?;
    let addr = receiver.local_addr()?;

    println!(
        "QuickDrop siap menerima sebagai \"{}\"",
        receiver.endpoint().name()
    );
    println!("  Port TCP : {}", addr.port());
    println!("  Folder   : {}", out.display());
    match receiver.control().advertised_names() {
        Some((service, host)) => println!("  mDNS     : {service} ({host})"),
        None => println!("  mDNS     : mati (--no-mdns)"),
    }
    if args.auto_accept {
        println!("  PERINGATAN: --auto-accept aktif, semua transfer diterima tanpa bertanya.");
    }
    println!();
    println!(
        "Di Android: sambungkan ke Wi-Fi yang sama, Bagikan → Quick Share → pilih \"{name}\"."
    );
    println!("Tekan Ctrl+C untuk berhenti.\n");

    let handler = Arc::new(CliHandler {
        auto_accept: args.auto_accept,
        prompt_lock: Arc::new(tokio::sync::Mutex::new(())),
        progress: Mutex::new(HashMap::new()),
    });
    tokio::select! {
        result = receiver.run(handler) => result.context("listener berhenti")?,
        _ = tokio::signal::ctrl_c() => println!("\nBerhenti."),
    }
    Ok(())
}

async fn send(args: SendArgs) -> anyhow::Result<()> {
    let mut files = Vec::new();
    for path in &args.files {
        let data = tokio::fs::read(path)
            .await
            .with_context(|| format!("gagal membaca {}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        files.push(OutgoingFile::new(name, data));
    }
    if files.is_empty() && args.text.is_empty() {
        anyhow::bail!("tidak ada file atau --text untuk dikirim");
    }
    println!("Menghubungi {} ...", args.to);
    let report = qd_quickshare::send_to(args.to, &args.name, files, args.text)
        .await
        .context("pengiriman gagal")?;
    println!("PIN: {}", report.pin);
    if report.accepted {
        println!("Selesai: semua item terkirim.");
    } else {
        println!("Ditolak oleh penerima.");
    }
    Ok(())
}

struct CliHandler {
    auto_accept: bool,
    prompt_lock: Arc<tokio::sync::Mutex<()>>,
    progress: Mutex<HashMap<String, u64>>,
}

pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

impl ReceiverHandler for CliHandler {
    fn on_event(&self, event: ReceiverEvent) {
        match event {
            ReceiverEvent::Connected { peer } => println!("[{peer}] terhubung"),
            ReceiverEvent::Paired {
                peer,
                remote_name,
                pin,
            } => println!("[{peer}] handshake selesai dengan \"{remote_name}\" — PIN {pin}"),
            ReceiverEvent::FileProgress {
                peer,
                name,
                received,
                total,
            } => {
                let percent = (received * 100).checked_div(total).unwrap_or(100);
                let key = format!("{peer}/{name}");
                let mut progress = self.progress.lock().expect("progress lock");
                let last = progress.entry(key).or_insert(0);
                if percent / 10 > *last / 10 || percent == 100 {
                    *last = percent;
                    println!(
                        "[{peer}] {name}: {percent}% ({} / {})",
                        human_size(received),
                        human_size(total)
                    );
                }
            }
            ReceiverEvent::FileSaved {
                peer,
                path,
                dangerous,
                motw_error,
            } => {
                println!("[{peer}] tersimpan: {}", path.display());
                if dangerous {
                    println!(
                        "[{peer}]   PERHATIAN: tipe file ini bisa menjalankan program. Jangan dibuka bila tidak yakin."
                    );
                }
                if let Some(e) = motw_error {
                    println!("[{peer}]   (Mark-of-the-Web gagal ditulis: {e})");
                }
            }
            ReceiverEvent::TextReceived { peer, kind, text } => {
                let label = match kind {
                    TextKind::Url => "URL",
                    TextKind::PhoneNumber => "nomor telepon",
                    TextKind::Address => "alamat",
                    TextKind::Text | TextKind::Unknown => "teks",
                };
                println!("[{peer}] {label} diterima:\n{text}");
            }
            ReceiverEvent::Completed { peer } => println!("[{peer}] transfer selesai\n"),
            ReceiverEvent::Declined { peer } => println!("[{peer}] transfer ditolak\n"),
            ReceiverEvent::Failed { peer, error } => println!("[{peer}] gagal: {error}\n"),
        }
    }

    fn on_request(&self, request: TransferRequest) -> ConsentFuture {
        println!();
        println!(
            "Permintaan dari \"{}\" ({})",
            request.remote_name, request.peer
        );
        println!(
            "  PIN: {}  ← pastikan sama dengan layar Android",
            request.pin
        );
        for file in &request.files {
            let warning = if file.dangerous {
                "  [!] bisa menjalankan program"
            } else {
                ""
            };
            println!(
                "  • {} ({}, {}){warning}",
                file.name,
                human_size(file.size),
                file.mime_type
            );
        }
        for text in &request.texts {
            println!("  • {:?}: {}", text.kind, text.preview);
        }
        if request.ignored_wifi_credentials > 0 {
            println!(
                "  ({} kredensial Wi-Fi diabaikan; QuickDrop tidak menerapkannya)",
                request.ignored_wifi_credentials
            );
        }

        if self.auto_accept {
            println!("  → diterima otomatis (--auto-accept)");
            return Box::pin(async { true });
        }
        let lock = self.prompt_lock.clone();
        Box::pin(async move {
            let _guard = lock.lock().await;
            tokio::task::spawn_blocking(|| {
                print!("Terima? [y/N] (otomatis ditolak setelah 60 detik): ");
                let _ = std::io::stdout().flush();
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line).is_err() {
                    return false;
                }
                matches!(line.trim().to_lowercase().as_str(), "y" | "ya" | "yes")
            })
            .await
            .unwrap_or(false)
        })
    }
}
