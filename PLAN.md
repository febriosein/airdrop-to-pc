# QuickDrop — Rencana Pengembangan

**Berbagi file PC Windows ⇄ Android (Quick Share) dan ⇄ iPhone/iPad/Mac, tanpa hardware tambahan**

| | |
|---|---|
| Versi dokumen | 1.1 (draft untuk keputusan) |
| Tanggal | 19 Desember 2026 |
| Nama kerja | QuickDrop (nama final belum ditetapkan, lihat §9) |
| Platform target | Windows 11 (Windows 10 22H2 bila memungkinkan) |
| Syarat utama | **Tanpa hardware tambahan.** Hanya PC, iPhone, dan Android yang sudah ada |

> **Perubahan dari v1.0:** syarat baru "tanpa hardware tambahan". Dongle Wi-Fi USB, helper WSL2/VM, dan bridge box dihapus. AirDrop asli ke iPhone dipindah dari target v1 ke **jalur riset** (§6 Fase 8). Kanal iPhone di v1 memakai fitur bawaan iOS: Pintasan (Shortcuts) di Share Sheet dan halaman web lewat QR.

---

## 0. Ringkasan eksekutif

**Tujuan:** satu aplikasi Windows untuk kirim/terima file dengan **Android lewat Quick Share** dan dengan **iPhone/iPad/Mac**, memakai hanya hardware yang sudah ada di PC.

**Kenyataan teknis yang harus diterima sejak awal:**

1. **AirDrop asli ke iPhone (PC muncul di daftar AirDrop) belum bisa dilakukan di Windows tanpa hardware tambahan.**
   - AirDrop berjalan di atas **AWDL**, jaringan Wi-Fi peer-to-peer milik Apple.
   - Untuk AWDL, aplikasi harus bisa mengirim dan menerima frame Wi-Fi mentah (*monitor mode + frame injection*). **Driver Realtek di Windows tidak menyediakan itu.**
   - WSL2 tidak bisa mengakses kartu Wi-Fi PCIe bawaan, dan Windows 11 Home tidak punya Hyper-V untuk *passthrough*.
   - Satu-satunya jalan tanpa hardware adalah **menulis driver Wi-Fi Windows sendiri** untuk chip Wi-Fi PC ini. Itu proyek riset berat, jadi dipisah sebagai jalur R&D.
2. **Chip Wi-Fi PC Anda (Realtek RTL8852BE) tercatat bisa AWDL di Linux** (proyek owly, driver `rtw89`). Artinya **hambatannya adalah driver Windows, bukan chip.** Ini membuat jalur R&D driver tidak mustahil, hanya mahal.
3. **Quick Share (Android ⇄ PC) bisa 100% software.** Protokolnya sudah terdokumentasi publik, jadi bagian ini tidak berubah.
4. **iPhone tetap bisa dilayani tanpa hardware dan tanpa instal aplikasi**, lewat fitur bawaan iOS:
   - **Pintasan (Shortcut) di Share Sheet:** Bagikan → "Kirim ke PC". Rasanya mirip AirDrop, hanya lewat Wi-Fi yang sama.
   - **Halaman web via QR:** pindai QR di layar PC, lalu upload/download dari Safari.
5. **Mac bisa memakai AirDrop sungguhan lewat jaringan LAN**, setelah pengaturan sekali di Mac (`BrowseAllInterfaces`). Ini eksperimen yang perlu dibuktikan di macOS 26.

**Arah v1 (semuanya tanpa hardware tambahan):**

| Pasangan | Cara | Status |
|---|---|---|
| Android ⇄ PC | Quick Share native (mDNS + BLE + Wi-Fi LAN) | Target utama |
| iPhone/iPad → PC | Pintasan di Share Sheet → HTTP ke PC | Target utama |
| PC → iPhone/iPad | Halaman web via QR, atau Pintasan "Ambil dari PC" | Target utama |
| Tanpa router/Wi-Fi bersama | PC membuat hotspot Wi-Fi Direct sendiri, ponsel bergabung lewat QR | Target v1 (spike dulu) |
| Mac ⇄ PC | AirDrop asli lewat LAN (`BrowseAllInterfaces`) | Eksperimen |
| iPhone ⇄ PC via AirDrop asli | Driver Wi-Fi kustom untuk RTL8852BE | **Riset (Fase 8)** |

**Estimasi:** MVP (Quick Share + kanal iPhone) **sekitar 3,5 bulan**, v1.0 beta **sekitar 6–7 bulan** untuk 1–2 developer. Lebih cepat dari v1.0 karena tidak ada backend AWDL.

---

## 1. Latar belakang

### 1.1 Yang Google lakukan di Android

- **20 Nov 2025:** Quick Share mendukung AirDrop, dimulai di Pixel 10. Kini sudah meluas ke Pixel 8a/9/10, Galaxy S24–S26, Z Fold/Flip 6–7, Xiaomi 17T Pro, OnePlus 15, OPPO Find X9/N6, HONOR Magic V6, vivo X300 Ultra, dan lainnya.
- Koneksinya peer-to-peer langsung. Intinya ditulis dalam **Rust** dan diaudit **NetSPI**. **Tidak ada kerja sama dengan Apple.**
- Hanya mode iPhone **"Semua Orang selama 10 Menit"** yang didukung.
- Qualcomm menyusul untuk ponsel Snapdragon. Ini **indikasi bahwa fitur ini butuh dukungan firmware/driver Wi-Fi**, yang bisa dikendalikan Google/Qualcomm di ponsel tetapi tidak bisa kita kendalikan di PC.
- **Aplikasi Quick Share for Windows dari Google tidak mendukung AirDrop.**

### 1.2 AWDL atau Wi-Fi Aware?

- Karena DMA Uni Eropa, iOS 26 menambahkan **Wi-Fi Aware (NAN)**. Sebagian media menduga AirDrop ikut pindah.
- Sumber yang lebih spesifik (Android Authority), paper CISPA (Juni 2026, menguji iOS 26.3), dan proyek owly menunjukkan **AirDrop masih memakai AWDL**.
- Seandainya AirDrop pindah ke Wi-Fi Aware pun, **Windows belum punya API Wi-Fi Aware publik**. Jadi jalur ini dipantau, bukan diandalkan.

### 1.3 PC pengembangan saat ini

| Komponen | Temuan (`netsh wlan show drivers`) | Implikasi |
|---|---|---|
| Wi-Fi | **Realtek RTL8852BE** (Wi-Fi 6, PCIe `10EC:B852`), driver Realtek 6001.15.163.0, tipe *Native Wi-Fi Driver* | Driver Windows tidak menyediakan monitor mode + injection. Di Linux, chip ini didukung owly (mode *shared*) |
| Band | 2,4 GHz + 5 GHz | Cocok untuk AWDL (kanal 44/149) **seandainya** ada driver yang mendukung |
| Wi-Fi Direct | Ada (*Microsoft Wi-Fi Direct Virtual Adapter*) | Bisa dipakai untuk "mode langsung" tanpa router |
| Hosted network (lama) | Tidak didukung | Pakai API Wi-Fi Direct modern, bukan `netsh hostednetwork` |
| Bluetooth | Realtek Bluetooth Adapter (USB internal `13D3:3571`) | Scan/iklan BLE lewat WinRT. Batasannya diuji di spike |
| OS | Windows 11 Home | Tanpa Hyper-V/DDA, tidak ada passthrough kartu PCIe ke VM |

### 1.4 Jalur AirDrop asli ke iPhone yang sudah dievaluasi (tanpa hardware tambahan)

| Jalur | Bisa? | Alasan |
|---|---|---|
| Aplikasi biasa di Windows | ❌ | Tidak ada API untuk frame Wi-Fi mentah. AWDL tidak bisa diimplementasikan di user-space Windows |
| WSL2 / VM dengan kartu bawaan | ❌ | Kartu PCIe tidak bisa di-*passthrough* di Windows 11 Home |
| iPhone AirDrop lewat Wi-Fi rumah (LAN) | ❌ (diverifikasi di spike S0.5) | iOS hanya mempublikasikan AirDrop di `awdl0`. Opsi LAN hanya ada di macOS |
| Wi-Fi Aware di Windows | ❌ untuk sekarang | Belum ada API publik, dan AirDrop masih AWDL |
| **Driver Wi-Fi kustom untuk RTL8852BE** | ⚠️ Secara teori | Port driver `rtw89` Linux ke model driver Windows, ditambah implementasi AWDL. Butuh berbulan-bulan, tanda tangan driver Microsoft (atau mode *test-signing* yang mematikan Secure Boot), dan mengganti driver Wi-Fi yang sedang dipakai. **Jalur R&D, bukan v1** |
| Dual-boot Linux + owly | ✅ di Linux | Bukan Windows, jadi di luar cakupan. Dicatat sebagai fakta saja |

### 1.5 Proyek open-source yang relevan

| Proyek | Fungsi | Lisensi | Peran untuk kita |
|---|---|---|---|
| **NearDrop** (`grishka/NearDrop`) | Quick Share di macOS + `PROTOCOL.md` | Unlicense | **Spesifikasi protokol Quick Share utama** |
| google/nearby | Inti Nearby Connections + Quick Share resmi | Apache-2.0 | File `.proto` resmi, referensi perilaku |
| google/ukey2 | Spesifikasi UKEY2 | Apache-2.0 | Referensi kriptografi |
| rquickshare | Quick Share di Linux/macOS (Rust) | GPL-3.0 | Referensi perilaku saja, **jangan disalin** |
| **LocalSend** + spesifikasi protokolnya | Berbagi file via LAN lintas platform, ada aplikasi iOS | — | Opsi interop untuk pengguna iPhone yang mau memasang aplikasi (Fase 8) |
| owly (`t4t5/owly`) | AWDL + AirDrop di Linux (Rust) | MIT | Referensi AirDrop untuk mode Mac-LAN dan jalur riset driver |
| OpenDrop / OWL (seemoo-lab) | AirDrop / AWDL (riset) | GPL-3.0 | Referensi akademik saja |
| `rtw89` (kernel Linux) | Driver Realtek RTL8852BE | Cek di S0.8 | Basis teknis jalur riset driver |

---

## 2. Tujuan, non-tujuan, dan metrik sukses

### 2.1 Tujuan (v1.0)

- **G1. Android ⇄ PC via Quick Share**, dua arah: file, banyak file, teks, URL.
- **G2. iPhone/iPad → PC** lewat Pintasan di Share Sheet (foto, video, file, URL, teks), **tanpa instal aplikasi**.
- **G3. PC → iPhone/iPad** lewat halaman web (QR) dan Pintasan "Ambil dari PC".
- **G4. Mode langsung:** transfer tanpa router lewat hotspot Wi-Fi Direct dari PC.
- **G5. Satu UX terpadu:** ikon tray, pemilih perangkat, notifikasi terima/tolak, Share sheet Windows, menu klik kanan Explorer.
- **G6. Aman secara default:** persetujuan wajib, parser memory-safe, Mark-of-the-Web, kanal web dengan token.
- **G7 (eksperimen).** Mac ⇄ PC dengan AirDrop asli lewat LAN.

### 2.2 Non-tujuan (v1.0)

- **AirDrop asli ke iPhone** (pindah ke jalur riset Fase 8).
- AirDrop Contacts Only dan Quick Share Contacts/Your devices (butuh Apple/Google).
- Aplikasi iOS buatan sendiri (butuh akun Apple Developer berbayar dan review App Store).
- Versi macOS/Linux dari aplikasi ini.

### 2.3 Metrik sukses (target awal, dikalibrasi setelah spike)

| Metrik | Target v1.0 |
|---|---|
| Android menemukan PC | ≤ 5 detik pada ≥ 90% percobaan |
| Keberhasilan transfer di matriks uji | ≥ 95% |
| Throughput Quick Share (Wi-Fi LAN 5 GHz) | ≥ 20 MB/s |
| Throughput Pintasan/web iPhone (Wi-Fi LAN 5 GHz) | ≥ 15 MB/s |
| Setup pertama iPhone (pindai QR → kiriman pertama) | ≤ 2 menit, cukup sekali |
| Langkah kirim iPhone → PC setelah setup | Bagikan → "Kirim ke PC" (2 ketukan) |
| Crash-free session | ≥ 99,5% |
| Temuan keamanan kritis/tinggi saat rilis | 0 |

---

## 3. Desain protokol & kanal

> Bagian bertanda **(verifikasi)** wajib dicek di spike dengan *packet capture* dari perangkat sendiri.

### 3.1 Quick Share (Android ⇄ PC)

| Lapisan | Isi |
|---|---|
| Penemuan | mDNS service `_FC9F5ED42C8A._tcp` (6 byte pertama SHA-256("NearbySharing"), sudah dicek). Nama instance = base64url dari `0x23` + endpoint ID 4 karakter + `FC 9F 5E 00 00`. TXT `n` = info endpoint (tipe perangkat + 16 byte acak + nama). BLE "fast init" (service UUID `0xFE2C`) membantu memicu Android **(verifikasi)** |
| Medium | Wi-Fi LAN (v1). Wi-Fi Direct/hotspot sebagai *bandwidth upgrade* (v1.x) |
| Framing | TCP, prefix panjang 4 byte big-endian + protobuf `OfflineFrame` |
| Handshake | `ConnectionRequest`, lalu **UKEY2** (ClientInit/ServerInit/ClientFinished, ECDH P-256, komitmen SHA-512), lalu `ConnectionResponse` (masih plaintext) |
| Kunci | `DHS = SHA-256(ECDH x)`. HKDF-SHA256 dengan salt `"UKEY2 v1 auth"`/`"UKEY2 v1 next"`, lalu salt D2D = SHA-256("D2D") dan salt SecureMessage = SHA-256("SecureMessage") (keduanya sudah dicek) |
| Kanal aman | `SecureMessage`: AES-256-CBC + HMAC-SHA256, `DeviceToDeviceMessage` dengan nomor urut |
| Sharing | `PairedKeyEncryption`/`PairedKeyResult`, `Introduction` (metadata file), persetujuan, `PayloadTransfer` per chunk. PIN 4 digit dari *auth string* UKEY2 |

```mermaid
sequenceDiagram
    autonumber
    participant A as Android
    participant Q as QuickDrop
    participant U as Pengguna PC
    A->>Q: mDNS menemukan PC, lalu TCP connect
    A->>Q: ConnectionRequest
    A->>Q: UKEY2 ClientInit
    Q-->>A: UKEY2 ServerInit
    A->>Q: UKEY2 ClientFinished
    A->>Q: ConnectionResponse (plaintext)
    Q-->>A: ConnectionResponse (plaintext)
    Note over A,Q: Mulai sini SEMUA frame wajib terbungkus SecureMessage
    Q-->>A: PairedKeyEncryption
    A->>Q: PairedKeyEncryption
    Q-->>A: PairedKeyResult
    A->>Q: PairedKeyResult
    A->>Q: Introduction (nama, ukuran, tipe file)
    Q->>U: tampilkan PIN + "Terima?"
    U-->>Q: Terima
    Q-->>A: Response: ACCEPT
    A->>Q: PayloadTransfer (chunk) sampai selesai
```

### 3.2 Kanal iPhone/iPad tanpa aplikasi: Pintasan + Web

**Komponen di PC:** server HTTP lokal (`qd-iosbridge`) dengan hostname mDNS sendiri (mis. `quickdrop-ab12.local`), jadi tidak bergantung pada IP yang bisa berubah.

**Setup sekali (pairing):**

1. PC menampilkan QR berisi URL `http://quickdrop-ab12.local:PORT/pair#t=<token>`.
2. iPhone memindai QR dengan Kamera. Safari membuka halaman setup.
3. Halaman setup menampilkan tautan iCloud untuk menambahkan Pintasan **"Kirim ke PC"** dan **"Ambil dari PC"**. Pintasan memakai *Import Questions* untuk menyimpan alamat PC dan token.
4. PC mencatat perangkat yang dipasangkan (nama + token). Token bisa dicabut kapan saja.

**iPhone → PC (Pintasan "Kirim ke PC"):**

```mermaid
sequenceDiagram
    autonumber
    participant I as iPhone (Pintasan)
    participant Q as QuickDrop (qd-iosbridge)
    participant U as Pengguna PC
    I->>Q: POST /api/v1/offer (token, daftar file, ukuran)
    Q->>U: notifikasi "Terima 3 foto dari iPhone Andi?"
    U-->>Q: Terima
    Q-->>I: 200 + id sesi
    loop setiap file
        I->>Q: PUT /api/v1/upload/{sesi}/{file} (streaming)
    end
    Q->>Q: simpan aman → folder unduhan
    Q-->>I: selesai (Pintasan menampilkan notifikasi)
```

- Pintasan muncul di Share Sheet (*Show in Share Sheet*) untuk foto, video, file, URL, dan teks.
- Opsi **terima otomatis dari perangkat yang sudah dipasangkan** (default: tetap minta persetujuan).

**PC → iPhone:**

- **Halaman web:** pengguna PC memilih file, lalu PC menampilkan QR. iPhone memindai, Safari membuka daftar file, dan pengguna mengunduh ke Files/Photos.
- **Pintasan "Ambil dari PC":** mengambil antrean kiriman (`GET /api/v1/outbox`) lalu menyimpannya ke Photos/Files.
- Batasan iOS: **PC tidak bisa "mendorong" file ke iPhone** tanpa aplikasi. iPhone selalu yang memulai.

**Yang perlu dibuktikan di spike (verifikasi):**

- Pintasan bisa POST/PUT ke `http://*.local` (HTTP, bukan HTTPS) setelah izin "Jaringan Lokal".
- Throughput upload file besar (video 1 GB+).
- Distribusi Pintasan lewat tautan iCloud dan *Import Questions* berjalan mulus di iOS 26.

### 3.3 Mode langsung (tanpa router)

- PC membuat **access point Wi-Fi Direct "legacy"** lewat WinRT (`WiFiDirectAdvertisementPublisher` dengan `LegacySettings`: SSID + passphrase acak), dan terenkripsi WPA2.
- PC menampilkan **QR Wi-Fi standar** (`WIFI:T:WPA;S:<ssid>;P:<pass>;;`). Kamera iPhone/Android bisa langsung bergabung.
- Setelah bergabung, kanal 3.1/3.2 berjalan seperti di LAN biasa.
- **Bonus keamanan:** lalu lintas terenkripsi di lapisan Wi-Fi, sehingga kelemahan HTTP polos di kanal Pintasan tertutup.
- **(verifikasi S0.7):** apakah RTL8852BE + driver Realtek mendukung mode ini, bisa berjalan bersamaan dengan koneksi Wi-Fi biasa, dan apakah iPhone bertahan di jaringan tanpa internet.

### 3.4 AirDrop (untuk Mac via LAN dan jalur riset)

| Lapisan | Isi |
|---|---|
| Penemuan awal | BLE advertisement Apple (company ID `0x004C`, tipe `0x05`) |
| Link | AWDL (iPhone/iPad/Mac). **Mac saja** bisa memakai LAN bila `BrowseAllInterfaces` aktif **(verifikasi di macOS 26)** |
| Service discovery | mDNS `_airdrop._tcp.local.`, TXT `flags` |
| Keamanan | TLS dengan sertifikat self-signed (mode Everyone: enkripsi saja, tanpa autentikasi) |
| Endpoint | HTTP/1.1 `POST /Discover`, `/Ask`, `/Upload` (+ `/Hello`, `/Exchange`, `/SharedIdentity`, `/Error`) |
| Encoding & payload | Binary plist. Upload berupa DVZip/gzip berisi arsip CPIO `newc` **(verifikasi)** |
| Visibilitas | Off / Contacts Only / Everyone for 10 Minutes |

Mesin `qd-airdrop` **agnostik terhadap link**. Bila jalur riset driver (Fase 8) berhasil, mesin yang sama dipakai untuk iPhone.

---

## 4. Arsitektur solusi

### 4.1 Gambaran besar

```mermaid
flowchart LR
    subgraph PC["PC Windows (hardware bawaan saja)"]
        UI["QuickDrop UI<br/>(tray, pemilih perangkat, notifikasi)"]
        D["quickdrop-daemon (Rust)"]
        TM["Transfer Manager<br/>+ File Sink aman"]
        QS["qd-quickshare"]
        IB["qd-iosbridge<br/>(HTTP + Pintasan + Web)"]
        AD["qd-airdrop<br/>(Mac via LAN, eksperimen)"]
        BLE["qd-ble (WinRT)"]
        MD["qd-mdns"]
        WD["qd-direct<br/>(hotspot Wi-Fi Direct)"]
        UI <-->|named pipe| D
        D --> TM
        TM --> QS
        TM --> IB
        TM --> AD
        QS --> MD
        QS --> BLE
        IB --> MD
        AD --> MD
        D --> WD
    end
    QS <-.->|Wi-Fi LAN + BLE| AN["Android"]
    IB <-.->|Wi-Fi LAN, HTTP| IP["iPhone / iPad<br/>(Pintasan, Safari)"]
    AD <-.->|LAN, AirDrop| MC["Mac"]
    WD -.->|hotspot WPA2, QR| IP
    WD -.->|hotspot WPA2, QR| AN
```

### 4.2 Komponen

| Komponen | Tanggung jawab |
|---|---|
| **quickdrop-daemon** | Proses latar per pengguna (bukan SYSTEM). Memegang listener jaringan, state transfer, IPC ke UI |
| **qd-core / Transfer Manager** | Antrean, progres, batal, *backpressure*, riwayat, event ke UI |
| **qd-security / File Sink** | Sanitasi nama file Windows, batas ukuran/kuota, Mark-of-the-Web, file `.part` lalu rename atomik |
| **qd-quickshare** | mDNS, BLE fast-init, UKEY2, kanal D2D, state machine `OfflineFrame` yang ketat, sharing frames |
| **qd-iosbridge** | Server HTTP untuk Pintasan dan halaman web, pairing token, antrean outbox, halaman web statis tertanam |
| **qd-direct** | Hotspot Wi-Fi Direct legacy + QR Wi-Fi |
| **qd-airdrop** | Mesin AirDrop (HTTPS, bplist, DVZip, CPIO), dipakai untuk Mac via LAN dan riset |
| **qd-mdns** | mDNS/DNS-SD: service Quick Share, hostname `quickdrop-xxxx.local`, `_airdrop._tcp` |
| **qd-ble** | WinRT BLE scan & advertise |
| **QuickDrop UI** | Tray, pemilih perangkat, notifikasi terima/tolak, QR pairing, pengaturan |

### 4.3 Model proses & hak akses

- Daemon berjalan sebagai **pengguna biasa**. Tidak ada komponen yang butuh admin untuk operasi harian.
- Admin hanya diperlukan **sekali** saat instalasi, untuk aturan Windows Firewall. Aturan dibatasi ke executable QuickDrop dan **profil jaringan Private**, tidak pernah Public.
- IPC UI ⇄ daemon lewat named pipe dengan ACL pengguna saat ini.
- Parser jaringan di crate dengan `#![forbid(unsafe_code)]`. Kode `unsafe` hanya di crate FFI (WinRT).

### 4.4 Tech stack

| Area | Pilihan | Alasan |
|---|---|---|
| Bahasa inti | **Rust** (stable, terpasang: 1.100.1 + MSVC Build Tools 2022) | Memory-safety untuk input tak tepercaya |
| Async & jaringan | `tokio`, `hyper` (server HTTP iosbridge & AirDrop), `rustls` | Matang, dipakai luas |
| Kripto | `p256`, `aes` + `cbc`, `hmac`, `hkdf`, `sha2` (RustCrypto) | Primitif UKEY2/D2D |
| Protobuf | `prost` + **`protox`** (compiler murni Rust, tanpa `protoc`) | `protoc` tidak terpasang, dan ini menyederhanakan build |
| mDNS | `mdns-sd` untuk spike, lalu evaluasi implementasi sendiri | Cepat untuk prototipe |
| Windows API | crate `windows` (WinRT BLE, Wi-Fi Direct, toast) | Resmi dari Microsoft |
| UI | **Tauri v2** (rekomendasi) atau WinUI 3 | Lihat §11 |
| Halaman web iPhone | HTML/JS statis tertanam di binary, tanpa framework | Kecil dan mudah diaudit |
| Packaging | **MSIX** (atau *sparse package*) + Authenticode | Share target & menu konteks Windows 11 butuh package identity |
| Kualitas | `clippy`, `rustfmt`, `cargo-deny`, `cargo-fuzz`, `proptest`, `tracing` | Disiplin sejak awal |
| CI | GitHub Actions (`windows-latest`) | Build, test, fuzz nightly |

### 4.5 Struktur repositori

```text
quick-drop/
├─ Cargo.toml                 # workspace
├─ crates/
│  ├─ qd-core/                # model transfer, event, transfer manager
│  ├─ qd-security/            # sanitasi path, MOTW, batas, file sink
│  ├─ qd-mdns/
│  ├─ qd-ble/                 # WinRT BLE
│  ├─ qd-quickshare/          # UKEY2, D2D, OfflineFrame, sharing
│  │  └─ proto/
│  ├─ qd-iosbridge/           # HTTP untuk Pintasan & web, pairing
│  │  └─ web/                 # halaman web statis untuk Safari
│  ├─ qd-direct/              # hotspot Wi-Fi Direct + QR
│  ├─ qd-airdrop/             # eksperimen Mac-LAN & riset
│  └─ qd-ipc/
├─ apps/
│  ├─ quickdrop-daemon/
│  ├─ quickdrop-ui/           # Tauri
│  └─ qd-cli/                 # CLI dev & pengujian (receive, ble-probe, mdns-sniff)
├─ shortcuts/                 # dokumentasi & versi Pintasan iOS
├─ research/                  # jalur riset driver & AWDL (Fase 8)
├─ fuzz/
└─ docs/
   ├─ adr/                    # keputusan arsitektur
   └─ spikes/                 # hasil spike Fase 0
```

---

## 5. Keamanan & privasi

Semua kanal menerima data dari perangkat lain di jaringan atau di jangkauan radio. Paper CISPA (2026) menemukan bug pra-autentikasi di Quick Share Samsung dan use-after-free di **Quick Share for Windows milik Google**. Keamanan dirancang sejak Fase 1.

### 5.1 Model ancaman

| Penyerang | Contoh serangan | Kontrol |
|---|---|---|
| Orang asing di Wi-Fi yang sama atau dalam jangkauan BLE | Spam permintaan, nama file menipu, bom dekompresi | Rate limit + blokir otomatis, batas parser, persetujuan wajib, visibilitas default Off |
| Peer jahat Quick Share | Frame sebelum UKEY2 selesai, frame tanpa enkripsi setelah handshake (kelas bug V4/V5 di paper) | **State machine ketat:** sebelum handshake hanya `ConnectionRequest` + UKEY2 + `ConnectionResponse`. Sesudahnya **setiap** frame wajib `SecureMessage` valid dengan nomor urut yang benar |
| Race koneksi (kelas bug V6) | Dua koneksi dengan endpoint ID sama | Satu *actor* per koneksi, tabel endpoint dengan *generation ID* |
| Penyadap di LAN (kanal Pintasan/web) | Membaca file yang dikirim lewat HTTP polos | Hanya di profil Private. Peringatan di Wi-Fi publik. **Mode langsung** (WPA2) untuk data sensitif. Evaluasi HTTPS bila Pintasan bisa menerima sertifikat lokal |
| Pencuri token pairing | Mengirim/mengambil file atas nama iPhone | Token acak 128-bit, bisa dicabut, terikat nama perangkat, outbox kedaluwarsa otomatis, tetap minta persetujuan secara default |
| Halaman web disusupi | JS diubah penyerang aktif di LAN | Sajikan konten statis dengan CSP ketat. Dokumentasikan bahwa mode langsung lebih aman |
| Isi file berbahaya | `.exe`/`.lnk`/`.js`, path traversal | Normalisasi path, tolak symlink, **Mark-of-the-Web** (ZoneId=3), tidak pernah membuka otomatis, peringatan untuk tipe yang bisa dieksekusi |
| Pelacakan perangkat | ID statis di mDNS/BLE | Rotasi endpoint ID per sesi, hostname mDNS acak per instalasi, log disensor |

### 5.2 Batas parser (default awal)

- **HTTP:** header ≤ 16 KB. Body JSON/plist ≤ 1 MB. Upload harus sesuai ukuran yang ditawarkan di `/offer`.
- **Quick Share:** frame ≤ 8 MB. Offset chunk harus berurutan. Total ≤ ukuran di `Introduction`.
- **bplist (AirDrop):** kedalaman ≤ 32, objek ≤ 10.000.
- **Nama file Windows:** buang `<>:"/\|?*` dan karakter kontrol, hindari nama terlarang (`CON`, `NUL`, `COM1`…), hapus titik/spasi di akhir, tangani duplikat.

### 5.3 Proses keamanan

1. Threat model STRIDE di Fase 1, direvisi di Fase 6.
2. Fuzzing berkelanjutan (`cargo-fuzz`) untuk setiap parser.
3. `cargo-deny` + `cargo-audit`. Rilis ditandatangani, dengan SBOM.
4. Review eksternal sebelum rilis publik bila ada anggaran.
5. `SECURITY.md` sejak repo publik.

### 5.4 Privasi

- **Tanpa telemetri** secara default.
- Visibilitas Quick Share default **Off**, dengan mode "Semua orang selama 10 menit".
- Nama perangkat bisa diatur.

---

## 6. Roadmap & milestone

> **Jadwal terbaru dan rincian Fase 1–4 ada di [docs/rencana-berikutnya.md](docs/rencana-berikutnya.md)** (21 Des 2026). Bagian ini tetap sebagai gambaran awal setiap fase.

Estimasi untuk **1–2 developer**. Satu developer: tambahkan sekitar 4 minggu (Fase 5 tidak bisa paralel).

```mermaid
gantt
    title Roadmap QuickDrop v1.1 (estimasi)
    dateFormat YYYY-MM-DD
    axisFormat %b %Y
    section Riset
    F0 Spike & Gerbang G0          :f0, 2027-01-04, 3w
    section Inti
    F1 Fondasi                     :f1, after f0, 3w
    F2 Quick Share (M1)            :f2, after f1, 5w
    F3 Kanal iPhone (M2)           :f3, after f2, 4w
    F4 Mode langsung + Mac LAN (M3):f4, after f3, 4w
    section Produk
    F5 UI/UX & integrasi shell     :f5, after f2, 6w
    F6 Hardening keamanan          :f6, after f4, 3w
    F7 Beta & rilis (M4)           :f7, after f6, 4w
    section R&D
    F8 AirDrop native (riset)      :f8, after f4, 16w
```

### Fase 0 — Spike kelayakan tanpa hardware (3 minggu) → **Gerbang G0**

| Spike | Pertanyaan | Kriteria lulus |
|---|---|---|
| **S0.1 Quick Share LAN** | Prototipe Rust (`qd receive`) bisa menerima file dari Android lewat Wi-Fi yang sama? | File diterima utuh, PIN cocok di kedua layar |
| **S0.2 Pintasan iPhone → PC** | Pintasan Share Sheet bisa upload ke `http://*.local:PORT`? Berapa throughput-nya? | Foto + video 1 GB terkirim, ≥ 10 MB/s |
| **S0.3 Web via QR** | Safari bisa upload/download banyak file ke/dari server lokal? | Upload ke PC dan unduh ke Files/Photos berhasil |
| **S0.4 BLE di Windows** | WinRT bisa scan iklan Quick Share/AirDrop dan mempublikasikan service data `0xFE2C`? Apakah BLE wajib agar Android melihat PC? | Jawaban terdokumentasi + keputusan |
| **S0.5 Bukti AirDrop iPhone di LAN** | Saat panel AirDrop iPhone terbuka, adakah query/iklan `_airdrop._tcp` di Wi-Fi rumah? (`qd mdns-sniff`) | Hasil terdokumentasi. Dugaan: tidak ada, yang menutup jalur ini secara resmi |
| **S0.6 Mac AirDrop via LAN** (bila ada Mac) | Apakah `BrowseAllInterfaces` masih berfungsi di macOS 26? | Mac melihat `_airdrop._tcp` dari LAN |
| **S0.7 Hotspot Wi-Fi Direct** | RTL8852BE bisa membuat AP Wi-Fi Direct legacy lewat WinRT, dan iPhone bisa bergabung lewat QR? | iPhone tersambung dan bisa upload ke PC |
| **S0.8 Riset meja: driver kustom** | Lisensi `rtw89` & firmware, model driver (WiFiCx/NDIS), tanda tangan driver, kebutuhan AWDL | ADR: lanjut atau tidak jalur riset Fase 8 |

**Gerbang G0:**

- S0.1 lulus **dan** (S0.2 atau S0.3) lulus → lanjut penuh.
- S0.2 gagal tetapi S0.3 lulus → kanal iPhone hanya lewat web. UX turun, tetapi tetap tanpa aplikasi.
- S0.7 gagal → mode langsung diganti panduan "sambungkan ke Wi-Fi yang sama".
- Hasil S0.8 menentukan apakah Fase 8 dimulai.

### Fase 1 — Fondasi (3 minggu)

- Workspace Cargo, CI, clippy/rustfmt/cargo-deny, logging `tracing` dengan sensor.
- `qd-core` (transfer manager), `qd-security` (file sink aman, MOTW), `qd-ipc`, kerangka daemon & `qd-cli`.
- Kerangka fuzzing, threat model v1, ADR pertama.
- **Selesai bila:** CI hijau, simulasi transfer loopback lulus, fuzz target pertama berjalan.

### Fase 2 — Quick Share (5 minggu) → **M1: "Android ⇄ PC"**

- mDNS advertise & browse, BLE fast-init (sesuai S0.4).
- UKEY2 + D2D, state machine `OfflineFrame` ketat.
- Terima: file, banyak file, teks, URL, file > 4 GB. Kirim: file dan banyak file. PIN, batal, *keep-alive*.
- Uji interop: Pixel, Samsung, dan minimal satu merek lain.
- **Selesai bila:** 20 transfer beruntun tanpa gagal di ≥ 2 merek Android, dan fuzzing parser 24 jam tanpa crash.

### Fase 3 — Kanal iPhone (4 minggu) → **M2: "iPhone ⇄ PC tanpa aplikasi"**

- `qd-iosbridge`: server HTTP, pairing QR + token, `/offer`, upload streaming, outbox, pencabutan token.
- Pintasan "Kirim ke PC" dan "Ambil dari PC" + tautan iCloud + *Import Questions*.
- Halaman web Safari: upload multi-file, daftar unduhan, tampilan ramah iPhone.
- Hostname mDNS `quickdrop-xxxx.local`.
- **Selesai bila:** foto, video, file, URL, dan teks terkirim dua arah. Setup pertama ≤ 2 menit.

### Fase 4 — Mode langsung + Mac LAN (4 minggu) → **M3: "MVP terintegrasi"**

- `qd-direct`: AP Wi-Fi Direct legacy, QR Wi-Fi, siklus hidup hotspot (nyala hanya saat dibutuhkan).
- Quick Share dan kanal iPhone di atas mode langsung.
- `qd-airdrop` untuk Mac via LAN (bila S0.6 lulus): `/Discover`, `/Ask`, `/Upload`, bplist, DVZip, CPIO aman.
- **Selesai bila:** transfer tanpa router berhasil ke iPhone dan Android.

### Fase 5 — UI/UX & integrasi shell (6 minggu, paralel mulai setelah F2)

- Ikon tray, pemilih perangkat (Android, iPhone yang sudah dipasangkan, Mac), notifikasi terima/tolak dengan thumbnail, progres, riwayat.
- Pengaturan: nama perangkat, visibilitas, folder unduhan, perangkat yang dipasangkan, terima otomatis per perangkat.
- **Share target Windows**, **menu klik kanan "Kirim dengan QuickDrop"**, drag-and-drop.
- Bahasa Indonesia & Inggris.

### Fase 6 — Hardening keamanan (3 minggu)

- Kampanye fuzzing, uji konkurensi, uji DoS, review threat model & privasi, perbaikan temuan.

### Fase 7 — Beta & rilis (4 minggu) → **M4: "v1.0 Beta"**

- Code signing, installer MSIX, auto-update bertanda tangan, crash report opt-in, dokumentasi, beta tertutup 20–50 pengguna.

### Fase 8 — Riset: AirDrop asli ke iPhone tanpa hardware tambahan (opsional, paralel)

Dijalankan hanya bila ADR S0.8 menyatakan layak.

> **Hasil S0.8 (19 Des 2026): No-Go untuk driver kustom.** Butir 1 tidak dikerjakan; lihat [ADR 0003](docs/adr/0003-tidak-membuat-driver-wifi-kustom.md). Butir 2–4 tetap berlaku.

1. ~~**Driver kustom RTL8852BE**~~ (berdasarkan `rtw89` Linux):
   - Target awal: driver Windows yang bisa mengirim/menerima frame 802.11 mentah di satu kanal.
   - Lalu implementasi AWDL (mengacu owly/OWL), sehingga `qd-airdrop` bisa dipakai untuk iPhone.
   - Risiko: berbulan-bulan, butuh tanda tangan driver Microsoft (atau *test-signing* yang mematikan Secure Boot), mengganti driver Wi-Fi utama, dan hanya berlaku untuk satu keluarga chip.
2. **Pantau Wi-Fi Aware:** bila AirDrop pindah ke NAN dan Windows/driver menyediakan API-nya, tambahkan jalur baru.
3. **Kemitraan OEM/IHV:** proposal ke vendor chip Wi-Fi laptop untuk dukungan AWDL di driver resmi, meniru jalur Qualcomm di ponsel.
4. **Interop LocalSend** untuk pengguna iPhone yang bersedia memasang aplikasi LocalSend (dua arah, *push* dari PC bisa).

---

## 7. Strategi pengujian

| Lapisan | Pendekatan |
|---|---|
| Unit | Test vector kripto (UKEY2, HKDF, D2D, PIN), encode/decode protobuf, sanitasi path |
| Protokol tanpa perangkat (CI) | Klien uji Quick Share buatan sendiri ⇄ penerima kita lewat TCP loopback. Klien HTTP ⇄ `qd-iosbridge` |
| Golden capture | Rekam sesi nyata dari Android/iPhone sendiri dan putar ulang sebagai uji regresi |
| Interop manual | Matriks di bawah, per rilis dan setiap ada versi iOS/Android baru |
| Fuzzing | Per parser, nightly |
| Ketahanan | 1.000 transfer beruntun, putus di tengah, sleep/hibernate, pindah Wi-Fi |
| Performa | Throughput LAN 2,4/5 GHz dan mode langsung. CPU idle ≤ 1% |

**Matriks interop minimum:**

| Kategori | Perangkat/versi |
|---|---|
| Android | Perangkat yang tersedia (wajib), lalu Pixel, Galaxy, dan satu merek lain lewat beta tester |
| Apple | iPhone iOS 26.x (wajib), iPadOS 26, Mac macOS 26 (opsional, untuk eksperimen LAN) |
| Windows | 11 Home/Pro 24H2/25H2 (wajib), 10 22H2 (*best effort*) |
| Wi-Fi PC | Realtek RTL8852BE (PC dev), lalu Intel AX2xx/BE200 & MediaTek lewat beta tester |

---

## 8. Risiko & mitigasi

| # | Risiko | Peluang | Dampak | Mitigasi |
|---|---|---|---|---|
| R1 | Pengguna kecewa karena iPhone tidak memakai tombol AirDrop | Tinggi | Sedang | Komunikasikan dengan jujur. Pintasan di Share Sheet membuat alurnya tetap 2 ketukan |
| R2 | Pintasan iOS dibatasi Apple (HTTP lokal, izin jaringan lokal, impor iCloud) | Sedang | Tinggi | Spike S0.2 di awal. Cadangan: halaman web (S0.3) dan LocalSend (Fase 8) |
| R3 | Wi-Fi Direct legacy AP tidak didukung di sebagian driver | Sedang | Sedang | Spike S0.7. Cadangan: Wi-Fi yang sama atau Mobile Hotspot Windows |
| R4 | Windows membatasi BLE advertise | Sedang | Rendah | Quick Share tetap bisa lewat mDNS saat panel Android terbuka |
| R5 | Konflik dengan aplikasi Quick Share Google/Samsung yang terpasang | Sedang | Rendah | Deteksi dan beri opsi menonaktifkan modul Quick Share kita |
| R6 | Kerentanan keamanan di parser atau kanal HTTP | Sedang | Tinggi | Rust, `forbid(unsafe)`, fuzzing, token, profil Private saja, mode langsung |
| R7 | Google mengubah protokol Quick Share | Rendah–Sedang | Tinggi | Mesin modular, uji regresi dengan capture, update cepat |
| R8 | Jalur riset driver menyedot waktu tanpa hasil | Tinggi | Sedang | Dibatasi waktu (*timebox*), dipisah dari v1, gerbang ADR S0.8 |
| R9 | Hukum/merek dagang | Rendah | Tinggi | Lihat §9 |

---

## 9. Legal, lisensi, penamaan

- **Merek dagang:** jangan memakai "AirDrop" atau "Quick Share" sebagai nama produk atau logo. Gunakan frasa deskriptif ("bekerja dengan Quick Share", "kirim dari iPhone") dan cantumkan disclaimer merek. Jangan memakai ikon Apple/Google.
- **Interoperabilitas:** pakai hanya dokumentasi publik dan observasi trafik perangkat sendiri. Jangan menyalin kode/biner Apple atau Google yang tertutup. Jangan mengekstrak kunci/sertifikat dari perangkat Apple. Untuk Indonesia (UU No. 28/2014 tentang Hak Cipta), konsultasikan dengan ahli hukum sebelum rilis komersial.
- **Pintasan iOS:** didistribusikan lewat fitur berbagi iCloud resmi Apple, bukan cara tidak resmi.
- **Lisensi kode pihak ketiga:**
  - NearDrop (Unlicense), google/nearby & google/ukey2 (Apache-2.0), owly (MIT): **boleh dipakai ulang** dengan mencantumkan atribusi.
  - rquickshare, OpenDrop, OWL (GPL-3.0): **referensi bacaan saja**, kecuali proyek ini memilih GPL-3.0.
  - `rtw89` dan firmware Realtek (jalur riset): lisensi dicek di S0.8 sebelum dipakai.
- **Lisensi proyek ini:** rekomendasi Apache-2.0 atau MIT bila open-source (§11).

---

## 10. Perangkat uji (tanpa membeli hardware tambahan)

| Item | Keperluan | Status |
|---|---|---|
| PC Windows 11 ini (RTL8852BE + Realtek BT) | Pengembangan utama | Sudah ada |
| iPhone dengan iOS 26 | Uji kanal Pintasan/web | Perangkat yang sudah dimiliki |
| Ponsel Android dengan Quick Share | Uji Quick Share | Perangkat yang sudah dimiliki |
| Router Wi-Fi rumah | Uji LAN | Sudah ada |
| Mac | Eksperimen AirDrop via LAN | Opsional (pinjam bila ada) |

**Software:** Rust 1.100.1 + MSVC Build Tools 2022 (sudah terpasang), Git (sudah terpasang), Wireshark (opsional, untuk capture).

---

## 11. Keputusan yang perlu diambil

| # | Keputusan | Opsi | Rekomendasi |
|---|---|---|---|
| K1 | Kanal iPhone di v1 | Pintasan + web (tanpa aplikasi) vs LocalSend (perlu aplikasi) vs keduanya | **Pintasan + web** di v1, LocalSend di Fase 8 |
| K2 | Jalur riset AirDrop native (driver kustom) | Jalankan paralel vs tunda vs tidak sama sekali | **Tunda sampai ADR S0.8**, lalu putuskan |
| K3 | Sifat proyek | Pribadi/open-source vs produk komersial | Open-source (Apache-2.0/MIT) |
| K4 | Framework UI | Tauri v2 vs WinUI 3 | **Tauri v2** |
| K5 | Modul Quick Share | Implementasi sendiri vs biarkan aplikasi Google | **Implementasi sendiri**, dengan opsi dimatikan |
| K6 | Nama produk | — | Tentukan sebelum Fase 7. Hindari kata "AirDrop" |

---

## 12. Langkah pertama

1. **S0.1:** buat workspace Cargo + prototipe CLI `qd receive` untuk menerima file dari Android. Tidak butuh hardware tambahan.
2. **S0.2/S0.3:** server HTTP kecil + Pintasan uji di iPhone, lalu ukur throughput.
3. **S0.4/S0.5:** `qd ble-probe` dan `qd mdns-sniff` untuk membuktikan perilaku BLE dan AirDrop iPhone di LAN.
4. **S0.7:** uji hotspot Wi-Fi Direct legacy di RTL8852BE.
5. **S0.8:** riset meja jalur driver, hasilnya ditulis sebagai ADR.
6. Tulis hasil setiap spike di `docs/spikes/`, lalu adakan **rapat Gerbang G0**.

---

## 13. Referensi

- Android, *Quick Share dengan iPhone*: https://www.android.com/intl/id_id/quick-share/with-iphone/
- Google Security Blog, *Android Quick Share Support for AirDrop* (20 Nov 2025): https://blog.google/security/android-quick-share-support-for-airdrop-security/
- Android Authority, Qualcomm/Snapdragon dan AirDrop: https://www.androidauthority.com/qualcomm-snapdragon-airdrop-quick-share-support-3618833/
- Android Authority, AirDrop, DMA, dan AWDL: https://www.androidauthority.com/google-airdrop-apple-quick-share-eu-rules-3618395/
- heise, Wi-Fi Aware di iOS 26: https://heise.de/-10446649 dan https://heise.de/-11118775
- Ale Ebrahim & Tippenhauer (CISPA), *Protocol Prying* (Juni 2026): https://arxiv.org/abs/2606.26967
- NearDrop: https://github.com/grishka/NearDrop
- google/nearby: https://github.com/google/nearby — google/ukey2: https://github.com/google/ukey2
- rquickshare: https://github.com/Martichou/rquickshare
- owly: https://github.com/t4t5/owly — OWL: https://github.com/seemoo-lab/owl — OpenDrop: https://github.com/seemoo-lab/opendrop
- Microsoft Learn, WiFiCx: https://learn.microsoft.com/windows-hardware/drivers/netcx/wifi-wdf-class-extension-wificx
- Microsoft Learn, Bluetooth LE Advertisement API: https://learn.microsoft.com/en-us/uwp/api/windows.devices.bluetooth.advertisement
