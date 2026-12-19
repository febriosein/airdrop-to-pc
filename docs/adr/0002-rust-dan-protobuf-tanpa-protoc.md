# ADR 0002 — Rust, dan protobuf tanpa `protoc`

- **Status:** Diterima (19 Des 2026)
- **Konteks:** Semua kanal menerima data dari perangkat asing sebelum ada persetujuan. Implementasi Quick Share for Windows milik Google sendiri pernah punya bug use-after-free (paper CISPA 2026).
- **Keputusan:**
  - Inti ditulis dalam Rust, dan semua crate memakai `unsafe_code = "forbid"` dari lint workspace.
  - Protobuf dikompilasi dengan `protox` + `prost-build`, sehingga tidak perlu memasang `protoc`.
  - File `.proto` adalah subset yang ditulis ulang dari proto Apache-2.0 google/nearby, dengan nomor field yang sama. Field yang tidak dikenal diabaikan oleh decoder.
  - Implementasi GPL (rquickshare, OpenDrop, OWL) hanya menjadi referensi bacaan dan tidak disalin.
- **Konsekuensi:** build cukup dengan `cargo`. Bila Google menambah field baru yang dibutuhkan, field itu ditambahkan ke subset `.proto`.
