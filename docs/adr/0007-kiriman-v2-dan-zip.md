# ADR 0007 — Kiriman v2: daftar yang menunggu kabar, konfirmasi, dan unduhan zip

- **Status:** Diterima (22 Des 2026)
- **Konteks:** Arah PC → iPhone sebelumnya hanya punya `/api/v1/outbox`: daftar yang harus ditanya berulang-ulang, tanpa kabar balik apakah file benar-benar sampai, dan setiap file harus diketuk satu per satu. Tujuan fase I-2 butir 2.3 dan 2.4 di [rencana-ios.md](../rencana-ios.md): kiriman muncul sendiri di ponsel, PC tahu kapan kiriman selesai, dan beberapa file bisa diambil sekaligus.

## Keputusan

### Daftar dan menunggu kabar

1. **`GET /api/v2/drops`** mengembalikan `cursor` dan daftar kiriman, terbaru lebih dulu. Tiap kiriman memuat `id`, `state`, umur, sisa waktu, ukuran total, dan item (nama, ukuran, tipe, jenis `photo`/`video`/`audio`/`file`, tautan unduh absolut, sudah diunduh atau belum). Kiriman berisi lebih dari satu file juga memuat `zip_url`. Saringan: `state=all` (default), `pending`, `done`.
2. ***Long-poll*, bukan SSE.** Dengan `wait=N` jawaban yang tidak membawa kabar baru ditahan. "Baru" berarti: berbeda dari jawaban yang `cursor`-nya dikirim ponsel sebagai `since`; atau, tanpa `since`, daftar yang tidak kosong (bentuk yang cocok untuk Pintasan: "tunggu sampai ada kiriman"). `EventSource` tidak bisa mengirim header `Authorization`.
3. **`cursor` adalah nomor perubahan**, dimulai dari jam saat layanan mulai. Nomor dari sesi sebelumnya tidak pernah cocok, jadi setelah PC dimulai ulang ponsel langsung mendapat daftar yang benar.
4. **Tempat menunggu dibatasi, dan kehabisan tempat bukan galat.** Permintaan yang tidak kebagian tempat dijawab seketika dengan daftar saat itu. Klien yang dijawab seketika tanpa perubahan harus berhenti sejenak sebelum bertanya lagi (halaman web: 5 detik). Tempat dikembalikan begitu ponsel memutus koneksi.

### Status kiriman

5. **Tiga status, berlaku untuk semua perangkat:** `pending` → `partial` (sebagian file terkirim) → `done`. Kiriman selesai bila semua filenya terkirim utuh, atau bila satu ponsel mengonfirmasi.
6. **File dihitung "terkirim" saat byte terakhirnya dikirim**, bukan saat unduhan dimulai. Pratinjau lewat Range dan unduhan yang ditinggal di tengah tidak dihitung. Unduhan zip yang selesai menghitung semua file di dalamnya.
7. **`POST /api/v2/drops/{id}/ack`** menandai kiriman selesai, berapa pun file yang sudah diunduh. Boleh diulang (Pintasan bisa mencoba lagi); PC dikabari sekali per perangkat, dengan nama perangkatnya. Konfirmasi berlaku per kiriman, belum per item.

### Arsip zip

8. **Tanpa kompresi, tanpa file sementara.** Foto dan video tidak mengecil bila dikompres. Arsip disusun sambil dikirim dan tidak pernah ada di disk PC.
9. **Panjang arsip diumumkan sejak awal** (`Content-Length`), sehingga ponsel bisa menampilkan kemajuan dan membedakan unduhan yang terpotong dari yang selesai.
10. **Dua kali baca: checksum dulu, baru isi.** CRC-32 tiap file ditulis di depan isinya, bentuk zip yang paling umum. Penghitungan berjalan mendahului pengiriman di tugas terpisah, file diurutkan dari yang terkecil (file besar dihitung selagi file kecil dikirim), dan hasilnya disimpan per file selama ukuran dan waktu ubahnya sama. Unduhan kedua dari kiriman yang sama tidak menghitung ulang.
11. **Isi dicek lagi saat dikirim.** Bila file berubah di antara dua bacaan, respons diputus sebelum mencapai panjang yang diumumkan. Ponsel melihat unduhan gagal, bukan arsip rusak yang tampak utuh.
12. **ZIP64 hanya bila perlu** (file atau posisi mulai 4 GB, atau 65.535 file atau lebih). Arsip kecil tetap berbentuk zip biasa.
13. **Nama dan waktu.** Nama di dalam arsip dibuat unik tanpa membedakan huruf besar-kecil (`foto (1).jpg`) dan ditandai UTF-8. Waktu ubah ditulis dua kali: kolom lama dalam waktu lokal PC, dan kolom tambahan dalam UTC. Pembaca yang mengabaikan kolom tambahan tetap menampilkan jam yang benar.
14. **Kunci sendiri per arsip**, acak 128 bit, di jalur yang sama dengan file: `/d/{kunci}/kiriman-{id}.zip`. Arsip belum mendukung Range; percobaan kedua mulai dari awal.

### Halaman web

15. **Satu putaran *long-poll*** (`wait=25`) menggantikan tombol muat ulang sebagai cara utama. Putaran berhenti selagi halaman tersembunyi dan langsung bertanya lagi saat halaman ditampilkan atau jaringan kembali. Bila PC tidak terjangkau, jeda percobaan naik dari 1 sampai 5 detik.
16. **Panggilan API tidak lewat cache browser** (`cache: 'no-store'`). Tanpa itu browser menahan permintaan yang sama persis dengan permintaan lain yang masih terbuka, misalnya dari tab kedua, sampai 20 detik.

### Batas

| Batas | Nilai | Bila terlampaui |
|---|---|---|
| Lama menunggu (`wait`) | 30 detik | Dipotong ke 30 |
| Permintaan yang menunggu, seluruhnya | 32 | Dijawab seketika |
| Permintaan yang menunggu, per alamat | 4 | Dijawab seketika |
| Data arsip yang sudah dibaca tetapi belum terkirim | 4 potongan × 1 MiB per unduhan | Pembacaan disk menunggu |

## Yang diukur

Di PC pengembangan, lewat alamat lokal (tanpa jaringan), build rilis:

| Ukuran | Hasil |
|---|---|
| Unduhan satu file 1 GiB, penyangga baca lama (4 KB) | 375 MB/dtk |
| Sama, penyangga 1 MiB | 0,8–1,7 GB/dtk |
| Arsip 5,9 GB (5 file, satu di antaranya 4,5 GiB), unduhan pertama | 21,5 dtk (275 MB/dtk, termasuk penghitungan checksum) |
| Arsip yang sama, unduhan kedua | 10,5 dtk (562 MB/dtk) |

Arsip itu dibuka dengan dua pembaca: libarchive (`tar` bawaan Windows), yang mengekstrak kelima file dengan SHA-256 sama dengan aslinya, dan .NET `System.IO.Compression`.

## Yang ditolak

- **Satu kali baca dengan *data descriptor*** (checksum ditulis setelah isi). Menghemat satu bacaan disk, tetapi gabungan ZIP64 dan *data descriptor* tidak ditangani seragam oleh semua pembaca, dan pembaca di iPhone belum bisa diuji. Bila pengukuran di perangkat menunjukkan bacaan ganda terlalu lambat, keputusan ini ditinjau ulang.
- **Menulis arsip ke disk dulu.** Memakan ruang sebesar kirimannya dan menunda byte pertama.
- **Status per perangkat.** Lebih tepat untuk banyak ponsel, tetapi menuntut kiriman yang ditujukan ke perangkat tertentu. Ditunda sampai fitur itu ada.
- **Menolak permintaan yang tidak kebagian tempat menunggu (429).** Klien sederhana seperti Pintasan akan menampilkan galat untuk keadaan yang sebenarnya tidak salah.

## Akibat

- Dependensi baru di `qd-iosbridge`: `crc32fast` (checksum) dan `chrono` (hanya untuk selisih waktu lokal). `zip` dipakai di test saja, untuk membaca kembali arsip yang dihasilkan.
- `/api/v1/outbox` tetap ada dan tidak berubah.
- `qd status` menampilkan jumlah permintaan yang sedang menunggu ("Halaman terbuka"), dan `qd push` memakainya untuk memberi tahu apakah kiriman langsung terlihat di ponsel.
- Status "tersimpan" adalah pernyataan ponsel, bukan bukti. Lihat [threat model](../threat-model.md) bagian 3.2.

## Yang belum

- **Belum diuji di iPhone.** Belum diketahui apakah Safari mempertahankan permintaan yang menunggu 25 detik, dan apakah aplikasi File membuka arsip ZIP64 di atas 4 GB.
- Konfirmasi per item dan kiriman untuk perangkat tertentu.
- Range untuk arsip (melanjutkan unduhan zip yang terputus).
- Thumbnail (butir 2.5) dan kiriman teks/tautan.
- Halaman web belum mengirim konfirmasi sendiri; itu tugas Pintasan "Ambil dari PC" (fase I-3).
