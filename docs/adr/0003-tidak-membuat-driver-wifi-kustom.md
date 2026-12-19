# ADR 0003 — Tidak membuat driver Wi-Fi kustom untuk AirDrop

- **Status:** Diterima (19 Des 2026)
- **Konteks:** Dengan syarat tanpa hardware tambahan (ADR 0001), satu-satunya jalan ke AirDrop asli di Windows adalah mengganti driver Wi-Fi bawaan dengan driver buatan sendiri yang mendukung AWDL. Riset meja S0.8 ([laporan](../spikes/S0.8-riset-driver.md)) menilai jalur ini.
- **Keputusan:** jalur driver kustom **tidak dikerjakan**, baik di v1 maupun sebagai Fase 8 aktif.
- **Alasan:**
  - Butuh driver Wi-Fi lengkap kelas vendor sebelum AWDL bisa dimulai (6–12+ bulan).
  - Penandatanganan driver butuh sertifikat EV dan registrasi perusahaan. Mode uji mewajibkan Secure Boot mati.
  - Firmware Realtek tertutup dan melarang reverse engineering.
  - Risiko tinggi bagi pengguna: Wi-Fi utama PC bergantung pada driver eksperimental.
- **Konsekuensi:**
  - iPhone/iPad tetap dilayani lewat Pintasan, halaman web, dan mode langsung.
  - Fase 8 di PLAN.md menyisakan: memantau Wi-Fi Aware, kemitraan OEM/IHV, interop LocalSend, dan mode relay.
  - Ditinjau ulang bila Apple memindahkan AirDrop ke Wi-Fi Aware dan Windows menyediakan API-nya, atau bila vendor chip menyediakan AWDL/injeksi frame resmi.
