# Spike kelayakan

Semua spike memakai hardware yang sudah ada. Hasil setiap spike ditulis di file masing-masing, lalu dibahas di **Gerbang G0** (target 5 Januari 2027, lihat [rencana-ios.md §16](../rencana-ios.md#16-spike-ios-tambahan-digabung-dengan-uji-perangkat)).

| Spike | Pertanyaan | Alat | Status |
|---|---|---|---|
| [S0.1](S0.1-quickshare-lan.md) | Penerima Quick Share lewat Wi-Fi LAN berfungsi dengan Android sungguhan? | `qd receive` | 🟡 Kode selesai, uji otomatis lulus. **Menunggu uji dengan Android** |
| [S0.2](S0.2-S0.3-iphone.md) | Pintasan iPhone bisa upload ke `http://*.local`? Throughput? | `qd bridge` | 🟡 Server selesai, uji otomatis lulus. **Menunggu uji Pintasan di iPhone** (digabung ke lab iOS) |
| [S0.3](S0.2-S0.3-iphone.md) | Safari bisa upload/download ke server lokal lewat QR? | `qd bridge` | 🟡 Lulus di browser desktop. **Menunggu uji Safari di iPhone** |
| [S0.4](S0.4-ble.md) | Batasan BLE WinRT (scan, publish `0xFE2C`) | `qd ble-scan`, `qd ble-publish-test` | 🟡 Scan terverifikasi di PC ini. **Menunggu uji panel AirDrop/Quick Share & publish** |
| [S0.5](S0.5-mdns-sniff.md) | Apakah AirDrop iPhone menyentuh Wi-Fi LAN? | `qd mdns-sniff` | 🟡 Alat siap. **Menunggu uji dengan iPhone** |
| [S0.6](S0.5-mdns-sniff.md#variasi-untuk-s06-bila-ada-mac) | AirDrop Mac lewat LAN (`BrowseAllInterfaces`) di macOS 26 | `qd mdns-sniff` | ⚪ Opsional, butuh Mac |
| [S0.7](S0.7-hotspot.md) | Hotspot Wi-Fi Direct legacy di RTL8852BE | `qd hotspot` | 🟡 Alat siap. **Menunggu uji (memancarkan Wi-Fi baru)** |
| [S0.8](S0.8-riset-driver.md) | Riset meja: driver Wi-Fi kustom untuk AWDL | — | 🔴 Selesai: **No-Go** ([ADR 0003](../adr/0003-tidak-membuat-driver-wifi-kustom.md)) |
| [S1.1–S1.8](S1-lab-ios.md) | Asumsi iOS: Layar Utama, unggah per chunk saat terkunci, format file, tautan `shortcuts://`, `.local`, pemicu satu gerakan | `qd bridge --lab` | 🟡 Lab siap, lulus di browser desktop. **Menunggu sesi di iPhone** |
| [S1.12–S1.14](S1-lab-ios.md) | Halaman utama di Safari: unggahan saat layar terkunci, kiriman muncul sendiri, zip di aplikasi File | `qd bridge --lab` | 🟡 Lulus di browser desktop. **Menunggu sesi di iPhone** |
| [S1.10, S1.11](S1-lab-ios.md#d-opsional) | SMB lewat aplikasi File; LocalSend | — | ⚪ Opsional |
| S1.9 | Profil CA lokal untuk HTTPS | — | ⚪ Ditunda ke lab tahap 2 |

Legenda: ⚪ belum mulai · 🟡 berjalan · 🟢 lulus · 🔴 gagal / tidak layak

## Urutan uji yang disarankan

Persiapan: iPhone, Android, dan PC tersambung ke Wi-Fi yang sama, dan profil jaringan Windows diatur **Private**.

**Sesi 1 — iPhone (±1,5–2 jam, prioritas):** ikuti [S1-lab-ios.md](S1-lab-ios.md). Sesi ini sudah mencakup S0.2 dan sebagian S0.3.

**Sesi 2 — lainnya (±45 menit):**

1. **S0.5:** `qd mdns-sniff --query --seconds 60` sambil membuka panel AirDrop di iPhone.
2. **S0.4:** `qd ble-scan --seconds 30` sambil membuka panel AirDrop dan panel Quick Share. Lalu `qd ble-publish-test`.
3. **S0.1:** `qd receive`, lalu kirim foto dari Android.
4. **S0.7:** `qd hotspot`, bergabung lewat QR, lalu buka halaman lab di hotspot.
