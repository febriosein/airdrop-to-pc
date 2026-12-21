# Fuzzing & CI

Semua kode yang membaca data dari perangkat asing diuji dengan input acak. Ada dua lapisan:

| Lapisan | Kapan jalan | Isi |
|---|---|---|
| **Uji asap** (`crates/qd-fuzz/tests/smoke.rs`, Rust stable) | Setiap `cargo test`, di PC dan di CI | Ribuan input acak dengan seed tetap untuk setiap badan fuzz, plus test regresi |
| **cargo-fuzz** (`fuzz/`, Rust nightly, Linux) | CI: 30 detik per target setiap push, 10 menit setiap hari pukul 09:00 WIB | Fuzzing berpanduan *coverage* (libFuzzer), korpus disimpan antar-run |

## Target

| Target | Yang diserang | Invarian yang dicek |
|---|---|---|
| `quickshare_decode` | `OfflineFrame`, sharing `Frame`, endpoint info, UKEY2 ClientInit/ClientFinished (termasuk validasi kunci publik), pembuka SecureMessage | Tidak panic |
| `quickshare_session` | **Seluruh sesi penerima.** Fuzzer berperan sebagai ponsel lewat pipa di memori. Ia menyelesaikan handshake UKEY2 sungguhan, lalu mengirim frame terenkripsi acak: payload file/teks dengan ID & offset sembarang, `Introduction` aneh, frame tanpa enkripsi, keep-alive, pembatalan, dan peer yang diam sambil menahan koneksi | Tidak panic, tidak macet (waktu virtual), tidak ada `.qdpart` tertinggal, semua nama file tersimpan aman |
| `file_name` | `sanitize_file_name` | Tidak kosong, ≤ 200 karakter, tanpa karakter terlarang/kontrol/bidi, tidak berakhir spasi/titik, bukan nama perangkat Windows (`CON`, `COM1`, `LPT¹`…), idempoten |
| `ble_classify` | Klasifikasi iklan BLE | Tidak panic, hasil terurut & unik |
| `ipc_request` | Protokol kendali daemon (`qd-ipc`): pembingkaian baris dan parser perintah | Batas 64 KB per baris dipatuhi, tidak panic, perintah yang lolos tetap sama setelah ditulis dan dibaca ulang |

Bagian ini belum di-fuzz: jembatan iPhone (parser HTTP/multipart dari hyper/axum, pustaka pihak ketiga) dan `qd mdns-sniff` (parser DNS dari `simple-dns`). Keduanya kandidat berikutnya.

## Menjalankan sendiri

Uji asap (Windows/Linux, stable):

```powershell
cargo test -p qd-fuzz
```

Fuzzing mendalam (Linux atau WSL, nightly):

```
rustup toolchain install nightly
cargo install cargo-fuzz
cargo +nightly fuzz run quickshare_session -- -max_total_time=600
```

Crash tersimpan di `fuzz/artifacts/<target>/`. Untuk memutar ulang: `cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>`. Di CI, crash diunggah sebagai artifact `fuzz-artifacts`.

## Temuan

| Tanggal | Temuan | Dampak | Perbaikan |
|---|---|---|---|
| 20 Des 2026 | Batas waktu "peer diam 90 detik" dihitung ulang setiap kali penerima mengirim keep-alive (tiap 10 detik), sehingga tidak pernah habis | **DoS:** ponsel yang selesai handshake lalu diam sambil menahan koneksi tidak pernah diputus. Empat koneksi seperti itu menghabiskan semua slot, sehingga PC tidak bisa menerima transfer | Batas waktu diukur dari frame terakhir yang *diterima*. Regresi: `silent_peer_is_disconnected` |
| 20 Des 2026 | `sanitize_file_name` bisa menghasilkan nama yang berakhir spasi/titik setelah dipotong ke 200 karakter | Windows membuang karakter itu diam-diam, sehingga nama yang disimpan berbeda dari yang diperiksa | Dipangkas lagi setelah pemotongan. Daftar nama terlarang dilengkapi `COM0`, `LPT0`, `COM¹–³`, `LPT¹–³`. Regresi: `file_name_regressions` |
| 20 Des 2026 | Urutan `select!` acak: frame file yang sudah antre bisa diproses sebelum keputusan "terima" yang sudah ada | Tidak berbahaya (file ditolak), tapi hasil sesi tidak deterministik | `select!` dibuat `biased`, sehingga keputusan pengguna diproses lebih dulu |
| 20 Des 2026 (fuzz harian CI, diperbaiki 21 Des) | `sanitize_file_name` mengecek nama perangkat terlarang *sebelum* memotong ke 200 karakter. `CON` + 197 spasi + `zzz` dipotong dan dipangkas menjadi `CON` | Pengirim bisa membuat file bernama perangkat Windows (`CON`, `NUL`, `COM1`…): penyimpanan gagal, atau Windows memperlakukan namanya sebagai perangkat | Pengecekan dijalankan pada bentuk akhir nama, setelah pemotongan dan pemangkasan. Regresi: `truncation_cannot_produce_reserved_name`, `sanitizing_is_idempotent`, `file_name_regressions`. Uji baru `file_name_survives_structured_input` menyusun nama dari potongan berbahaya; uji ini terbukti gagal pada kode lama |

Catatan untuk temuan terakhir: log CI butuh login GitHub, jadi input persis yang ditemukan fuzzer tidak dilihat. Fuzz harian berikutnya (21 Des 2026, 10 menit per target) **lulus** pada commit perbaikan `39f02c9`, sehingga bug ini dianggap sebagai penyebabnya.
