use crate::adb::{Adb, DeviceInfo, PackageInfo};
use crate::control::JobControl;
use crate::parser;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Category {
    Photos,
    Videos,
    Documents,
    Downloads,
    Music,
    WhatsApp,
    WhatsAppBusiness,
    Apps,
    Contacts,
    Sms,
    CallLogs,
}

impl Category {
    pub fn label(&self) -> &'static str {
        match self {
            Category::Photos => "Photos (DCIM + Pictures)",
            Category::Videos => "Videos (Movies)",
            Category::Documents => "Documents",
            Category::Downloads => "Downloads",
            Category::Music => "Music",
            Category::WhatsApp => "WhatsApp (Media + local chat backup)",
            Category::WhatsAppBusiness => "WhatsApp Business (Media + local chat backup)",
            Category::Apps => "Apps (APK)",
            Category::Contacts => "Contacts",
            Category::Sms => "SMS",
            Category::CallLogs => "Call Logs",
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            Category::Photos => "photos",
            Category::Videos => "videos",
            Category::Documents => "documents",
            Category::Downloads => "downloads",
            Category::Music => "music",
            Category::WhatsApp => "whatsapp",
            Category::WhatsAppBusiness => "whatsapp_business",
            Category::Apps => "apps",
            Category::Contacts => "contacts",
            Category::Sms => "sms",
            Category::CallLogs => "call_logs",
        }
    }

    pub fn all() -> Vec<Category> {
        vec![
            Category::Photos,
            Category::Videos,
            Category::Documents,
            Category::Downloads,
            Category::Music,
            Category::WhatsApp,
            Category::WhatsAppBusiness,
            Category::Apps,
            Category::Contacts,
            Category::Sms,
            Category::CallLogs,
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestItem {
    pub category: String,
    pub label: String,
    pub path_in_archive: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format_version: u32,
    pub created_at: DateTime<Utc>,
    pub device: DeviceInfo,
    pub categories: Vec<String>,
    pub items: Vec<ManifestItem>,
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct BackupOptions {
    pub output_dir: PathBuf,
    pub categories: Vec<Category>,
}

#[derive(Debug, Clone)]
pub enum BackupEvent {
    Log(String),
    Progress {
        category: String,
        current: u64,
        total: u64,
        message: String,
    },
    Done(Result<PathBuf, String>),
}

pub fn run_backup(
    adb: &Adb,
    device: &DeviceInfo,
    opts: BackupOptions,
    control: Arc<JobControl>,
    tx: crossbeam_channel::Sender<BackupEvent>,
) {
    let res = run_backup_inner(adb, device, opts, &control, &tx);
    match res {
        Ok(p) => {
            let _ = tx.send(BackupEvent::Log(format!("Backup completed: {}", p.display())));
            let _ = tx.send(BackupEvent::Done(Ok(p)));
        }
        Err(e) => {
            let _ = tx.send(BackupEvent::Log(format!("ERROR: {:#}", e)));
            let _ = tx.send(BackupEvent::Done(Err(format!("{:#}", e))));
        }
    }
}

fn log(tx: &crossbeam_channel::Sender<BackupEvent>, msg: impl Into<String>) {
    let _ = tx.send(BackupEvent::Log(msg.into()));
}

fn progress(
    tx: &crossbeam_channel::Sender<BackupEvent>,
    category: &str,
    current: u64,
    total: u64,
    message: impl Into<String>,
) {
    let _ = tx.send(BackupEvent::Progress {
        category: category.to_string(),
        current,
        total,
        message: message.into(),
    });
}

/// Honours Pause/Stop between safe steps. Returns an error if the user stopped.
fn checkpoint(
    control: &JobControl,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    stage: &str,
) -> Result<()> {
    if control.is_stopped() {
        return Err(anyhow!("Stopped by user."));
    }
    if control.is_paused() {
        log(tx, format!("Paused ({}). Click Resume to continue.", stage));
        if !control.wait_until_ready() {
            return Err(anyhow!("Stopped by user."));
        }
        log(tx, format!("Resumed ({}).", stage));
    }
    Ok(())
}

/// Removes a temporary work directory when the backup fails or is stopped.
struct WorkDirGuard {
    path: PathBuf,
}

impl Drop for WorkDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run_backup_inner(
    adb: &Adb,
    device: &DeviceInfo,
    opts: BackupOptions,
    control: &JobControl,
    tx: &crossbeam_channel::Sender<BackupEvent>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(&opts.output_dir)?;
    let ts = Utc::now().format("%Y%m%d_%H%M%S");
    let safe_model = sanitize_filename(&format!("{}_{}", device.brand, device.model));
    let work_dir = opts
        .output_dir
        .join(format!("backup_{}_{}", safe_model, ts));
    if work_dir.exists() {
        std::fs::remove_dir_all(&work_dir).ok();
    }
    std::fs::create_dir_all(&work_dir)?;
    // Ensures partial data is removed on error, stop, or normal completion.
    let _work_guard = WorkDirGuard {
        path: work_dir.clone(),
    };

    log(
        tx,
        format!(
            "Starting backup for {} {} ({})",
            device.brand, device.model, device.serial
        ),
    );
    log(tx, format!("Work dir: {}", work_dir.display()));

    let mut manifest = Manifest {
        format_version: 1,
        created_at: Utc::now(),
        device: device.clone(),
        categories: opts.categories.iter().map(|c| c.key().to_string()).collect(),
        items: Vec::new(),
        notes: "Created by universal-phone-switch".to_string(),
    };

    for cat in &opts.categories {
        checkpoint(control, tx, cat.label())?;
        match cat {
            Category::Photos => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "photos",
                    "Photos (DCIM + Pictures)",
                    &["/sdcard/DCIM", "/sdcard/Pictures"],
                    &mut manifest,
                )?;
            }
            Category::Videos => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "videos",
                    "Videos (Movies)",
                    &["/sdcard/Movies", "/sdcard/DCIM/Camera"],
                    &mut manifest,
                )?;
            }
            Category::Documents => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "documents",
                    "Documents",
                    &["/sdcard/Documents"],
                    &mut manifest,
                )?;
            }
            Category::Downloads => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "downloads",
                    "Downloads",
                    &["/sdcard/Download"],
                    &mut manifest,
                )?;
            }
            Category::Music => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "music",
                    "Music",
                    &["/sdcard/Music", "/sdcard/Ringtones"],
                    &mut manifest,
                )?;
            }
            Category::WhatsApp => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "whatsapp",
                    "WhatsApp",
                    &[
                        // Android 11+ (scoped storage)
                        "/sdcard/Android/media/com.whatsapp/WhatsApp",
                        // Android 10 and older
                        "/sdcard/WhatsApp/Media",
                        "/sdcard/WhatsApp/Backups",
                        "/sdcard/WhatsApp/Databases",
                    ],
                    &mut manifest,
                )?;
                report_chat_backup_files(tx, &work_dir, "whatsapp", "WhatsApp");
            }
            Category::WhatsAppBusiness => {
                backup_media_folder(
                    adb,
                    device,
                    tx,
                    control,
                    &work_dir,
                    "whatsapp_business",
                    "WhatsApp Business",
                    &[
                        // Android 11+ (scoped storage)
                        "/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business",
                        // Android 10 and older
                        "/sdcard/WhatsApp Business/Media",
                        "/sdcard/WhatsApp Business/Backups",
                        "/sdcard/WhatsApp Business/Databases",
                    ],
                    &mut manifest,
                )?;
                report_chat_backup_files(tx, &work_dir, "whatsapp_business", "WhatsApp Business");
            }
            Category::Apps => {
                backup_apps(adb, device, tx, control, &work_dir, &mut manifest)?;
            }
            Category::Contacts => {
                backup_contacts(adb, device, tx, control, &work_dir, &mut manifest)?;
            }
            Category::Sms => {
                backup_sms(adb, device, tx, control, &work_dir, &mut manifest)?;
            }
            Category::CallLogs => {
                backup_call_logs(adb, device, tx, control, &work_dir, &mut manifest)?;
            }
        }
    }

    // Write manifest
    let manifest_path = work_dir.join("manifest.json");
    parser::write_json_file(&manifest_path, &manifest)?;
    log(tx, "Manifest written.");

    // Zip the work_dir
    log(tx, "Compressing backup to ZIP...");
    progress(tx, "archive", 0, 1, "Creating ZIP archive...");
    let zip_path = opts
        .output_dir
        .join(format!("backup_{}_{}.zip", safe_model, ts));
    zip_dir(&work_dir, &zip_path, control, tx)?;
    progress(tx, "archive", 1, 1, "ZIP archive created.");

    // Compute checksum of zip for user reference
    let zip_sha = match sha256_file_cancellable(&zip_path, control, tx, "checksum") {
        Ok(sha) => sha,
        Err(e) => {
            let _ = std::fs::remove_file(&zip_path);
            return Err(e);
        }
    };
    let checksum_path = zip_path.with_extension("zip.sha256");
    std::fs::write(&checksum_path, format!("{}  {}\n", zip_sha, zip_path.file_name().unwrap_or_default().to_string_lossy())).ok();

    if control.is_stopped() {
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_file(&checksum_path);
        return Err(anyhow!("Stopped by user."));
    }

    // Cleanup work dir
    log(tx, "Cleaning up temporary files...");
    std::fs::remove_dir_all(&work_dir).ok();

    log(tx, format!("ZIP: {}", zip_path.display()));
    log(tx, format!("SHA-256: {}", zip_sha));

    Ok(zip_path)
}

fn backup_media_folder(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    control: &JobControl,
    work_dir: &Path,
    key: &str,
    label: &str,
    remotes: &[&str],
    manifest: &mut Manifest,
) -> Result<()> {
    checkpoint(control, tx, label)?;
    let dest = work_dir.join(key);
    std::fs::create_dir_all(&dest)?;
    let mut total_files: u64 = 0;
    let mut pulled_any = false;

    for (idx, remote) in remotes.iter().enumerate() {
        checkpoint(control, tx, label)?;
        progress(
            tx,
            key,
            idx as u64,
            remotes.len() as u64,
            format!("Checking {}", remote),
        );
        match adb.path_exists(&device.serial, remote) {
            Ok(true) => {}
            Ok(false) => {
                log(tx, format!("[{}] Skip (not found): {}", label, remote));
                continue;
            }
            Err(e) => {
                if control.is_stopped() {
                    return Err(anyhow!("Stopped by user."));
                }
                return Err(anyhow!("Cannot check {}: {}", remote, e));
            }
        }
        log(tx, format!("[{}] Pulling {} ...", label, remote));
        // Pull into a subfolder named after the remote leaf to avoid collisions
        let leaf = Path::new(remote)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "data".to_string());
        let local_target = dest.join(&leaf);
        // Use a temp parent so adb pull creates the leaf inside it
        let pull_parent = dest.clone();

        // `adb pull` prints progress to its own stdout, which we only read at
        // the end. For a large folder (WhatsApp media is often thousands of
        // small files) that makes the UI look frozen at "Checking ...". Poll
        // the local directory while the pull runs so the bar shows real bytes.
        let total_bytes = adb.remote_size_bytes(&device.serial, remote);
        if total_bytes > 0 {
            log(
                tx,
                format!(
                    "[{}] Size on device: {} ({})",
                    label,
                    format_bytes(total_bytes),
                    remote
                ),
            );
            if device.transport == "wifi" && total_bytes > 200 * 1024 * 1024 {
                log(
                    tx,
                    format!(
                        "[{}] Large folder over Wi-Fi ({}). Copying many small files over Wi-Fi is slow; keep the phone awake and near the router, or use USB for large backups.",
                        label,
                        format_bytes(total_bytes)
                    ),
                );
            }
        }
        progress(tx, key, 0, total_bytes, format!("Pulling {} ...", remote));
        let poll_done = Arc::new(AtomicBool::new(false));
        let poller = {
            let poll_done = poll_done.clone();
            let tx = tx.clone();
            let target = local_target.clone();
            let remote = remote.to_string();
            let key = key.to_string();
            std::thread::spawn(move || {
                let mut last_files = u64::MAX;
                let mut last_bytes = u64::MAX;
                let mut last_size = 0u64;
                let mut last_time = std::time::Instant::now();
                while !poll_done.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1000));
                    if poll_done.load(Ordering::SeqCst) {
                        break;
                    }
                    let (files, bytes) = dir_stats(&target);
                    if files != last_files || bytes != last_bytes {
                        let now = std::time::Instant::now();
                        let dt = now.duration_since(last_time).as_secs_f64();
                        let speed = if dt > 0.0 {
                            bytes.saturating_sub(last_size) as f64 / dt
                        } else {
                            0.0
                        };
                        last_files = files;
                        last_bytes = bytes;
                        last_size = bytes;
                        last_time = now;
                        let msg = format!(
                            "Pulling {} — {} files, {}/s",
                            remote,
                            files,
                            format_bytes(speed as u64)
                        );
                        progress(&tx, &key, bytes, total_bytes, msg);
                    }
                }
            })
        };

        let result =
            adb.pull_dir_recursive_with_control(&device.serial, remote, &pull_parent, control);
        poll_done.store(true, Ordering::SeqCst);
        let _ = poller.join();

        match result {
            Ok(stats) => {
                pulled_any = true;
                total_files += stats.files_pulled;
                log(
                    tx,
                    format!("[{}] {} -> {}", label, remote, stats.summary),
                );
            }
            Err(e) => {
                if control.is_stopped() {
                    return Err(anyhow!("Stopped by user."));
                }
                log(tx, format!("[{}] WARN pulling {}: {}", label, remote, e));
            }
        }
    }

    // Count actual files on disk
    let (file_count, total_size) = dir_stats(&dest);
    if file_count == 0 {
        log(tx, format!("[{}] No files found, skipping entry.", label));
        // keep empty dir out of manifest but leave folder harmlessly
        return Ok(());
    }

    progress(
        tx,
        key,
        total_size,
        total_size,
        format!("{} files, {}", file_count, format_bytes(total_size)),
    );

    // Record per top-level subdir as items for integrity
    for entry in std::fs::read_dir(&dest)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            let (c, s) = dir_stats(&path);
            let rel = path
                .strip_prefix(work_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            manifest.items.push(ManifestItem {
                category: key.to_string(),
                label: label.to_string(),
                path_in_archive: rel,
                size_bytes: s,
                sha256: String::new(), // directory; per-file hashes not stored to keep manifest small
                count: c,
            });
        } else if path.is_file() {
            let size = path.metadata().map(|m| m.len()).unwrap_or(0);
            let sha = sha256_file(&path).unwrap_or_default();
            let rel = path
                .strip_prefix(work_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            manifest.items.push(ManifestItem {
                category: key.to_string(),
                label: label.to_string(),
                path_in_archive: rel,
                size_bytes: size,
                sha256: sha,
                count: 1,
            });
        }
    }

    let _ = (total_files, pulled_any, total_size);
    Ok(())
}

/// Report WhatsApp local chat backup files (`msgstore*.db.crypt*`) found in the
/// backup. These files are encrypted by WhatsApp; we only include them so that
/// WhatsApp's own restore flow can use them later.
fn report_chat_backup_files(
    tx: &crossbeam_channel::Sender<BackupEvent>,
    work_dir: &Path,
    key: &str,
    label: &str,
) {
    let dir = work_dir.join(key);
    let mut found: Vec<(String, u64)> = Vec::new();
    if dir.is_dir() {
        for entry in WalkDir::new(&dir).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.contains("msgstore") && name.contains(".crypt") {
                let rel = entry
                    .path()
                    .strip_prefix(&dir)
                    .unwrap_or(entry.path())
                    .to_string_lossy()
                    .replace('\\', "/");
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                found.push((rel, size));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if found.is_empty() {
        log(
            tx,
            format!(
                "[{}] No local chat backup (.crypt) found. Open WhatsApp > Settings > Chats > Chat backup and run 'Back up' first if you want chat history included.",
                label
            ),
        );
        return;
    }
    log(tx, format!("[{}] Local chat backup files included:", label));
    for (path, size) in &found {
        log(tx, format!("[{}]   {} ({})", label, path, format_bytes(*size)));
    }
    log(
        tx,
        format!(
            "[{}] Chat files are encrypted by WhatsApp. To restore chats, push them back and use WhatsApp's own Restore flow (this app cannot decrypt them).",
            label
        ),
    );
}

fn backup_apps(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    control: &JobControl,
    work_dir: &Path,
    manifest: &mut Manifest,
) -> Result<()> {
    checkpoint(control, tx, "Apps")?;
    let dest = work_dir.join("apps");
    std::fs::create_dir_all(&dest)?;
    log(tx, "[Apps] Listing third-party packages...");
    let pkgs = adb.list_third_party_packages(&device.serial)?;
    if pkgs.is_empty() {
        log(tx, "[Apps] No third-party packages found.");
        return Ok(());
    }
    log(tx, format!("[Apps] Found {} packages. Pulling APKs...", pkgs.len()));

    let mut index: Vec<PackageInfo> = Vec::new();
    let total = pkgs.len() as u64;
    for (i, pkg) in pkgs.iter().enumerate() {
        checkpoint(control, tx, "Apps")?;
        progress(
            tx,
            "apps",
            i as u64,
            total,
            format!("Pulling {} ({}/{})", pkg.name, i + 1, total),
        );
        let apk_name = format!("{}.apk", sanitize_filename(&pkg.name));
        let local = dest.join(&apk_name);
        match adb.pull_with_control(&device.serial, &pkg.path, &local, control) {
            Ok(_) => {
                let size = local.metadata().map(|m| m.len()).unwrap_or(0);
                let sha = sha256_file(&local).unwrap_or_default();
                let rel = local
                    .strip_prefix(work_dir)
                    .unwrap_or(&local)
                    .to_string_lossy()
                    .replace('\\', "/");
                manifest.items.push(ManifestItem {
                    category: "apps".to_string(),
                    label: "Apps (APK)".to_string(),
                    path_in_archive: rel,
                    size_bytes: size,
                    sha256: sha,
                    count: 1,
                });
                index.push(pkg.clone());
                log(tx, format!("[Apps] OK {}", pkg.name));
            }
            Err(e) => {
                if control.is_stopped() {
                    return Err(anyhow!("Stopped by user."));
                }
                log(tx, format!("[Apps] WARN {}: {}", pkg.name, e));
            }
        }
    }

    // Write package index
    let index_path = dest.join("packages.json");
    parser::write_json_file(&index_path, &index)?;
    progress(tx, "apps", total, total, format!("{} APKs saved", index.len()));
    Ok(())
}

fn backup_contacts(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    control: &JobControl,
    work_dir: &Path,
    manifest: &mut Manifest,
) -> Result<()> {
    checkpoint(control, tx, "Contacts")?;
    log(tx, "[Contacts] Exporting contacts...");
    progress(tx, "contacts", 0, 1, "Querying contacts provider...");
    let raw = adb
        .content_query_with_control(&device.serial, "content://contacts/phones/", control)
        .or_else(|_| {
            adb.content_query_with_control(
                &device.serial,
                "content://com.android.contacts/data/phones",
                control,
            )
        })
        .unwrap_or_default();
    if control.is_stopped() {
        return Err(anyhow!("Stopped by user."));
    }
    let rows = parser::parse_content_query(&raw);
    let contacts = parser::normalize_contacts(rows);
    let dest = work_dir.join("contacts.json");
    parser::write_json_file(&dest, &contacts)?;

    let size = dest.metadata().map(|m| m.len()).unwrap_or(0);
    let sha = sha256_file(&dest).unwrap_or_default();
    manifest.items.push(ManifestItem {
        category: "contacts".to_string(),
        label: "Contacts".to_string(),
        path_in_archive: "contacts.json".to_string(),
        size_bytes: size,
        sha256: sha,
        count: contacts.len() as u64,
    });
    progress(tx, "contacts", 1, 1, format!("{} contacts", contacts.len()));
    log(tx, format!("[Contacts] Exported {} contacts.", contacts.len()));
    Ok(())
}

fn backup_sms(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    control: &JobControl,
    work_dir: &Path,
    manifest: &mut Manifest,
) -> Result<()> {
    checkpoint(control, tx, "SMS")?;
    log(tx, "[SMS] Exporting SMS...");
    progress(tx, "sms", 0, 1, "Querying SMS provider...");
    let raw = adb
        .content_query_with_control(&device.serial, "content://sms/", control)
        .unwrap_or_default();
    if control.is_stopped() {
        return Err(anyhow!("Stopped by user."));
    }
    let rows = parser::parse_content_query(&raw);
    let sms = parser::normalize_sms(rows);
    let dest = work_dir.join("sms.json");
    parser::write_json_file(&dest, &sms)?;

    let size = dest.metadata().map(|m| m.len()).unwrap_or(0);
    let sha = sha256_file(&dest).unwrap_or_default();
    manifest.items.push(ManifestItem {
        category: "sms".to_string(),
        label: "SMS".to_string(),
        path_in_archive: "sms.json".to_string(),
        size_bytes: size,
        sha256: sha,
        count: sms.len() as u64,
    });
    progress(tx, "sms", 1, 1, format!("{} messages", sms.len()));
    log(tx, format!("[SMS] Exported {} messages.", sms.len()));
    Ok(())
}

fn backup_call_logs(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    control: &JobControl,
    work_dir: &Path,
    manifest: &mut Manifest,
) -> Result<()> {
    checkpoint(control, tx, "Call Logs")?;
    log(tx, "[Call Logs] Exporting call logs...");
    progress(tx, "call_logs", 0, 1, "Querying call_log provider...");
    let raw = adb
        .content_query_with_control(&device.serial, "content://call_log/calls", control)
        .unwrap_or_default();
    if control.is_stopped() {
        return Err(anyhow!("Stopped by user."));
    }
    let rows = parser::parse_content_query(&raw);
    let calls = parser::normalize_calls(rows);
    let dest = work_dir.join("call_logs.json");
    parser::write_json_file(&dest, &calls)?;

    let size = dest.metadata().map(|m| m.len()).unwrap_or(0);
    let sha = sha256_file(&dest).unwrap_or_default();
    manifest.items.push(ManifestItem {
        category: "call_logs".to_string(),
        label: "Call Logs".to_string(),
        path_in_archive: "call_logs.json".to_string(),
        size_bytes: size,
        sha256: sha,
        count: calls.len() as u64,
    });
    progress(tx, "call_logs", 1, 1, format!("{} entries", calls.len()));
    log(tx, format!("[Call Logs] Exported {} entries.", calls.len()));
    Ok(())
}

fn zip_dir(
    src_dir: &Path,
    zip_path: &Path,
    control: &JobControl,
    tx: &crossbeam_channel::Sender<BackupEvent>,
) -> Result<()> {
    let result = zip_dir_inner(src_dir, zip_path, control, tx);
    if result.is_err() {
        // Do not leave a truncated archive behind.
        let _ = std::fs::remove_file(zip_path);
    }
    result
}

fn zip_dir_inner(
    src_dir: &Path,
    zip_path: &Path,
    control: &JobControl,
    tx: &crossbeam_channel::Sender<BackupEvent>,
) -> Result<()> {
    let file = File::create(zip_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);

    let mut files: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(src_dir).into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_file() {
            files.push(entry.path().to_path_buf());
        }
    }
    let total = files.len() as u64;
    let mut buf = [0u8; 1024 * 1024];
    for (i, path) in files.iter().enumerate() {
        checkpoint(control, tx, "archive")?;
        let rel = path.strip_prefix(src_dir).unwrap_or(path);
        let name = rel.to_string_lossy().replace('\\', "/");
        zip.start_file(name.clone(), options)?;
        let mut f = File::open(path)?;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            zip.write_all(&buf[..n])?;
            // Large files: allow Stop/Pause between chunks.
            checkpoint(control, tx, "archive")?;
        }
        if i % 10 == 0 || i as u64 + 1 == total {
            progress(
                tx,
                "archive",
                i as u64 + 1,
                total,
                format!("Zipping {}/{}: {}", i + 1, total, name),
            );
        }
    }
    zip.finish()?;
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn sha256_file_cancellable(
    path: &Path,
    control: &JobControl,
    tx: &crossbeam_channel::Sender<BackupEvent>,
    stage: &str,
) -> Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        checkpoint(control, tx, stage)?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn dir_stats(path: &Path) -> (u64, u64) {
    let mut count = 0u64;
    let mut size = 0u64;
    if path.is_file() {
        return (1, path.metadata().map(|m| m.len()).unwrap_or(0));
    }
    for entry in WalkDir::new(path).into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_file() {
            count += 1;
            size += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    (count, size)
}

pub fn sanitize_filename(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        out = "item".to_string();
    }
    // trim underscores
    while out.starts_with('_') {
        out.remove(0);
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        out = "item".to_string();
    }
    out
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KB * KB * KB {
        format!("{:.2} GB", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.2} MB", b / (KB * KB))
    } else if b >= KB {
        format!("{:.2} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}
