# S1 — Lab iOS

Satu sesi uji (±1,5–2 jam) untuk membuktikan asumsi iOS di [rencana-ios.md §16](../rencana-ios.md#16-spike-ios-tambahan-digabung-dengan-uji-perangkat). Hasilnya menentukan cabang rancangan di Gerbang G0.

## Cara kerja

`qd bridge --lab` menambahkan halaman `/lab` di jembatan iPhone. Halaman itu menjalankan sebagian uji sendiri dan **mengirim hasilnya ke PC**, jadi Anda tidak perlu mencatat sebagian besar hal. Semua hasil masuk ke `qd-lab-hasil.jsonl` di folder tempat perintah dijalankan, dan tampil di terminal sebagai baris `LAB …`.

| Spike | Diuji lewat | Dicatat |
|---|---|---|
| S1.3 Layar Utama: apa yang bertahan (cookie, tautan mulai, localStorage) | Bagian 3 halaman | Otomatis |
| S1.4 Range: video bisa diputar dari tautan | Bagian 6 | Otomatis (putar) + manual (simpan gambar) |
| S1.5 Unggah per chunk saat layar terkunci | Bagian 4 | Otomatis, lengkap dengan lini masa |
| S1.6 Format file yang tiba (HEIC/JPEG, HEVC/H.264) | Bagian 5 + Pintasan | Otomatis (PC memeriksa isi file) |
| S1.1 Tautan `shortcuts://` + berkas konfigurasi Pintasan | Bagian 7 + Pintasan "QD Lab" | Otomatis (Pintasan memanggil PC) |
| S1.8 Nama `.local` dari Safari dan dari Pintasan | Bagian 2 dan 7 | Otomatis |
| S1.2 Pintasan mengunduh lalu menyimpan ke Foto | Pintasan "Ambil (lab)" | Manual (tombol di bagian 8) |
| S1.7 Pemicu satu gerakan | Pengaturan iPhone | Manual |
| S1.12 Unggahan di halaman utama selamat dari layar terkunci atau halaman yang dimuat ulang | Uji terpandu | Otomatis, lengkap dengan lini masa |
| S1.13 Kiriman baru muncul sendiri (*long-poll*) | Uji terpandu | Otomatis |
| S1.14 "Unduh semua (.zip)" terbuka di aplikasi File | Uji terpandu | Satu pertanyaan di akhir |
| S1.10 SMB lewat aplikasi File, S1.11 LocalSend | Di luar halaman | Manual, opsional |
| S1.9 Profil CA untuk HTTPS | — | **Ditunda** ke lab tahap 2 (baru dibutuhkan sebelum fase I-6) |

## Yang sudah terverifikasi tanpa iPhone (22 Des 2026)

- 89 test jembatan lulus, termasuk: koneksi diputus di tengah chunk → 700.000 byte yang sudah tiba tetap tersimpan dan unggahan lanjut dari sana; Range (206/416); cookie dan `?k=` hanya berlaku di mode lab.
- Halaman lab dicoba di browser desktop: lingkungan terdeteksi, unggah 9 MB dalam 3 chunk, tabel format, pratinjau gambar, catatan manual, dan uji Layar Utama (varian B) semuanya tercatat di file hasil. Tanpa error konsol.
- Uji terpandu dicoba di browser desktop untuk empat keadaan: halaman tetap hidup; halaman dimuat ulang lalu video yang sama muncul dengan nama dan tanggal lain (unggahan lanjut dari 32 MB); unggahan selesai selagi halaman mati; dan video yang isinya berubah di dua tempat (dilaporkan "BEDA di 2 dari 26 blok"). Semuanya tercatat benar.

**Belum terverifikasi:** semua perilaku di Safari iOS dan aplikasi Pintasan. Itulah gunanya sesi ini.

## Persiapan

1. PC dan iPhone di **Wi-Fi yang sama** dan tepercaya (rumah, bukan kafe). Profil jaringan Windows sebaiknya **Private**. Profil Public juga bisa, asalkan firewall sudah mengizinkan `qd.exe` di profil itu.
2. **Cegah PC tidur** selama sesi: banyak PC tidur setelah beberapa menit tanpa sentuhan, dan itu memutus uji. Biarkan juga layar laptop terbuka.
3. Siapkan minimal dua file kecil untuk uji zip (foto atau dokumen apa saja), lalu di folder proyek:
   ```powershell
   cargo run --release -p qd-cli -- bridge --lab --share <file 1> --share <file 2>
   ```
4. Bila dialog Windows Firewall muncul, izinkan untuk **Private networks**.
5. Pindai QR di terminal dengan Kamera iPhone. Halaman "QuickDrop Lab" terbuka dan menampilkan "Terhubung ke …".

> **Mode lab melonggarkan pengamanan.** Selama berjalan, cookie lab dan parameter `?k=` di URL diterima sebagai pengganti token, dan file yang diunggah otomatis bisa diunduh lagi. Pakai hanya di Wi-Fi rumah, dan hentikan dengan Ctrl+C setelah selesai. Kunci lab berganti setiap kali dijalankan.

## Urutan sesi

### A. Halaman lab di Safari (±30 menit)

| Bagian | Yang Anda lakukan |
|---|---|
| **Mulai di sini: uji terpandu** | Ketuk **Mulai uji terpandu**. Halaman utama terbuka dengan kotak petunjuk di atasnya: pilih video besar, kunci layar, buka lagi, unduh zip. Ikuti kotaknya. Setiap kejadian (halaman tersembunyi, dimuat ulang, unggahan berhenti atau lanjut) terkirim sendiri ke PC, jadi tidak ada yang perlu dicatat. Di akhir, video yang sama dipilih dua kali untuk melihat apakah iOS memberikan isi yang sama; itu menentukan apakah unggahan bisa lanjut setelah halaman dimuat ulang |
| **1. Lingkungan** | Tidak ada. Sudah tercatat saat halaman terbuka |
| **2. Alamat .local** | Ketuk **Buka lewat nama .local**. Bila halaman lab terbuka lagi, itu tercatat sebagai berhasil. Bila gagal, kembali dan catat "Gagal" untuk S1.8 di bagian 8 |
| **3. Layar Utama** | Ketuk **Varian A** → Bagikan → **Tambah ke Layar Utama** → buka ikonnya dari Layar Utama. Halaman menampilkan "Tetap masuk ✓" atau "Tidak masuk ✗". Kembali ke Safari, ulangi untuk **Varian B** dengan nama lain |
| **4. Unggah per chunk** (opsional) | Uji lama, sudah tercakup uji terpandu. Pilih video besar. Saat berjalan: kunci layar ±20 detik, buka lagi. Lalu pindah ke aplikasi lain ±20 detik, kembali. Tunggu sampai "SELESAI" atau "GAGAL". Ulangi sekali dengan ukuran chunk lain bila sempat |
| **5. Format file** | Ketuk **Unggah biasa**, pilih 2–3 foto (satu Live Photo bila ada) dan satu video pendek. Tabel menampilkan format yang tiba |
| **6. Dari PC** | Untuk video: **Uji putar** lalu ketuk putar. Untuk gambar: **Tampilkan**, tekan-lama gambarnya, pilih "Simpan ke Foto", lalu catat hasilnya di S1.4 (bagian 8) |

> Tombol **Berhasil / Gagal / Lewati** di bagian 8 hanya mencatat hasil; tidak menjalankan uji. Coba dulu langkahnya, baru tekan.

### B. Pintasan (±45 menit)

Nama menu di iOS berbahasa Indonesia bisa sedikit berbeda dari yang tertulis.

**Pintasan 1 — "QD Lab"** (S1.1 dan S1.8). Nama harus persis `QD Lab`.

1. **Simpan File**: masukan = *Masukan Pintasan*. Matikan "Tanya Tempat Menyimpan". Lokasi: folder Pintasan (Shortcuts), jalur `QuickDrop/lab.txt`. Nyalakan "Timpa Jika File Ada".
2. **Dapatkan File dari Folder**: folder Pintasan, jalur `QuickDrop/lab.txt`.
3. **Dapatkan Isi URL**: URL = hasil langkah 2. Metode GET.
4. **Tampilkan Hasil**: isi dari langkah 3.

Lalu di halaman lab bagian 7, ketuk **Jalankan QD Lab (alamat IP)**. Bila muncul "OK - QuickDrop lab menerima panggilan ini", tautan `shortcuts://`, penyimpanan berkas, dan panggilan ke PC semuanya berfungsi, dan itu tercatat otomatis. Ulangi dengan **Jalankan QD Lab (.local)**.

Bila langkah 1–2 bermasalah: hapus keduanya, pakai *Masukan Pintasan* langsung sebagai URL di langkah 3, dan tulis itu di catatan S1.1 (tambahkan lewat kolom catatan mana pun di bagian 8).

**Pintasan 2 — "Kirim ke PC (lab)"** (S0.2 dan S1.6).

1. Di detail Pintasan: nyalakan **Tampilkan di Lembar Bagikan**, jenis: Gambar, Media, File.
2. **Ulangi dengan Masing-Masing** untuk *Masukan Pintasan*.
3. Di dalamnya, **Dapatkan Isi URL**: URL = salin dari kolom **URL unggah** di bagian 7. Metode POST. Isi Permintaan: **Formulir** → tambah field tipe **File**, kunci `file`, nilai *Item Berulang*.
4. **Tampilkan Pemberitahuan**: "Terkirim".

Uji: di Foto, pilih foto dan video **yang sama** dengan bagian 5 → Bagikan → Kirim ke PC (lab). Lalu muat ulang tabel di bagian 5 dan bandingkan baris "Safari" dengan baris "Pintasan". Kirim juga satu video 1 GB atau lebih bila ada, sekali dengan layar dikunci di tengah jalan. Catat S0.2a, S0.2b, dan S1.5 di bagian 8.

Untuk S0.2c: duplikat Pintasan ini, hapus `?k=…` dari URL, dan tambahkan header `Authorization` dengan nilai `Bearer <token>` dari terminal.

**Pintasan 3 — "Ambil (lab)"** (S1.2).

1. **Dapatkan Isi URL**: URL = salin dari kolom **URL daftar unduhan**. Metode GET.
2. **Dapatkan Nilai Kamus**: kunci `files`.
3. **Ulangi dengan Masing-Masing** untuk hasilnya:
   - **Dapatkan Nilai Kamus**: kunci `url` dari *Item Berulang*.
   - **Dapatkan Isi URL**: URL = nilai itu. Metode GET.
   - **Simpan ke Album Foto**.

Jalankan, lalu cek aplikasi Foto. Catat S1.2a (foto) dan S1.2b (video besar). File non-media akan gagal disimpan ke Foto; itu wajar.

### C. Pemicu satu gerakan (±15 menit, S1.7)

Pasang Pintasan "Ambil (lab)" di masing-masing pemicu, coba, dan catat di bagian 8:

| Pemicu | Tempat mengaturnya |
|---|---|
| Tombol Tindakan | Pengaturan → Tombol Tindakan → Pintasan |
| Ketuk Belakang | Pengaturan → Aksesibilitas → Sentuh → Ketuk Belakang |
| Pusat Kontrol | Edit Pusat Kontrol → tambah kontrol Pintasan |
| Otomasi Wi-Fi | Pintasan → Otomasi → Wi-Fi → pilih jaringan rumah → **Jalankan Segera**. Matikan lalu nyalakan Wi-Fi (tunggu lebih dari 3 menit di antaranya) |

### D. Opsional

- **S0.7 hotspot:** `qd hotspot` di terminal kedua, gabung lewat QR Wi-Fi, lalu jalankan `qd bridge --lab --ip <alamat hotspot>` dan buka halaman lab. Lihat [S0.7-hotspot.md](S0.7-hotspot.md).
- **S1.10 SMB:** bagikan satu folder di Windows, lalu di iPhone: File → ⋯ → Sambungkan ke Server → `smb://<IP PC>`. Catat seberapa praktis.
- **S1.11 LocalSend:** butuh aplikasi LocalSend di PC dan iPhone. Kirim file dari PC saat aplikasi di iPhone terbuka, lalu saat di latar belakang.

## Setelah selesai

1. Tekan Ctrl+C di terminal.
2. Beri tahu Claude bahwa hasil lab sudah ada. File `qd-lab-hasil.jsonl` akan dibaca dari folder proyek, tabel di bawah diisi, dan [rencana-ios.md](../rencana-ios.md) diperbarui untuk Gerbang G0.

File hasil memuat alamat IP lokal, nama file, dan jenis browser. File itu sudah masuk `.gitignore`, jadi tidak ikut ke GitHub.

## Bila ada masalah

| Gejala | Coba |
|---|---|
| Halaman tidak terbuka sama sekali | iPhone di Wi-Fi yang sama (bukan jaringan tamu)? VPN di iPhone mati? PC tidak tidur? Firewall mengizinkan `qd.exe` untuk profil jaringan yang aktif? |
| Halaman menampilkan "Mode lab tidak aktif di PC" | Jalankan dengan `--lab` |
| QR membuka halaman tapi tidak terhubung | Wi-Fi sama? Profil Private? Bila IP di terminal salah (VPN/adapter virtual): `--ip 192.168.x.y` |
| "Hasil tidak terkirim" | Lihat terminal. Token berganti? Pindai ulang QR |
| Pintasan "QD Lab" tidak terbuka dari tombol | Nama Pintasan harus persis `QD Lab`. Bila iOS tetap menolak, catat "Gagal" di kolom catatan; itu sendiri adalah jawaban S1.1 |

## Hasil

_Diisi dari `qd-lab-hasil.jsonl` setelah sesi:_

| Spike | Hasil | Catatan |
|---|---|---|
| S1.1 tautan `shortcuts://` + berkas konfigurasi | | |
| S1.2 unduh → Simpan ke Foto (foto / video besar) | | |
| S1.3 Layar Utama: varian A (cookie) / varian B (tautan mulai) | | |
| S1.4 putar video dari tautan / simpan gambar | | |
| S1.5 unggah per chunk saat terkunci (web) / Pintasan saat terkunci | Belum tuntas | 22 Des: unggahan 277 MB berhenti di 48 MB dan halaman lab dimuat ulang. Belum diketahui penyebabnya (iOS atau pengguna); diulang lewat uji terpandu |
| S1.6 format: Safari vs Pintasan (foto, Live Photo, video) | | |
| S1.7 Tombol Tindakan / Ketuk Belakang / Pusat Kontrol / otomasi Wi-Fi | | |
| S1.8 `.local` dari Safari / dari Pintasan | | |
| S0.2 Pintasan kirim (foto, video ≥ 1 GB, MB/s) | | |
| S1.10 SMB, S1.11 LocalSend | | |
| S1.12 halaman utama: unggahan saat layar terkunci / halaman dimuat ulang | | |
| S1.13 halaman utama: kiriman muncul sendiri | | |
| S1.14 halaman utama: zip terbuka di aplikasi File | | |
