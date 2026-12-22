//! `qd bridge`: HTTP bridge for iPhone/iPad (spikes S0.2 and S0.3).

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use crate::human_size;
use anyhow::Context;
use qd_daemon::config::{bridge_token_path, is_valid_token, load_or_create_bridge_token};
use qd_iosbridge::{
    Bridge, BridgeConfig, BridgeEvent, BridgeHandler, ConsentFuture, DEFAULT_PORT, UploadRequest,
};

#[derive(clap::Args)]
pub struct BridgeArgs {
    /// Nama PC yang tampil di iPhone (default: nama komputer)
    #[arg(long)]
    name: Option<String>,
    /// Folder penyimpanan (default: Downloads\QuickDrop)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Port TCP. Tetap sama agar Pintasan tidak perlu diubah.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
    /// Alamat IPv4 untuk QR (default: alamat LAN pertama)
    #[arg(long)]
    ip: Option<Ipv4Addr>,
    /// Hanya dengarkan di alamat ini, mis. 127.0.0.1 untuk uji lokal
    #[arg(long)]
    bind: Option<IpAddr>,
    /// File di PC yang boleh diunduh iPhone (boleh berulang)
    #[arg(long)]
    share: Vec<PathBuf>,
    /// Tanya dulu sebelum menerima setiap upload
    #[arg(long)]
    confirm: bool,
    /// Buat token baru. iPhone yang sudah dipasangkan harus memindai ulang QR.
    #[arg(long)]
    new_token: bool,
    /// Pakai token ini tanpa menyimpannya (untuk pengujian)
    #[arg(long)]
    token: Option<String>,
    /// Jangan umumkan nama .local lewat mDNS
    #[arg(long)]
    no_mdns: bool,
    /// Mode lab: halaman uji iOS (/lab) untuk spike S1.x. Hanya untuk pengujian.
    #[arg(long)]
    lab: bool,
    /// File hasil lab (JSON per baris)
    #[arg(long, default_value = "qd-lab-hasil.jsonl")]
    lab_results: PathBuf,
}

pub async fn run(args: BridgeArgs, default_out: PathBuf) -> anyhow::Result<()> {
    let name = args
        .name
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "PC QuickDrop".to_string());
    let out = args.out.unwrap_or(default_out);
    let token = match args.token {
        Some(token) if is_valid_token(&token) => token,
        Some(_) => anyhow::bail!("--token minimal 22 karakter [A-Za-z0-9_-]"),
        // The same token file the daemon uses, so a paired iPhone works with both.
        None => load_or_create_bridge_token(&bridge_token_path(), args.new_token)
            .context("gagal membaca atau membuat token")?,
    };

    let mut config = BridgeConfig::new(name.clone(), out.clone(), token.clone());
    config.bind_addr = SocketAddr::new(
        args.bind.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        args.port,
    );
    if args.no_mdns {
        config.hostname = None;
    }
    config.confirm_uploads = args.confirm;
    config.outbox = args.share;
    // Resolve now, so the path printed below is where results really go.
    let lab_results = args
        .lab
        .then(|| std::path::absolute(&args.lab_results).unwrap_or(args.lab_results.clone()));
    config.lab = lab_results.clone();

    let handler = Arc::new(CliBridgeHandler {
        prompt_lock: Arc::new(tokio::sync::Mutex::new(())),
    });
    let bridge = Bridge::bind(config, handler)
        .await
        .context("gagal membuka port atau memulai mDNS (port sudah dipakai?)")?;
    let port = bridge.local_addr()?.port();

    let lan_ips = qd_iosbridge::lan_ipv4_addrs();
    let qr_ip = args.ip.or(match args.bind {
        Some(IpAddr::V4(ip)) if !ip.is_unspecified() => Some(ip),
        _ => lan_ips.first().copied(),
    });

    println!("Jembatan iPhone QuickDrop siap (\"{name}\")");
    println!("  Folder        : {}", out.display());
    if let Some(base) = bridge.shortcut_base_url() {
        println!("  URL Pintasan  : {base}/api/v1/upload");
    }
    match args.bind {
        // Bound to one address: only that one is reachable.
        Some(ip) if !ip.is_unspecified() => println!("  Alamat        : http://{ip}:{port}"),
        _ => {
            for ip in &lan_ips {
                println!("  Alamat IP     : http://{ip}:{port}");
            }
        }
    }
    println!("  Authorization : Bearer {token}");
    if args.confirm {
        println!("  Mode          : tanya sebelum setiap upload");
    } else {
        println!("  Mode          : iPhone yang memegang token langsung diterima");
    }
    println!();

    if let Some(results) = &lab_results {
        println!("MODE LAB AKTIF — hanya untuk pengujian di Wi-Fi tepercaya.");
        println!("  Hasil dicatat ke : {}", results.display());
        println!("  File yang diunggah otomatis bisa diunduh lagi oleh iPhone.\n");
    }
    match qr_ip {
        Some(ip) => {
            let (path, what) = if lab_results.is_some() {
                ("lab", "halaman lab")
            } else {
                ("", "halaman QuickDrop")
            };
            let page = format!("http://{ip}:{port}/{path}#t={token}");
            println!("Pindai QR ini dengan Kamera iPhone (Wi-Fi yang sama) untuk membuka {what}:");
            crate::print_qr(&page);
            println!("Atau buka manual: {page}\n");
        }
        None => println!("Tidak ada alamat LAN IPv4. Sambungkan PC ke Wi-Fi.\n"),
    }
    println!("Tekan Ctrl+C untuk berhenti.\n");

    tokio::select! {
        result = bridge.run() => result.context("server berhenti")?,
        _ = tokio::signal::ctrl_c() => println!("\nBerhenti."),
    }
    Ok(())
}

struct CliBridgeHandler {
    prompt_lock: Arc<tokio::sync::Mutex<()>>,
}

impl BridgeHandler for CliBridgeHandler {
    fn on_event(&self, event: BridgeEvent) {
        match event {
            BridgeEvent::UploadStarted { peer, name, size } => {
                let size = size.map(human_size).unwrap_or_else(|| "ukuran ?".into());
                println!("[{peer}] menerima {name} ({size}) ...");
            }
            BridgeEvent::FileSaved {
                peer,
                path,
                bytes,
                duplicate: true,
                ..
            } => println!(
                "[{peer}] sudah ada, tidak disimpan lagi: {} ({})",
                path.display(),
                human_size(bytes)
            ),
            BridgeEvent::FileSaved {
                peer,
                path,
                bytes,
                seconds,
                dangerous,
                motw_error,
                ..
            } => {
                // Zero means unknown: the upload was begun before a restart.
                let timing = if seconds > 0.0 {
                    let rate = human_size((bytes as f64 / seconds) as u64);
                    format!(", {seconds:.1} dtk, {rate}/s")
                } else {
                    String::new()
                };
                println!(
                    "[{peer}] tersimpan: {} ({}{timing})",
                    path.display(),
                    human_size(bytes)
                );
                if dangerous {
                    println!("[{peer}]   PERHATIAN: tipe file ini bisa menjalankan program.");
                }
                if let Some(e) = motw_error {
                    println!("[{peer}]   (Mark-of-the-Web gagal ditulis: {e})");
                }
            }
            BridgeEvent::UploadFailed { peer, name, error } => {
                println!("[{peer}] upload {name} gagal: {error}")
            }
            BridgeEvent::UploadDeclined { peer } => println!("[{peer}] upload ditolak"),
            BridgeEvent::TextReceived { peer, text } => {
                println!("[{peer}] teks diterima:\n{text}\n")
            }
            BridgeEvent::DownloadStarted { peer, name, size } => {
                println!("[{peer}] mengunduh {name} ({})", human_size(size))
            }
            BridgeEvent::AuthFailed { peer } => {
                println!(
                    "[{peer}] PERINGATAN: permintaan dengan token atau kode pairing yang salah ditolak"
                )
            }
            BridgeEvent::LabReport {
                peer,
                kind,
                summary,
            } => println!("[{}] LAB {kind}: {summary}", peer.ip()),
            BridgeEvent::DropFetched { id } => println!("kiriman #{id}: semua file sudah diunduh"),
            BridgeEvent::DropConfirmed { id, .. } => println!("kiriman #{id} tersimpan di iPhone"),
            BridgeEvent::DevicePaired { peer, id, name } => {
                println!(
                    "[{}] \"{name}\" terhubung sebagai perangkat #{id}",
                    peer.ip()
                )
            }
        }
    }

    fn confirm_upload(&self, request: UploadRequest) -> ConsentFuture {
        let lock = self.prompt_lock.clone();
        Box::pin(async move {
            let _guard = lock.lock().await;
            tokio::task::spawn_blocking(move || {
                let size = request.size.map(human_size).unwrap_or_else(|| "?".into());
                print!(
                    "\n[{}] ingin mengirim {} ({size}). Terima? [y/N]: ",
                    request.peer, request.description
                );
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
