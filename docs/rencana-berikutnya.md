# Rencana Pengembangan Berikutnya

| | |
|---|---|
| Disusun | 21 Desember 2026 |
| Cakupan | Dari sekarang sampai v1.0 beta. Fase 0 tuntas → Fase 1–4 rinci, Fase 5–7 ringkas |
| Rencana induk | [PLAN.md](../PLAN.md) (arsitektur, keamanan, legal). Dokumen ini menggantikan **jadwal** di PLAN.md §6 |

> **Perubahan prioritas (22 Des 2026): jalur iOS ⇄ PC didahulukan.** Rincian dan jadwal barunya ada di [rencana-ios.md](rencana-ios.md). Dokumen itu menggantikan §5 (Fase 3) dan jadwal §8 di sini. Fase 1 tetap berlaku (dengan tambahan untuk iOS), dan Fase 2 (kirim ke Android) dikerjakan setelah beta iOS. Gerbang G0 bergeser ke 5 Januari 2027.

---

## 1. Posisi saat ini

| Area | Status |
|---|---|
| Quick Share (Android → PC) | Penerima lengkap: mDNS, UKEY2, kanal terenkripsi, persetujuan, file/teks/URL. Pengirim hanya untuk uji |
| iPhone/iPad | Jembatan HTTP: halaman Safari via QR + Shortcut. Satu token bersama |
| Alat spike | `mdns-sniff`, `ble-scan`, `ble-publish-test`, `hotspot` siap |
| S0.8 driver kustom | Selesai: **No-Go** ([ADR 0003](adr/0003-tidak-membuat-driver-wifi-kustom.md)) |
| Kualitas | 59 test, clippy `-D warnings` bersih, 4 target fuzz |
| CI | Push: semua job lulus. **Fuzz harian 20 Des: gagal**, fuzzer menemukan input yang membuat crash (lihat §2.1) |
| Uji dengan ponsel sungguhan | **Belum dilakukan.** Semua hasil di atas berasal dari uji otomatis dan browser desktop |

**Celah yang sudah diketahui di kode** (dikerjakan di fase yang disebutkan):

| Celah | Lokasi | Fase |
|---|---|---|
| Penerima Quick Share menulis ke disk langsung di tugas async. Disk lambat bisa membuat sesi lain tersendat | [receiver.rs:747](../crates/qd-quickshare/src/receiver.rs) | 1 |
| PC tidak bisa membatalkan transfer yang sedang berjalan | `receiver.rs` | 1 |
| Penerima selalu terlihat selama berjalan. Belum ada mode "Off / 10 menit / Selalu" | `receiver.rs`, `mdns.rs` | 1 |
| Pengirim memuat seluruh file ke memori | [sender.rs:41](../crates/qd-quickshare/src/sender.rs) | 2 |
| Jembatan iPhone memakai satu token bersama yang tampil di QR, tanpa daftar perangkat atau pencabutan per perangkat | `qd-iosbridge` | 3 |
| Parser HTTP jembatan belum di-fuzz | `qd-fuzz` | 3 |
| Action GitHub masih versi Node.js 20 (peringatan deprecation di CI) | `.github/workflows/ci.yml` | P0 |

---

## 2. Prioritas 0 — minggu ini (22–28 Des 2026)

### 2.1 Perbaiki crash yang ditemukan fuzzer harian

> **Status: selesai.** Diperbaiki di commit `39f02c9`, dan fuzz harian CI 21 Des 2026 (10 menit per target) lulus pada commit itu. Test regresi dan [docs/fuzzing.md](fuzzing.md) sudah diperbarui.

**Bug (terkonfirmasi lokal):** `sanitize_file_name("CON" + 197 spasi + "zzz")` menghasilkan `CON`, nama perangkat yang dilarang Windows.

- **Penyebab:** pengecekan nama terlarang dilakukan *sebelum* nama dipotong ke 200 karakter. Pemotongan lalu membuang `zzz`, dan pemangkasan spasi di akhir menyisakan `CON`.
- **Dampak:** file kiriman bisa gagal disimpan, atau Windows memperlakukan namanya sebagai perangkat. Pengirim jahat bisa memicu ini dengan sengaja.
- **Perbaikan:** cek nama terlarang sekali lagi setelah pemotongan dan pemangkasan. Bila perlu, beri awalan `_`, lalu potong dan pangkas ulang.
- **Selesai bila:**
  - Test regresi masuk `file_name_regressions`.
  - [docs/fuzzing.md](fuzzing.md) mencatat temuan ini.
  - Fuzz manual (`workflow_dispatch`, 600 detik) hijau.
- **Catatan:** log CI butuh login GitHub, jadi belum dipastikan 100% bahwa ini input yang ditemukan fuzzer. Untuk memastikan, unduh artifact `fuzz-artifacts` dari [run 50596781811](https://github.com/febriosein/airdrop-to-pc/actions/runs/50596781811) dan putar ulang. Kalau run manual setelah perbaikan masih merah, input itu wajib dianalisis.

### 2.2 Perawatan CI

- Naikkan `actions/checkout`, `actions/cache`, `actions/upload-artifact` ke versi yang memakai Node.js 24.
- Tambahkan `cargo-deny` (lisensi & advisory keamanan dependensi), sesuai PLAN.md §4.4.
- Saran untuk Anda di GitHub: aktifkan *branch protection* di `main` (CI wajib hijau sebelum merge).

### 2.3 Uji dengan perangkat (oleh Anda)

Sekitar 1 jam, dengan urutan di [spikes/README.md](spikes/README.md). Tempel output terminal ke sesi Claude; tabel hasil akan diisi dari situ.

### 2.4 Gerbang G0 (target: 29 Des 2026)

Hasil uji menentukan bentuk Fase 1–4:

| Hasil spike | Dampak ke rencana |
|---|---|
| **S0.1 lulus** (Android → PC) | Lanjut sesuai rencana |
| S0.1 gagal, lulus dengan `--os linux` | Jadikan `Linux` nilai default; catat di ADR |
| S0.1 gagal total | Fase 2 dimulai dengan analisis *packet capture*. Fase 1 tetap jalan |
| **S0.2 lulus** (Shortcut) | Fase 3 berfokus pada Shortcut |
| S0.2 gagal di `.local`, lulus dengan IP | Shortcut memakai IP, dan halaman web menampilkan IP terbaru; tambah fitur "perbarui alamat" |
| S0.2 gagal total, S0.3 lulus | Kanal iPhone hanya lewat Safari. Fase 3 lebih pendek |
| **S0.4:** publish `FE2C` diizinkan **dan** memicu Android | Kirim ke Android (Fase 2) memakai pemicu BLE |
| S0.4: publish ditolak atau tidak memicu | Kirim ke Android hanya saat panel Quick Share Android terbuka. Catat sebagai batasan |
| **S0.5:** tidak ada `_airdrop._tcp` di LAN | Sesuai dugaan; jalur AirDrop iPhone resmi ditutup |
| **S0.7:** hotspot `Started` dan iPhone bisa bergabung | Mode langsung masuk Fase 4 |
| S0.7 gagal | Mode langsung diganti panduan Mobile Hotspot Windows; Fase 4 lebih pendek |

---

## 3. Fase 1 — Fondasi produk (3 minggu, ±30 Des 2026 – 19 Jan 2027)

**Tujuan:** dari kumpulan perintah CLI menjadi satu layanan latar (daemon) yang bisa dikendalikan UI mana pun.

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 1.1 | **Penulisan file async yang aman.** Satu pembungkus bersama di atas `IncomingFile` yang menulis di thread blocking (pola yang sudah dipakai jembatan iPhone). Penerima Quick Share memakainya | Test beban: 3 transfer bersamaan + disk lambat tiruan, sesi lain tidak tersendat |
| 1.2 | **`qd-core`: model transfer bersama.** Satu model `Transfer` (kanal, arah, item, status, progres) untuk Quick Share dan jembatan iPhone, dengan event bus | Kedua kanal menghasilkan event dengan model yang sama |
| 1.3 | **Batalkan dari PC.** Transfer berjalan bisa dibatalkan; file sementara dibersihkan; pengirim diberi tahu | Test: batal di tengah file 50 MB, tidak ada `.qdpart` tertinggal |
| 1.4 | **Visibilitas: Off / 10 menit / Selalu.** Iklan mDNS dinyalakan dan dimatikan sesuai mode. Default Off | Test: setelah 10 menit iklan berhenti, koneksi baru ditolak |
| 1.5 | **`quickdrop-daemon`.** Satu proses menjalankan penerima Quick Share + jembatan iPhone. Konfigurasi `%APPDATA%\QuickDrop\config.toml` (nama, folder, visibilitas, port). Satu instance saja. Log ke `%LOCALAPPDATA%\QuickDrop\logs` dengan data sensitif disensor | Daemon jalan, menerima dari Android dan iPhone sekaligus |
| 1.6 | **`qd-ipc`.** Named pipe dengan ACL hanya untuk pengguna saat ini, protokol JSON berversi. Perintah: status, visibilitas, daftar transfer, terima/tolak, batal. `qd` menjadi klien: `qd status`, `qd accept <id>` | Persetujuan transfer bisa diberikan dari terminal lain |
| 1.7 | **Threat model** (`docs/threat-model.md`, STRIDE) dan **ADR 0004** (desain daemon + IPC) | Dokumen ditinjau dan di-commit |
| 1.8 | **Fuzz IPC.** Parser pesan named pipe masuk `qd-fuzz` | Target baru jalan di CI |

**Keputusan yang dibutuhkan sebelum akhir Fase 1:** lisensi, dukungan Windows 10, dan framework UI (lihat §8).

---

## 4. Fase 2 — Quick Share lengkap: kirim ke Android (4 minggu, ±20 Jan – 16 Feb 2027) → M1

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 2.1 | **Menemukan Android.** Browse mDNS `_FC9F5ED42C8A._tcp`, baca nama dan tipe perangkat dari TXT `n`. Pemicu BLE `FE2C` bila S0.4 mengizinkan | Android muncul ≤ 5 detik pada ≥ 90% percobaan |
| 2.2 | **Pengirim streaming dari disk.** File dibaca per chunk (bukan dimuat utuh ke memori); progres; batal; banyak file; teks & URL | Kirim video 4 GB dengan memori daemon < 100 MB |
| 2.3 | **Ketahanan penerima.** Cek ruang disk sebelum menerima (jawab `NOT_ENOUGH_SPACE`); transfer bersamaan; file > 4 GB | Test untuk tiap kasus |
| 2.4 | **Interop.** Matriks Pixel, Samsung, dan satu merek lain; versi aplikasi Quick Share dicatat di `docs/interop.md` | 20 transfer beruntun tanpa gagal di ≥ 2 merek |
| 2.5 | **Fuzz sisi pengirim** (jawaban penerima jahat) + korpus awal dari sesi nyata | Target baru jalan di CI |

Ditunda ke v1.x: *bandwidth upgrade* Quick Share lewat Wi-Fi Direct/hotspot.

---

## 5. Fase 3 — Kanal iPhone menjadi produk (3 minggu, ±17 Feb – 9 Mar 2027) → M2

> Bagian ini digantikan oleh [rencana-ios.md](rencana-ios.md), yang lebih rinci dan dikerjakan lebih awal. Tabel di bawah dipertahankan sebagai catatan.

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 3.1 | **Pairing per perangkat.** QR hanya membawa kode pairing sekali pakai yang kedaluwarsa dalam 5 menit, ditukar dengan token khusus perangkat itu. Token disimpan sebagai hash. Daftar perangkat dan pencabutan lewat IPC | Screenshot QR lama tidak bisa dipakai; mencabut satu iPhone tidak mengganggu yang lain |
| 3.2 | **Distribusi Shortcut.** "Kirim ke PC" dan "Ambil dari PC" dibagikan lewat tautan iCloud dengan *Import Questions* (alamat + token) | Setup dari nol ≤ 2 menit |
| 3.3 | **Kirim dari PC ke iPhone.** Antrean outbox yang bisa diisi dari daemon; halaman Safari memberi tahu ada kiriman baru; item kedaluwarsa otomatis | File dari PC sampai di Files/Photos iPhone |
| 3.4 | **Halaman Safari.** Progres multi-file, ulangi yang gagal, upload video ≥ 1 GB | Video 1 GB terkirim ≥ 10 MB/s |
| 3.5 | **Alamat PC berubah.** Perilaku mengikuti hasil S0.2 (`.local` atau IP + pembaruan) | Pindah Wi-Fi tidak merusak Shortcut |
| 3.6 | **Fuzz jembatan HTTP.** Handler dijalankan dalam proses dengan request acak (multipart, header, path) | Target baru jalan di CI |

---

## 6. Fase 4 — Mode langsung dan Mac (2–3 minggu, ±10–30 Mar 2027) → M3 "MVP terintegrasi"

| # | Pekerjaan | Catatan |
|---|---|---|
| 4.1 | **Hotspot di daemon.** Nyala saat dibutuhkan, mati otomatis bila menganggur | Tergantung S0.7 |
| 4.2 | **Firewall untuk adapter hotspot.** Windows cenderung menganggap jaringan hotspot sebagai *Public*; perlu aturan khusus yang terbatas | Butuh admin sekali saat instalasi |
| 4.3 | **Alur dua QR:** QR Wi-Fi untuk bergabung, lalu QR halaman QuickDrop | Diuji dengan iPhone dan Android |
| 4.4 | **(Opsional) AirDrop Mac via LAN** (`qd-airdrop`: `/Discover`, `/Ask`, `/Upload`, bplist, DVZip, CPIO aman) | Hanya bila S0.6 lulus **dan** Mac penting bagi pengguna. Pekerjaan besar (±4 minggu) |

---

## 7. Fase 5–7 (ringkas, rincian di PLAN.md)

| Fase | Isi | Perkiraan |
|---|---|---|
| **5. UI** | Tray, pemilih perangkat (Android, iPhone, Mac), notifikasi terima/tolak, riwayat, pengaturan, QR pairing, Share target Windows, menu klik kanan "Kirim dengan QuickDrop" | 6 minggu. Bisa mulai paralel setelah Fase 1 (IPC) bila ada 2 developer |
| **6. Hardening** | Kampanye fuzz panjang, uji konkurensi & DoS, review threat model, review eksternal bila ada anggaran | 3 minggu |
| **7. Beta** | Installer MSIX bertanda tangan, auto-update, dokumentasi, beta 20–50 pengguna | 4 minggu |

---

## 8. Jadwal

> Jadwal ini digantikan oleh [rencana-ios.md §17](rencana-ios.md#17-tahapan-kerja). Diagram di bawah menunjukkan urutan sebelum jalur iOS didahulukan.

```mermaid
gantt
    title QuickDrop — jadwal dari 22 Des 2026 (estimasi, 1–2 developer)
    dateFormat YYYY-MM-DD
    axisFormat %d %b
    section Sekarang
    P0 perbaikan fuzz + CI          :p0, 2026-12-22, 4d
    Uji perangkat (Anda)            :u0, 2026-12-22, 7d
    Gerbang G0                      :milestone, g0, 2026-12-29, 0d
    section Produk inti
    F1 Fondasi (daemon, IPC)        :f1, 2026-12-30, 21d
    F2 Quick Share lengkap (M1)     :f2, after f1, 28d
    F3 Kanal iPhone (M2)            :f3, after f2, 21d
    F4 Mode langsung (M3)           :f4, after f3, 18d
    section UI & rilis
    F5 UI (paralel bila 2 dev)      :f5, after f1, 42d
    F6 Hardening                    :f6, after f4, 21d
    F7 Beta (M4)                    :f7, after f6, 28d
```

| Milestone | 2 developer | 1 developer |
|---|---|---|
| G0 | 29 Des 2026 | 29 Des 2026 |
| M1: Android ⇄ PC | pertengahan Feb 2027 | pertengahan Feb 2027 |
| M2: iPhone ⇄ PC tanpa aplikasi | awal Mar 2027 | awal Mar 2027 |
| M3: MVP terintegrasi | akhir Mar 2027 | akhir Mar 2027 |
| M4: v1.0 beta | ±pertengahan Mei 2027 | ±akhir Jun 2027 (UI baru dimulai setelah F4) |

Estimasi ini belum memperhitungkan masalah yang mungkin muncul dari uji perangkat. Revisi setelah G0.

---

## 9. Keputusan yang dibutuhkan

| # | Keputusan | Batas waktu | Rekomendasi |
|---|---|---|---|
| K1 | **Lisensi repo** | Secepatnya (repo sudah di GitHub tanpa lisensi) | Apache-2.0 (ada klausul paten) atau MIT |
| K2 | Dukungan Windows 10 | Akhir Fase 1 | *Best effort*: API WinRT yang dipakai tersedia di Windows 10, tapi uji utama di Windows 11 |
| K3 | Framework UI | Akhir Fase 1 | Tauri v2 (satu ekosistem Rust). WinUI 3 bila tampilan native Windows 11 lebih penting |
| K4 | AirDrop Mac via LAN (4.4) | Setelah S0.6 | Hanya bila ada pengguna Mac yang membutuhkan |
| K5 | Sertifikat code signing | Sebelum Fase 7 | Azure Trusted Signing atau sertifikat OV; tanpa itu SmartScreen memperingatkan setiap instalasi |
| K6 | Nama produk | Sebelum Fase 7 | Hindari kata "AirDrop" dan "Quick Share" |

---

## 10. Cara kerja

- **Satu branch per pekerjaan**, pull request ke `main`, CI wajib hijau sebelum merge.
- **Setiap keputusan arsitektur → ADR** di `docs/adr/`.
- **Temuan fuzz** ditangani dalam 1–2 hari:
  1. Unduh artifact `fuzz-artifacts` dari run yang gagal.
  2. Putar ulang: `cargo +nightly fuzz run <target> <file>`.
  3. Tambahkan test regresi di `crates/qd-fuzz/tests/smoke.rs`.
  4. Perbaiki, lalu catat di [docs/fuzzing.md](fuzzing.md).
- **Akhir tiap fase:** laporan singkat di `docs/`, tag git (`v0.1.0-f1`, …), dan pembaruan tabel status di dokumen ini.
