# ADR 0001 — Tanpa hardware tambahan

- **Status:** Diterima (19 Des 2026)
- **Konteks:** AirDrop asli butuh AWDL. Di Windows, AWDL hanya realistis dengan dongle Wi-Fi USB yang dijalankan Linux (WSL2/VM). Pemilik proyek menetapkan syarat: **tanpa hardware tambahan**.
- **Keputusan:**
  - v1 hanya memakai hardware bawaan PC (Realtek RTL8852BE + Bluetooth bawaan).
  - Android dilayani lewat Quick Share native.
  - iPhone/iPad dilayani lewat fitur bawaan iOS: Pintasan di Share Sheet dan halaman web via QR.
  - Mac lewat AirDrop LAN (eksperimen).
  - AirDrop asli ke iPhone menjadi jalur riset (driver Wi-Fi kustom), diputuskan lewat spike S0.8.
- **Konsekuensi:**
  - iPhone tidak memakai tombol AirDrop untuk mengirim ke PC. Alurnya Bagikan → "Kirim ke PC".
  - Tidak ada komponen WSL2/VM/dongle, sehingga instalasi lebih sederhana.
  - Estimasi v1.0 beta turun ke sekitar 6–7 bulan.
