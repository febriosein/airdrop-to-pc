# Threat model QuickDrop

| | |
|---|---|
| Versi | 1.3 (22 Desember 2026): unggahan yang dilanjutkan dengan file yang dipilih ulang |
| Mencakup | Kode di repo saat ini: penerima Quick Share, jembatan iPhone (termasuk unggahan yang bisa dilanjutkan dan kiriman v2), pairing, daemon dan saluran kendalinya, penanganan file, mode lab |
| Belum mencakup | Aplikasi tray, installer dan pembaruan otomatis, mode langsung (hotspot), HTTPS lokal, pengirim Quick Share. Ditambahkan saat bagian itu dibangun |
| Status | Tinjauan sendiri. **Belum ada tinjauan pihak luar, dan dengan ponsel sungguhan baru dicoba membuka halaman lewat QR dan mengunduh foto** |

## 1. Yang dilindungi

| Aset | Kenapa penting |
|---|---|
| File pengguna di PC | Tidak boleh terbaca atau tertimpa oleh perangkat lain |
| Folder unduhan | Hanya berisi file yang disetujui, dengan nama yang aman |
| PC itu sendiri | File kiriman tidak boleh berjalan sendiri; layanan tidak boleh bisa dimatikan dari jaringan |
| File yang sedang dikirim | Sebaiknya tidak terbaca pihak lain di jaringan |
| Token perangkat dan rahasia kendali | Memegangnya berarti bisa bertindak sebagai ponsel yang terhubung atau sebagai pengguna |
| Privasi | Nama perangkat, nama file, dan alamat tidak boleh bocor lebih dari yang perlu |

## 2. Batas kepercayaan dan pelaku

```mermaid
flowchart LR
    subgraph LAN["Jaringan lokal (tidak dipercaya)"]
        A["Android (Quick Share)"]
        I["iPhone terhubung"]
        X["Perangkat lain di Wi-Fi"]
    end
    subgraph PC["PC, akun pengguna (dipercaya)"]
        D["Daemon"]
        C["Klien kendali (qd, nanti tray)"]
        F["Folder unduhan"]
    end
    O["Pengguna Windows lain di PC yang sama"]
    A -->|TCP, terenkripsi setelah handshake| D
    I -->|HTTP + token| D
    X -.->|apa saja| D
    C -->|named pipe + rahasia| D
    O -.->|named pipe| D
    D --> F
```

| Pelaku | Kemampuan yang diasumsikan |
|---|---|
| **P1** Orang asing di Wi-Fi yang sama | Mengirim paket apa saja ke port yang terbuka; membaca lalu lintas yang tidak terenkripsi; pada jaringan tertentu mengubahnya (penyerang aktif) |
| **P2** Pengirim Quick Share yang jahat | Menyelesaikan handshake yang sah, lalu mengirim frame apa saja |
| **P3** Ponsel terhubung yang jahat atau dicuri | Memegang token perangkat yang sah |
| **P4** Situs web jahat di browser PC atau ponsel | Membuat browser mengirim permintaan ke alamat lokal |
| **P5** Pengguna Windows lain di PC yang sama | Menjalankan program dengan akunnya sendiri |
| **P6** Program jahat di akun pengguna | Di luar cakupan: sudah punya semua hak pengguna |

## 3. Permukaan serangan

Kolom "Sisa risiko" memuat hal yang **belum** tertutup.

### 3.1 Penerima Quick Share (TCP, port acak)

| Ancaman | Kontrol saat ini | Sisa risiko |
|---|---|---|
| P1 mengirim data rusak sebelum handshake | Batas frame 64 KB sebelum handshake; tenggat 10 detik per langkah; maksimum 4 koneksi | Banjir koneksi bisa menahan keempat slot selama tenggat berlaku |
| P2 mengirim frame di luar urutan atau tanpa enkripsi | Setelah handshake, setiap frame wajib terenkripsi, bertanda tangan, dan bernomor urut; frame di luar urutan memutus koneksi | — |
| P2 menahan koneksi tanpa mengirim apa pun | Diputus setelah 90 detik tanpa data masuk (ditemukan fuzzing, sudah diperbaiki) | — |
| P2 mengirim tanpa persetujuan | Tidak ada byte ke disk sebelum pengguna menerima; permintaan tak terjawab ditolak setelah 60 detik | Pengguna bisa salah menyetujui; PIN adalah satu-satunya bukti identitas |
| P2 mengirim lebih besar atau lain dari yang diumumkan | Ukuran dan urutan chunk dicek terhadap pengumuman | — |
| P2 menawarkan kiriman yang tidak muat di disk | Ditolak sebelum pengguna ditanya, dengan menyisakan cadangan ruang kosong (default 1 GB) | Disk bisa terisi program lain selama transfer; itu berakhir sebagai transfer gagal |
| P1 menemukan PC kapan saja | Tersembunyi secara default; mode "10 menit" berakhir sendiri | Saat terlihat, nama perangkat tersiar di jaringan |
| P1 menyamar sebagai pengirim (di tengah) | Handshake UKEY2 + PIN yang ditampilkan di kedua layar | Pengguna yang tidak mencocokkan PIN tidak terlindungi |

### 3.2 Jembatan iPhone (HTTP, port 53880)

| Ancaman | Kontrol saat ini | Sisa risiko |
|---|---|---|
| P1 memanggil API tanpa hak | Setiap panggilan butuh token; 10 kegagalan dari satu alamat mengunci alamat itu 5 menit | Penguncian per alamat bisa dipakai untuk mengunci ponsel sah yang berbagi alamat (NAT) |
| **P1 membaca isi file di jaringan** | — | **HTTP tanpa enkripsi.** Token, nama file, dan isi file terbaca oleh siapa pun yang bisa menyadap Wi-Fi. Mitigasi rencana: mode langsung (WPA2) dan mode aman HTTPS |
| **P1 aktif mengubah halaman atau data** | CSP ketat membatasi apa yang bisa dijalankan halaman | Penyerang aktif di jaringan tetap bisa mengganti JavaScript halaman atau isi file |
| P4 menyerang server lokal lewat browser | Autentikasi lewat header, bukan cookie, sehingga permintaan dari situs lain tidak membawa kredensial; tanpa CORS; `X-Frame-Options: DENY`; header `Host` harus alamat angka atau nama PC ini (menutup *DNS rebinding*) | — |
| P3 mengirim file berbahaya | Nama disanitasi; file ditandai sebagai unduhan internet; tipe yang bisa dieksekusi ditandai; tidak pernah dibuka otomatis | Unggahan dari ponsel terhubung diterima tanpa bertanya secara default |
| P3 memenuhi disk | Batas 64 GB per file; unggahan ditolak (507) bila tidak muat setelah menyisakan cadangan ruang kosong dan ruang yang sudah dijanjikan ke unggahan lain; file yang persis sama tidak disimpan dua kali | **Belum ada kuota byte per perangkat**: ponsel terhubung tetap bisa mengisi disk sampai batas cadangan |
| P3 menimbun unggahan setengah jadi | Paling banyak 16 per perangkat dan 64 seluruhnya; yang ditinggal 24 jam dihapus | Ruang yang dijanjikan ke unggahan terbengkalai tertahan sampai 24 jam |
| P3 membaca atau mengganggu unggahan perangkat lain | Nomor unggahan acak 128-bit, dan hanya perangkat yang memulainya yang bisa melihat, melanjutkan, atau membatalkannya | Dengan token bersama (`qd bridge`) semua ponsel dianggap satu perangkat |
| Unggahan dilanjutkan dengan file yang berbeda (salah pilih) | Bagian yang sudah ada di PC dibandingkan dengan file itu (ukuran dan CRC-32) sebelum dilanjutkan; bila berbeda, file dikirim dari awal | CRC-32 mencegah kekeliruan, bukan kesengajaan; ponsel yang terhubung memang boleh mengirim isi apa pun |
| Nama file tertinggal di ponsel | Halaman mencatat nama dan ukuran unggahan yang belum selesai di penyimpanan browser; dihapus begitu selesai, dibatalkan, atau kedaluwarsa (24 jam, saat halaman dibuka lagi) | Terbaca oleh siapa pun yang memegang ponsel dalam keadaan terbuka |
| PC mati di tengah unggahan, atau catatan unggahan di disk rusak | Hanya byte yang sudah disinkronkan ke disk yang dipercaya; nama dari catatan disanitasi ulang; catatan yang tidak terbaca dihapus, bukan menghentikan layanan | — |
| P1 menebak tautan unduhan | Kunci acak 128-bit per file dan per arsip zip, hanya terlihat oleh pemanggil yang terautentikasi; kiriman kedaluwarsa | Tautan itu sendiri tidak butuh token: siapa pun yang melihatnya di jaringan bisa mengunduh selama masih berlaku |
| P3 menahan banyak permintaan yang menunggu kabar (*long-poll*) | Paling lama 30 detik per permintaan; paling banyak 32 yang menunggu, 4 per alamat; selebihnya dijawab seketika; tempat kembali begitu ponsel memutus koneksi | Ponsel di balik satu alamat (NAT) berbagi 4 tempat. Permintaan yang dijawab seketika belum dibatasi lajunya |
| P3 mengaku kiriman sudah tersimpan | Hanya perangkat terautentikasi yang bisa mengonfirmasi; nama perangkatnya tercatat di aktivitas; file tetap bisa diunduh sampai kiriman kedaluwarsa atau ditarik | Status "tersimpan" adalah pernyataan ponsel, bukan bukti. Status berlaku untuk semua perangkat, jadi satu ponsel bisa menandai selesai kiriman yang dimaksudkan untuk ponsel lain |
| File berubah di PC selagi arsip zip dikirim | Checksum dihitung sebelum dikirim dan dicek lagi saat dikirim; bila tidak cocok, respons diputus sebelum panjang yang diumumkan | — |
| P3 memicu banyak unduhan arsip sekaligus | Arsip tidak pernah ditulis ke disk; checksum tiap file dihitung sekali lalu disimpan; sekitar 4 MiB tertahan di memori per unduhan | **Belum ada batas jumlah unduhan bersamaan**: tiap unduhan membaca disk |

### 3.3 Pairing

| Ancaman | Kontrol saat ini | Sisa risiko |
|---|---|---|
| Tangkapan layar atau foto QR dipakai nanti | Kode sekali pakai, berlaku 5 menit, dan diganti setiap `qd pair`; bisa dibatalkan | Siapa pun yang memindai lebih dulu dalam 5 menit itu yang terhubung. PC menampilkan nama perangkat yang terhubung, tetapi belum ada konfirmasi di PC |
| P1 menebak kode | 128 bit acak; tebakan salah dihitung ke penguncian alamat; tebakan salah tidak menghanguskan kode | — |
| P1 menyadap pertukaran kode | — | Lewat HTTP polos: penyadap pasif bisa melihat token yang dikembalikan. Sama dengan baris "membaca isi file" di 3.2 |
| Ponsel hilang | Cabut per perangkat; berlaku seketika | Token Pintasan tersimpan di iCloud Drive pengguna |
| File daftar perangkat dibaca program lain | Hanya hash SHA-256 token yang disimpan | — |
| File daftar perangkat rusak | Daemon menolak mulai, bukan diam-diam mengosongkan daftar | Pengguna harus memperbaiki atau menghapus file itu sendiri |

### 3.4 Saluran kendali (named pipe)

| Ancaman | Kontrol saat ini | Sisa risiko |
|---|---|---|
| P1 mengendalikan daemon dari jaringan | Klien jarak jauh ditolak di tingkat pipa | — |
| P5 mengirim perintah | Keamanan bawaan pipa hanya memberi pengguna lain hak baca; setiap klien harus menunjukkan rahasia dari profil pengguna | — |
| **P5 merebut nama pipa saat daemon mati** | Daemon menolak mulai bila pipa sudah ada | **Klien `qd` belum memeriksa pemilik pipa**, jadi bisa mengirim rahasia dan perintah ke pipa palsu. Rencana: daftar akses khusus pemilik + pemeriksaan pemilik (crate `qd-win`) |
| Baris rusak atau sangat panjang | Batas 64 KB; galat tidak menghentikan daemon; target fuzz | — |
| `push` dipakai untuk membagikan file sembarang | Hanya jalur absolut ke file yang ada | Klien yang sah bisa membagikan file apa pun yang bisa dibaca pengguna. Itu disengaja |

### 3.5 Penanganan file

| Ancaman | Kontrol saat ini | Sisa risiko |
|---|---|---|
| Nama file keluar dari folder unduhan | Hanya komponen terakhir yang dipakai; karakter terlarang dibuang | — |
| Nama perangkat Windows (`CON`, `COM1`…) | Diberi awalan `_`, juga setelah pemotongan (ditemukan fuzzing, sudah diperbaiki) | — |
| Nama menipu (karakter pembalik arah teks) | Karakter tak terlihat dan pembalik arah dibuang | Ekstensi ganda (`foto.jpg.exe`) tetap mungkin; hanya ditandai berbahaya |
| File setengah jadi tertinggal | Ditulis ke file sementara, dipindah setelah lengkap, dihapus bila gagal | — |
| File dijalankan tanpa sadar | Penanda unduhan internet (SmartScreen); tidak pernah dibuka otomatis | Penanda gagal ditulis di sistem berkas tanpa aliran data alternatif (FAT/exFAT); hanya dilaporkan |

### 3.6 Mode lab (`qd bridge --lab`)

Sengaja melonggarkan pengamanan untuk uji: cookie dan `?k=` di URL setara token, file yang diunggah bisa diunduh lagi, dan satu endpoint menerima laporan tanpa kredensial (bentuk tetap, jumlah dibatasi). **Hanya aktif dengan `--lab`, tidak ada di daemon**, dan ada test yang memastikan rute itu tidak ada tanpa opsi tersebut.

## 4. Risiko terbuka, menurut prioritas

| # | Risiko | Dampak | Rencana |
|---|---|---|---|
| T1 | Lalu lintas iPhone tidak terenkripsi (3.2, 3.3) | Isi file dan token terbaca di Wi-Fi bersama | Peringatan dan penolakan di jaringan Public; mode langsung; mode aman HTTPS (fase I-6) |
| T2 | Belum ada kuota byte per perangkat (3.2). Sebagian tertutup oleh cadangan ruang kosong dan batas jumlah unggahan | Disk terisi sampai batas cadangan | Kuota per perangkat (fase I-2) |
| T3 | Perebutan nama pipa oleh pengguna lokal lain (3.4) | Rahasia kendali bocor di PC bersama | Crate `qd-win` (fase I-1) |
| T4 | Pairing tanpa konfirmasi di PC (3.3) | Orang yang memindai QR lebih dulu ikut terhubung | Tombol "Batalkan" pada notifikasi perangkat baru (aplikasi tray, fase I-4) |
| ~~T5~~ | ~~Header `Host` tidak diperiksa~~ | — | Selesai, lihat [ADR 0006](adr/0006-unggahan-resumable.md) |
| ~~T6~~ | ~~Ruang disk tidak dicek sebelum menerima~~ | — | Selesai untuk Quick Share dan iPhone, lihat [ADR 0006](adr/0006-unggahan-resumable.md) |
| T7 | Belum ada tinjauan pihak luar | Kesalahan desain tidak terlihat oleh penulisnya | Sebelum rilis publik |

## 5. Yang sengaja tidak dilindungi

- **Program jahat di akun pengguna (P6).** Batas kepercayaannya adalah akun Windows.
- **Wi-Fi yang sepenuhnya dikuasai penyerang** untuk jalur iPhone tanpa mode aman. Aplikasi akan memperingatkan, bukan berpura-pura aman.
- **Anonimitas di jaringan lokal.** Saat terlihat, PC memang mengumumkan dirinya.

## 6. Cara dokumen ini dijaga

- Setiap permukaan baru (endpoint, perintah, format file) menambah baris di sini dalam perubahan yang sama.
- Setiap temuan fuzzing atau test yang menyentuh keamanan dicatat di [fuzzing.md](fuzzing.md) dan, bila mengubah risiko, di tabel bagian 4.
- Ditinjau ulang di akhir setiap fase dan sebelum beta.
