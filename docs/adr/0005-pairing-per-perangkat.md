# ADR 0005 — Pairing per perangkat

- **Status:** Diterima (22 Des 2026)
- **Konteks:** Jembatan iPhone memakai satu token bersama yang tertanam di QR. Tangkapan layar QR berarti akses permanen, tidak ada daftar ponsel yang terhubung, dan satu-satunya cara "mencabut" adalah mengganti token untuk semua ponsel.

## Keputusan

1. **QR memuat kode sekali pakai, bukan token.** Kode 128-bit, berlaku 5 menit, berada di *fragment* URL (`#c=…`) sehingga tidak ikut terkirim sebagai bagian permintaan halaman.
2. **Ponsel menukar kode dengan tokennya sendiri** lewat `POST /api/v2/pair`. Token 256-bit, hanya diberikan sekali dalam jawaban itu.
3. **PC hanya menyimpan hash SHA-256 token** di `%LOCALAPPDATA%\QuickDrop\devices.json`, bersama nama perangkat, waktu terhubung, dan waktu terakhir terlihat. Hash biasa cukup karena token acak penuh, bukan kata sandi.
4. **Satu jendela pairing pada satu waktu.** `qd pair` yang baru membatalkan QR sebelumnya. Kode hangus setelah berhasil dipakai; tebakan salah tidak menghanguskannya tetapi dihitung ke penguncian alamat.
5. **Mencabut = menghapus entri.** Berlaku seketika untuk permintaan berikutnya, tanpa memengaruhi ponsel lain.
6. **Daemon tidak punya token bersama.** `qd bridge` (alat uji dan lab) tetap memakainya, karena panduan spike dan mode lab bergantung padanya.
7. **File daftar yang rusak menghentikan daemon**, bukan diam-diam dianggap kosong. Mengosongkan daftar akan memutus semua ponsel dan menyembunyikan penyebabnya.

## Alternatif yang ditolak

| Alternatif | Alasan ditolak |
|---|---|
| Token bersama dengan rotasi | Mencabut satu ponsel tetap memutus semuanya |
| Kode pendek yang diketik (6 digit) | Melanggar prinsip "tanpa mengetik", dan butuh pembatasan tebakan yang jauh lebih ketat |
| Konfirmasi di PC untuk setiap pairing | Baik, tetapi butuh notifikasi yang bisa diklik. Ditambahkan bersama aplikasi tray; sekarang PC menampilkan nama perangkat yang terhubung |
| Menyimpan token dalam bentuk asli | File itu akan cukup untuk menyamar sebagai ponsel |

## Konsekuensi

- iPhone yang sebelumnya terhubung ke daemon lewat token bersama harus memindai QR baru. Belum ada pengguna, jadi tidak ada migrasi.
- Pintasan (Shortcut) memakai token perangkat yang sama dengan halaman web. Nilainya tampil di bagian "Siapkan Pintasan" pada halaman setelah pairing.
- Nama perangkat ditebak dari jenis browser ("iPhone", "iPad"). Mengganti nama dari PC belum ada.
- Pertukaran kode berjalan lewat HTTP polos. Penyadap di Wi-Fi yang sama bisa melihat token yang dikembalikan; lihat risiko T1 di [threat-model.md](../threat-model.md).
- Protokol kendali mendapat perintah `pair` (membuka jendela), `pair-cancel`, `devices`, dan `device-revoke`. Bentuk jawaban `pair` berubah; protokol belum dibekukan sampai beta.
