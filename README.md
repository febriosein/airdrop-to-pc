# QuickDrop

[![CI](https://github.com/febriosein/airdrop-to-pc/actions/workflows/ci.yml/badge.svg)](https://github.com/febriosein/airdrop-to-pc/actions/workflows/ci.yml)

Berbagi file PC Windows ⇄ Android (Quick Share) dan ⇄ iPhone/iPad/Mac, **tanpa hardware tambahan**.
Rencana lengkap ada di [PLAN.md](PLAN.md). Prioritas saat ini adalah alur iPhone ⇄ PC: rincian dan jadwalnya di [docs/rencana-ios.md](docs/rencana-ios.md). Langkah umum lainnya di [docs/rencana-berikutnya.md](docs/rencana-berikutnya.md).

> Status: **Fase 0 (spike kelayakan) dan awal fase I-1 (fondasi).** Kode di repo ini adalah prototipe, belum produk. Dengan iPhone sungguhan baru dicoba: membuka halaman lewat QR dan mengunduh foto dari PC. Alur lainnya baru diuji di browser desktop.

## Struktur

| Folder | Isi |
|---|---|
| `crates/qd-security` | Penanganan file masuk yang aman: sanitasi nama, file sementara, Mark-of-the-Web |
| `crates/qd-quickshare` | Protokol Quick Share: UKEY2, kanal terenkripsi, mDNS, penerima, pengirim uji |
| `crates/qd-iosbridge` | Jembatan HTTP untuk iPhone/iPad: Pintasan dan halaman Safari via QR |
| `crates/qd-ble` | Bluetooth LE: klasifikasi iklan, scan, dan uji publish (WinRT) |
| `crates/qd-direct` | Mode langsung: hotspot Wi-Fi Direct legacy dari PC (WinRT) |
| `crates/qd-ipc` | Protokol kendali daemon ⇄ klien: JSON per baris lewat named pipe |
| `crates/qd-daemon` | Layanan latar: Quick Share + jembatan iPhone, persetujuan, kiriman, visibilitas |
| `crates/qd-fuzz` | Badan fuzzing untuk parser dan sesi penerima (dipakai `fuzz/` dan uji asap) |
| `fuzz/` | Target cargo-fuzz (nightly, Linux) |
| `apps/qd-cli` | CLI `qd` untuk spike dan pengujian |
| `docs/spikes` | Hasil dan panduan uji setiap spike Fase 0 |
| `docs/adr` | Catatan keputusan arsitektur |

## Build & test

Butuh Rust stable (MSVC). Tidak butuh `protoc`.

```powershell
cargo test --workspace
```

```powershell
cargo clippy --workspace --all-targets -- -D warnings
```

CI GitHub Actions menjalankan pemeriksaan yang sama di Windows, test crate protokol di Linux, dan fuzzing (cargo-fuzz) setiap push dan setiap hari. Detail target fuzz dan temuannya: [docs/fuzzing.md](docs/fuzzing.md).

## Layanan latar (daemon)

Satu proses untuk Android dan iPhone sekaligus. Jalankan di satu terminal:

```powershell
cargo run --release -p qd-cli -- daemon
```

Lalu kendalikan dari terminal lain dengan `target\release\qd.exe`:

| Perintah | Guna |
|---|---|
| `qd status` | Keadaan daemon, termasuk berapa halaman QuickDrop yang sedang terbuka di iPhone |
| `qd pair` | QR sekali pakai untuk menghubungkan iPhone (berlaku 5 menit) |
| `qd devices` | iPhone yang terhubung; `--revoke <n>` untuk mencabut satu perangkat |
| `qd push <file>` | Tawarkan file ke iPhone (PC → iPhone) |
| `qd drops` | Kiriman aktif dan statusnya (menunggu, diunduh sebagian, sudah diunduh); `--remove <n>` untuk menarik |
| `qd visibility 10min` | Buat PC terlihat di Quick Share Android (`off`, `10min`, `always`) |
| `qd pending`, `qd accept <n>`, `qd reject <n>` | Transfer yang menunggu jawaban |
| `qd activity --follow` | Riwayat dan kejadian baru |
| `qd stop` | Hentikan daemon |

Pengaturan ada di `%APPDATA%\QuickDrop\config.toml`. Quick Share tersembunyi secara default. Setiap iPhone mendapat tokennya sendiri dan bisa dicabut terpisah.

Dari halaman web, file dikirim per potongan: kalau koneksi terputus (layar terkunci, Wi-Fi berpindah, PC dimulai ulang), unggahan dilanjutkan sendiri dari posisi terakhir. Kalau halamannya yang dimuat ulang atau dimatikan iOS, unggahan itu tampil di daftar "Belum selesai": pilih file yang sama sekali lagi, dan hanya sisanya yang dikirim. Ini sudah diuji di browser desktop, belum di Safari iPhone. File yang persis sama tidak disimpan dua kali, dan kiriman yang tidak muat di disk ditolak sejak awal (`keep_free_mb` di pengaturan, default 1024).

Ke arah sebaliknya, kiriman dari `qd push` muncul sendiri di halaman yang sedang terbuka di iPhone, tanpa memuat ulang, dan `qd push` memberi tahu bila ada halaman yang terbuka. Kiriman berisi beberapa file bisa diambil sekaligus lewat "Unduh semua (.zip)"; arsipnya dialirkan langsung, tanpa file sementara di PC. Kiriman dianggap selesai setelah semua filenya terkirim utuh. Status "tersimpan di <nama iPhone>" baru muncul bila ponsel mengonfirmasi lewat API (tugas Pintasan "Ambil dari PC", yang belum dirilis). Semua ini sudah diuji di browser desktop, belum di Safari iPhone.

Rancangan dan keamanannya: [ADR 0004 (daemon)](docs/adr/0004-daemon-dan-ipc.md), [ADR 0005 (pairing)](docs/adr/0005-pairing-per-perangkat.md), [ADR 0006 (unggahan)](docs/adr/0006-unggahan-resumable.md), [ADR 0007 (kiriman dan zip)](docs/adr/0007-kiriman-v2-dan-zip.md), [threat model](docs/threat-model.md).

## Menerima file dari Android (tanpa daemon)

```powershell
cargo run --release -p qd-cli -- receive
```

Panduan lengkap dan pemecahan masalah: [docs/spikes/S0.1-quickshare-lan.md](docs/spikes/S0.1-quickshare-lan.md).

## Berbagi dengan iPhone/iPad (tanpa daemon)

```powershell
cargo run --release -p qd-cli -- bridge
```

Pindai QR di terminal dengan Kamera iPhone, atau buat Pintasan "Kirim ke PC". Panduan lengkap: [docs/spikes/S0.2-S0.3-iphone.md](docs/spikes/S0.2-S0.3-iphone.md).

## Alat spike lainnya

| Perintah | Spike |
|---|---|
| `qd mdns-sniff --query` | [S0.5](docs/spikes/S0.5-mdns-sniff.md): apakah AirDrop iPhone memakai Wi-Fi biasa |
| `qd ble-scan`, `qd ble-publish-test` | [S0.4](docs/spikes/S0.4-ble.md): Bluetooth LE di Windows |
| `qd hotspot` | [S0.7](docs/spikes/S0.7-hotspot.md): hotspot Wi-Fi Direct dari PC |
| `qd bridge --lab` | [S1](docs/spikes/S1-lab-ios.md): lab iOS, satu sesi untuk menguji semua asumsi iPhone |

Urutan uji yang disarankan ada di [docs/spikes/README.md](docs/spikes/README.md).

## Merek dagang

Quick Share adalah merek Google LLC/Samsung. AirDrop, iPhone, iPad, dan Mac adalah merek Apple Inc. Proyek ini tidak berafiliasi dengan mereka.
