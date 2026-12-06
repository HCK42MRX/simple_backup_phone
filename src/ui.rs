use crate::adb::{ensure_adb_ready, Adb, DeviceInfo};
use crate::backup::{self, BackupEvent, BackupOptions, Category, Manifest};
use crate::control::JobControl;
use crate::restore::{self, RestoreEvent, RestoreOptions};
use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use rand::Rng;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Backup,
    Restore,
    Wireless,
}

enum QrPairEvent {
    Log(String),
    Done(Result<String, String>),
}

struct QrPairSession {
    texture: egui::TextureHandle,
    rx: Receiver<QrPairEvent>,
    cancel: Arc<AtomicBool>,
    status: String,
    payload: String,
    invert: bool,
}

pub struct App {
    adb: Option<Adb>,
    adb_status: String,
    devices: Vec<DeviceInfo>,
    selected_serial: Option<String>,
    last_refresh: Option<Instant>,

    tab: Tab,
    dark_mode: bool,

    // Backup state
    backup_categories: BTreeMap<String, bool>,
    backup_output_dir: String,
    backup_running: bool,
    backup_progress: BTreeMap<String, (u64, u64, String)>,
    backup_rx: Option<Receiver<BackupEvent>>,
    backup_control: Option<Arc<JobControl>>,

    // Restore state
    restore_zip_path: String,
    restore_manifest: Option<Manifest>,
    restore_categories: BTreeMap<String, bool>,
    restore_running: bool,
    restore_progress: BTreeMap<String, (u64, u64, String)>,
    restore_rx: Option<Receiver<RestoreEvent>>,
    restore_control: Option<Arc<JobControl>>,

    // Wireless
    pair_addr: String,
    pair_code: String,
    connect_addr: String,
    wireless_busy: bool,
    pair_rx: Option<Receiver<String>>,
    qr_pair: Option<QrPairSession>,

    // Logs
    logs: Vec<String>,
    max_logs: usize,

    // Status line
    status_line: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        // keep defaults; egui will use built-in fonts
        let _ = &mut fonts;
        cc.egui_ctx.set_visuals(egui::Visuals::dark());

        let mut backup_categories = BTreeMap::new();
        for c in Category::all() {
            let default = matches!(
                c,
                Category::Photos
                    | Category::Documents
                    | Category::Downloads
                    | Category::WhatsApp
                    | Category::WhatsAppBusiness
                    | Category::Contacts
            );
            backup_categories.insert(c.key().to_string(), default);
        }

        let default_out = default_backup_dir();

        let mut app = Self {
            adb: None,
            adb_status: "ADB: not initialized".to_string(),
            devices: Vec::new(),
            selected_serial: None,
            last_refresh: None,

            tab: Tab::Backup,
            dark_mode: true,

            backup_categories,
            backup_output_dir: default_out.to_string_lossy().to_string(),
            backup_running: false,
            backup_progress: BTreeMap::new(),
            backup_rx: None,
            backup_control: None,

            restore_zip_path: String::new(),
            restore_manifest: None,
            restore_categories: BTreeMap::new(),
            restore_running: false,
            restore_progress: BTreeMap::new(),
            restore_rx: None,
            restore_control: None,

            pair_addr: String::new(),
            pair_code: String::new(),
            connect_addr: String::new(),
            wireless_busy: false,
            pair_rx: None,
            qr_pair: None,

            logs: Vec::new(),
            max_logs: 2000,

            status_line: "Ready.".to_string(),
        };

        app.init_adb();
        // Do not auto-refresh on startup to avoid log spam.
        // User can click "Refresh devices" to detect devices.
        app.status_line = "Ready. Click 'Refresh devices' to scan for connected devices.".to_string();
        app
    }

    fn init_adb(&mut self) {
        match Adb::discover() {
            Ok(adb) => match ensure_adb_ready(&adb) {
                Ok(ver) => {
                    let first = ver.lines().next().unwrap_or("adb ready").trim().to_string();
                    self.adb_status = format!("ADB: {} ({})", first, adb.path.display());
                    self.log(format!("ADB found: {}", adb.path.display()));
                    self.log(first);
                    self.adb = Some(adb);
                }
                Err(e) => {
                    self.adb_status = format!("ADB found but not ready: {}", e);
                    self.log(format!("ADB error: {}", e));
                    self.adb = Some(adb);
                }
            },
            Err(e) => {
                self.adb_status = format!("ADB not found: {}", e);
                self.log(format!("ADB not found: {}", e));
                self.adb = None;
            }
        }
    }

    fn log(&mut self, msg: impl Into<String>) {
        let ts = chrono::Local::now().format("%H:%M:%S");
        let line = format!("[{}] {}", ts, msg.into());
        self.logs.push(line);
        if self.logs.len() > self.max_logs {
            let excess = self.logs.len() - self.max_logs;
            self.logs.drain(0..excess);
        }
    }

    fn selected_device(&self) -> Option<DeviceInfo> {
        let sel = self.selected_serial.as_ref()?;
        self.devices.iter().find(|d| &d.serial == sel).cloned()
    }

    fn refresh_devices(&mut self) {
        let Some(adb) = self.adb.clone() else {
            self.status_line = "ADB not available.".to_string();
            return;
        };
        match adb.list_devices() {
            Ok(list) => {
                let prev = self.selected_serial.clone();
                self.devices = list;
                // Keep selection if still present, else pick first "device"
                let still_exists = prev
                    .as_ref()
                    .map(|s| self.devices.iter().any(|d| &d.serial == s))
                    .unwrap_or(false);
                if !still_exists {
                    self.selected_serial = self
                        .devices
                        .iter()
                        .find(|d| d.state == "device")
                        .or_else(|| self.devices.first())
                        .map(|d| d.serial.clone());
                }
                self.status_line = format!("{} device(s) detected.", self.devices.len());
                self.last_refresh = Some(Instant::now());
            }
            Err(e) => {
                // Keep message in status line; avoid spamming the log on background/auto refresh.
                self.status_line = format!("Failed to list devices: {}", e);
            }
        }
    }

    fn refresh_devices_manual(&mut self) {
        let Some(adb) = self.adb.clone() else {
            let msg = "ADB not available. Make sure adb is installed or place platform-tools next to the executable.";
            self.status_line = msg.to_string();
            self.log(msg);
            return;
        };
        match adb.list_devices() {
            Ok(list) => {
                let prev = self.selected_serial.clone();
                self.devices = list;
                let still_exists = prev
                    .as_ref()
                    .map(|s| self.devices.iter().any(|d| &d.serial == s))
                    .unwrap_or(false);
                if !still_exists {
                    self.selected_serial = self
                        .devices
                        .iter()
                        .find(|d| d.state == "device")
                        .or_else(|| self.devices.first())
                        .map(|d| d.serial.clone());
                }
                self.status_line = format!("{} device(s) detected.", self.devices.len());
                self.last_refresh = Some(Instant::now());
                self.log(format!("Device scan complete: {} device(s) detected.", self.devices.len()));
                if self.devices.is_empty() {
                    self.log("No device found. Check USB cable, enable USB Debugging, or use Wireless Connect.");
                }
            }
            Err(e) => {
                self.status_line = format!("Failed to list devices: {}", e);
                self.log(format!("ADB check failed: {}. Make sure 'adb' is installed (platform-tools) and the device is connected with USB Debugging enabled.", e));
            }
        }
    }

    fn poll_backup(&mut self) {
        let mut done: Option<Result<PathBuf, String>> = None;
        let mut logs: Vec<String> = Vec::new();
        let mut progress_updates: Vec<(String, u64, u64, String)> = Vec::new();
        if let Some(rx) = &self.backup_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    BackupEvent::Log(m) => logs.push(m),
                    BackupEvent::Progress {
                        category,
                        current,
                        total,
                        message,
                    } => {
                        progress_updates.push((category, current, total, message));
                    }
                    BackupEvent::Done(res) => {
                        done = Some(res);
                    }
                }
            }
        }
        for m in logs {
            self.log(m);
        }
        // Do not repopulate the progress panel while a stop is pending; it must
        // disappear as soon as the user presses Stop.
        let stopping = self
            .backup_control
            .as_ref()
            .map(|c| c.is_stopped())
            .unwrap_or(false);
        if !stopping {
            for (category, current, total, message) in progress_updates {
                self.backup_progress.insert(category, (current, total, message));
            }
        }
        if let Some(res) = done {
            self.backup_running = false;
            self.backup_rx = None;
            self.backup_control = None;
            match res {
                Ok(p) => {
                    self.status_line = format!("Backup complete: {}", p.display());
                    self.log("Backup finished successfully.");
                }
                Err(e) if e.contains("Stopped by user") => {
                    self.backup_progress.clear();
                    self.status_line = "Backup stopped by user.".to_string();
                    self.log("Backup stopped. Partial archive was removed.");
                }
                Err(e) => {
                    self.status_line = format!("Backup failed: {}", e);
                    self.log(format!("Backup failed: {}", e));
                }
            }
        }
    }

    fn poll_restore(&mut self) {
        let mut done: Option<Result<String, String>> = None;
        let mut logs: Vec<String> = Vec::new();
        let mut progress_updates: Vec<(String, u64, u64, String)> = Vec::new();
        if let Some(rx) = &self.restore_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    RestoreEvent::Log(m) => logs.push(m),
                    RestoreEvent::Progress {
                        category,
                        current,
                        total,
                        message,
                    } => {
                        progress_updates.push((category, current, total, message));
                    }
                    RestoreEvent::Done(res) => {
                        done = Some(res);
                    }
                }
            }
        }
        for m in logs {
            self.log(m);
        }
        // Do not repopulate the progress panel while a stop is pending; it must
        // disappear as soon as the user presses Stop.
        let stopping = self
            .restore_control
            .as_ref()
            .map(|c| c.is_stopped())
            .unwrap_or(false);
        if !stopping {
            for (category, current, total, message) in progress_updates {
                self.restore_progress.insert(category, (current, total, message));
            }
        }
        if let Some(res) = done {
            self.restore_running = false;
            self.restore_rx = None;
            self.restore_control = None;
            match res {
                Ok(msg) => {
                    self.status_line = msg.clone();
                    self.log(msg);
                }
                Err(e) if e.contains("Stopped by user") => {
                    self.restore_progress.clear();
                    self.status_line = "Restore stopped by user.".to_string();
                    self.log("Restore stopped. Temporary extracted files were removed.");
                }
                Err(e) => {
                    self.status_line = format!("Restore failed: {}", e);
                    self.log(format!("Restore failed: {}", e));
                }
            }
        }
    }

    fn start_backup(&mut self) {
        if self.backup_running {
            return;
        }
        let Some(adb) = self.adb.clone() else {
            self.log("Cannot backup: ADB not available.");
            return;
        };
        let Some(device) = self.selected_device() else {
            self.log("Cannot backup: no device selected.");
            return;
        };
        if device.state != "device" {
            self.log(format!(
                "Cannot backup: device state is '{}', expected 'device'. Authorize USB debugging on the phone.",
                device.state
            ));
            return;
        }

        let categories: Vec<Category> = Category::all()
            .into_iter()
            .filter(|c| *self.backup_categories.get(c.key()).unwrap_or(&false))
            .collect();
        if categories.is_empty() {
            self.log("Select at least one backup category.");
            return;
        }

        let out_dir = PathBuf::from(self.backup_output_dir.trim());
        if out_dir.as_os_str().is_empty() {
            self.log("Output directory is empty.");
            return;
        }

        let opts = BackupOptions {
            output_dir: out_dir,
            categories,
        };

        let (tx, rx): (Sender<BackupEvent>, Receiver<BackupEvent>) = crossbeam_channel::unbounded();
        let control = Arc::new(JobControl::new());
        self.backup_rx = Some(rx);
        self.backup_control = Some(control.clone());
        self.backup_running = true;
        self.backup_progress.clear();
        self.status_line = "Backup running...".to_string();
        self.log("Backup started.");

        thread::spawn(move || {
            backup::run_backup(&adb, &device, opts, control, tx);
        });
    }

    fn start_restore(&mut self) {
        if self.restore_running {
            return;
        }
        let Some(adb) = self.adb.clone() else {
            self.log("Cannot restore: ADB not available.");
            return;
        };
        let Some(device) = self.selected_device() else {
            self.log("Cannot restore: no device selected.");
            return;
        };
        if device.state != "device" {
            self.log(format!(
                "Cannot restore: device state is '{}'.",
                device.state
            ));
            return;
        }
        let zip = PathBuf::from(self.restore_zip_path.trim());
        if !zip.is_file() {
            self.log("Select a valid backup ZIP file first.");
            return;
        }
        let categories: Vec<String> = self
            .restore_categories
            .iter()
            .filter(|(_, v)| **v)
            .map(|(k, _)| k.clone())
            .collect();
        if categories.is_empty() {
            self.log("Select at least one category to restore.");
            return;
        }

        let opts = RestoreOptions {
            zip_path: zip,
            categories,
        };
        let (tx, rx): (Sender<RestoreEvent>, Receiver<RestoreEvent>) = crossbeam_channel::unbounded();
        let control = Arc::new(JobControl::new());
        self.restore_rx = Some(rx);
        self.restore_control = Some(control.clone());
        self.restore_running = true;
        self.restore_progress.clear();
        self.status_line = "Restore running...".to_string();
        self.log("Restore started.");

        thread::spawn(move || {
            restore::run_restore(&adb, &device, opts, control, tx);
        });
    }

    fn load_manifest(&mut self) {
        let path = PathBuf::from(self.restore_zip_path.trim());
        if !path.is_file() {
            self.log("Backup file not found.");
            return;
        }
        match restore::read_manifest_from_zip(&path) {
            Ok(m) => {
                self.log(format!(
                    "Loaded manifest: {} categories, {} items",
                    m.categories.len(),
                    m.items.len()
                ));
                self.restore_categories.clear();
                for key in &m.categories {
                    self.restore_categories.insert(key.clone(), true);
                }
                // Also add categories that appear in items but not in categories list
                for item in &m.items {
                    self.restore_categories
                        .entry(item.category.clone())
                        .or_insert(true);
                }
                self.restore_manifest = Some(m);
            }
            Err(e) => {
                self.log(format!("Failed to read manifest: {}", e));
                self.restore_manifest = None;
            }
        }
    }

    fn do_pair(&mut self) {
        if self.wireless_busy {
            return;
        }
        let Some(adb) = self.adb.clone() else {
            self.log("ADB not available.");
            return;
        };
        let addr = self.pair_addr.trim().to_string();
        let code = self.pair_code.trim().to_string();
        if addr.is_empty() || code.is_empty() {
            self.log("Pairing requires IP:port and pairing code.");
            return;
        }
        let (tx, rx): (Sender<String>, Receiver<String>) = crossbeam_channel::unbounded();
        self.pair_rx = Some(rx);
        self.wireless_busy = true;
        self.status_line = format!("Pairing with {}...", addr);
        self.log(format!("Pairing with {}...", addr));
        thread::spawn(move || {
            let msg = match adb.pair(&addr, &code) {
                Ok(out) => format!("Pair result: {}", out),
                Err(e) => format!("Pair failed: {}", e),
            };
            let _ = tx.send(msg);
        });
    }

    fn poll_wireless(&mut self) {
        let mut msg = None;
        if let Some(rx) = &self.pair_rx {
            if let Ok(m) = rx.try_recv() {
                msg = Some(m);
            }
        }
        if let Some(m) = msg {
            self.pair_rx = None;
            self.wireless_busy = false;
            self.status_line = m.clone();
            self.log(m);
            self.refresh_devices();
        }
    }

    fn start_qr_pair(&mut self, ctx: &egui::Context) {
        if self.qr_pair.is_some() {
            return;
        }
        let Some(adb) = self.adb.clone() else {
            self.log("Cannot create pairing QR: ADB not available.");
            return;
        };

        let mut rng = rand::thread_rng();
        let suffix: String = (&mut rng)
            .sample_iter(&rand::distributions::Alphanumeric)
            .take(10)
            .map(char::from)
            .collect();
        let password: String = (&mut rng)
            .sample_iter(&rand::distributions::Alphanumeric)
            .take(10)
            .map(char::from)
            .collect();
        let service = format!("studio-{}", suffix);
        let payload = format!("WIFI:T:ADB;S:{};P:{};;", service, password);

        let texture = match build_qr_texture(ctx, &payload, 440, false) {
            Ok(t) => t,
            Err(e) => {
                self.log(format!("Failed to generate QR code: {}", e));
                return;
            }
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        let adb_worker = adb.clone();
        let service_worker = service.clone();
        let password_worker = password.clone();
        let cancel_worker = cancel.clone();
        let ctx_worker = ctx.clone();
        thread::spawn(move || {
            run_qr_pair_flow(
                adb_worker,
                service_worker,
                password_worker,
                cancel_worker,
                ctx_worker,
                tx,
            );
        });

        self.qr_pair = Some(QrPairSession {
            texture,
            rx,
            cancel,
            status: "Waiting for the phone to scan this QR code...".to_string(),
            payload,
            invert: false,
        });
        self.status_line = "Wireless QR pairing: waiting for phone...".to_string();
        self.log(
            "QR pairing started. On the phone: Settings > Developer options > Wireless debugging > Pair device with QR code (do NOT use the normal camera app).",
        );
    }

    fn poll_qr_pair(&mut self) {
        let mut events = Vec::new();
        if let Some(session) = &self.qr_pair {
            while let Ok(ev) = session.rx.try_recv() {
                events.push(ev);
            }
        }
        let mut done = None;
        for ev in events {
            match ev {
                QrPairEvent::Log(msg) => {
                    self.log(msg.clone());
                    if let Some(session) = &mut self.qr_pair {
                        session.status = msg;
                    }
                }
                QrPairEvent::Done(res) => {
                    done = Some(res);
                }
            }
        }
        if let Some(res) = done {
            self.qr_pair = None;
            match res {
                Ok(msg) => {
                    self.status_line = msg.clone();
                    self.log(msg);
                    self.refresh_devices_manual();
                }
                Err(e) => {
                    self.status_line = format!("Wireless QR pairing failed: {}", e);
                    self.log(format!("Wireless QR pairing failed: {}", e));
                    self.refresh_devices();
                }
            }
        }
    }

    fn cancel_qr_pair(&mut self) {
        if let Some(session) = &self.qr_pair {
            session.cancel.store(true, Ordering::SeqCst);
        }
        self.qr_pair = None;
        self.status_line = "Wireless QR pairing cancelled.".to_string();
        self.log("Wireless QR pairing cancelled.");
    }

    /// Shows the pairing QR in a floating window so it is always fully visible
    /// (the Wireless tab itself is inside a scroll area and can clip large images).
    fn ui_qr_window(&mut self, ctx: &egui::Context) {
        let Some(session) = self.qr_pair.as_ref() else {
            return;
        };
        let texture = session.texture.clone();
        let payload = session.payload.clone();
        let status = session.status.clone();
        let invert = session.invert;

        let screen = ctx.screen_rect();
        let side = (screen.width().min(screen.height()) * 0.62).clamp(220.0, 460.0);

        let mut do_cancel = false;
        let mut do_invert = false;
        let mut do_save = false;

        egui::Window::new("Pair over Wi-Fi")
            .id(egui::Id::new("qr_pair_window"))
            .collapsible(false)
            .resizable(false)
            .default_width(side + 40.0)
            .max_width(side + 40.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add(
                        egui::Image::new(&texture).fit_to_exact_size(egui::vec2(side, side)),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(egui::RichText::new(&status).strong()).wrap(),
                    );
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "On the phone: Settings > Developer options > Wireless debugging > Pair device with QR code.\n\
                                 Use that scanner, NOT the normal camera app.\n\
                                 If the phone says \"incorrect Wi-Fi password\", you scanned with the camera app.\n\
                                 If the phone is stuck on \"Connecting...\", the PC cannot reach it: use the same Wi-Fi (not guest), turn off VPN, allow adb in the firewall.\n\
                                 Still stuck? Click Cancel and use \"Pair with a code (manual)\" below.",
                            )
                            .small(),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save QR image...").clicked() {
                            do_save = true;
                        }
                        if ui
                            .button(if invert {
                                "Use normal colors"
                            } else {
                                "Invert colors"
                            })
                            .clicked()
                        {
                            do_invert = true;
                        }
                        if ui.button("Cancel").clicked() {
                            do_cancel = true;
                        }
                    });
                });
            });

        if do_invert {
            let new_invert = !invert;
            match build_qr_texture(ctx, &payload, 440, new_invert) {
                Ok(tex) => {
                    if let Some(session) = &mut self.qr_pair {
                        session.texture = tex;
                        session.invert = new_invert;
                    }
                }
                Err(e) => self.log(format!("Failed to rebuild QR: {}", e)),
            }
        }

        if do_save {
            if let Some(path) = rfd::FileDialog::new()
                .set_file_name("adb-pair-qr.png")
                .add_filter("PNG image", &["png"])
                .save_file()
            {
                match save_qr_png(&payload, &path, invert) {
                    Ok(()) => {
                        self.status_line = format!("QR saved to {}", path.display());
                        self.log(format!("QR image saved to {}", path.display()));
                    }
                    Err(e) => self.log(format!("Failed to save QR image: {}", e)),
                }
            }
        }

        if do_cancel {
            self.cancel_qr_pair();
        }
    }

    fn toggle_pause_backup(&mut self) {
        if let Some(control) = &self.backup_control {
            if control.is_paused() {
                control.resume();
                self.status_line = "Backup resumed.".to_string();
                self.log("Backup resumed.");
            } else {
                control.pause();
                self.status_line = "Backup paused (finishing the current step)...".to_string();
                self.log("Backup pause requested.");
            }
        }
    }

    fn stop_backup(&mut self) {
        if let Some(control) = &self.backup_control {
            control.request_stop();
            self.backup_progress.clear();
            self.status_line = "Stopping backup...".to_string();
            self.log("Backup stop requested. Cancelling the current transfer...");
        }
    }

    fn toggle_pause_restore(&mut self) {
        if let Some(control) = &self.restore_control {
            if control.is_paused() {
                control.resume();
                self.status_line = "Restore resumed.".to_string();
                self.log("Restore resumed.");
            } else {
                control.pause();
                self.status_line = "Restore paused (finishing the current step)...".to_string();
                self.log("Restore pause requested.");
            }
        }
    }

    fn stop_restore(&mut self) {
        if let Some(control) = &self.restore_control {
            control.request_stop();
            self.restore_progress.clear();
            self.status_line = "Stopping restore...".to_string();
            self.log("Restore stop requested. Cancelling the current transfer...");
        }
    }

    fn do_connect(&mut self) {
        let Some(adb) = self.adb.clone() else {
            self.log("ADB not available.");
            return;
        };
        let addr = self.connect_addr.trim().to_string();
        if addr.is_empty() {
            self.log("Enter IP:port to connect.");
            return;
        }
        self.wireless_busy = true;
        match adb.connect(&addr) {
            Ok(out) => self.log(format!("Connect: {}", out.trim())),
            Err(e) => self.log(format!("Connect failed: {}", e)),
        }
        self.wireless_busy = false;
        self.refresh_devices();
    }

    fn do_disconnect(&mut self) {
        let Some(adb) = self.adb.clone() else {
            self.log("ADB not available.");
            return;
        };
        let addr = self.connect_addr.trim().to_string();
        let target = if addr.is_empty() { None } else { Some(addr.as_str()) };
        match adb.disconnect(target) {
            Ok(out) => self.log(format!("Disconnect: {}", out.trim())),
            Err(e) => self.log(format!("Disconnect failed: {}", e)),
        }
        self.refresh_devices();
    }

    fn ui_top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("Universal Phone Switch");
            ui.separator();
            if ui
                .selectable_label(self.tab == Tab::Backup, "Backup")
                .clicked()
            {
                self.tab = Tab::Backup;
            }
            if ui
                .selectable_label(self.tab == Tab::Restore, "Restore")
                .clicked()
            {
                self.tab = Tab::Restore;
            }
            if ui
                .selectable_label(self.tab == Tab::Wireless, "Wireless Connect")
                .clicked()
            {
                self.tab = Tab::Wireless;
            }
            ui.separator();
            if ui.button("Refresh devices").clicked() {
                self.refresh_devices_manual();
            }
            ui.separator();
            let mode_label = if self.dark_mode { "Light mode" } else { "Dark mode" };
            if ui.button(mode_label).clicked() {
                self.dark_mode = !self.dark_mode;
                if self.dark_mode {
                    ui.ctx().set_visuals(egui::Visuals::dark());
                } else {
                    ui.ctx().set_visuals(egui::Visuals::light());
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(&self.adb_status);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Status: {}", self.status_line));
        });
    }

    fn ui_device_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(egui::RichText::new("Connected device").strong());
            if self.devices.is_empty() {
                ui.colored_label(egui::Color32::from_rgb(220, 120, 120), "No devices detected. Connect via USB (enable USB Debugging) or use Wireless Connect tab.");
            } else {
                egui::ComboBox::from_id_salt("device_select")
                    .selected_text(
                        self.selected_device()
                            .map(|d| format!("{} {} ({}) [{}]", d.brand, d.model, d.serial, d.state))
                            .unwrap_or_else(|| "Select device".to_string()),
                    )
                    .show_ui(ui, |ui| {
                        for d in &self.devices {
                            let label = format!("{} {} ({}) [{}]", d.brand, d.model, d.serial, d.state);
                            ui.selectable_value(&mut self.selected_serial, Some(d.serial.clone()), label);
                        }
                    });

                if let Some(d) = self.selected_device() {
                    egui::Grid::new("device_info_grid")
                        .num_columns(2)
                        .spacing([20.0, 4.0])
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label("Brand"); ui.label(&d.brand); ui.end_row();
                            ui.label("Model"); ui.label(&d.model); ui.end_row();
                            ui.label("Serial"); ui.label(&d.serial); ui.end_row();
                            ui.label("Android"); ui.label(format!("{} (SDK {})", d.android_version, d.sdk)); ui.end_row();
                            ui.label("Transport"); ui.label(&d.transport); ui.end_row();
                            ui.label("Storage (total)"); ui.label(&d.storage_total); ui.end_row();
                            ui.label("Storage (free)"); ui.label(&d.storage_free); ui.end_row();
                            ui.label("State"); ui.label(&d.state); ui.end_row();
                        });
                }
            }
        });
    }

    fn ui_backup_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Backup");
        ui.add_space(6.0);
        self.ui_device_panel(ui);
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.label(egui::RichText::new("Categories").strong());
            ui.horizontal_wrapped(|ui| {
                if ui.button("Select all").clicked() {
                    for v in self.backup_categories.values_mut() { *v = true; }
                }
                if ui.button("Select none").clicked() {
                    for v in self.backup_categories.values_mut() { *v = false; }
                }
                if ui.button("Recommended").clicked() {
                    for c in Category::all() {
                        let on = matches!(c, Category::Photos | Category::Documents | Category::Downloads | Category::WhatsApp | Category::WhatsAppBusiness | Category::Contacts);
                        self.backup_categories.insert(c.key().to_string(), on);
                    }
                }
            });
            ui.add_space(4.0);
            egui::Grid::new("backup_cats")
                .num_columns(2)
                .spacing([20.0, 4.0])
                .show(ui, |ui| {
                    for c in Category::all() {
                        let key = c.key().to_string();
                        let val = self.backup_categories.entry(key.clone()).or_insert(false);
                        ui.checkbox(val, c.label());
                        ui.label(category_hint(&c));
                        ui.end_row();
                    }
                });
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.label(egui::RichText::new("Output").strong());
            ui.horizontal(|ui| {
                ui.label("Folder:");
                ui.add(egui::TextEdit::singleline(&mut self.backup_output_dir).desired_width(520.0));
                if ui.button("Browse...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.backup_output_dir = p.to_string_lossy().to_string();
                    }
                }
                if ui.button("Open").clicked() {
                    let p = PathBuf::from(self.backup_output_dir.trim());
                    if p.is_dir() {
                        let _ = open_folder(&p);
                    }
                }
            });
            ui.label("Backup will be saved as a ZIP archive with a manifest.json and SHA-256 checksum.");
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can_start = !self.backup_running && self.selected_device().map(|d| d.state == "device").unwrap_or(false);
            if ui.add_enabled(can_start, egui::Button::new("Start Backup").min_size(egui::vec2(140.0, 32.0))).clicked() {
                self.start_backup();
            }
            if self.backup_running {
                let paused = self
                    .backup_control
                    .as_ref()
                    .map(|c| c.is_paused())
                    .unwrap_or(false);
                if ui.button(if paused { "Resume" } else { "Pause" }).clicked() {
                    self.toggle_pause_backup();
                }
                if ui.button("Stop").clicked() {
                    self.stop_backup();
                }
                ui.spinner();
                if paused {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 180, 80),
                        "Paused (finishing current step)...",
                    );
                } else {
                    ui.label("Backup in progress...");
                }
            }
        });

        if !self.backup_progress.is_empty() {
            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(egui::RichText::new("Progress").strong());
                for (k, (cur, total, msg)) in &self.backup_progress {
                    ui.horizontal(|ui| {
                        ui.label(format!("{:>10}", k));
                        if *total > 0 {
                            let frac = (*cur as f32 / *total as f32).clamp(0.0, 1.0);
                            let bar = egui::ProgressBar::new(frac).text(Self::progress_text(*cur, *total));
                            ui.add(bar);
                        } else {
                            ui.spinner();
                        }
                    });
                    ui.label(egui::RichText::new(msg).small().color(egui::Color32::GRAY));
                }
            });
        }
    }

    fn ui_restore_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Restore");
        ui.add_space(6.0);
        self.ui_device_panel(ui);
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.label(egui::RichText::new("Backup file").strong());
            ui.horizontal(|ui| {
                ui.label("ZIP:");
                ui.add(egui::TextEdit::singleline(&mut self.restore_zip_path).desired_width(520.0));
                if ui.button("Browse...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Backup ZIP", &["zip"]).pick_file() {
                        self.restore_zip_path = p.to_string_lossy().to_string();
                        self.load_manifest();
                    }
                }
                if ui.button("Load manifest").clicked() {
                    self.load_manifest();
                }
            });
        });

        if let Some(m) = &self.restore_manifest {
            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(egui::RichText::new("Backup info").strong());
                ui.label(format!("Device: {} {} ({})", m.device.brand, m.device.model, m.device.serial));
                ui.label(format!("Android: {} (SDK {})", m.device.android_version, m.device.sdk));
                ui.label(format!("Created: {}", m.created_at.format("%Y-%m-%d %H:%M:%S UTC")));
                ui.label(format!("Items: {}", m.items.len()));
                let total_size: u64 = m.items.iter().map(|i| i.size_bytes).sum();
                ui.label(format!("Total size (uncompressed): {}", backup::format_bytes(total_size)));
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(egui::RichText::new("Restore categories").strong());
                ui.horizontal(|ui| {
                    if ui.button("Select all").clicked() {
                        for v in self.restore_categories.values_mut() { *v = true; }
                    }
                    if ui.button("Select none").clicked() {
                        for v in self.restore_categories.values_mut() { *v = false; }
                    }
                });
                let keys: Vec<String> = self.restore_categories.keys().cloned().collect();
                for k in keys {
                    let val = self.restore_categories.entry(k.clone()).or_insert(false);
                    let label = category_label_for_key(&k);
                    let count = m.items.iter().filter(|i| i.category == k).count();
                    ui.checkbox(val, format!("{} ({} items)", label, count));
                }

                if *self.restore_categories.get("sms").unwrap_or(&false) || *self.restore_categories.get("call_logs").unwrap_or(&false) {
                    ui.add_space(4.0);
                    ui.colored_label(egui::Color32::from_rgb(230, 180, 80), "Note: SMS and Call Logs cannot be restored automatically via ADB on modern Android. The JSON files are preserved in the backup for reference/manual import.");
                }
                if *self.restore_categories.get("contacts").unwrap_or(&false) {
                    ui.colored_label(egui::Color32::from_rgb(140, 200, 140), "Contacts will be restored by generating a .vcf file, pushing it to the device, and opening the import dialog.");
                }
                if *self.restore_categories.get("whatsapp").unwrap_or(&false)
                    || *self.restore_categories.get("whatsapp_business").unwrap_or(&false)
                {
                    ui.colored_label(egui::Color32::from_rgb(140, 200, 140), "WhatsApp media and encrypted local chat backups will be pushed back. To recover chats, open WhatsApp and use its own Restore flow; this app cannot decrypt the .crypt files.");
                }
            });
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can_start = !self.restore_running
                && self.selected_device().map(|d| d.state == "device").unwrap_or(false)
                && !self.restore_zip_path.trim().is_empty();
            if ui.add_enabled(can_start, egui::Button::new("Start Restore").min_size(egui::vec2(140.0, 32.0))).clicked() {
                self.start_restore();
            }
            if self.restore_running {
                let paused = self
                    .restore_control
                    .as_ref()
                    .map(|c| c.is_paused())
                    .unwrap_or(false);
                if ui.button(if paused { "Resume" } else { "Pause" }).clicked() {
                    self.toggle_pause_restore();
                }
                if ui.button("Stop").clicked() {
                    self.stop_restore();
                }
                ui.spinner();
                if paused {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 180, 80),
                        "Paused (finishing current step)...",
                    );
                } else {
                    ui.label("Restore in progress...");
                }
            }
        });

        if !self.restore_progress.is_empty() {
            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(egui::RichText::new("Progress").strong());
                for (k, (cur, total, msg)) in &self.restore_progress {
                    ui.horizontal(|ui| {
                        ui.label(format!("{:>10}", k));
                        if *total > 0 {
                            let frac = (*cur as f32 / *total as f32).clamp(0.0, 1.0);
                            let bar = egui::ProgressBar::new(frac).text(Self::progress_text(*cur, *total));
                            ui.add(bar);
                        } else {
                            ui.spinner();
                        }
                    });
                    ui.label(egui::RichText::new(msg).small().color(egui::Color32::GRAY));
                }
            });
        }
    }

/// Human-friendly progress text. Large totals are byte counts (pulls), small
/// totals are item counts (apps, contacts, archive steps).
fn progress_text(current: u64, total: u64) -> String {
    if total >= 1_000_000 {
        format!(
            "{} / {}",
            crate::backup::format_bytes(current),
            crate::backup::format_bytes(total)
        )
    } else {
        format!("{}/{}", current, total)
    }
}

    fn ui_wireless_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Wireless ADB Connect");
        ui.add_space(6.0);
        ui.label("Use this to pair and connect to an Android device over Wi-Fi (Android 11+ Wireless Debugging, or legacy tcpip mode).");
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.label(
                egui::RichText::new("Pair with QR code (recommended, no typing)").strong(),
            );
            ui.label("1. On the phone: Settings > Developer options > Wireless debugging.");
            ui.label("2. Tap \"Pair device with QR code\" and scan the QR shown in the popup window (do NOT use the normal camera app).");
            ui.add_space(6.0);

            let mut start = false;
            let mut cancel = false;
            if let Some(session) = &self.qr_pair {
                ui.label(egui::RichText::new(&session.status).strong());
                ui.label(
                    egui::RichText::new("The QR is shown in a separate window, which stays on top and is easier to scan. It is single-use and stops waiting after 2 minutes.")
                        .small()
                        .color(egui::Color32::GRAY),
                );
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            } else if ui.add_enabled(!self.wireless_busy, egui::Button::new("Show pairing QR")).clicked() {
                start = true;
            }

            if start {
                self.start_qr_pair(ui.ctx());
            }
            if cancel {
                self.cancel_qr_pair();
            }
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.label(egui::RichText::new("Pair with a code (manual)").strong());
            ui.label("On your phone: Developer options > Wireless debugging > Pair device with pairing code.");
            egui::Grid::new("pair_grid").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                ui.label("Pair IP:port");
                ui.add(egui::TextEdit::singleline(&mut self.pair_addr).hint_text("192.168.1.10:37123").desired_width(260.0));
                ui.end_row();
                ui.label("Pairing code");
                ui.add(egui::TextEdit::singleline(&mut self.pair_code).hint_text("123456").desired_width(120.0));
                ui.end_row();
            });
            if ui.add_enabled(!self.wireless_busy, egui::Button::new("Pair")).clicked() {
                self.do_pair();
            }
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.label(egui::RichText::new("Connect").strong());
            ui.label("Use the IP address and port shown on the Wireless debugging screen (or port 5555 for tcpip mode).");
            ui.horizontal(|ui| {
                ui.label("Device IP:port");
                ui.add(egui::TextEdit::singleline(&mut self.connect_addr).hint_text("192.168.1.10:5555").desired_width(260.0));
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.wireless_busy, egui::Button::new("Connect")).clicked() {
                    self.do_connect();
                }
                if ui.button("Disconnect").clicked() {
                    self.do_disconnect();
                }
                if ui.button("Disconnect all").clicked() {
                    if let Some(adb) = &self.adb {
                        match adb.disconnect(None) {
                            Ok(out) => self.log(format!("Disconnect all: {}", out.trim())),
                            Err(e) => self.log(format!("Disconnect all failed: {}", e)),
                        }
                        self.refresh_devices();
                    }
                }
            });
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.label(egui::RichText::new("Tips").strong());
            ui.label("• USB debugging must be enabled on the phone (Developer options).");
            ui.label("• For Wireless Debugging (Android 11+), use the QR code above for the easiest pairing.");
            ui.label("• The pairing port and the connection port are different; the app discovers both automatically.");
            ui.label("• For older devices, run `adb tcpip 5555` over USB once, then connect to <phone-ip>:5555.");
            ui.label("• If a device shows as 'unauthorized', check the phone screen for the RSA prompt.");
        });
    }

    fn ui_log_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Activity log").strong());
                if ui.button("Clear").clicked() {
                    self.logs.clear();
                }
                if ui.button("Copy all").clicked() {
                    let text = self.logs.join("\n");
                    ui.ctx().copy_text(text);
                    self.status_line = "Logs copied to clipboard.".to_string();
                }
            });
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false; 2])
                .max_height(220.0)
                .show(ui, |ui| {
                    for line in &self.logs {
                        ui.label(egui::RichText::new(line).monospace().size(12.0));
                    }
                });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Poll background workers
        self.poll_backup();
        self.poll_restore();
        self.poll_wireless();
        self.poll_qr_pair();

        // No auto-refresh: device scan runs only on explicit user actions (button clicks)
        // to avoid log spam when ADB/device is not ready.

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            self.ui_top_bar(ui);
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("bottom_log").resizable(true).min_height(120.0).default_height(200.0).show(ctx, |ui| {
            ui.add_space(4.0);
            self.ui_log_panel(ui);
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                ui.add_space(6.0);
                match self.tab {
                    Tab::Backup => self.ui_backup_tab(ui),
                    Tab::Restore => self.ui_restore_tab(ui),
                    Tab::Wireless => self.ui_wireless_tab(ui),
                }
                ui.add_space(12.0);
            });
        });

        // Floating QR window (always fully visible, independent of the scroll area).
        self.ui_qr_window(ctx);

        // Repaint while running to show progress
        if self.backup_running
            || self.restore_running
            || self.wireless_busy
            || self.qr_pair.is_some()
            || self
                .backup_control
                .as_ref()
                .map(|c| c.is_paused())
                .unwrap_or(false)
            || self
                .restore_control
                .as_ref()
                .map(|c| c.is_paused())
                .unwrap_or(false)
        {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }
}

fn build_qr_texture(
    ctx: &egui::Context,
    payload: &str,
    target_px: usize,
    invert: bool,
) -> Result<egui::TextureHandle, String> {
    let code = qrcodegen::QrCode::encode_text(payload, qrcodegen::QrCodeEcc::Medium)
        .map_err(|e| e.to_string())?;
    let modules = code.size() as usize;
    let border = 4usize;
    let total = modules + border * 2;
    // Keep the module size an exact integer so the QR stays crisp at any DPI.
    let scale = (target_px / total).max(1);
    let dim = total * scale;
    let (fg, bg) = if invert {
        (egui::Color32::WHITE, egui::Color32::BLACK)
    } else {
        (egui::Color32::BLACK, egui::Color32::WHITE)
    };
    let mut image = egui::ColorImage::new([dim, dim], bg);
    for y in 0..modules {
        for x in 0..modules {
            if code.get_module(x as i32, y as i32) {
                let px = (x + border) * scale;
                let py = (y + border) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        image.pixels[(py + dy) * dim + px + dx] = fg;
                    }
                }
            }
        }
    }
    Ok(ctx.load_texture(
        "wireless_pair_qr",
        image,
        egui::TextureOptions::NEAREST,
    ))
}

/// Writes a large, high-contrast PNG of the pairing QR so the user can open it
/// in any image viewer / zoom it if the in-app QR is hard to scan.
fn save_qr_png(payload: &str, path: &std::path::Path, invert: bool) -> Result<(), String> {
    let code = qrcodegen::QrCode::encode_text(payload, qrcodegen::QrCodeEcc::Medium)
        .map_err(|e| e.to_string())?;
    let modules = code.size() as usize;
    let border = 4usize;
    let scale = 16usize;
    let dim = (modules + border * 2) * scale;
    let (fg, bg) = if invert {
        (image::Rgba([255u8, 255, 255, 255]), image::Rgba([0u8, 0, 0, 255]))
    } else {
        (image::Rgba([0u8, 0, 0, 255]), image::Rgba([255u8, 255, 255, 255]))
    };
    let mut img = image::RgbaImage::from_pixel(dim as u32, dim as u32, bg);
    for y in 0..modules {
        for x in 0..modules {
            if code.get_module(x as i32, y as i32) {
                let px = (x + border) * scale;
                let py = (y + border) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel((px + dx) as u32, (py + dy) as u32, fg);
                    }
                }
            }
        }
    }
    img.save(path).map_err(|e| e.to_string())
}

/// Returns true for an IPv4 `host:port` endpoint (not IPv6 / bracketed).
fn is_ipv4_endpoint(addr: &str) -> bool {
    let host = addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(addr);
    !host.is_empty() && !host.contains(':') && !host.starts_with('[')
}

/// Implements Android's QR pairing flow:
/// 1. The phone scans the QR and advertises `_adb-tls-pairing._tcp` via mDNS.
/// 2. We find that service, run `adb pair`.
/// 3. We wait for `_adb-tls-connect._tcp` and run `adb connect`.
fn run_qr_pair_flow(
    adb: Adb,
    service: String,
    password: String,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
    tx: Sender<QrPairEvent>,
) {
    let send_log = |msg: String| {
        let _ = tx.send(QrPairEvent::Log(msg));
        ctx.request_repaint();
    };
    let send_done = |res: Result<String, String>| {
        let _ = tx.send(QrPairEvent::Done(res));
        ctx.request_repaint();
    };
    let cancelled = || cancel.load(Ordering::SeqCst);

    match adb.ensure_mdns() {
        Ok(out) => {
            let t = out.trim();
            if !t.is_empty() {
                send_log(format!("mDNS ready: {}", t));
            }
        }
        Err(e) => send_log(format!(
            "mDNS warning: {}. This adb build may not support wireless discovery; install the official Android SDK Platform-Tools, or use 'Pair with a code (manual)'.",
            e
        )),
    }
    send_log("Waiting for the phone to scan the QR code...".to_string());

    let started = Instant::now();
    let deadline = started + Duration::from_secs(120);
    let mut pair_addrs: Vec<String> = Vec::new();
    let mut last_mdns_error = String::new();
    let mut hinted = false;
    while Instant::now() < deadline && !cancelled() {
        match adb.mdns_services() {
            Ok(services) => {
                let pairing: Vec<&crate::adb::MdnsService> = services
                    .iter()
                    .filter(|s| s.service_type.contains("_adb-tls-pairing"))
                    .collect();
                // Prefer the exact service name from our QR. A few devices do not
                // echo the name back, so accept a single active pairing service.
                let mut matches: Vec<String> = pairing
                    .iter()
                    .filter(|s| s.name.contains(&service))
                    .map(|s| s.address.clone())
                    .collect();
                if matches.is_empty() && pairing.len() == 1 {
                    matches.push(pairing[0].address.clone());
                }
                if !matches.is_empty() {
                    // Prefer IPv4: an IPv6 link-local address often cannot be
                    // reached by `adb pair`, leaving the phone spinning.
                    matches.sort_by_key(|a| if is_ipv4_endpoint(a) { 0 } else { 1 });
                    matches.dedup();
                    pair_addrs = matches;
                    break;
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg != last_mdns_error {
                    last_mdns_error = msg.clone();
                    send_log(format!("mDNS lookup error: {}", msg));
                }
            }
        }
        if !hinted && started.elapsed() > Duration::from_secs(20) {
            hinted = true;
            send_log(
                "Still waiting. If the phone already scanned the QR, this network is probably blocking mDNS (guest/corporate Wi-Fi often does). Use 'Pair with a code (manual)' instead."
                    .to_string(),
            );
        }
        thread::sleep(Duration::from_millis(700));
    }

    if cancelled() {
        send_done(Err("Cancelled by user.".to_string()));
        return;
    }
    if pair_addrs.is_empty() {
        send_done(Err(
            "Timed out waiting for the phone to scan the QR. Make sure the phone and PC are on the same Wi-Fi network and that mDNS is not blocked. If mDNS is blocked, use 'Pair with a code (manual)'."
                .to_string(),
        ));
        return;
    }

    let mut paired_addr: Option<String> = None;
    let mut last_pair_error = String::new();
    for addr in &pair_addrs {
        if cancelled() {
            send_done(Err("Cancelled by user.".to_string()));
            return;
        }
        send_log(format!("Phone found at {}. Pairing...", addr));
        match adb.pair(addr, &password) {
            Ok(out) => {
                send_log(format!("Pair result: {}", out));
                paired_addr = Some(addr.clone());
                break;
            }
            Err(e) => {
                last_pair_error = e.to_string();
                send_log(format!(
                    "Pairing at {} failed: {}. Trying another address...",
                    addr, e
                ));
            }
        }
    }

    let Some(addr) = paired_addr else {
        send_done(Err(format!(
            "Pairing failed: {}. Make sure the PC and phone are on the same Wi-Fi (not guest/isolated), turn off any VPN, and allow adb through the firewall. If it still fails, use 'Pair with a code (manual)'.",
            last_pair_error
        )));
        return;
    };

    let phone_ip = addr
        .rsplit_once(':')
        .map(|(ip, _)| ip.to_string())
        .unwrap_or_else(|| addr.clone());
    send_log("Paired. Looking for the wireless debugging connection port...".to_string());

    let connect_deadline = Instant::now() + Duration::from_secs(40);
    let mut attempted: Vec<String> = Vec::new();
    let mut connected_addr: Option<String> = None;
    let mut auto_connected = false;
    let mut last_connect_error = String::new();

    while Instant::now() < connect_deadline && !cancelled() {
        // adb may auto-connect to `_adb-tls-connect._tcp` right after pairing.
        if adb_has_device_at(&adb, &phone_ip) {
            auto_connected = true;
            break;
        }

        if let Ok(services) = adb.mdns_services() {
            let mut addrs: Vec<String> = services
                .iter()
                .filter(|s| s.service_type.contains("_adb-tls-connect"))
                .filter(|s| {
                    s.address
                        .rsplit_once(':')
                        .map(|(ip, _)| ip == phone_ip)
                        .unwrap_or(false)
                })
                .map(|s| s.address.clone())
                .collect();
            // Some devices advertise the connect service under a hostname, or
            // the pairing endpoint used a different address family. Fall back
            // to the single connect service when only one exists.
            if addrs.is_empty() {
                let all: Vec<&crate::adb::MdnsService> = services
                    .iter()
                    .filter(|s| s.service_type.contains("_adb-tls-connect"))
                    .collect();
                if all.len() == 1 {
                    addrs.push(all[0].address.clone());
                }
            }
            // Prefer IPv4; try every advertised endpoint once.
            addrs.sort_by_key(|a| if is_ipv4_endpoint(a) { 0 } else { 1 });
            addrs.dedup();

            for addr in addrs {
                if cancelled() {
                    break;
                }
                if attempted.contains(&addr) {
                    continue;
                }
                attempted.push(addr.clone());
                send_log(format!("Connecting to {}...", addr));
                match adb.connect(&addr) {
                    Ok(out) => {
                        send_log(format!("Connect: {}", out.trim()));
                        connected_addr = Some(addr);
                        break;
                    }
                    Err(e) => {
                        last_connect_error = e.to_string();
                        send_log(format!("Connect to {} failed: {}", addr, e));
                    }
                }
            }
        }

        if connected_addr.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(900));
    }

    if cancelled() {
        send_done(Err("Cancelled by user.".to_string()));
        return;
    }

    if let Some(addr) = connected_addr {
        send_done(Ok(format!(
            "Wireless pairing complete ({}). Device should now be connected.",
            addr
        )));
    } else if auto_connected {
        send_done(Ok(
            "Wireless pairing complete. Device is connected.".to_string()
        ));
    } else if !attempted.is_empty() {
        send_done(Ok(format!(
            "Paired, but connecting failed ({}). Make sure the phone is still on the same Wi-Fi, then click 'Refresh devices'.",
            last_connect_error
        )));
    } else {
        send_done(Ok(
            "Pairing succeeded. The connection port was not advertised yet; adb may auto-connect. Click 'Refresh devices' in a moment."
                .to_string(),
        ));
    }
}

/// True when `adb devices` lists a wireless device whose serial starts with
/// `phone_ip:` and is in the `device` state.
fn adb_has_device_at(adb: &Adb, phone_ip: &str) -> bool {
    let prefix = format!("{}:", phone_ip);
    adb.run(["devices"])
        .map(|out| {
            out.lines().any(|line| {
                let mut parts = line.split_whitespace();
                let serial = parts.next().unwrap_or("");
                let state = parts.next().unwrap_or("");
                serial.starts_with(&prefix) && state == "device"
            })
        })
        .unwrap_or(false)
}

fn category_hint(c: &Category) -> &'static str {
    match c {
        Category::Photos => "DCIM, Pictures",
        Category::Videos => "Movies folder",
        Category::Documents => "Documents folder",
        Category::Downloads => "Download folder",
        Category::Music => "Music, Ringtones",
        Category::WhatsApp => "Media + local chat backup (Android/media/com.whatsapp/WhatsApp)",
        Category::WhatsAppBusiness => "Media + local chat backup (Android/media/com.whatsapp.w4b/WhatsApp Business)",
        Category::Apps => "Third-party APKs (no app data)",
        Category::Contacts => "Exported to JSON + VCF on restore",
        Category::Sms => "Exported to JSON (restore limited)",
        Category::CallLogs => "Exported to JSON (restore limited)",
    }
}

fn category_label_for_key(key: &str) -> String {
    for c in Category::all() {
        if c.key() == key {
            return c.label().to_string();
        }
    }
    // fallback: capitalize
    key.replace('_', " ")
}

fn default_backup_dir() -> PathBuf {
    if let Some(home) = dirs::home_dir() {
        return home.join("PhoneBackups");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join("PhoneBackups")
}

fn open_folder(path: &PathBuf) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}
