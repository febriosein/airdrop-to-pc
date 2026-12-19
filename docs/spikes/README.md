# Spike Fase 0

Semua spike memakai hardware yang sudah ada. Hasil setiap spike ditulis di file masing-masing, lalu dibahas di **Gerbang G0** (lihat [PLAN.md](../../PLAN.md) §6).

| Spike | Pertanyaan | Status |
|---|---|---|
| [S0.1](S0.1-quickshare-lan.md) | Penerima Quick Share lewat Wi-Fi LAN berfungsi dengan Android sungguhan? | 🟡 Kode selesai, uji otomatis lulus. **Menunggu uji dengan Android** |
| [S0.2](S0.2-S0.3-iphone.md) | Pintasan iPhone bisa upload ke `http://*.local`? Throughput? | 🟡 Server selesai, uji otomatis lulus. **Menunggu uji Pintasan di iPhone** |
| [S0.3](S0.2-S0.3-iphone.md) | Safari bisa upload/download ke server lokal lewat QR? | 🟡 Lulus di browser desktop. **Menunggu uji Safari di iPhone** |
| S0.4 | Batasan BLE WinRT (scan, advertise `0xFE2C`) | ⚪ Belum mulai |
| S0.5 | Apakah AirDrop iPhone menyentuh Wi-Fi LAN? (`qd mdns-sniff`) | ⚪ Belum mulai |
| S0.6 | AirDrop Mac lewat LAN (`BrowseAllInterfaces`) di macOS 26 | ⚪ Opsional, butuh Mac |
| S0.7 | Hotspot Wi-Fi Direct legacy di RTL8852BE | ⚪ Belum mulai |
| S0.8 | Riset meja: driver Wi-Fi kustom untuk AWDL | ⚪ Belum mulai |

Legenda: ⚪ belum mulai · 🟡 berjalan · 🟢 lulus · 🔴 gagal
