use crate::adb::{Adb, DeviceInfo};
use crate::backup::{format_bytes, Manifest};
use crate::control::JobControl;
use crate::parser::{self, ContactRecord};
use anyhow::{anyhow, Context, Result};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct RestoreOptions {
    pub zip_path: PathBuf,
    pub categories: Vec<String>, // category keys to restore
}

#[derive(Debug, Clone)]
pub enum RestoreEvent {
    Log(String),
    Progress {
        category: String,
        current: u64,
        total: u64,
        message: String,
    },
    Done(Result<String, String>),
}

pub fn run_restore(
    adb: &Adb,
    device: &DeviceInfo,
    opts: RestoreOptions,
    control: Arc<JobControl>,
    tx: crossbeam_channel::Sender<RestoreEvent>,
) {
    let res = run_restore_inner(adb, device, opts, &control, &tx);
    match res {
        Ok(msg) => {
            let _ = tx.send(RestoreEvent::Log(msg.clone()));
            let _ = tx.send(RestoreEvent::Done(Ok(msg)));
        }
        Err(e) => {
            let _ = tx.send(RestoreEvent::Log(format!("ERROR: {:#}", e)));
            let _ = tx.send(RestoreEvent::Done(Err(format!("{:#}", e))));
        }
    }
}

fn log(tx: &crossbeam_channel::Sender<RestoreEvent>, msg: impl Into<String>) {
    let _ = tx.send(RestoreEvent::Log(msg.into()));
}

fn progress(
    tx: &crossbeam_channel::Sender<RestoreEvent>,
    category: &str,
    current: u64,
    total: u64,
    message: impl Into<String>,
) {
    let _ = tx.send(RestoreEvent::Progress {
        category: category.to_string(),
        current,
        total,
        message: message.into(),
    });
}

/// Honours Pause/Stop between safe steps. Returns an error if the user stopped.
fn checkpoint(
    control: &JobControl,
    tx: &crossbeam_channel::Sender<RestoreEvent>,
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

/// Removes the temporary extraction directory on error, stop, or completion.
struct ExtractDirGuard {
    path: PathBuf,
}

impl Drop for ExtractDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub fn read_manifest_from_zip(zip_path: &Path) -> Result<Manifest> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut manifest_file = archive
        .by_name("manifest.json")
        .context("manifest.json not found in backup archive")?;
    let mut buf = String::new();
    manifest_file.read_to_string(&mut buf)?;
    let manifest: Manifest = serde_json::from_str(&buf)?;
    Ok(manifest)
}

fn extract_zip(
    zip_path: &Path,
    dest: &Path,
    control: &JobControl,
    tx: &crossbeam_channel::Sender<RestoreEvent>,
) -> Result<()> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let total = archive.len() as u64;
    let mut buf = [0u8; 1024 * 1024];
    for i in 0..archive.len() {
        checkpoint(control, tx, "extract")?;
        let mut entry = archive.by_index(i)?;
        let name = entry.name().to_string();
        // Prevent zip slip
        let out_path = dest.join(&name);
        if !out_path.starts_with(dest) {
            return Err(anyhow!("Unsafe path in archive: {}", name));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut outfile = File::create(&out_path)?;
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                outfile.write_all(&buf[..n])?;
                checkpoint(control, tx, "extract")?;
            }
        }
        if i % 10 == 0 || (i as u64 + 1) == total {
            progress(
                tx,
                "extract",
                i as u64 + 1,
                total,
                format!("Extracting {}/{}", i + 1, total),
            );
        }
    }
    Ok(())
}

fn run_restore_inner(
    adb: &Adb,
    device: &DeviceInfo,
    opts: RestoreOptions,
    control: &JobControl,
    tx: &crossbeam_channel::Sender<RestoreEvent>,
) -> Result<String> {
    if !opts.zip_path.is_file() {
        return Err(anyhow!("Backup file not found: {}", opts.zip_path.display()));
    }

    log(
        tx,
        format!(
            "Starting restore to {} {} ({})",
            device.brand, device.model, device.serial
        ),
    );
    log(tx, format!("Backup: {}", opts.zip_path.display()));

    let manifest = read_manifest_from_zip(&opts.zip_path)?;
    log(
        tx,
        format!(
            "Manifest: format v{}, created {}, device {} {}",
            manifest.format_version, manifest.created_at, manifest.device.brand, manifest.device.model
        ),
    );

    // Extract to temp dir next to zip
    let parent = opts
        .zip_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir());
    let extract_dir = parent.join(format!(
        ".restore_tmp_{}",
        chrono::Utc::now().format("%Y%m%d_%H%M%S")
    ));
    if extract_dir.exists() {
        std::fs::remove_dir_all(&extract_dir).ok();
    }
    std::fs::create_dir_all(&extract_dir)?;
    let _extract_guard = ExtractDirGuard {
        path: extract_dir.clone(),
    };

    checkpoint(control, tx, "extract")?;
    log(tx, "Extracting archive...");
    extract_zip(&opts.zip_path, &extract_dir, control, tx)?;
    log(tx, "Extraction complete.");

    let selected: std::collections::BTreeSet<String> = opts.categories.iter().cloned().collect();

    // Restore categories
    if selected.contains("photos") {
        checkpoint(control, tx, "photos")?;
        restore_media(
            adb,
            device,
            tx,
            control,
            &extract_dir,
            "photos",
            &["/sdcard/DCIM", "/sdcard/Pictures"],
        )?;
    }
    if selected.contains("videos") {
        restore_media(adb, device, tx, control, &extract_dir, "videos", &["/sdcard/Movies"])?;
    }
    if selected.contains("documents") {
        restore_media(
            adb,
            device,
            tx,
            control,
            &extract_dir,
            "documents",
            &["/sdcard/Documents"],
        )?;
    }
    if selected.contains("downloads") {
        restore_media(
            adb,
            device,
            tx,
            control,
            &extract_dir,
            "downloads",
            &["/sdcard/Download"],
        )?;
    }
    if selected.contains("music") {
        restore_media(adb, device, tx, control, &extract_dir, "music", &["/sdcard/Music"])?;
    }
    if selected.contains("whatsapp") {
        restore_media(
            adb,
            device,
            tx,
            control,
            &extract_dir,
            "whatsapp",
            &["/sdcard/Android/media/com.whatsapp/WhatsApp"],
        )?;
    }
    if selected.contains("whatsapp_business") {
        restore_media(
            adb,
            device,
            tx,
            control,
            &extract_dir,
            "whatsapp_business",
            &["/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business"],
        )?;
    }
    if selected.contains("whatsapp") || selected.contains("whatsapp_business") {
        log(tx, "[WhatsApp] Media and encrypted local chat backups were pushed back. To recover chat history, open WhatsApp and use its own Restore flow after verifying your number; this app cannot decrypt the .crypt files.");
    }
    if selected.contains("apps") {
        restore_apps(adb, device, tx, control, &extract_dir)?;
    }
    if selected.contains("contacts") {
        restore_contacts(adb, device, tx, control, &extract_dir)?;
    }
    if selected.contains("sms") {
        log(tx, "[SMS] SMS restore via ADB is not supported on most Android versions without making the app the default SMS handler. The sms.json file has been preserved in the backup for manual import or use with a dedicated SMS restore app.");
    }
    if selected.contains("call_logs") {
        log(tx, "[Call Logs] Call log restore via ADB is restricted on modern Android. The call_logs.json file has been preserved in the backup for reference or use with a dedicated restore app.");
    }

    // Cleanup
    log(tx, "Cleaning up temporary files...");
    std::fs::remove_dir_all(&extract_dir).ok();

    Ok("Restore finished.".to_string())
}

fn restore_media(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<RestoreEvent>,
    control: &JobControl,
    extract_dir: &Path,
    key: &str,
    default_remotes: &[&str],
) -> Result<()> {
    checkpoint(control, tx, key)?;
    let src = extract_dir.join(key);
    if !src.is_dir() {
        log(tx, format!("[{}] Not present in backup, skipping.", key));
        return Ok(());
    }

    // Each subdir inside corresponds to a folder we pulled (e.g. DCIM, Pictures, WhatsApp)
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&src)? {
        let entry = entry?;
        entries.push(entry.path());
    }
    if entries.is_empty() {
        log(tx, format!("[{}] Empty, skipping.", key));
        return Ok(());
    }

    let total = entries.len() as u64;
    for (i, path) in entries.iter().enumerate() {
        checkpoint(control, tx, key)?;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "data".to_string());
        let remote_base = map_restore_target(key, &name, default_remotes);
        progress(
            tx,
            key,
            i as u64,
            total,
            format!("Pushing {} -> {}", name, remote_base),
        );
        log(tx, format!("[{}] Pushing {} -> {}", key, name, remote_base));

        // For directories, push contents into remote_base/name to preserve structure.
        // `adb push local_dir remote_parent` creates remote_parent/local_dir.
        if path.is_dir() {
            // Push the directory itself to the parent of remote_base
            let remote_parent = Path::new(&remote_base)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "/sdcard".to_string());
            let _ = adb.shell_with_control(
                &device.serial,
                &format!("mkdir -p '{}'", remote_parent.replace('\'', "'\\''")),
                control,
            );
            match adb.push_with_control(&device.serial, path, &remote_parent, control) {
                Ok(out) => {
                    log(tx, format!("[{}] {}", key, out.trim()));
                    // Trigger media scan on the target
                    let remote_target = format!("{}/{}", remote_parent.trim_end_matches('/'), name);
                    let _ = adb.scan_folder(&device.serial, &remote_target);
                    // also scan individual files for reliability
                    scan_pushed_files(adb, device, path, &remote_target, control);
                }
                Err(e) => {
                    if control.is_stopped() {
                        return Err(anyhow!("Stopped by user."));
                    }
                    log(tx, format!("[{}] WARN pushing {}: {}", key, name, e));
                }
            }
        } else {
            // Single file
            match adb.push_path_with_control(&device.serial, path, &remote_base, control) {
                Ok(out) => {
                    log(tx, format!("[{}] {}", key, out.trim()));
                    let _ = adb.scan_file(&device.serial, &remote_base);
                }
                Err(e) => {
                    if control.is_stopped() {
                        return Err(anyhow!("Stopped by user."));
                    }
                    log(tx, format!("[{}] WARN pushing {}: {}", key, name, e));
                }
            }
        }
    }

    progress(tx, key, total, total, "Done");
    Ok(())
}

fn map_restore_target(category: &str, folder_name: &str, defaults: &[&str]) -> String {
    // Map known folder names back to their canonical locations
    match (category, folder_name) {
        ("photos", "DCIM") => "/sdcard/DCIM".to_string(),
        ("photos", "Pictures") => "/sdcard/Pictures".to_string(),
        ("videos", "Movies") => "/sdcard/Movies".to_string(),
        ("videos", "DCIM") => "/sdcard/DCIM".to_string(),
        ("documents", "Documents") => "/sdcard/Documents".to_string(),
        ("downloads", "Download") => "/sdcard/Download".to_string(),
        ("music", "Music") => "/sdcard/Music".to_string(),
        ("music", "Ringtones") => "/sdcard/Ringtones".to_string(),
        ("whatsapp", "WhatsApp") => "/sdcard/Android/media/com.whatsapp/WhatsApp".to_string(),
        ("whatsapp", "Media") => "/sdcard/WhatsApp/Media".to_string(),
        ("whatsapp", "Backups") => "/sdcard/WhatsApp/Backups".to_string(),
        ("whatsapp", "Databases") => "/sdcard/WhatsApp/Databases".to_string(),
        ("whatsapp_business", "WhatsApp Business") => {
            "/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business".to_string()
        }
        ("whatsapp_business", "Media") => "/sdcard/WhatsApp Business/Media".to_string(),
        ("whatsapp_business", "Backups") => "/sdcard/WhatsApp Business/Backups".to_string(),
        ("whatsapp_business", "Databases") => "/sdcard/WhatsApp Business/Databases".to_string(),
        _ => {
            // Fallback: put under the first default's parent or /sdcard/Restore/<category>
            if let Some(first) = defaults.first() {
                let parent = Path::new(first)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "/sdcard".to_string());
                format!("{}/{}", parent.trim_end_matches('/'), folder_name)
            } else {
                format!("/sdcard/Restore/{}/{}", category, folder_name)
            }
        }
    }
}

fn scan_pushed_files(
    adb: &Adb,
    device: &DeviceInfo,
    local_dir: &Path,
    remote_base: &str,
    control: &JobControl,
) {
    // Scan a handful of files to nudge the media scanner (avoid spamming thousands of broadcasts)
    let mut count = 0usize;
    for entry in WalkDir::new(local_dir).into_iter().filter_map(|e| e.ok()) {
        if control.is_stopped() {
            return;
        }
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(local_dir) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let remote = format!("{}/{}", remote_base.trim_end_matches('/'), rel_str);
                let _ = adb.scan_file(&device.serial, &remote);
                count += 1;
                if count >= 50 {
                    // After 50 individual scans, just scan the base folder and stop
                    let _ = adb.scan_folder(&device.serial, remote_base);
                    break;
                }
            }
        }
    }
}

fn restore_apps(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<RestoreEvent>,
    control: &JobControl,
    extract_dir: &Path,
) -> Result<()> {
    checkpoint(control, tx, "apps")?;
    let src = extract_dir.join("apps");
    if !src.is_dir() {
        log(tx, "[Apps] Not present in backup, skipping.");
        return Ok(());
    }
    let mut apks: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&src)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            if let Some(ext) = path.extension() {
                if ext.to_string_lossy().to_lowercase() == "apk" {
                    apks.push(path);
                }
            }
        }
    }
    apks.sort();
    if apks.is_empty() {
        log(tx, "[Apps] No APK files found in backup.");
        return Ok(());
    }

    log(tx, format!("[Apps] Installing {} APKs...", apks.len()));
    let total = apks.len() as u64;
    let mut ok = 0u64;
    let mut fail = 0u64;
    for (i, apk) in apks.iter().enumerate() {
        checkpoint(control, tx, "apps")?;
        let name = apk
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "app.apk".to_string());
        progress(tx, "apps", i as u64, total, format!("Installing {}", name));
        match adb.install_apk_with_control(&device.serial, apk, control) {
            Ok(out) => {
                let out_lower = out.to_lowercase();
                if out_lower.contains("success") {
                    ok += 1;
                    log(tx, format!("[Apps] OK {}", name));
                } else {
                    // adb may return success exit code but print Failure
                    if out_lower.contains("failure") {
                        fail += 1;
                        log(tx, format!("[Apps] FAIL {}: {}", name, out.trim()));
                    } else {
                        ok += 1;
                        log(tx, format!("[Apps] {}: {}", name, out.trim()));
                    }
                }
            }
            Err(e) => {
                if control.is_stopped() {
                    return Err(anyhow!("Stopped by user."));
                }
                fail += 1;
                log(tx, format!("[Apps] FAIL {}: {}", name, e));
            }
        }
    }
    progress(tx, "apps", total, total, format!("{} ok, {} failed", ok, fail));
    log(tx, format!("[Apps] Done. {} installed, {} failed.", ok, fail));
    if fail > 0 {
        log(tx, "[Apps] Some APKs failed to install. Common reasons: signature mismatch, newer version already installed, or device restrictions. You can install them manually from the extracted backup folder.");
    }
    Ok(())
}

fn restore_contacts(
    adb: &Adb,
    device: &DeviceInfo,
    tx: &crossbeam_channel::Sender<RestoreEvent>,
    control: &JobControl,
    extract_dir: &Path,
) -> Result<()> {
    checkpoint(control, tx, "contacts")?;
    let src = extract_dir.join("contacts.json");
    if !src.is_file() {
        log(tx, "[Contacts] contacts.json not found in backup, skipping.");
        return Ok(());
    }
    log(tx, "[Contacts] Reading contacts.json...");
    let contacts: Vec<ContactRecord> = parser::parse_json_file(&src)?;
    if contacts.is_empty() {
        log(tx, "[Contacts] No contacts to restore.");
        return Ok(());
    }

    progress(tx, "contacts", 0, 1, "Generating VCF...");
    let vcf = parser::contacts_to_vcf(&contacts);
    let vcf_path = extract_dir.join("restore_contacts.vcf");
    std::fs::write(&vcf_path, &vcf)?;
    log(tx, format!("[Contacts] Generated VCF with {} contacts.", contacts.len()));

    // Push to device
    let remote = "/sdcard/Download/restore_contacts.vcf";
    progress(tx, "contacts", 0, 1, "Pushing VCF to device...");
    adb.push_path_with_control(&device.serial, &vcf_path, remote, control)?;
    log(tx, format!("[Contacts] Pushed to {}", remote));

    // Try to open import intent
    progress(tx, "contacts", 1, 1, "Opening import intent...");
    match adb.open_vcf(&device.serial, remote) {
        Ok(_) => {
            log(tx, "[Contacts] Import dialog opened on device. Please confirm the import on your phone.");
        }
        Err(e) => {
            log(tx, format!("[Contacts] Could not open import dialog automatically: {}. The VCF file is at {} on the device - open it manually to import.", e, remote));
        }
    }
    Ok(())
}

#[allow(dead_code)]
pub fn summarize_manifest(manifest: &Manifest) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Backup: {} {} ({})",
        manifest.device.brand, manifest.device.model, manifest.device.serial
    ));
    lines.push(format!("Created: {}", manifest.created_at.format("%Y-%m-%d %H:%M:%S UTC")));
    lines.push(format!("Categories: {}", manifest.categories.join(", ")));
    let total_size: u64 = manifest.items.iter().map(|i| i.size_bytes).sum();
    let total_count: u64 = manifest.items.iter().map(|i| i.count).sum();
    lines.push(format!(
        "Items: {} entries, {} files, total {}",
        manifest.items.len(),
        total_count,
        format_bytes(total_size)
    ));
    lines.join("\n")
}
