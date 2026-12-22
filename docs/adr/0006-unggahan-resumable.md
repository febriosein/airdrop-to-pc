# ADR 0006 — Unggahan yang bisa dilanjutkan

- **Status:** Diterima (22 Des 2026)
- **Konteks:** Safari menghentikan halaman saat layar iPhone terkunci atau pengguna pindah aplikasi (batasan B7 di [rencana-ios.md](../rencana-ios.md)). Dengan unggahan satu permintaan (`PUT`), video besar yang terputus harus diulang dari nol. Selain itu, tiga risiko terbuka di [threat model](../threat-model.md) menyangkut jalur yang sama: tidak ada cek ruang disk, tidak ada batas untuk ponsel yang terhubung, dan header `Host` tidak diperiksa.

## Keputusan

### Protokol

1. **Empat panggilan di `/api/v2/uploads`.** `POST` mengumumkan file (nama, ukuran, waktu) dan mengembalikan `id`. `PATCH` mengirim satu potongan pada posisi `Upload-Offset`. `HEAD`/`GET` menanyakan posisi terakhir. `DELETE` membatalkan.
2. **PC yang menentukan posisi, bukan ponsel.** Potongan pada posisi yang salah dijawab 409 beserta posisi yang benar. Ponsel tidak pernah perlu menebak berapa byte yang sampai.
3. **Permintaan yang lebih baru mengambil alih yang lama.** Bila ponsel kembali dan bertanya posisi sementara potongan lama masih "menggantung" di PC, potongan lama dihentikan (dijawab 423) dan jawabannya langsung final. Tanpa ini ponsel harus menunggu PC menyadari koneksi lama sudah mati.
4. **Byte yang sudah sampai tetap disimpan** walau koneksi putus di tengah potongan. Ponsel melanjutkan dari sana, bukan dari awal potongan.

### Penyimpanan

5. **Status ada di disk**, di `.quickdrop-partial\` dalam folder unduhan: `<id>.part` (isi) dan `<id>.json` (catatan). Folder itu berada di drive yang sama dengan tujuan, jadi file selesai dipindah tanpa disalin. Folder dihapus saat kosong.
6. **Catatan menyimpan jumlah byte yang sudah disinkronkan ke disk.** Setelah PC mati mendadak, file potongan dipangkas ke angka itu. Ekor yang belum tentu utuh tidak pernah dipercaya.
7. **Hasil unggahan yang selesai hanya diingat di memori** (satu jam). Ponsel yang ketinggalan jawaban terakhir masih bisa bertanya. Setelah PC dimulai ulang, ponsel mengirim ulang dan deteksi duplikat (butir 9) mencegah salinan kedua.
8. **Unggahan milik perangkat yang memulainya.** Bagi perangkat lain, unggahan itu tidak ada (404).

### Aturan penerimaan (berlaku juga untuk unggahan sederhana)

9. **File yang persis sama tidak disimpan dua kali.** Bila folder sudah memuat file bernama sama (atau salinan bernomornya) dengan isi identik, file baru dibuang dan jawaban memuat `duplicate: true`. Nama sama dengan isi berbeda tetap menjadi `nama (1)`.
10. **Waktu file mengikuti aslinya** bila ponsel mengirimnya (`modified` atau header `X-QD-Modified`) dan nilainya masuk akal: tidak sebelum 1980 dan tidak lebih dari sehari di depan.
11. **Ruang disk dicek sebelum menerima.** Unggahan ditolak dengan 507 bila tidak muat setelah menyisakan cadangan (`keep_free_mb`, default 1 GB) dan ruang yang sudah dijanjikan ke unggahan lain yang belum selesai. Penerima Quick Share memakai cek yang sama dan menolak sebelum bertanya ke pengguna.

### Batas

| Batas | Nilai | Bila terlampaui |
|---|---|---|
| Unggahan belum selesai per perangkat | 16 | Yang paling lama ditinggal dibuang |
| Unggahan belum selesai, semua perangkat | 64 | 429 |
| Lama unggahan boleh ditinggal | 24 jam | Dihapus saat pembersihan (tiap menit) |
| Potongan tanpa data | 60 detik | Dianggap putus |

### Kontrak API

12. **Galat `/api/v2` seragam:** `{"error": {"code": "...", "message": "..."}}`. Kode stabil untuk Pintasan, pesan untuk manusia. `/api/v1` tetap `{"error": "..."}` supaya Pintasan lama tidak rusak.
13. **`/api/v2/items` dan `/api/v2/text`** adalah unggahan sederhana yang sama dengan v1, hanya dengan format galat v2. **`GET /api/v2/hello`** melaporkan versi dan fitur.
14. **Header `Host` diperiksa di semua rute.** Alamat angka selalu diterima; nama hanya diterima bila itu nama PC ini. Nama lain dijawab 421. Ini menutup serangan *DNS rebinding* dari situs web di browser.

## Alternatif yang ditolak

| Alternatif | Alasan ditolak |
|---|---|
| Protokol tus lengkap | Sebagian besar fiturnya (ekstensi, penggabungan, *checksum* per potongan) tidak dibutuhkan, dan menambah pustaka di sisi ponsel. Nama header yang dipakai sengaja mirip, sehingga pindah ke tus nanti tetap mungkin |
| `PUT` dengan `Content-Range` | Tidak ada cara baku untuk menanyakan posisi, dan Pintasan sulit mengatur header itu per potongan |
| Status hanya di memori | Unggahan hilang setiap daemon dimulai ulang, padahal itu salah satu kasus yang ingin diselamatkan |
| *Hash* seluruh file dari ponsel untuk deteksi duplikat | Menghitungnya di Safari untuk video beberapa GB lambat dan boros baterai. Membandingkan isi di PC cukup, dan hanya terjadi bila nama dan ukurannya sama |
| File potongan di folder data aplikasi | Folder unduhan bisa berada di drive lain, sehingga file selesai harus disalin |

## Konsekuensi

- Folder unduhan bisa memuat folder `.quickdrop-partial` selama ada unggahan yang belum selesai. Namanya diawali titik tetapi tidak disembunyikan dari Explorer.
- Deteksi duplikat membaca ulang file yang sudah ada bila nama dan ukurannya sama. Untuk file besar itu memakan waktu sebanding dengan ukurannya.
- Cek ruang disk adalah perkiraan: disk bisa terisi oleh program lain selama unggahan berjalan. Kegagalan menulis karena disk penuh tetap dijawab 507.
- Nama DNS buatan router untuk PC ini (misalnya `nama-pc.lan`) ikut ditolak oleh pemeriksaan `Host`. QR memakai alamat IP dan Pintasan memakai nama `.local`, jadi alur bawaan tidak terpengaruh. Daftar nama tambahan di pengaturan belum ada.
- Kuota byte per perangkat belum ada. Yang membatasi ponsel terhubung saat ini: cadangan ruang kosong, batas jumlah unggahan belum selesai, dan batas 64 GB per file.
- Mode lab (`/lab/uploads`) masih memakai implementasi lamanya sendiri dan belum dipindah ke yang ini.
- Belum diuji di Safari iOS. Perilaku saat layar terkunci (spike S1.5) menentukan apakah ukuran potongan 8 MB sudah tepat.
