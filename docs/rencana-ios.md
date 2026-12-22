# Rencana iOS ⇄ PC: mudah dipakai dan optimal

| | |
|---|---|
| Disusun | 22 Desember 2026 |
| Cakupan | Semua yang dibutuhkan agar berbagi file **iPhone/iPad → PC** dan **PC → iPhone/iPad** terasa mudah dan cepat, tanpa hardware tambahan |
| Hubungan dengan dokumen lain | Menggantikan "Fase 3 — Kanal iPhone" dan jadwal di [rencana-berikutnya.md](rencana-berikutnya.md). Arsitektur umum, legal, dan Quick Share tetap di [PLAN.md](../PLAN.md) |
| Status dasar | Belum ada satu pun alur iOS yang diuji di iPhone sungguhan. Bagian bertanda **(verifikasi)** adalah asumsi yang harus dibuktikan di spike §16 sebelum dibangun |

---

## 0. Ringkasan

**Sasaran pengalaman:**

| Alur | Sekarang | Target |
|---|---|---|
| **Setup pertama** | Jalankan `qd bridge` di terminal, pindai QR, lalu buat Pintasan manual (±8 langkah, salin token) | Pindai QR dari aplikasi tray → 3 ketukan → selesai. ≤ 2 menit, **tanpa mengetik** |
| **iPhone → PC** | Buka Safari → pilih file → unggah (≥ 6 langkah), PC harus menjalankan perintah terminal | Dari aplikasi mana pun: **Bagikan → "Kirim ke PC"** (2 ketukan). PC cukup menampilkan notifikasi |
| **PC → iPhone** | File didaftarkan saat `qd bridge --share` dijalankan, iPhone membuka Safari dan menyimpan manual | **Klik kanan → "Kirim ke iPhone"**. Di iPhone **satu gerakan** (Tombol Tindakan/Ketuk Belakang/ikon), file langsung masuk Foto atau File |
| **PC** | Alat baris perintah | Aplikasi tray yang jalan otomatis saat login |

**Batasan yang tidak bisa ditawar** (lihat §1): AirDrop asli tidak mungkin tanpa hardware, dan PC tidak bisa "mendorong" file ke iPhone tanpa aplikasi di iPhone. Jadi iPhone selalu yang memulai, dan seluruh rancangan berfokus membuat "memulai" itu sesingkat satu gerakan.

**Strategi tiga tingkat:**

| Tingkat | Yang dipasang di iPhone | Yang didapat | Status |
|---|---|---|---|
| **A** | Tidak ada (Safari + Pintasan bawaan iOS) | Kedua arah, 1–2 ketukan | **Inti rencana ini** (§3–§13) |
| **B** | Aplikasi gratis yang sudah ada: LocalSend | PC bisa mengirim langsung saat aplikasi terbuka di iPhone | Opsional, setelah beta Tingkat A (§14) |
| **C** | Aplikasi pendamping buatan sendiri | Share extension, unggah latar belakang, HTTPS tanpa profil | Gerbang keputusan, butuh biaya & macOS (§15) |

**Perubahan prioritas:** jalur iOS dikerjakan **sebelum** "kirim ke Android". Menerima dari Android tetap berfungsi seperti sekarang. Perkiraan: beta iOS ⇄ PC **±10 Mei 2027** (1 developer).

---

## 1. Batasan platform yang membentuk rancangan

| # | Fakta | Dampak pada rancangan | Status |
|---|---|---|---|
| B1 | AirDrop butuh AWDL; tidak bisa di Windows tanpa hardware/driver kustom | Tidak ada tombol AirDrop. Pengganti: Pintasan di Lembar Bagikan | Terbukti ([ADR 0003](adr/0003-tidak-membuat-driver-wifi-kustom.md)) |
| B2 | Tanpa aplikasi, iPhone tidak bisa menerima koneksi masuk atau dibangunkan oleh PC | iPhone selalu memulai. PC → iPhone = "PC menyiapkan, iPhone mengambil" | Sifat iOS |
| B3 | Fitur web modern butuh *secure context* (HTTPS tepercaya): Web Share (lembar bagikan dari halaman), Wake Lock, service worker, Web Push, Clipboard API | Di HTTP biasa, halaman web tidak bisa "Simpan ke Foto" lewat lembar bagikan. Jalur terbaik untuk menyimpan = Pintasan. HTTPS menjadi "mode aman" opsional (§10) | Web Share butuh HTTPS menurut MDN/web.dev; sisanya **(verifikasi)** |
| B4 | Web app di Layar Utama punya penyimpanan terpisah dari Safari. `localStorage` tidak ikut; cookie disalin saat pemasangan (iOS 17.2+, menurut satu sumber) | Token yang disimpan di Safari tidak otomatis ada di web app Layar Utama. Perlu mekanisme khusus (§8.2) | **(verifikasi)** S1.3 |
| B5 | iOS 26: setiap situs yang ditambahkan ke Layar Utama terbuka sebagai web app secara default | Halaman QuickDrop bisa tampil seperti aplikasi tanpa syarat tambahan | Catatan rilis WebKit, lewat sumber sekunder |
| B6 | Pemilih foto di Safari tampaknya sering mengubah HEIC menjadi JPEG sebelum halaman menerimanya | Jalur web mungkin tidak memberi file asli. File asli diharapkan lewat Pintasan dari Lembar Bagikan | Sumber sekunder, **(verifikasi)** S1.6 |
| B7 | Safari menghentikan aktivitas halaman saat layar terkunci atau pindah aplikasi. Wake Lock hanya menjaga layar menyala, butuh HTTPS, dan dilaporkan bermasalah di web app Layar Utama | Unggahan web **harus bisa dilanjutkan** (resumable). Untuk file besar, Pintasan diutamakan | Wake Lock: caniuse/WebKit Bugzilla. Perilaku unggah: **(verifikasi)** S1.5 |
| B8 | Otomasi Pintasan bisa "Jalankan Segera" tanpa konfirmasi sejak iOS 17. Pemicu Wi-Fi tidak berjalan lagi bila tersambung ulang dalam 3 menit | "Ambil dari PC" bisa berjalan otomatis saat tiba di Wi-Fi rumah | Sumber sekunder + panduan Apple, **(verifikasi)** S1.7 |
| B9 | Pintasan tidak bisa dibuat atau ditandatangani dari Windows. Dibuat di iPhone, dibagikan lewat tautan iCloud | Pintasan tidak bisa ditinjau sebagai kode. Perlu spesifikasi tertulis + daftar uji manual (§7.5) | Sifat iOS |
| B10 | Sertifikat buatan sendiri harus dipasang lewat profil, lalu dipercaya manual di Pengaturan → Umum → Mengenai → Pengaturan Kepercayaan Sertifikat. Ada laporan forum bahwa root pribadi kadang tidak muncul di iOS 18 | HTTPS lokal mahal di sisi pengguna dan berisiko. Hanya opsional, dan baru dibangun bila spike lulus | Dokumen Apple + forum developer |
| B11 | Dua perangkat Wi-Fi lewat satu router berbagi waktu siaran (iPhone → router → PC) | Kecepatan lewat router bisa separuh dari kecepatan langsung. Mode langsung (PC sebagai hotspot) atau PC berkabel LAN bisa lebih cepat | Sifat Wi-Fi, **diukur** di §11 |

---

## 2. Prinsip desain

1. **Satu gerakan untuk memulai.** Karena iPhone harus memulai (B2), setiap alur dirancang dari pemicu tercepat yang disediakan iOS.
2. **Tanpa mengetik.** Alamat, kode, dan token berpindah lewat QR atau tautan, tidak pernah diketik.
3. **File asli secara default.** Konversi (HEIC → JPEG) hanya bila pengguna memintanya.
4. **Gagal dengan anggun.** Setiap kegagalan punya pesan yang bisa ditindaklanjuti dan bisa dilanjutkan tanpa mengulang dari nol.
5. **Per perangkat dan bisa dicabut.** Tidak ada rahasia bersama. Kehilangan satu iPhone tidak mengganggu yang lain.
6. **Pintasan yang terpasang tidak boleh rusak** karena pembaruan aplikasi PC. API-nya diperlakukan sebagai kontrak.
7. **Jujur soal batasan.** Aplikasi menjelaskan bahwa ini bukan AirDrop, dan kapan jaringan tidak aman.

---

## 3. Arsitektur target

```mermaid
flowchart LR
    subgraph PC["PC Windows"]
        direction TB
        UI["Aplikasi tray<br/>(QR, kiriman, perangkat, riwayat)"]
        SH["Integrasi shell<br/>(Send To, klik kanan, Share, hotkey)"]
        D["quickdrop-daemon"]
        subgraph IB["qd-iosbridge v2"]
            PA["Pairing & perangkat"]
            UP["Unggahan<br/>(sederhana + resumable)"]
            DR["Kiriman / outbox<br/>(Range, thumbnail, zip)"]
            EV["Peristiwa (long-poll)"]
            WEB["Web app statis"]
        end
        SEC["qd-security<br/>(file sink, nama, MOTW)"]
        UI <-->|named pipe| D
        SH --> D
        D --> IB
        IB --> SEC
    end
    subgraph IP["iPhone / iPad"]
        direction TB
        SC["Pintasan QuickDrop<br/>(Lembar Bagikan, Tombol Tindakan,<br/>Ketuk Belakang, Siri, otomasi)"]
        WA["Web app di Layar Utama"]
        CAM["Kamera (QR)"]
    end
    SC <-->|HTTP di LAN / hotspot WPA2| IB
    WA <-->|HTTP atau HTTPS mode aman| IB
    CAM -.->|pairing dan tautan tamu| WEB
    LS["LocalSend (Tingkat B, opsional)"] <-.-> D
```

| Komponen | Baru/berubah | Tanggung jawab |
|---|---|---|
| `quickdrop-daemon` + `qd-ipc` | Baru (Fase 1) | Satu proses latar, dikendalikan aplikasi tray |
| `qd-iosbridge` v2 | Berubah besar | API v2 (§6), pairing per perangkat, unggahan resumable, kiriman dinamis, Range, thumbnail |
| Web app | Ditulis ulang | Layar Utama, antrean unggah, galeri "Dari PC" |
| `shortcuts/` | Baru | Spesifikasi Pintasan, tautan iCloud per versi, daftar uji |
| `quickdrop-ui` | Baru | Tray, QR, drop zone, notifikasi, onboarding |
| `qd-win` | Baru | Satu-satunya crate yang boleh memakai `unsafe` (panggilan Win32: cegah tidur, Send To, clipboard) |

---

## 4. Pairing dan identitas

**Masalah sekarang:** satu token bersama, tampil di terminal dan tertanam di QR. Tangkapan layar QR = akses permanen. Tidak ada daftar perangkat.

### 4.1 Alur pairing

```mermaid
sequenceDiagram
    autonumber
    participant U as Pengguna
    participant T as Aplikasi tray (PC)
    participant D as Daemon
    participant S as Safari (iPhone)
    U->>T: klik "Hubungkan iPhone"
    T->>D: buat kode pairing (128-bit, sekali pakai, 5 menit)
    T-->>U: jendela QR terbuka
    U->>S: pindai QR dengan Kamera
    S->>D: POST /api/v2/pair {kode, nama perangkat}
    D-->>S: token perangkat + identitas PC (id, nama, alamat)
    D->>T: "iPhone terhubung" (dengan tombol Batalkan)
    S-->>U: langkah 1 — Tambah ke Layar Utama
    S-->>U: langkah 2 — Pasang Pintasan (1 ketukan + 1 konfirmasi)
```

- Kode pairing berada di *fragment* URL (`#c=…`), sehingga tidak tercatat di log server maupun riwayat sebagai permintaan.
- Pairing hanya mungkin **selama jendela QR terbuka**. Menutup jendela membatalkan kode.
- PC menampilkan notifikasi setiap ada perangkat baru, dengan tombol **Batalkan** selama 30 detik.

### 4.2 Jenis kredensial

| Kredensial | Dipakai oleh | Masa berlaku | Disimpan di PC sebagai |
|---|---|---|---|
| Kode pairing | QR saat pairing | 5 menit, sekali pakai | Memori saja |
| Token perangkat (256-bit) | Pintasan dan web app | Sampai dicabut | Hash SHA-256 di `devices.json` (ACL pengguna) |
| Kunci unduhan per item | Tautan unduh dalam satu kiriman | Sampai kiriman kedaluwarsa | Memori saja |
| Tautan tamu | iPhone orang lain, untuk **satu** kiriman | 10 menit atau sampai diambil | Memori saja |

### 4.3 Kelola perangkat

- Daftar perangkat di aplikasi tray: nama, terakhir terlihat, jumlah transfer, tombol **Cabut**.
- Izin per perangkat: kirim ke PC (terima otomatis: ya/tidak), ambil dari PC, clipboard (default **mati**).
- Batas laju dan penguncian IP setelah 10 token salah (sudah ada) tetap berlaku.
- **Banyak PC:** setiap PC punya `pc_id`. Pintasan menyimpan daftar PC dan memilih yang terjangkau.

---

## 5. Alur pengguna

### 5.1 iPhone → PC

| Cara | Langkah di iPhone | Cocok untuk | Catatan |
|---|---|---|---|
| **A. Pintasan dari Lembar Bagikan** (utama) | Bagikan → "Kirim ke PC" | Foto, video, file, tautan, teks dari aplikasi mana pun | File asli diharapkan utuh **(verifikasi)**. Berjalan tanpa membuka halaman |
| B. Web app | Buka ikon → Kirim → pilih | iPhone tanpa Pintasan, atau memilih banyak item sambil melihat progres | Bisa dilanjutkan bila terputus |
| C. "Kirim foto terakhir" | Satu gerakan (Tombol Tindakan/Ketuk Belakang) | Tangkapan layar atau foto yang baru diambil | Pintasan mengambil N foto terbaru |
| D. "Pindai dokumen ke PC" | Jalankan Pintasan → pindai | Dokumen kertas → PDF di PC | Memakai aksi pindai bawaan Pintasan **(verifikasi)** |
| E. "Clipboard ke PC" | Jalankan Pintasan | Teks/tautan yang disalin | PC menyalin ke clipboard dan menampilkan notifikasi |

**Yang terjadi di PC saat menerima:**

1. Perangkat terpasang dengan "terima otomatis" → langsung disimpan. Selain itu → notifikasi dengan **Terima/Tolak**.
2. Lokasi: `Downloads\QuickDrop\<nama perangkat>\`. Opsi subfolder per tanggal.
3. **Penamaan:** nama asli dipertahankan. Nama generik seperti `image.jpg` diganti `IMG_20261222_153045.jpg` dari waktu pengambilan, supaya tidak muncul `image (37).jpg`.
4. **Waktu file:** waktu modifikasi diatur dari waktu asli (dikirim sebagai header `X-QD-Modified`).
5. **Duplikat:** file dengan ukuran dan hash yang sama dengan kiriman sebelumnya tidak disimpan ulang.
6. Notifikasi: "3 foto dari iPhone" dengan aksi **Buka**, **Tampilkan di folder**, **Salin**. Tautan: **Buka di browser**. Teks: otomatis ke clipboard (bisa dimatikan).
7. PC dicegah tidur selama transfer berjalan.

### 5.2 PC → iPhone

**Di PC — membuat "kiriman":**

| Cara | Keterangan |
|---|---|
| Klik kanan → Kirim ke → QuickDrop | Lewat folder *Send To* Windows. Tidak butuh paket MSIX, jadi bisa dibuat lebih awal |
| Seret ke jendela tray, atau tempel (Ctrl+V) | File, gambar dari clipboard, teks, tautan |
| Menu klik kanan Windows 11 dan Share | Butuh paket MSIX (dikerjakan bersama installer) |
| Tombol pintas global | Kirim isi clipboard atau file terpilih |
| `qd push <file>` | Untuk skrip |

Setiap kiriman punya status: **Menunggu → Diambil sebagian → Selesai**, atau **Kedaluwarsa** (default 24 jam untuk perangkat terpasang, 10 menit untuk tamu).

**Di iPhone — mengambil kiriman** (urut dari yang tercepat):

| Cara | Langkah | Hasil |
|---|---|---|
| **A. Pintasan "Ambil dari PC"** lewat pemicu satu gerakan | 1 gerakan | Foto/video langsung ke **Foto**, lainnya ke **File**, teks ke clipboard. PC menampilkan "Terkirim ✓" |
| B. Otomasi | 0 (otomatis) | Sama seperti A, berjalan saat iPhone tersambung ke Wi-Fi rumah |
| C. Web app | Buka ikon → item terbaru di atas → Simpan | Di HTTP: gambar disimpan lewat tekan-lama, file lain masuk Unduhan. Di mode aman: lembar bagikan asli |
| D. QR sekali pakai | Pindai → Simpan | Untuk iPhone tamu, hanya untuk kiriman itu |
| E. QR berisi konten | Pindai | Untuk tautan/teks pendek, QR memuat isinya langsung. **Tidak butuh jaringan sama sekali** |

**Pemicu satu gerakan untuk "Ambil dari PC":**

| Pemicu | Syarat | Catatan |
|---|---|---|
| Tombol Tindakan | iPhone yang memilikinya | Paling cepat |
| Ketuk Belakang (dua/tiga kali) | Pengaturan → Aksesibilitas → Sentuh | Tersedia di hampir semua iPhone |
| Kontrol di Pusat Kontrol | iOS 18+ | |
| Widget Layar Utama/Layar Kunci | — | |
| Siri: "Ambil dari PC" | — | |
| Otomasi: tersambung ke Wi-Fi rumah | iOS 17+ ("Jalankan Segera") | Tidak berjalan lagi bila tersambung ulang dalam 3 menit (B8) |

```mermaid
sequenceDiagram
    autonumber
    participant U as Pengguna
    participant E as Explorer (PC)
    participant D as Daemon
    participant P as Pintasan (iPhone)
    U->>E: klik kanan 3 foto → Kirim ke → QuickDrop
    E->>D: buat kiriman (3 item)
    D-->>U: notifikasi "Menunggu iPhone mengambil…"
    U->>P: Tombol Tindakan
    P->>D: GET /api/v2/drops?state=pending
    D-->>P: daftar item + tautan unduh
    loop setiap item
        P->>D: GET /d/{kunci}/{nama}
        P->>P: simpan ke Foto / File
    end
    P->>D: POST /api/v2/drops/{id}/ack
    D-->>U: notifikasi "3 foto terkirim ke iPhone ✓"
```

**Yang tidak bisa dilakukan Tingkat A:** iPhone tidak mendapat notifikasi saat PC membuat kiriman. Penggantinya adalah pemicu satu gerakan dan otomasi di atas. Notifikasi sungguhan baru mungkin di Tingkat B/C, atau lewat Web Push (riset, butuh mode aman dan internet).

---

## 6. API v2

Semua permintaan memakai `Authorization: Bearer <token perangkat>`, kecuali yang ditandai.

| Endpoint | Guna | Catatan |
|---|---|---|
| `GET /api/v2/hello` | Cek PC hidup, versi, fitur, versi Pintasan minimum | Dipanggil pertama oleh Pintasan; cepat dan ringan |
| `POST /api/v2/pair` | Tukar kode pairing dengan token perangkat | Tanpa token; hanya saat jendela QR terbuka |
| `POST /api/v2/items` (multipart) dan `PUT /api/v2/items/{nama}` (isi mentah) | Unggahan sederhana untuk Pintasan | Header opsional `X-QD-Batch`, `X-QD-Modified`. Cek ruang disk lebih dulu (507 bila penuh) |
| `POST /api/v2/uploads` | Mulai unggahan resumable (nama, ukuran, tipe, waktu) | Mengembalikan `id`, ukuran chunk, offset |
| `PATCH /api/v2/uploads/{id}` | Kirim satu chunk pada `Upload-Offset` | Offset salah → 409 dengan offset yang benar |
| `HEAD` atau `GET /api/v2/uploads/{id}` | Tanya offset terakhir | Untuk melanjutkan setelah terputus. `GET` juga memuat CRC-32 dari byte yang sudah sampai, untuk mengenali file yang dipilih ulang |
| `DELETE /api/v2/uploads/{id}` | Batalkan | File sementara dihapus |
| `POST /api/v2/text` | Teks atau tautan | |
| `GET`/`POST /api/v2/clipboard` | Baca/tulis clipboard PC (teks) | Butuh izin per perangkat; PC menampilkan notifikasi setiap dibaca |
| `GET /api/v2/drops?state=pending&wait=25&since=<cursor>` | Daftar kiriman; `wait` = *long-poll* | Mengembalikan `cursor` dan tiap kiriman: status (`pending`/`partial`/`done`), item (nama, ukuran, tipe, jenis foto/video/audio/file, tautan unduh, sudah diunduh atau belum), `zip_url` bila lebih dari satu item. Dengan `since`, jawaban ditahan sampai ada perubahan; tanpa `since`, sampai daftar tidak kosong. `wait` paling lama 30 dtk. Thumbnail belum |
| `GET /d/{kunci}/{nama}` | Unduh item | Mendukung **Range** (lanjutkan unduhan, pratinjau video). Kunci acak per item, tanpa header |
| `GET /d/{kunci-arsip}/kiriman-{id}.zip` | Semua item sebagai satu zip tanpa kompresi | Alamatnya diambil dari `zip_url`. Dialirkan langsung, tidak dibuat di disk; `Content-Length` pasti; belum mendukung Range ([ADR 0007](adr/0007-kiriman-v2-dan-zip.md)) |
| `POST /api/v2/drops/{id}/ack` | Lapor kiriman sudah tersimpan | Per kiriman (bukan per item), boleh diulang. PC mencatat "tersimpan di <nama perangkat>" |
| `GET /api/v2/shortcut/manifest` | Versi Pintasan terbaru + tautan iCloud | Untuk pemberitahuan pembaruan |

**Aturan kontrak:**

- Format galat seragam: `{"error": {"code": "...", "message": "..."}}`. Pesan dalam bahasa pengguna, kode stabil untuk Pintasan.
- `/api/v1/*` tetap berfungsi sebagai alias sampai tidak ada Pintasan v1 yang beredar.
- Penambahan field tidak boleh merusak klien lama. Perubahan yang merusak hanya lewat `/api/v3`.
- **Uji kontrak** di CI meniru persis permintaan Pintasan setiap versi yang pernah dirilis.

**Kenapa *long-poll*, bukan SSE:** `EventSource` tidak bisa mengirim header `Authorization`. *Long-poll* bekerja dengan header yang sama dan lebih tahan di jaringan seluler/Wi-Fi yang berpindah.

---

## 7. Pintasan (Shortcuts)

### 7.1 Susunan

| Pintasan | Peran |
|---|---|
| **QuickDrop** (utama) | Muncul di Lembar Bagikan. Berisi seluruh logika. Bila dijalankan tanpa masukan, menampilkan menu: Ambil dari PC, Kirim foto terakhir, Clipboard ke PC, Pindai dokumen |
| **Ambil dari PC** (pembungkus kecil) | Memanggil QuickDrop dengan perintah "ambil". Untuk dipasang di Tombol Tindakan/Ketuk Belakang/otomasi |

Satu Pintasan utama berarti satu tempat untuk diperbarui.

### 7.2 Penyiapan tanpa mengetik

1. Halaman pairing menampilkan **"Tambahkan Pintasan"** (tautan iCloud).
2. Lalu **"Aktifkan"**: tautan `shortcuts://run-shortcut?name=QuickDrop&input=text&text=<kode penyiapan>` menjalankan Pintasan dengan kode penyiapan sebagai masukan **(verifikasi S1.1)**.
3. Pintasan menyimpan konfigurasi ke berkas `QuickDrop/config.json` di folder Pintasan **(verifikasi S1.1)**.

Kode penyiapan: `qd1.` + base64url dari `{pc_id, nama, host[], port, token}`.

**Cadangan bila S1.1 gagal:** *Import Questions* saat memasang Pintasan, dengan satu pertanyaan "Tempel kode penyiapan" dan tombol **Salin kode** di halaman.

### 7.3 Logika "Kirim ke PC"

1. Baca konfigurasi. Tidak ada → tampilkan cara menyiapkan.
2. `GET /hello` ke `<nama>.local`. Gagal dalam 2 detik → coba alamat IP tersimpan. Semua gagal → "PC tidak ditemukan. Pastikan Wi-Fi sama dan QuickDrop menyala."
3. Untuk setiap item: unggah sebagai isi mentah (`PUT /items/{nama}`) dengan `X-QD-Batch` yang sama. Teks/tautan → `POST /text`.
4. Pemberitahuan ringkas: "3 item terkirim ke PC-Rumah."
5. Sesekali cek `shortcut/manifest`. Ada versi baru → tawarkan tautan pembaruan.

### 7.4 Logika "Ambil dari PC"

1. `GET /drops?state=pending`. Kosong → "Tidak ada kiriman."
2. Untuk setiap item: unduh, lalu foto/video → **Simpan ke Album Foto**, lainnya → **Simpan File**, teks → clipboard, tautan → tawarkan Buka.
3. `POST /drops/{id}/ack`.

### 7.5 Proses rilis Pintasan

Karena Pintasan tidak bisa ditinjau sebagai kode (B9):

- `shortcuts/SPEC.md` memuat daftar aksi langkah demi langkah sebagai sumber kebenaran.
- Setiap rilis: nomor versi di dalam Pintasan, tautan iCloud dicatat di `shortcuts/RELEASES.md`, daftar uji manual dijalankan.
- Uji kontrak API (§6) menjaga Pintasan lama tetap berfungsi.

### 7.6 Yang harus diukur

Batas ukuran file dan memori saat mengunggah video besar, apakah Pintasan terus berjalan saat layar terkunci, dan apakah file dari Lembar Bagikan benar-benar asli. Bila video ≥ 1 GB gagal lewat Pintasan, jalur web resumable menjadi jalur resmi untuk file besar.

---

## 8. Web app (Safari dan Layar Utama)

### 8.1 Layar

| Layar | Isi |
|---|---|
| **Beranda** | Status PC, kiriman "Dari PC" terbaru di atas (dengan thumbnail), tombol besar **Kirim ke PC** |
| **Kirim** | Foto/video, file, kamera langsung, teks/tautan. Antrean dengan progres, kecepatan, sisa waktu, tombol ulangi |
| **Riwayat** | Transfer terakhir di kedua arah |
| **Setelan & bantuan** | Pasang Pintasan, pemicu satu gerakan (panduan bergambar), tes koneksi, putuskan perangkat |

### 8.2 Tetap masuk di Layar Utama

Karena penyimpanan web app terpisah dari Safari (B4), ada dua kandidat. Dipilih lewat spike S1.3:

| Kandidat | Cara kerja | Kelebihan | Kekurangan |
|---|---|---|---|
| **Cookie** (diutamakan) | Saat pairing, server memasang cookie `HttpOnly; SameSite=Strict`. iOS menyalinnya saat pemasangan | Tidak ada rahasia di URL | Bergantung pada perilaku iOS 17.2+. Butuh perlindungan CSRF (§10.3) |
| Tautan mulai | Sebelum "Tambah ke Layar Utama", halaman pindah ke URL yang memuat kredensial khusus Layar Utama | Tidak bergantung pada penyalinan cookie | Rahasia ada di URL; harus bisa dicabut terpisah |

### 8.3 Mesin unggah

- **Chunk 8 MB** lewat `PATCH`, 2 file paralel. Ukuran chunk disetel dari hasil ukur.
- **Lanjut otomatis:** saat halaman terlihat lagi (`visibilitychange`) atau jaringan kembali, tanya offset (`HEAD`) lalu lanjutkan dari sana.
- **Halaman dimuat ulang atau dimatikan iOS:** pilihan file hilang dari browser. Daftar "Belum selesai" menampilkan sampai mana tiap file, dan unggahan lanjut dari sana setelah file yang sama dipilih sekali lagi. Yang dibandingkan isinya, bukan nama atau tanggalnya ([ADR 0006](adr/0006-unggahan-resumable.md) butir 15–17).
- Ulangi dengan jeda bertambah (1, 2, 4, 8 detik). Setelah 5 kali gagal → tombol **Ulangi**.
- Bila layar akan terkunci di tengah unggahan besar, tampilkan saran: "Biarkan layar menyala, atau pakai Pintasan untuk file besar."
- Kirim `X-QD-Modified` dari `File.lastModified`.

### 8.4 Menyimpan dari PC

| Konteks | Foto | Video dan file lain |
|---|---|---|
| HTTP (default) | Tampilkan gambar penuh; tekan-lama → Simpan ke Foto | Tautan unduh → aplikasi File. "Unduh semua (.zip)" |
| HTTPS (mode aman) | Tombol **Simpan** → lembar bagikan asli (`navigator.share` dengan file) → Simpan Gambar | Sama, lewat lembar bagikan |

Di kedua konteks, halaman menyarankan Pintasan "Ambil dari PC" sebagai cara tercepat.

### 8.5 Batasan teknis

- Tanpa framework. Anggaran ukuran < 100 KB. CSP ketat tetap berlaku.
- Semua teks dari server dimasukkan lewat `textContent`.
- Bahasa Indonesia dan Inggris, mode gelap, ukuran sentuh ≥ 44 pt.
- **Uji otomatis:** Playwright dengan mesin WebKit di CI (mendekati Safari), ditambah daftar uji di iPhone sungguhan.

---

## 9. Aplikasi PC untuk alur iOS

| Bagian | Isi | Selesai bila |
|---|---|---|
| **Onboarding** | Cek profil jaringan (Private?), aturan firewall, port. Lalu QR pairing | Pengguna baru sampai ke transfer pertama ≤ 2 menit |
| **Jendela tray** | Status, tombol **Hubungkan iPhone**, area seret-lepas, kiriman aktif, perangkat, riwayat | Semua alur §5 bisa dilakukan tanpa terminal |
| **Notifikasi** | Terima/tolak, selesai (Buka/Tampilkan di folder/Salin), perangkat baru (Batalkan) | |
| **Send To** | Pintasan di folder `shell:sendto` | Klik kanan → Kirim ke → QuickDrop berfungsi |
| **Menu klik kanan Windows 11 + Share** | Butuh identitas paket | Dikerjakan bersama installer MSIX |
| **Tombol pintas global** | Kirim clipboard / file terpilih | |
| **`qd doctor`** | Diagnosa: profil jaringan, firewall, mDNS, daftar IP, isolasi klien, dukungan hotspot | Setiap masalah di §12 punya pesan dan saran |
| **Jalan saat login** | Daemon + tray otomatis; visibilitas mengikuti setelan | |

Kerangka UI: keputusan K3 (Tauri v2 vs WinUI 3) harus diambil **sebelum fase I-4**.

---

## 10. Keamanan

### 10.1 Tingkat perlindungan jalur

| Tingkat | Perlindungan | Biaya bagi pengguna | Rencana |
|---|---|---|---|
| **T0** HTTP di Wi-Fi tepercaya | Autentikasi (token). Isi **tidak** terenkripsi di jaringan | Tidak ada | Default, **hanya di profil jaringan Private**. Di jaringan Public, aplikasi menolak dan menawarkan T1 |
| **T1** Mode langsung (hotspot WPA2 dari PC) | Terenkripsi di lapisan Wi-Fi, tanpa router | Pindai satu QR Wi-Fi | Fase I-6, bergantung spike S0.7 |
| **T3** Mode aman: HTTPS dengan CA lokal | Terenkripsi ujung ke ujung di kedua jalur (Pintasan dan web). Membuka fitur *secure context* | Pasang profil + aktifkan kepercayaan (±8 ketukan, sekali) | Opsional, Fase I-6, **hanya bila S1.9 lulus** |

**Opsi yang dipertimbangkan dan tidak dipilih:**

- *Enkripsi di lapisan aplikasi (kunci di QR):* hanya bisa di halaman web (Pintasan tidak punya aksi enkripsi), dan JavaScript-nya sendiri dikirim lewat HTTP sehingga penyerang aktif bisa mengubahnya. Manfaat sebagian dengan biaya besar.
- *Domain publik + sertifikat resmi:* butuh layanan cloud untuk menerbitkan sertifikat per pemasangan. Bertentangan dengan sifat lokal proyek.

**Catatan pembanding:** LocalSend juga memakai HTTP biasa untuk jalur browser-nya, dengan alasan yang sama (browser menolak sertifikat buatan sendiri).

### 10.2 Rancangan mode aman (T3)

- CA dibuat di PC saat mode diaktifkan: kunci P-256, `CA:TRUE`, `pathLen:0`, dengan *name constraints* yang membatasi ke nama `.local` PC ini dan rentang IP privat **(verifikasi: apakah iOS menghormatinya)**.
- Kunci CA dilindungi dengan perlindungan data Windows, hanya untuk pengguna ini.
- Sertifikat server diterbitkan otomatis untuk nama dan IP saat ini, berlaku 90 hari, diperbarui sendiri.
- Halaman menuntun pemasangan profil langkah demi langkah, dan menguji hasilnya.
- Mencabut: hapus profil di iPhone; PC membuat CA baru.

### 10.3 Kontrol lain

| Ancaman | Kontrol |
|---|---|
| Situs jahat di browser menyerang server lokal (*DNS rebinding*) | Header `Host` harus cocok dengan daftar nama/IP milik PC. Tanpa CORS |
| CSRF (bila autentikasi cookie dipakai) | `SameSite=Strict` + header khusus wajib pada semua permintaan yang mengubah data |
| Tangkapan layar QR | Kode pairing sekali pakai, 5 menit, hanya saat jendela terbuka |
| iPhone hilang | Cabut per perangkat; token hanya tersimpan sebagai hash |
| Pencurian isi clipboard | Mati secara default, izin per perangkat, notifikasi setiap dibaca, hanya teks |
| Disk dipenuhi | Kuota per perangkat per hari + batas ruang kosong minimum |
| Tautan tamu disalahgunakan | Hanya satu kiriman, hanya unduh, 10 menit |
| File berbahaya | Sanitasi nama, Mark-of-the-Web, peringatan tipe eksekusi (sudah ada) |
| Parser HTTP | Target fuzz baru untuk handler jembatan (§17) |
| Privasi | Tanpa telemetri. Log menyensor token dan nama file |

Token Pintasan tersimpan di berkas konfigurasi di iCloud Drive pengguna. Ini dijelaskan di halaman bantuan; mencabut perangkat di PC membatalkannya.

---

## 11. Kinerja

Target awal, **dikalibrasi ulang setelah uji perangkat**:

| Metrik | Target | Cara ukur |
|---|---|---|
| Pintasan: dari ketuk "Kirim ke PC" sampai unggahan mulai | ≤ 1,5 detik | Log waktu di PC + stopwatch |
| "Ambil dari PC": dari gerakan sampai foto pertama tersimpan | ≤ 3 detik (foto 5 MB) | Sama |
| Unggah web, Wi-Fi 5 GHz lewat router | ≥ 25 MB/s | Tes kecepatan di halaman |
| Unggah Pintasan | ≥ 15 MB/s | Log PC |
| Unduh ke iPhone | ≥ 30 MB/s | Tes kecepatan di halaman |
| Mode langsung (hotspot) | ≥ 15 MB/s | Sama |
| Memori daemon saat transfer 4 GB | < 100 MB | Pemantau proses |
| CPU daemon saat diam | < 1% | Pemantau proses |

**Teknik:**

| Area | Teknik |
|---|---|
| Unggah | Isi mentah (tanpa multipart) untuk web; chunk adaptif; 2 file paralel; koneksi dipakai ulang |
| Disk | Tulis per 1–4 MB di thread terpisah; alokasikan ukuran file di awal bila diketahui |
| Unduh | Range; penyangga baca 1 MB; zip dialirkan tanpa kompresi |
| Penemuan | `.local` lebih dulu, IP tersimpan sebagai cadangan, batas waktu 2 detik |
| Jaringan | Sarankan 5 GHz; tampilkan kecepatan nyata; sarankan mode langsung atau kabel LAN bila lambat (B11) |
| Thumbnail | Dibuat sekali di PC, disimpan di cache |

**Alat ukur:** `qd bench` (loopback dan LAN), tes kecepatan di halaman web, dan ambang batas kinerja loopback di CI untuk menangkap kemunduran.

---

## 12. Fidelitas media dan keandalan

### 12.1 Matriks fidelitas (diisi dari spike S1.6)

| Jenis | Lewat Pintasan (harapan) | Lewat Safari (harapan) | Yang dicek |
|---|---|---|---|
| Foto HEIC | Asli | Mungkin jadi JPEG (B6) | Format, resolusi, EXIF, lokasi |
| Live Photo | Tidak pasti | Foto diam saja | Apakah video pendampingnya ikut |
| ProRAW/DNG | Tidak pasti | Tidak pasti | Format dan ukuran |
| Video HEVC/4K/HDR | Asli | Mungkin dikompresi | Codec, bitrate, durasi |
| Tangkapan layar (PNG), PDF, dokumen | Asli | Asli | Nama file |
| Tautan, teks | Utuh | Utuh | Karakter non-Latin |

**Setelan:** "Format foto: Asli / Paling kompatibel (JPEG)". Di Windows, HEIC butuh ekstensi HEIF; aplikasi memberi tahu bila belum terpasang dan menawarkan konversi di PC bila codec tersedia **(verifikasi)**.

### 12.2 Matriks kegagalan

| Kejadian | Deteksi | Respons |
|---|---|---|
| Layar terkunci di tengah unggahan web | Halaman tersembunyi / permintaan gagal | Lanjut otomatis dari offset terakhir saat halaman terlihat |
| Halaman dimuat ulang atau dimatikan iOS di tengah unggahan web | Catatan halaman + jawaban PC saat dibuka lagi | Daftar "Belum selesai"; pilih file yang sama sekali lagi, sisanya saja yang dikirim |
| Wi-Fi berpindah atau IP PC berubah | `/hello` gagal | Coba `.local`, lalu IP lain. Web app menampilkan "Mencari PC…" |
| `.local` tidak bisa diakses | Batas waktu 2 detik | Pakai IP tersimpan; halaman menawarkan "perbarui alamat" lewat QR |
| PC tidur | — | PC dicegah tidur selama ada transfer atau kiriman menunggu (bisa diatur) |
| Daemon dimulai ulang di tengah unggahan | Status unggahan disimpan ke disk | Unggahan resumable bisa dilanjutkan |
| Profil jaringan Public | Dicek saat mulai | Tolak dengan penjelasan + tombol perbaiki, atau tawarkan mode langsung |
| Firewall memblokir | `qd doctor` / tes koneksi | Tombol buat aturan (butuh admin sekali) |
| Router mengisolasi perangkat (jaringan tamu) | PC dan iPhone sama-sama online tapi tidak saling melihat | Sarankan mode langsung |
| VPN / Relai Pribadi iCloud di iPhone | Tes koneksi gagal padahal Wi-Fi sama | Petunjuk mematikan untuk jaringan lokal **(verifikasi S1.8)** |
| Disk PC penuh | Cek sebelum menerima | 507 + pesan jelas di iPhone |
| Penyimpanan iPhone penuh | Pintasan gagal menyimpan | Kiriman tetap "Menunggu"; bisa diambil lagi |
| Kiriman ganda | Hash sama | Tidak disimpan ulang |

---

## 13. Rekomendasi cepat yang tidak butuh kode baru

Bisa dicoba sekarang dengan `qd bridge`, sebagai bagian dari uji perangkat: buat Pintasan "Kirim ke PC" sesuai [S0.2-S0.3-iphone.md](spikes/S0.2-S0.3-iphone.md), pasang di Ketuk Belakang, dan catat berapa detik dari ketukan sampai file muncul di PC. Angka ini menjadi garis dasar untuk §11.

---

## 14. Tingkat B — interoperabilitas LocalSend (opsional)

**Alasan:** LocalSend adalah aplikasi gratis yang sudah ada di App Store. Bila QuickDrop berbicara protokolnya, PC muncul di daftar perangkat LocalSend di iPhone, dan **PC bisa mengirim ke iPhone secara langsung** selama aplikasi itu terbuka. Ini menutup kekurangan terbesar Tingkat A tanpa membuat aplikasi sendiri.

**Protokol (v2.2, dari spesifikasi resminya):**

| Bagian | Ringkasan |
|---|---|
| Penemuan | UDP multicast `224.0.0.167:53317`; balasan lewat `POST /api/localsend/v2/register`. Ada cadangan pemindaian HTTP |
| Kirim | `prepare-upload` (metadata, PIN opsional) → token per file → `upload` isi mentah, boleh paralel → `cancel` |
| Unduh lewat browser | `prepare-download` → `download`, lewat HTTP biasa |
| Keamanan | HTTPS dengan sertifikat buatan sendiri; sidik jari = SHA-256 sertifikat. Cara verifikasi tidak dirinci di spesifikasi |

**Pekerjaan:** crate `qd-localsend` (penemuan, penerima, pengirim), penyematan sidik jari saat pertama bertemu, target fuzz untuk parser JSON-nya, integrasi ke pemilih perangkat. Perkiraan 2–3 minggu.

**Yang harus dicek dulu:** repo protokol punya folder `v3/` (apakah ada versi baru), lisensi protokol dan aplikasinya, dan apakah aplikasi iOS-nya memang harus di latar depan untuk menerima **(verifikasi S1.11)**.

**Gerbang:** diputuskan setelah beta Tingkat A, berdasarkan seberapa sering pengguna mengeluhkan "PC tidak bisa mengirim langsung".

---

## 15. Tingkat C — aplikasi iOS pendamping (gerbang keputusan)

| | Tingkat A | Aplikasi pendamping |
|---|---|---|
| iPhone → PC | Pintasan (2 ketukan) | Share extension (2 ketukan), dengan progres dan unggah latar belakang |
| PC → iPhone | iPhone mengambil | Langsung saat aplikasi terbuka; di latar belakang tetap butuh layanan notifikasi Apple (server) |
| Penemuan | `.local` + IP | Bonjour otomatis |
| Enkripsi | HTTP, atau profil CA | TLS dengan penyematan sertifikat, tanpa profil |
| File asli, Live Photo | Belum pasti | Ya (akses pustaka foto) |
| Pemasangan | Tidak ada | App Store / TestFlight |

**Biaya:** Apple Developer Program (US$99/tahun), proses tinjauan App Store, dan **macOS untuk membangun**. PC pengembangan ini Windows; pembangunan bisa lewat runner macOS di CI dan TestFlight, tapi men-debug tanpa Mac akan lambat.

**Kriteria untuk memulai:** salah satu terpenuhi setelah beta Tingkat A:

1. Pintasan gagal untuk video besar dan jalur web tidak cukup nyaman.
2. File asli (HEIC/Live Photo) tidak bisa dipertahankan lewat Tingkat A.
3. Ada rencana rilis publik yang membenarkan biayanya.

Catatan: di Uni Eropa, aturan DMA mengarah pada alternatif AirDrop yang bisa tampil sejajar di lembar bagikan. Bila itu berlaku lebih luas, nilai aplikasi pendamping naik. Belum ada kepastian untuk wilayah lain.

---

## 16. Spike iOS tambahan (digabung dengan uji perangkat)

Sebelum uji, dibuat **"lab iOS"**: beberapa endpoint percobaan di `qd bridge --lab` (cookie, Range, unggah per chunk, tautan `shortcuts://`), supaya semua asumsi bisa dibuktikan dalam satu sesi. Perkiraan 2–3 hari kerja.

| Spike | Pertanyaan | Menentukan |
|---|---|---|
| S0.2, S0.3, S0.7 | (sudah direncanakan) Pintasan ke `.local`, Safari, hotspot | Dasar semuanya |
| **S1.1** | Tautan `shortcuts://run-shortcut…&text=` dari Safari berfungsi? Pintasan bisa menyimpan/membaca berkas konfigurasi? | §7.2 |
| **S1.2** | Pintasan mengunduh lalu "Simpan ke Album Foto": foto, video 1 GB? Berapa lama? | §5.2 cara A |
| **S1.3** | Web app Layar Utama: cookie ikut tersalin? Tautan mulai dengan kredensial bertahan? | §8.2 |
| **S1.4** | Range: pratinjau video dan lanjut unduhan di Safari | §8.4 |
| **S1.5** | Unggah per chunk saat layar terkunci / pindah aplikasi: apa yang terjadi, bisakah lanjut? Hal yang sama untuk Pintasan | §8.3, §7.6 |
| **S1.6** | Fidelitas: isi matriks §12.1 untuk kedua jalur | §12.1, setelan format |
| **S1.7** | Tombol Tindakan, Ketuk Belakang, Pusat Kontrol, otomasi Wi-Fi "Jalankan Segera": berjalan tanpa konfirmasi? | §5.2 |
| **S1.8** | `.local` dari Safari dan dari Pintasan; dialog izin Jaringan Lokal; pengaruh VPN/Relai Pribadi | §12.2 |
| **S1.9** | Profil CA lokal: bisa dipasang dan dipercaya di iOS 26? *Name constraints* dihormati? Pintasan memercayainya? | Mode aman (T3) |
| **S1.10** | Pembanding: aplikasi File iOS → "Sambungkan ke Server" (SMB) ke folder bersama Windows. Seberapa praktis? | Apakah perlu didokumentasikan sebagai alternatif |
| **S1.11** | LocalSend di iPhone: terima dari PC saat aplikasi di latar depan/belakang (pakai LocalSend untuk Windows sebagai pengirim) | Tingkat B |
| **S1.12–S1.14** | Halaman utama di Safari: unggahan selamat dari layar terkunci, kiriman baru muncul sendiri (*long-poll*), zip terbuka di aplikasi File? | Memastikan [ADR 0006](adr/0006-unggahan-resumable.md) dan [ADR 0007](adr/0007-kiriman-v2-dan-zip.md) di iPhone |

**Gerbang G0 (gabungan, target 5 Januari 2027):** hasil S0.x dan S1.x menentukan cabang di §5–§10. Tanggal ini menggantikan 29 Desember di rencana sebelumnya, karena lab iOS perlu dibuat dulu.

---

## 17. Tahapan kerja

### I-0 — Lab iOS dan uji perangkat (22 Des 2026 – 4 Jan 2027)

> **Status 0.1 (22 Des 2026): selesai.** `qd bridge --lab` dan panduannya ada di [spikes/S1-lab-ios.md](spikes/S1-lab-ios.md). Dukungan Range untuk unduhan (bagian dari I-2.4) ikut dibangun karena dibutuhkan lab. S1.9 (profil CA) ditunda ke lab tahap 2.

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 0.1 | Lab iOS (`qd bridge --lab`) + panduan uji S1.x | Semua spike bisa dijalankan dari satu halaman |
| 0.2 | Uji perangkat oleh pemilik proyek (±2 jam) | Tabel hasil S0.x dan S1.x terisi |
| 0.3 | Gerbang G0: perbarui dokumen ini sesuai hasil | Cabang rancangan terpilih, tanda **(verifikasi)** hilang |

### I-1 — Fondasi (3 minggu, 5–25 Jan 2027)

Sama dengan Fase 1 di [rencana-berikutnya.md](rencana-berikutnya.md): daemon, IPC, penulisan file async, pembatalan, visibilitas, threat model. **Tambahan untuk iOS:**

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 1.9 | Penyimpanan perangkat (`devices.json`, token sebagai hash, izin) | Uji: tambah, cabut, token lama ditolak |
| 1.10 | Model "kiriman" di `qd-core` (status, kedaluwarsa, target) + perintah IPC | `qd push <file>` membuat kiriman tanpa memulai ulang daemon |
| 1.11 | Crate `qd-win` (cegah tidur, clipboard, Send To) | Satu-satunya tempat `unsafe`, dengan tinjauan |

**Status I-1 (22 Des 2026, dimulai lebih awal karena tidak bergantung pada hasil uji perangkat):**

| # | Pekerjaan | Status |
|---|---|---|
| 1.1 | Penulisan file async di penerima Quick Share | ✅ Selesai. Test beban dengan disk lambat tiruan belum dibuat |
| 1.2 | Model transfer bersama | 🟡 Sebagian: log kejadian dan aliran peristiwa bersama untuk kedua kanal. Model `Transfer` dengan status per transfer belum |
| 1.3 | Batalkan dari PC | ⚪ Belum |
| 1.4 | Visibilitas Off / 10 menit / Selalu | ✅ Selesai (`qd visibility`), default tersembunyi |
| 1.5 | Daemon + file pengaturan + satu instance | ✅ Selesai (`qd daemon`). Log ke file dan jalan saat login belum |
| 1.6 | IPC named pipe + perintah klien | ✅ Selesai (`qd status`, `pair`, `push`, `drops`, `pending`, `accept`, `reject`, `visibility`, `activity`, `stop`). Daftar akses pipa khusus pemilik belum ([ADR 0004](adr/0004-daemon-dan-ipc.md)) |
| 1.7 | Threat model + ADR 0004 | ✅ Selesai: [threat-model.md](threat-model.md), [ADR 0004](adr/0004-daemon-dan-ipc.md) |
| 1.8 | Fuzz protokol kendali | ✅ Selesai (target `ipc_request`) |
| 1.9 | Penyimpanan perangkat | ✅ Selesai bersama pairing sekali pakai dari I-2.1 ([ADR 0005](adr/0005-pairing-per-perangkat.md)): `qd pair`, `qd devices`, cabut per perangkat. Izin per perangkat dan ganti nama belum |
| 1.10 | Kiriman dinamis + `qd push` | ✅ Selesai di jembatan dan daemon. Masih di API v1; "sudah diambil" berarti file diunduh penuh, belum konfirmasi dari Pintasan |
| 1.11 | Crate `qd-win` | ⚪ Belum |

### I-2 — API v2 (3 minggu, 26 Jan – 15 Feb 2027)

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 2.1 | Pairing sekali pakai + token per perangkat | Kode lama, kedaluwarsa, dan dipakai ulang ditolak |
| 2.2 | Unggahan resumable (`POST/PATCH/HEAD/DELETE`) dengan status di disk | Uji properti: batas chunk acak, putus di titik acak, mulai ulang daemon → file identik |
| 2.3 | Kiriman: daftar, *long-poll*, ack, kunci per item, kedaluwarsa | Uji alur lengkap PC → klien tiruan |
| 2.4 | Unduhan dengan Range + zip mengalir | Uji Range (awal, tengah, akhir, tidak valid) |
| 2.5 | Thumbnail untuk gambar di kiriman | Galeri menampilkan thumbnail < 200 ms |
| 2.6 | Penamaan, waktu file, deteksi duplikat, cek ruang disk, kuota | Uji per aturan |
| 2.7 | Pemeriksaan `Host`, format galat seragam, alias v1 | Uji kontrak v1 tetap lulus |
| 2.8 | Target fuzz: handler HTTP jembatan | Jalan di CI |

**Status I-2 (22 Des 2026, sebagian dikerjakan lebih awal):**

| # | Pekerjaan | Status |
|---|---|---|
| 2.1 | Pairing sekali pakai + token per perangkat | ✅ Selesai ([ADR 0005](adr/0005-pairing-per-perangkat.md)) |
| 2.2 | Unggahan resumable | ✅ Selesai ([ADR 0006](adr/0006-unggahan-resumable.md)). Uji acak (potongan acak, koneksi diputus, jembatan dimulai ulang) lulus; di browser desktop, unggahan 400 MB selamat dari jembatan yang dimatikan paksa. Setelah halaman dimuat ulang, unggahan yang belum selesai tampil lagi dan lanjut dari posisi terakhir begitu file yang sama dipilih ulang. Belum diuji di Safari iOS |
| 2.3 | Kiriman: daftar, *long-poll*, ack | ✅ Selesai ([ADR 0007](adr/0007-kiriman-v2-dan-zip.md)). `GET /api/v2/drops` dengan `wait`/`since`, `POST …/ack`, kiriman kedaluwarsa hilang dari daftar. Halaman web memperbarui daftarnya sendiri; `qd status` menunjukkan jumlah halaman yang terbuka. Ack masih per kiriman, belum per item. Belum diuji di Safari iOS |
| 2.4 | Unduhan dengan Range + zip mengalir | ✅ Selesai. Zip tanpa kompresi, ZIP64 bila perlu, dialirkan tanpa file sementara; terbaca oleh libarchive (`tar` Windows) dan .NET, termasuk arsip 5,9 GB. Zip sendiri belum mendukung Range. Belum diuji di aplikasi File iOS |
| 2.5 | Thumbnail | ⚪ Belum |
| 2.6 | Penamaan, waktu file, duplikat, ruang disk, kuota | 🟡 Waktu file, deteksi duplikat, dan cek ruang disk (507) selesai, juga untuk Quick Share. Kuota byte per perangkat belum |
| 2.7 | Pemeriksaan `Host`, format galat seragam, alias v1 | ✅ Selesai. `/api/v2/hello`, `/items`, `/text`, `/uploads`; `/api/v1` tetap dengan format galat lamanya. Uji kontrak yang meniru Pintasan menunggu Pintasan pertama dirilis |
| 2.8 | Target fuzz handler HTTP | ⚪ Belum |

### I-3 — Pintasan dan web app (3 minggu, 16 Feb – 8 Mar 2027) → **MI-1**

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 3.1 | Pintasan QuickDrop v1 + pembungkus "Ambil dari PC" + `SPEC.md` | Semua alur §7 lulus daftar uji di iPhone |
| 3.2 | Penyiapan tanpa mengetik (tautan `shortcuts://` atau cadangannya) | Setup dari nol ≤ 2 menit |
| 3.3 | Web app v2: Beranda, Kirim, Riwayat, Setelan | Uji Playwright WebKit di CI + uji iPhone |
| 3.4 | Mesin unggah resumable di halaman | Video 1 GB selesai walau layar dikunci dua kali di tengah |
| 3.5 | Tetap masuk di Layar Utama (hasil S1.3) | Ikon Layar Utama langsung terhubung |
| 3.6 | Panduan pemicu satu gerakan (bergambar) | Pengguna bisa memasang Ketuk Belakang tanpa bantuan |

**MI-1 (8 Maret 2027):** iPhone → PC dalam 2 ketukan dan PC → iPhone dalam satu gerakan, masih dengan daemon tanpa jendela.

### I-4 — Aplikasi PC (4 minggu, 9 Mar – 5 Apr 2027) → **MI-2**

Isi §9: onboarding, jendela tray, notifikasi, Send To, tombol pintas, `qd doctor`, jalan saat login.

**MI-2 (5 April 2027):** semua alur tanpa terminal. Uji kegunaan dengan 5 orang awam: setup ≤ 2 menit tanpa bantuan.

### I-5 — Kinerja, fidelitas, keandalan (2 minggu, 6–19 Apr 2027)

| # | Pekerjaan | Selesai bila |
|---|---|---|
| 5.1 | `qd bench` + tes kecepatan di halaman + ambang batas di CI | Angka §11 terukur dan tercatat |
| 5.2 | Penyetelan (chunk, paralel, penyangga, alokasi awal) | Target §11 tercapai atau direvisi dengan alasan |
| 5.3 | Setelan format foto + penanganan HEIC di PC | Matriks §12.1 terpenuhi sesuai hasil spike |
| 5.4 | Seluruh matriks kegagalan §12.2 | Setiap baris punya uji atau langkah uji manual |

### I-6 — Mode langsung, mode aman, dan beta (3 minggu, 20 Apr – 10 Mei 2027) → **MI-3**

| # | Pekerjaan | Syarat |
|---|---|---|
| 6.1 | Mode langsung terintegrasi (hotspot + alur dua QR + aturan firewall) | S0.7 lulus |
| 6.2 | Mode aman HTTPS (CA lokal, profil, panduan) + fitur *secure context* di web app | S1.9 lulus dan keputusan K-I3 |
| 6.3 | Hardening: fuzz panjang, uji beban, tinjau threat model | — |
| 6.4 | Beta tertutup iOS ⇄ PC (10–20 pengguna) | — |

**MI-3 (±10 Mei 2027):** beta iOS ⇄ PC.

### Setelah MI-3

| Pekerjaan | Perkiraan |
|---|---|
| Kirim ke Android (Fase 2 lama) | 4 minggu |
| Tingkat B (LocalSend), bila diputuskan | 2–3 minggu |
| Hardening menyeluruh + installer + beta v1.0 | 7 minggu |

```mermaid
gantt
    title Jalur iOS — estimasi 1 developer
    dateFormat YYYY-MM-DD
    axisFormat %d %b
    section Persiapan
    I-0 Lab iOS + uji perangkat      :i0, 2026-12-22, 14d
    Gerbang G0                       :milestone, g0, 2027-01-05, 0d
    section Inti
    I-1 Fondasi                      :i1, 2027-01-05, 21d
    I-2 API v2                       :i2, after i1, 21d
    I-3 Pintasan + web app (MI-1)    :i3, after i2, 21d
    section Produk
    I-4 Aplikasi PC (MI-2)           :i4, after i3, 28d
    I-5 Kinerja & keandalan          :i5, after i4, 14d
    I-6 Mode langsung/aman + beta (MI-3) :i6, after i5, 21d
    section Sesudahnya
    Kirim ke Android                 :an, after i6, 28d
    Hardening + beta v1.0            :be, after an, 49d
```

| Milestone | 1 developer | 2 developer (UI paralel sejak I-2) |
|---|---|---|
| MI-1 alur inti iOS | 8 Mar 2027 | 8 Mar 2027 |
| MI-2 tanpa terminal | 5 Apr 2027 | ±pertengahan Mar 2027 |
| MI-3 beta iOS ⇄ PC | ±10 Mei 2027 | ±pertengahan Apr 2027 |
| Beta v1.0 lengkap (termasuk kirim ke Android) | ±akhir Jul 2027 | ±pertengahan Jun 2027 |

**Dampak terhadap rencana sebelumnya:** cakupan iOS bertambah sekitar 6 minggu (unggahan resumable, web app Layar Utama, penyiapan tanpa mengetik, mode aman), dan "kirim ke Android" mundur ke setelah MI-3. Beta v1.0 lengkap bergeser dari ±akhir Juni ke ±akhir Juli 2027 untuk 1 developer. Semua tanggal adalah estimasi dan direvisi di G0.

---

## 18. Pengujian dan ukuran keberhasilan

| Lapisan | Isi |
|---|---|
| Uji kontrak | Permintaan persis seperti Pintasan setiap versi rilis; v1 dan v2 |
| Uji properti | Unggahan resumable dengan batas chunk dan titik putus acak |
| Uji HTTP | Pairing (kedaluwarsa, pakai ulang), Range, kiriman, kuota, `Host` |
| Uji browser | Playwright WebKit di CI untuk web app |
| Fuzz | Handler HTTP jembatan; parser kode penyiapan |
| Kinerja | `qd bench` dengan ambang batas di CI |
| Perangkat | Daftar uji per rilis di iPhone (iOS 26; iOS 17/18 dan iPad bila tersedia) |
| Kegunaan | 5 orang awam: waktu sampai transfer pertama, jumlah kesalahan |

**Ukuran keberhasilan beta (MI-3):**

| Ukuran | Target |
|---|---|
| Setup pertama tanpa bantuan | ≤ 2 menit pada ≥ 4 dari 5 penguji |
| iPhone → PC | 2 ketukan; berhasil ≥ 98% dari 200 percobaan |
| PC → iPhone | 1 gerakan; berhasil ≥ 98% dari 200 percobaan |
| Unggahan 1 GB dengan gangguan (kunci layar) | Selesai tanpa mengulang dari nol |
| Kecepatan | Sesuai §11 setelah kalibrasi |
| Temuan keamanan kritis/tinggi | 0 |

---

## 19. Risiko

| # | Risiko | Peluang | Dampak | Mitigasi |
|---|---|---|---|---|
| R1 | Pintasan tidak sanggup video besar atau dibatasi iOS | Sedang | Tinggi | Jalur web resumable sebagai jalur resmi file besar; Tingkat C sebagai jalan keluar |
| R2 | Penyiapan tanpa mengetik (`shortcuts://`) tidak berfungsi | Sedang | Sedang | Cadangan *Import Questions* + tombol salin |
| R3 | File asli tidak bisa dipertahankan lewat jalur mana pun | Sedang | Sedang | Jujur di UI; setelan format; kriteria Tingkat C |
| R4 | Apple mengubah perilaku Pintasan/Safari di versi iOS baru | Sedang | Tinggi | Uji di iOS beta; uji kontrak; API toleran |
| R5 | Mode aman gagal (profil CA bermasalah) | Sedang | Rendah | Opsional; T0 + T1 tetap ada |
| R6 | Pengguna tetap menganggapnya "bukan AirDrop" | Tinggi | Sedang | Onboarding jujur; pemicu satu gerakan; Tingkat B |
| R7 | Cakupan melebar (clipboard, pindai, cadangan foto otomatis) | Tinggi | Sedang | Daftar tunggu v1.x; hanya §5 yang masuk beta |
| R8 | Tidak ada iPhone uji versi lama | Sedang | Rendah | Beta tester; nyatakan iOS 17+ sebagai syarat minimum |
| R9 | Tanggal G0 mundur karena uji perangkat tertunda | Sedang | Sedang | I-1 tidak bergantung pada hasil spike dan bisa mulai lebih dulu |

**Daftar tunggu v1.x** (sengaja tidak masuk beta): cadangan foto baru otomatis saat di rumah, Web Push, banyak PC dalam satu web app, kirim folder, lanjut unduhan di Pintasan.

---

## 20. Keputusan yang dibutuhkan

| # | Keputusan | Batas waktu | Rekomendasi |
|---|---|---|---|
| K-I1 | Urutan: jalur iOS sebelum "kirim ke Android" | Sekarang | Ya (sesuai permintaan fokus iOS) |
| K-I2 | Autentikasi web app Layar Utama: cookie atau tautan mulai | G0 (hasil S1.3) | Cookie bila terbukti |
| K-I3 | Mode aman HTTPS dengan profil CA | Sebelum I-6 | Bangun hanya bila S1.9 lulus dan ada kebutuhan nyata |
| K-I4 | Clipboard dua arah | Sebelum I-3 | Ya, mati secara default |
| K-I5 | Tingkat B (LocalSend) | Setelah MI-3 | Putuskan dari umpan balik beta |
| K-I6 | Tingkat C (aplikasi iOS, US$99/tahun + macOS) | Setelah MI-3 | Tunda; pakai kriteria §15 |
| K3 | Kerangka UI (Tauri v2 / WinUI 3) | Sebelum I-4 (9 Mar 2027) | Tauri v2 |
| K1 | Lisensi repo | Secepatnya | Apache-2.0 atau MIT |

---

## 21. Sumber

- MDN, Web Share API: https://developer.mozilla.org/docs/Web/API/Web_Share_API — web.dev: https://web.dev/articles/web-share
- Apple, pemicu otomasi di Pintasan: https://support.apple.com/en-ie/guide/shortcuts/apde31e9638b/ios
- Matthew Cassinelli, otomasi "Run Immediately": https://matthewcassinelli.com/automations-run-immediately-shortcuts-notifications/
- Isolasi penyimpanan web app Layar Utama: https://openpwa.net/reference/storage/home-screen-storage-isolation/
- Web app di iOS 26: https://mjtsai.com/blog/2025/10/03/web-apps-in-ios-26/ dan https://initialcharge.net/2025/10/open-as-web-app-option/
- Apple, memercayai profil sertifikat yang dipasang manual: https://support.apple.com/102390
- Forum Apple Developer, root pribadi tidak muncul di iOS 18: https://developer.apple.com/forums/thread/764673
- Penanganan unggahan HEIC dari iPhone: https://dev.to/heicnow/handling-heic-uploads-from-iphones-in-2026-what-breaks-and-how-to-fix-it-58a2
- Screen Wake Lock: https://caniuse.com/wake-lock — WebKit Bugzilla 254545: https://bugs.webkit.org/show_bug.cgi?id=254545
- Protokol LocalSend: https://github.com/localsend/protocol
