# ADR 0004 — Daemon dan protokol kendali (IPC)

- **Status:** Diterima (22 Des 2026)
- **Konteks:** Sampai sekarang setiap fungsi adalah perintah terpisah (`qd receive`, `qd bridge`) yang hidup selama terminalnya terbuka. Aplikasi tray, menu klik kanan, dan "kirim ke iPhone" butuh satu layanan yang terus berjalan dan bisa dikendalikan dari proses lain.

## Keputusan

1. **Satu daemon per pengguna Windows**, bukan layanan SYSTEM. Daemon menjalankan penerima Quick Share dan jembatan iPhone dalam satu proses, menyimpan log kejadian, dan menahan transfer yang menunggu keputusan pengguna.
2. **Kode di crate `qd-daemon`**, dijalankan lewat `qd daemon`. Untuk sekarang tetap satu file `qd.exe`; berkas terpisah (`quickdrop-daemon.exe`) dibuat saat pengemasan.
3. **Kendali lewat named pipe per pengguna** (`\\.\pipe\quickdrop-<pengguna>`), dengan protokol `qd-ipc`:
   - Satu objek JSON per baris, maksimum 64 KB per baris.
   - Perintah pertama wajib `hello` dengan versi protokol dan rahasia.
   - Jawaban `{"id", "ok"}` atau `{"id", "error": {code, message}}`. Setelah `subscribe`, daemon mengirim baris `{"event": …}`.
   - Menambah perintah atau field tidak menaikkan versi protokol. Perubahan yang merusak menaikkannya.
4. **Satu instance** dijamin oleh pipa itu sendiri: daemon kedua gagal membuat pipa dan berhenti sebelum menyentuh apa pun.
5. **Persetujuan transfer** ditangani daemon: permintaan diberi nomor, bisa dilihat (`pending`) dan dijawab (`accept`/`reject`) dari klien mana pun. Permintaan yang ditinggalkan pengirimnya hilang sendiri.
6. **Visibilitas Quick Share** default tersembunyi. Mode "10 menit" kembali tersembunyi sendiri; pilihan yang lebih baru tidak dibatalkan oleh pewaktu lama.
7. **Kiriman ke iPhone dinamis:** `push` menambah file ke jembatan yang sedang berjalan, dengan masa berlaku 24 jam secara default.

## Pengamanan kendali

| Lapisan | Isi |
|---|---|
| Pipa | Klien jarak jauh ditolak. Dengan keamanan bawaan Windows, pengguna lokal lain hanya bisa membuka pipa untuk membaca, jadi tidak bisa mengirim perintah |
| Rahasia | 256-bit, dibuat ulang setiap daemon mulai, disimpan di `%LOCALAPPDATA%\QuickDrop\ipc-secret`. Dibandingkan dalam waktu konstan |
| Parser | Batas ukuran baris; baris rusak dijawab galat dan tidak menghentikan daemon; target fuzz `ipc_request` |
| Jalur file | `push` hanya menerima jalur absolut ke file yang ada |

**Keterbatasan yang diketahui:**

- Pipa belum memakai daftar akses khusus pemilik. Pengguna lokal lain bisa lebih dulu membuat pipa dengan nama yang sama saat daemon tidak berjalan. Akibatnya daemon tidak bisa mulai, dan perintah `qd` bisa tersambung ke pipa palsu itu serta mengirim rahasia dan perintahnya ke sana. Ini hanya relevan di PC yang dipakai bersama pengguna yang tidak dipercaya. Perbaikannya (daftar akses khusus pemilik dan pemeriksaan pemilik pipa oleh klien) butuh panggilan Win32 dan dikerjakan bersama crate `qd-win`.
- Proses lain milik pengguna yang sama bisa membaca rahasia dan mengendalikan daemon. Itu disengaja: batas kepercayaannya adalah akun pengguna.

## Yang belum termasuk

| Hal | Rencana |
|---|---|
| Membatalkan transfer yang sedang berjalan | Fase I-1, butuh kendali per sesi di penerima |
| ~~Daftar perangkat iPhone dan token per perangkat~~ | Selesai, lihat [ADR 0005](0005-pairing-per-perangkat.md) |
| Log ke file, jalan otomatis saat login | Bersama aplikasi tray (fase I-4) |
| Notifikasi Windows untuk permintaan | Fase I-4. Sekarang: terminal daemon dan `qd pending` |
| ~~Model threat tertulis~~ | Selesai, lihat [threat-model.md](../threat-model.md) |

## Konsekuensi

- Aplikasi tray cukup menjadi klien `qd-ipc`; tidak perlu logika protokol sendiri.
- `qd receive` dan `qd bridge` tetap ada untuk uji dan lab, tetapi pemakaian sehari-hari berpindah ke `qd daemon`.
- Protokol kendali menjadi permukaan serangan lokal baru dan diperlakukan seperti parser jaringan lain: dibatasi, diuji, dan di-fuzz.
