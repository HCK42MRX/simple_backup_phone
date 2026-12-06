# Universal Phone Switch

Aplikasi desktop untuk **Backup & Restore** data HP Android (tanpa root) melalui kabel USB atau Wi-Fi (Wireless ADB). Cocok dipakai saat mau ganti HP baru, reset pabrik (*factory reset*), atau sekadar menyimpan cadangan data ke komputer.

---

## Apa Saja yang Bisa Dibackup?

| Kategori | Isi yang Dibackup | Bisa Langsung Dipulihkan (Restore)? |
|---|---|---|
| **Photos (DCIM + Pictures)** | Foto kamera, screenshot, gambar di folder `DCIM` & `Pictures` | ✅ Ya, otomatis masuk kembali ke galeri |
| **Videos (Movies)** | Video di `Movies` & `DCIM/Camera` | ✅ Ya, otomatis masuk kembali ke galeri |
| **Documents** | File dokumen di folder `Documents` | ✅ Ya |
| **Downloads** | File unduhan di folder `Download` | ✅ Ya |
| **Music** | Lagu dan nada dering di `Music` & `Ringtones` | ✅ Ya |
| **WhatsApp** | Semua media WhatsApp + file backup chat lokal (`msgstore*.db.crypt*`) | ✅ Media langsung kembali; **chat** dipulihkan lewat proses Restore bawaan WhatsApp |
| **WhatsApp Business** | Semua media WhatsApp Business + file backup chat lokal (`msgstore*.db.crypt*`) | ✅ Media langsung kembali; **chat** dipulihkan lewat proses Restore bawaan WhatsApp Business |
| **Apps (APK)** | File installer `.apk` aplikasi pihak ketiga (tanpa data login/akun di dalam app) | ✅ Diinstall otomatis (jika gagal bisa install manual dari hasil ekstrak ZIP) |
| **Contacts** | Nomor & email kontak disimpan ke `contacts.json` | ✅ Ya, diubah ke file `.vcf` lalu dibuka di HP untuk diimpor |
| **SMS** | Riwayat SMS disimpan ke `sms.json` | ⚠️ Hanya arsip bacaan (Android modern memblokir restore SMS otomatis lewat ADB) |
| **Call Logs** | Riwayat panggilan disimpan ke `call_logs.json` | ⚠️ Hanya arsip bacaan (Android modern memblokir restore log panggilan otomatis lewat ADB) |

> **Penting:** Karena aplikasi ini bekerja **tanpa root**, data privat di sistem Android (`/data/data`) tidak dapat diakses. Aplikasi hanya mengambil data yang memang diizinkan oleh Android dan file backup lokal yang tersimpan di penyimpanan bersama.

---

## Langkah 1: Persiapan Sebelum Mulai

### A. Di HP Android (HP Lama & HP Baru)
1. Aktifkan **Developer options (Opsi Pengembang)**:
   - Buka **Settings (Setelan) → About phone (Tentang ponsel)**.
   - Ketuk **Build number (Nomor build)** sebanyak **7 kali** sampai muncul tulisan *"You are now a developer"*. *(Di Xiaomi/HyperOS/MIUI ketuk **MIUI/OS version** 7 kali)*.
2. Aktifkan **USB debugging**:
   - Buka **Settings → System (Sistem) / Additional settings → Developer options**.
   - Aktifkan **USB debugging (Debugging USB)**.
3. *(Khusus jika mau backup tanpa kabel)* Aktifkan juga **Wireless debugging** (Android 11+).

### B. Di Komputer (PC/Laptop)
Aplikasi membutuhkan **ADB (Android Platform Tools)**:
- **Cara termudah (disarankan):** Download *Android SDK Platform Tools* dari Google, ekstrak foldernya, lalu taruh folder `platform-tools` tepat **di sebelah file aplikasi** ini.
- **Atau:** Install `adb` secara sistem di komputer sehingga bisa dipanggil lewat terminal/CMD (`PATH`).

Aplikasi otomatis memilih ADB yang **mendukung mDNS** (dibutuhkan untuk pairing QR). Urutan pencarian: folder `platform-tools` di samping aplikasi → folder Android SDK umum (`~/Android/Sdk/platform-tools`, `%LOCALAPPDATA%\Android\Sdk\platform-tools`, `$ANDROID_HOME`, dll.) → `PATH`.

> **Catatan Linux:** paket `adb` dari repo distro (misalnya Debian/Ubuntu) kadang dibangun **tanpa backend mDNS**, sehingga `adb mdns check` kosong dan pairing QR menunggu selamanya. Jika status di aplikasi menunjukkan ADB dari `/usr/bin/adb`, gunakan **Platform Tools resmi dari Google** (taruh di samping aplikasi atau install di `~/Android/Sdk/platform-tools`). Pairing manual dengan kode tetap bisa dipakai sebagai cadangan.

Saat aplikasi dibuka, lihat baris status paling atas (`ADB: ...`). Jika sudah muncul versi ADB, berarti komputer siap digunakan.

---

## Langkah 2: Menghubungkan HP ke Aplikasi

### Opsi A: Pakai Kabel USB (Paling Stabil & Disarankan)
1. Colokkan HP ke komputer menggunakan kabel USB yang bagus (usahakan bukan kabel khusus cas saja).
2. Di layar HP biasanya muncul pop-up **"Allow USB debugging?"**:
   - Centang **Always allow from this computer**, lalu tekan **Allow / Izinkan**.
3. Di aplikasi, klik tombol **Refresh devices** di bagian atas.
4. Pastikan di bagian **Connected device** status **State** bertuliskan `device` (bukan `unauthorized` atau `offline`).

### Opsi B: Tanpa Kabel (Tab `Wireless Connect`)
Cocok kalau port USB longgar atau ingin lebih praktis (pastikan HP dan PC di jaringan Wi-Fi yang sama):
1. Di HP (Android 11+): buka **Settings → Developer options → Wireless debugging**, nyalakan, lalu ketuk masuk ke menu tersebut.
2. **Pairing (cukup 1 kali per PC):**
   - **Cara termudah — QR code:** Di aplikasi, buka tab **Wireless Connect** → klik **Show pairing QR**. QR akan muncul di **jendela terpisah** (selalu di atas, lebih besar dan mudah dipindai).
     - Di HP: **Settings → Developer options → Wireless debugging → Pair device with QR code**, lalu arahkan kamera ke QR di layar komputer.
     - **Penting:** gunakan pemindai di menu *Wireless debugging* tersebut, **bukan** aplikasi kamera/Google Lens biasa. Kamera biasa hanya akan menganggapnya sebagai QR Wi-Fi dan gagal pairing.
     - Jika QR tetap sulit dipindai, di jendela QR klik **Save QR image...** lalu buka file PNG-nya di penampil gambar (bisa di-zoom) atau klik **Invert colors**.
     - Setelah HP memindai QR, aplikasi otomatis menemukan HP, melakukan pairing, dan connect (butuh mDNS; Wi-Fi tamu/kantor yang memblokir multicast tidak bisa).
   - **Cara manual (cadangan jika mDNS diblokir):** Di HP pilih **Pair device with pairing code**. Akan muncul `IP:port` (contoh `192.168.1.10:37123`) dan **6 digit kode pairing**. Isi **Pair IP:port** dan **Pairing code** di aplikasi → klik **Pair**.
3. **Connect (jika belum otomatis):**
   - Lihat **IP address & Port** di layar utama *Wireless debugging* pada HP (port-nya biasanya berbeda dari port pairing).
   - Masukkan ke kolom **Device IP:port** pada bagian **Connect** → klik **Connect**.
4. Kembali ke tab **Backup** atau **Restore** dan pastikan HP sudah terpilih di **Connected device**.

---

## Langkah 3: Cara Backup (Best Practice)

Ikuti urutan berikut supaya tidak ada data yang tertinggal, terutama chat WhatsApp:

### 1. Buat Cadangan Chat Lokal WhatsApp / WhatsApp Business Dulu (Wajib jika ingin chat ikut terbackup)
Aplikasi tidak bisa membaca database chat aktif secara langsung tanpa root, melainkan menyalin file backup lokal terenkripsi buatan WhatsApp (`.crypt14` / `.crypt15`).
1. Buka **WhatsApp** (dan/atau **WhatsApp Business**) di HP lama.
2. Masuk ke **Setelan (Settings) → Chat (Chats) → Cadangan chat (Chat backup)**.
3. Ketuk **Cadangkan (Back up)** dan tunggu hingga 100% selesai.
   - *Tips:* Jika kamu memakai **End-to-end encrypted backup**, catat/ingat **password** atau **64-digit key**-nya baik-baik. Tanpa kunci itu, WhatsApp tidak bisa membuka chat saat restore.

### 2. Jalankan Backup di Aplikasi
1. Buka tab **Backup**.
2. Pastikan HP lama sudah terpilih dan `State` = `device`.
3. Pilih **Categories** yang ingin dibackup:
   - Klik **Recommended** untuk memilih paket standar (`Photos`, `Documents`, `Downloads`, `WhatsApp`, `WhatsApp Business`, `Contacts`), atau **Select all** jika ingin membackup semuanya.
   - *Tips hemat waktu & ukuran file:* Kategori **Apps (APK)** mengambil semua file installer aplikasi pihak ketiga dan bisa memakan waktu lebih lama. Pilih jika memang butuh installer APK-nya.
4. Di bagian **Output**, cek lokasi penyimpanan (default di folder `PhoneBackups` di folder Home user). Pastikan ruang kosong harddisk/SSD komputer cukup untuk menampung total data HP.
5. Klik **Start Backup** dan biarkan layar HP tetap menyala/terkoneksi sampai proses kompresi `.zip` selesai.
   - Selama proses berjalan tersedia tombol **Pause / Resume** dan **Stop**. Pause berlaku setelah langkah transfer yang sedang berjalan selesai; Stop membatalkan transfer `adb` yang sedang aktif dan menghapus file sementara/arsip yang belum selesai.

### 3. Verifikasi Hasil Backup (Penting!)
Setelah muncul status **`Backup complete: ...`**, periksa panel **Activity log** di bagian bawah:
- Pastikan untuk WhatsApp / WhatsApp Business muncul log seperti:
  `Local chat backup files included: ... msgstore.db.crypt15 (...)`
- Jika muncul pesan `No local chat backup (.crypt) found`, ulangi langkah **Back up** di dalam aplikasi WhatsApp lalu backup ulang kategori WhatsApp-nya.
- Hasil backup berupa **1 file `.zip`** dan **1 file `.zip.sha256`** (untuk verifikasi integritas file). Simpan file `.zip` di tempat aman.

---

## Langkah 4: Cara Restore ke HP Baru (Best Practice)

**Aturan emas saat restore WhatsApp:** Jangan login/buka WhatsApp di HP baru **sebelum** proses restore dari aplikasi ini selesai.

### 1. Jalankan Restore di Aplikasi
1. Hubungkan **HP baru** ke komputer, aktifkan **USB debugging**, lalu klik **Refresh devices** dan pastikan `State` = `device`.
2. Buka tab **Restore**.
3. Di bagian **Backup file**, klik **Browse...** dan pilih file `.zip` hasil backup.
   - Aplikasi akan otomatis membaca `manifest.json` dan menampilkan info perangkat asal serta daftar kategori yang tersedia.
4. Pilih kategori yang ingin dipulihkan di **Restore categories**, lalu klik **Start Restore**. Selama restore berjalan tersedia tombol **Pause / Resume** dan **Stop**; Stop akan menghentikan `adb push` yang sedang aktif dan membersihkan folder ekstraksi sementara di komputer.
5. Tunggu hingga muncul **`Restore finished.`** di status & Activity log.

### 2. Selesaikan Restore Kontak (Jika mencentang `Contacts`)
- Aplikasi otomatis membuat file `restore_contacts.vcf`, mengirimkannya ke `/sdcard/Download/restore_contacts.vcf` di HP baru, dan memunculkan layar **Import Contacts** di HP.
- Di layar HP, cukup pilih akun tujuan (misalnya akun Google atau Telepon/Device) lalu tekan **OK / Import**.
- Jika dialog tidak terbuka otomatis, buka aplikasi **Files / File Manager** di HP → masuk ke folder **Download** → ketuk file `restore_contacts.vcf`.

### 3. Selesaikan Restore WhatsApp & WhatsApp Business (Jika mencentang kategori tersebut)
1. Jika WhatsApp di HP baru sebelumnya sudah terlanjur dibuka/login, **uninstall** dulu atau lakukan **Hapus Data (Clear Data)** lewat *Settings → Apps*.
2. Install **WhatsApp** / **WhatsApp Business** dari **Google Play Store** (disarankan dari Play Store agar versinya terbaru dan izinnya normal).
3. Buka WhatsApp di HP baru → berikan semua izin yang diminta (terutama akses **Files and media / Storage** dan **Contacts**).
4. Verifikasi **nomor HP yang sama persis** dengan HP lama.
5. Saat WhatsApp mencari cadangan:
   - Jika diminta memulihkan dari Google Drive dan kamu ingin memakai file lokal yang barusan dipush, pilih **Skip / Lewati** pada tawaran Google Drive (atau jangan login akun Google tersebut dulu).
   - WhatsApp akan mendeteksi **Local backup** yang sudah didorong oleh aplikasi ini dan menampilkan tombol **Restore / Pulihkan**.
   - Ketuk **Restore** (dan masukkan password / 64-digit key jika memakai backup terenkripsi E2E).
6. Tunggu hingga selesai — seluruh chat, foto, video, dan dokumen WhatsApp akan kembali.

### 4. Cek Kategori Apps, SMS, dan Call Logs
- **Apps (APK):** Beberapa aplikasi mungkin gagal terinstall otomatis (misalnya aplikasi berjenis *Split APK* dari Play Store atau versi di HP baru sudah lebih baru). Ini normal — daftar aplikasi yang gagal tercatat di **Activity log**, dan kamu bisa menginstallnya langsung dari Play Store.
- **SMS & Call Logs:** File `sms.json` dan `call_logs.json` tetap tersimpan di dalam arsip `.zip` sebagai arsip yang bisa dibuka kapan saja di komputer.

---

## Troubleshooting (Jika Mengalami Masalah)

- **Status HP tertulis `unauthorized`:**
  - Cabut lalu colok ulang kabel USB, perhatikan layar HP, dan tekan **Allow** pada pop-up *"Allow USB debugging?"*.
  - Jika pop-up tidak muncul, matikan lalu nyalakan ulang **USB debugging** di *Developer options*, atau klik **Revoke USB debugging authorizations** lalu colok ulang.
- **HP tidak terdeteksi saat klik `Refresh devices`:**
  - Coba ganti kabel USB atau pindah ke port USB lain di PC.
  - Ubah mode USB di notifikasi HP dari *Charging only* ke **File Transfer (MTP)**.
  - Di Windows, pastikan driver USB HP / Google USB Driver sudah terpasang.
- **Muncul error `ADB not found`:**
  - Pastikan folder `platform-tools` (berisi `adb` / `adb.exe`) ditaruh tepat di samping file program ini, atau pastikan `adb` sudah terinstall di sistem `PATH`.
- **QR sudah dipindai tapi HP tertahan di "Connecting device…" / aplikasi menunggu terus:**
  - Artinya HP sudah membuka server pairing, tetapi PC tidak menemukan alamatnya. Penyebab paling umum: **ADB dari repo distro tanpa mDNS**, PC dan HP beda jaringan (Wi-Fi tamu dengan *AP isolation*), VPN aktif, atau firewall memblokir multicast/mDNS.
  - Cek baris `ADB: ... (path)` di aplikasi. Jika path-nya `/usr/bin/adb`, ganti ke **Platform Tools resmi Google** (lihat bagian B di atas) lalu buka ulang aplikasi.
  - Matikan VPN di PC dan HP, pastikan keduanya di Wi-Fi yang sama (bukan guest), dan izinkan `adb` di firewall.
  - Jika tetap gagal, gunakan **Pair with a code (manual)**.
- **Chat WhatsApp tidak terdeteksi saat Restore di HP baru:**
  - Pastikan nomor HP yang diverifikasi **sama** dengan HP lama.
  - Pastikan proses **Start Restore** di aplikasi ini dijalankan **sebelum** membuka/verifikasi WhatsApp di HP baru.
  - Pastikan di HP lama kamu sudah menekan **Back up** di dalam WhatsApp sebelum melakukan backup di aplikasi ini.
- **Koneksi Wi-Fi terputus di tengah jalan:**
  - Untuk backup berukuran besar (puluhan GB foto/video), sangat disarankan memakai **kabel USB** agar lebih cepat dan tidak putus di tengah jalan.

---

## Informasi Teknis & Cara Build (Untuk Developer)

### Struktur Project
```text
.
├── Cargo.toml
├── build.sh
├── README.md
└── src/
    ├── main.rs      # entry point aplikasi desktop (eframe/egui)
    ├── adb.rs       # deteksi ADB & wrapper perintah adb
    ├── backup.rs    # mesin backup (pull media, WhatsApp/W4B, APK, content query, zip, SHA-256)
    ├── restore.rs   # mesin restore (extract zip, push media, install APK, generate & buka VCF)
    ├── parser.rs    # parser output `content query`, helper JSON & vCard (.vcf)
    └── ui.rs        # antarmuka pengguna (Backup, Restore, Wireless Connect, Activity log)
```

### Dependensi Build (Linux)
```bash
sudo apt install build-essential pkg-config \
  libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libssl-dev libasound2-dev
```

Untuk *cross-compile* ke Windows dari Linux:
```bash
sudo apt install mingw-w64
rustup target add x86_64-pc-windows-gnu
```

### Perintah Build
Build native:
```bash
cargo build --release
```

Build Linux + Windows sekaligus (output masuk ke folder `dist/`):
```bash
./build.sh
```

Output dari `./build.sh`:
- `dist/universal-phone-switch-linux-x64`
- `dist/universal-phone-switch-windows-x64.exe`

---

## Lisensi

MIT
