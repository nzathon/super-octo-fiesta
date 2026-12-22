# Azalea — Konteks Proyek

Dokumen referensi ringkas untuk struktur repo saat ini, mekanisme kerja utama, serta alasan teknis di balik keputusan dan aturan lama yang masih dipertahankan.

## 1. Gambaran Struktur Repo

Repo ini sudah berbentuk proyek terbuka (bukan arsip `.zip`):

- `app/` — aplikasi Android (Kotlin + Jetpack Compose, package `com.azalea.app`)
  - `app/build.gradle.kts` — konfigurasi Gradle, signing via environment variable (`KEYSTORE_PATH`, `KEYSTORE_PASSWORD`, `KEY_ALIAS`, `KEY_PASSWORD`)
  - `app/src/main/java/com/azalea/app/` — UI beranda (`HomeScreen.kt`, `SettingsPage.kt`, `ModulesUi.kt`), layar sesi (`SessionScreen.kt`, `ChatTab.kt`, `PlayersTab.kt`, `WebTabHost.kt`, `LogBox.kt`), state & penyimpanan (`Store.kt`, `ModStorage.kt`, `Modules.kt`, `TexCache.kt`), serta proses bot (`Core.kt`, `CorePack.kt`, `BotService.kt`, `ServerPing.kt`)
  - `app/src/main/assets/` — aset WebView bawaan (`inventory.html` untuk tab **Monitor**, `shopscanner.html` untuk tab **Shop**)
- `rust/` — inti bot Minecraft berbasis crate `azalea` (target `aarch64-linux-android`, `opt-level = "s"`, `strip = true`, `lto = "thin"`)
  - `rust/src/main.rs` — loop event, sinkronisasi kursor, dan jembatan JSON `stdin`/`stdout` ke Kotlin
  - `rust/src/settings.rs`, `rust/src/storage.rs` — state setelan live dan penyimpanan per-modul
  - `rust/src/modules/` — daftar modul bot (`mod.rs` mendaftarkan skema modul & tab WebView dinamis)
  - `rust/patches/azalea-chat/` — patch lokal `azalea-chat` agar komponen NBT text baru di MC 26.2 tidak gagal saat parsing `player_info_update`
  - `rust/CORE_CONTEXT.md` — panduan khusus pengembangan modul Rust & `azalea-core-pack`
- `.github/workflows/`
  - `build.yml` — build APK + `azalea-core-pack` (dipicu oleh perubahan file Android/Gradle/workflow)
  - `build-core.yml` — build `azalea-core-pack` saja (dipicu oleh perubahan `rust/**`, `app/src/main/assets/**`, `web/**`, atau workflow ini)

## 2. Daftar Modul Rust Saat Ini

- `autoclick` — klik kiri/kanan berkala.
- `autofish` — memancing berbasis suara cipratan bobber, cek durability, auto swap rod, dan isi bait (*Fish Pellet*).
- `autofishsneak` — memancing minigame berbasis action bar & title: setelan multi-select `keep_types` (yang dipilih diambil, sisanya otomatis cancel `F`), tarik minigame ganda (Sneak + Klik Kanan) dengan jeda berhenti saat jebakan, trik 2 pancingan (stat lore lemah ke kuat), dan item luck otomatis dengan jeda sinkronisasi slot.
- `autoeat` — makan otomatis (termasuk mode *Enchanted Golden Apple*), auto refill dari tas ke hotbar, dan koordinasi dengan modul lain.
- `autorespawn` — respawn otomatis saat mati + perintah lanjutan opsional.
- `chat` — chat ANSI berwarna, sub-tab & filter per-server, blacklist live, notifikasi PM + reply cepat, tab completion.
- `playerlist` — daftar pemain online, skin hash, ping, dan aksi cepat.
- `monitor` — tab **Monitor** (`inventory.html`): inventory/menu, detail/lore, status HP/lapar/XP/koordinat/ping, kontrol look/sneak, bossbar, feed action bar/title/subtitle, dan daftar **Efek Aktif** (selalu tampil saat aktif beserta ID efek).
- `relogin` — auto login/register, pindah server lewat menu (1-step/multi-step), deteksi kembali ke lobby, dan auto reconnect.
- `shopscanner` — tab WebView dinamis **Shop** (`shopscanner.html`) untuk memindai menu/harga shop.

Tipe setelan modul yang didukung UI Kotlin (`Modules.kt` / `ModulesUi.kt`): `boolean`, `text`, `number`, `password`, dan `multi` (multi-select dengan array `options`).

## 3. Alasan Teknis & Aturan Lama yang Masih Berlaku

1. **`targetSdk = 28` wajib dipertahankan**: aplikasi menjalankan binary `azalea-core` hasil import (`filesDir/core/azalea-core`) lewat `ProcessBuilder`. Di Android 10+ dengan `targetSdk >= 29`, pembatasan SELinux memblokir eksekusi binary dari direktori data aplikasi.
2. **DNS/SRV dikerjakan di Kotlin, bukan di Rust**: `azalea_protocol::resolve::RESOLVER` memanggil `ndk-context` yang tidak tersedia pada proses anak terpisah sehingga menyebabkan panic. Karena itu Kotlin menyelesaikan DNS/SRV lalu mengirim IP tujuan ke Rust melalui `JoinOpts::custom_socket_addr`.
3. **Keystore dipindah ke GitHub Actions Secrets**: file keystore tidak lagi disimpan di repo. Workflow `build.yml` membaca `KEYSTORE_BASE64`, `KEYSTORE_PASSWORD`, `KEY_ALIAS`, dan `KEY_PASSWORD` dari secrets, menulis keystore sementara saat build, lalu menghapusnya di akhir job.
4. **Target ABI khusus `arm64-v8a`**: `armeabi-v7a` dibuang agar ukuran APK dan biner Rust tetap kecil.
5. **Karakteristik & aturan server target**:
   - Server memakai proxy dan mewajibkan `/login` setiap koneksi (timeout sekitar ±5 menit).
   - Satu username tidak boleh login ganda; kadang memakai SRV record atau perpindahan server lewat menu hotbar.
   - Server memiliki anti-cheat: jaga jeda/perilaku bot tetap wajar.
   - Jangan pernah menyimpan atau mencetak password, token, maupun isi keystore ke log.
6. **Cara kerja build & API Azalea**:
   - Sebelum mengubah kode Rust yang memakai API `azalea`, selalu periksa source crate sesuai `rev` yang dipin di `rust/Cargo.toml` (jangan menebak nama struct/variant).
   - Perubahan modul Rust cukup lewat `build-core.yml` (`azalea-core-pack`) tanpa rebuild APK, kecuali ada perubahan kode Kotlin/UI (misalnya tipe field setelan baru atau tampilan native).
   - Repo **public** memudahkan upload artifact GitHub Actions tanpa terbentur kuota storage artifact private (500 MB per akun pada paket gratis).
