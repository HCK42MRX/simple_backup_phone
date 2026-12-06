use crate::control::JobControl;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DeviceInfo {
    pub serial: String,
    pub state: String,
    pub model: String,
    pub brand: String,
    pub android_version: String,
    pub sdk: String,
    pub storage_total: String,
    pub storage_free: String,
    pub transport: String, // usb / wifi / unknown
}

#[derive(Debug, Clone)]
pub struct Adb {
    pub path: PathBuf,
}

#[allow(dead_code)]
impl Adb {
    pub fn discover() -> Result<Self> {
        let candidates = adb_candidates();

        // Prefer an adb with a working mDNS backend. Some distro packages (for
        // example Debian's `adb`) are built without one: `adb mdns check`
        // returns an empty string and `adb mdns services` never finds the
        // phone, so QR pairing waits forever. The official Google
        // platform-tools work, so try those before falling back to PATH.
        for path in &candidates {
            let probe = Self { path: path.clone() };
            if probe.mdns_works() {
                return Ok(Self { path: path.clone() });
            }
        }

        if let Some(first) = candidates.into_iter().next() {
            return Ok(Self { path: first });
        }

        // Last resort: just "adb" and hope PATH resolves at runtime.
        Ok(Self {
            path: PathBuf::from(if cfg!(windows) { "adb.exe" } else { "adb" }),
        })
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.path);
        cmd.stdin(Stdio::null());
        // Enable adb's built-in OpenScreen mDNS backend. Harmless where it is
        // already the default, required on some platform-tools for `adb mdns`.
        cmd.env("ADB_MDNS_OPENSCREEN", "1");
        cmd
    }

    pub fn run<I, S>(&self, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args_vec: Vec<String> = args
            .into_iter()
            .map(|s| s.as_ref().to_string_lossy().to_string())
            .collect();
        let out = self
            .command()
            .args(&args_vec)
            .output()
            .with_context(|| format!("Failed to run adb {:?}", args_vec))?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        if out.status.success() {
            Ok(stdout)
        } else {
            // Some adb commands print useful info to stdout even on failure
            let msg = if stderr.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            };
            Err(anyhow!("adb {:?} failed: {}", args_vec, msg))
        }
    }

    pub fn run_raw<I, S>(&self, args: I) -> Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args_vec: Vec<String> = args
            .into_iter()
            .map(|s| s.as_ref().to_string_lossy().to_string())
            .collect();
        self.command()
            .args(&args_vec)
            .output()
            .with_context(|| format!("Failed to run adb {:?}", args_vec))
    }

    /// Run an adb command that can be killed when the user presses Stop.
    /// Output is drained on helper threads so large command output cannot
    /// deadlock the child process.
    pub fn run_with_control<I, S>(
        &self,
        args: I,
        control: &JobControl,
    ) -> Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_with_control_deadline(args, control, None)
    }

    /// Run an adb command, killing it if it does not finish within `timeout`.
    pub fn run_with_timeout<I, S>(
        &self,
        args: I,
        timeout: Duration,
    ) -> Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let control = JobControl::new();
        let deadline = std::time::Instant::now() + timeout;
        self.run_with_control_deadline(args, &control, Some(deadline))
    }

    fn run_with_control_deadline<I, S>(
        &self,
        args: I,
        control: &JobControl,
        deadline: Option<std::time::Instant>,
    ) -> Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args_vec: Vec<String> = args
            .into_iter()
            .map(|s| s.as_ref().to_string_lossy().to_string())
            .collect();

        while control.is_paused() && !control.is_stopped() {
            std::thread::sleep(Duration::from_millis(100));
        }
        if control.is_stopped() {
            return Err(anyhow!("Stopped by user"));
        }

        let mut child = self
            .command()
            .args(&args_vec)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Failed to run adb {:?}", args_vec))?;

        let mut child_stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("adb stdout unavailable"))?;
        let mut child_stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("adb stderr unavailable"))?;

        let stdout_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = child_stdout.read_to_end(&mut buf);
            buf
        });
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = child_stderr.read_to_end(&mut buf);
            buf
        });

        let mut timed_out = false;
        let status = loop {
            if control.is_stopped() {
                let _ = child.kill();
            }
            if let Some(dl) = deadline {
                if std::time::Instant::now() >= dl {
                    let _ = child.kill();
                    timed_out = true;
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(60)),
                Err(e) => {
                    let _ = child.kill();
                    return Err(anyhow!("Failed to wait for adb: {}", e));
                }
            }
        };

        let stdout = stdout_thread.join().unwrap_or_default();
        let stderr = stderr_thread.join().unwrap_or_default();

        if timed_out {
            return Err(anyhow!("adb command timed out"));
        }
        if control.is_stopped() {
            return Err(anyhow!("Stopped by user"));
        }

        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Poll mDNS services advertised by Android devices.
    /// Used for QR-code wireless pairing and automatic connection.
    pub fn mdns_services(&self) -> Result<Vec<MdnsService>> {
        // A wedged adb server can block forever; never let that freeze pairing.
        let out = self.run_with_timeout(["mdns", "services"], Duration::from_secs(6))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(anyhow!(
                "adb mdns services failed: {}. Update Android SDK Platform Tools (31+).",
                err
            ));
        }
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(parse_mdns_services(&stdout))
    }

    pub fn mdns_check(&self) -> Result<String> {
        let out = self.run_with_timeout(["mdns", "check"], Duration::from_secs(5))?;
        let mut text = String::from_utf8_lossy(&out.stdout).to_string();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        if !err.trim().is_empty() {
            if !text.trim().is_empty() {
                text.push('\n');
            }
            text.push_str(&err);
        }
        Ok(text.trim().to_string())
    }

    /// Makes sure the running adb server was started with mDNS support.
    ///
    /// `adb mdns services` returns success with an empty list when the server
    /// has no mDNS backend, so we cannot rely on exit codes. The server may
    /// have been started earlier without `ADB_MDNS_OPENSCREEN`; restart it once
    /// with our environment and re-check.
    pub fn ensure_mdns(&self) -> Result<String> {
        let check = self.mdns_check().unwrap_or_default();
        if check.to_lowercase().contains("daemon version") {
            return Ok(check.trim().to_string());
        }

        let _ = self.run_with_timeout(["kill-server"], Duration::from_secs(6));
        let _ = self.run_with_timeout(["start-server"], Duration::from_secs(12));
        let check = self.mdns_check().unwrap_or_default();
        if check.to_lowercase().contains("daemon version") {
            Ok(check.trim().to_string())
        } else {
            Err(anyhow!(
                "adb mDNS backend did not start for {}. Install the official Android SDK Platform-Tools (31+) or use 'Pair with a code (manual)'.",
                self.path.display()
            ))
        }
    }

    /// True when this adb build has a working mDNS discovery backend.
    ///
    /// A fresh server is started so a server launched by a different adb
    /// binary cannot mask this binary's capabilities.
    fn mdns_works(&self) -> bool {
        let _ = self.run_with_timeout(["kill-server"], Duration::from_secs(4));
        let _ = self.run_with_timeout(["start-server"], Duration::from_secs(8));
        self.mdns_check()
            .map(|check| check.to_lowercase().contains("daemon version"))
            .unwrap_or(false)
    }

    pub fn shell(&self, serial: &str, cmd: &str) -> Result<String> {
        self.run(["-s", serial, "shell", cmd])
    }

    pub fn shell_with_control(
        &self,
        serial: &str,
        cmd: &str,
        control: &JobControl,
    ) -> Result<String> {
        let out = self.run_with_control(["-s", serial, "shell", cmd], control)?;
        command_output_to_string(out, &["shell"])
    }

    #[allow(dead_code)]
    pub fn shell_ok(&self, serial: &str, cmd: &str) -> String {
        self.shell(serial, cmd).unwrap_or_default()
    }

    pub fn list_devices(&self) -> Result<Vec<DeviceInfo>> {
        let out = self.run(["devices", "-l"])?;
        let mut devices = Vec::new();
        for line in out.lines() {
            let line = line.trim();
            if line.is_empty()
                || line.starts_with("List of devices")
                || line.starts_with("* daemon")
            {
                continue;
            }
            // format: SERIAL\tSTATE product:.. model:.. device:.. transport_id:..
            // or: SERIAL STATE ...
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let serial = parts[0].to_string();
            let state = parts[1].to_string();
            let mut kv: BTreeMap<String, String> = BTreeMap::new();
            for p in parts.iter().skip(2) {
                if let Some((k, v)) = p.split_once(':') {
                    kv.insert(k.to_string(), v.to_string());
                }
            }
            let transport = if serial.contains(':') || serial.contains('.') && serial.contains(':') {
                "wifi".to_string()
            } else if kv.get("transport_id").is_some() {
                "usb".to_string()
            } else {
                "unknown".to_string()
            };
            let model_hint = kv
                .get("model")
                .cloned()
                .unwrap_or_default()
                .replace('_', " ");
            let mut info = DeviceInfo {
                serial: serial.clone(),
                state: state.clone(),
                model: model_hint,
                brand: String::new(),
                android_version: String::new(),
                sdk: String::new(),
                storage_total: String::new(),
                storage_free: String::new(),
                transport,
            };
            if state == "device" {
                // enrich
                if let Ok(full) = self.get_device_info(&serial) {
                    info = full;
                }
            }
            devices.push(info);
        }
        Ok(devices)
    }

    pub fn get_device_info(&self, serial: &str) -> Result<DeviceInfo> {
        let props = self.get_props(serial)?;
        let model = props
            .get("ro.product.model")
            .cloned()
            .or_else(|| props.get("ro.product.name").cloned())
            .unwrap_or_else(|| "Unknown".to_string());
        let brand = props
            .get("ro.product.brand")
            .cloned()
            .or_else(|| props.get("ro.product.manufacturer").cloned())
            .unwrap_or_else(|| "Unknown".to_string());
        let android_version = props
            .get("ro.build.version.release")
            .cloned()
            .unwrap_or_else(|| "?".to_string());
        let sdk = props
            .get("ro.build.version.sdk")
            .cloned()
            .unwrap_or_else(|| "?".to_string());

        let (storage_total, storage_free) = self.get_storage(serial).unwrap_or_default();
        let transport = if serial.contains(':') {
            "wifi".to_string()
        } else {
            "usb".to_string()
        };

        Ok(DeviceInfo {
            serial: serial.to_string(),
            state: "device".to_string(),
            model,
            brand,
            android_version,
            sdk,
            storage_total,
            storage_free,
            transport,
        })
    }

    pub fn get_props(&self, serial: &str) -> Result<BTreeMap<String, String>> {
        let out = self.shell(serial, "getprop")?;
        let mut map = BTreeMap::new();
        // lines like: [ro.product.model]: [SM-A528B]
        for line in out.lines() {
            let line = line.trim();
            if let (Some(k_start), Some(k_end), Some(v_start), Some(v_end)) = (
                line.find('['),
                line.find("]:"),
                line.rfind('['),
                line.rfind(']'),
            ) {
                if k_end >= k_start && v_end >= v_start && v_start > k_end {
                    let key = &line[k_start + 1..k_end];
                    let val = &line[v_start + 1..v_end];
                    if !key.is_empty() {
                        map.insert(key.to_string(), val.to_string());
                    }
                }
            }
        }
        Ok(map)
    }

    pub fn get_storage(&self, serial: &str) -> Result<(String, String)> {
        // Try df -h /data/media/0 or /sdcard
        let out = self
            .shell(serial, "df -h /sdcard 2>/dev/null || df -h /data 2>/dev/null")
            .unwrap_or_default();
        for line in out.lines().rev() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            // Filesystem Size Used Avail Use% Mounted on
            if parts.len() >= 5 && (parts[0].contains("/data") || parts[0].starts_with("/dev")) {
                let total = parts[1].to_string();
                let avail = parts[3].to_string();
                return Ok((total, avail));
            }
        }
        // Fallback: parse df without -h
        let out = self
            .shell(serial, "df /sdcard 2>/dev/null || df /data 2>/dev/null")
            .unwrap_or_default();
        for line in out.lines().rev() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 && parts[1].parse::<u64>().is_ok() {
                // sizes in 1K blocks
                let total_k = parts[1].parse::<u64>().unwrap_or(0);
                let avail_k = parts[3].parse::<u64>().unwrap_or(0);
                return Ok((human_kb(total_k), human_kb(avail_k)));
            }
        }
        Ok(("N/A".to_string(), "N/A".to_string()))
    }

    pub fn connect(&self, addr: &str) -> Result<String> {
        let out = self.run_with_timeout(["connect", addr], Duration::from_secs(15))?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let combined = format!("{}{}", stdout, stderr);
        if out.status.success() || combined.to_lowercase().contains("connected") {
            Ok(combined.trim().to_string())
        } else {
            Err(anyhow!("adb connect failed: {}", combined.trim()))
        }
    }

    pub fn pair(&self, addr: &str, code: &str) -> Result<String> {
        // adb pair host:port code. A stale/unreachable mDNS endpoint can make
        // adb hang forever, which leaves the phone stuck on "Connecting...".
        let out = self.run_with_timeout(["pair", addr, code], Duration::from_secs(25))?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let combined = format!("{}{}", stdout, stderr);
        if out.status.success() || combined.to_lowercase().contains("success") {
            Ok(combined.trim().to_string())
        } else {
            Err(anyhow!("Pair failed: {}", combined.trim()))
        }
    }

    pub fn disconnect(&self, addr: Option<&str>) -> Result<String> {
        match addr {
            Some(a) => self.run(["disconnect", a]),
            None => self.run(["disconnect"]),
        }
    }

    pub fn pull(&self, serial: &str, remote: &str, local: &Path) -> Result<String> {
        let local_str = local.to_string_lossy().to_string();
        // Ensure parent exists
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        self.run(["-s", serial, "pull", "-a", remote, &local_str])
    }

    pub fn pull_with_control(
        &self,
        serial: &str,
        remote: &str,
        local: &Path,
        control: &JobControl,
    ) -> Result<String> {
        let local_str = local.to_string_lossy().to_string();
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let out = self.run_with_control(["-s", serial, "pull", "-a", remote, &local_str], control)?;
        command_output_to_string(out, &["pull"])
    }

    pub fn push(&self, serial: &str, local: &Path, remote: &str) -> Result<String> {
        let local_str = local.to_string_lossy().to_string();
        self.run(["-s", serial, "push", &local_str, remote])
    }

    pub fn push_with_control(
        &self,
        serial: &str,
        local: &Path,
        remote: &str,
        control: &JobControl,
    ) -> Result<String> {
        let local_str = local.to_string_lossy().to_string();
        let out = self.run_with_control(["-s", serial, "push", &local_str, remote], control)?;
        command_output_to_string(out, &["push"])
    }

    pub fn install_apk(&self, serial: &str, apk: &Path) -> Result<String> {
        let apk_str = apk.to_string_lossy().to_string();
        self.run(["-s", serial, "install", "-r", "-d", &apk_str])
    }

    pub fn install_apk_with_control(
        &self,
        serial: &str,
        apk: &Path,
        control: &JobControl,
    ) -> Result<String> {
        let apk_str = apk.to_string_lossy().to_string();
        let out = self.run_with_control(
            ["-s", serial, "install", "-r", "-d", &apk_str],
            control,
        )?;
        command_output_to_string(out, &["install"])
    }

    pub fn list_third_party_packages(&self, serial: &str) -> Result<Vec<PackageInfo>> {
        let out = self.shell(serial, "pm list packages -3 -f")?;
        let mut pkgs = Vec::new();
        for line in out.lines() {
            let line = line.trim();
            // format: package:/data/app/~~xxx==/com.foo.bar-yyy==/base.apk=com.foo.bar
            if let Some(rest) = line.strip_prefix("package:") {
                if let Some((path, name)) = rest.rsplit_once('=') {
                    let name = name.trim().to_string();
                    let path = path.trim().to_string();
                    if !name.is_empty() && !path.is_empty() {
                        pkgs.push(PackageInfo { name, path });
                    }
                }
            }
        }
        pkgs.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(pkgs)
    }

    #[allow(dead_code)]
    pub fn list_dir(&self, serial: &str, remote: &str) -> Result<Vec<String>> {
        // Use ls -1A; return empty on failure (dir may not exist)
        let out = self.shell(
            serial,
            &format!("ls -1A {} 2>/dev/null", shell_escape(remote)),
        );
        match out {
            Ok(s) => Ok(s
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()),
            Err(_) => Ok(Vec::new()),
        }
    }

    pub fn path_exists(&self, serial: &str, remote: &str) -> Result<bool> {
        let cmd = format!(
            "if [ -e {} ]; then echo EXISTS; else echo MISSING; fi",
            shell_escape(remote)
        );
        let out = self
            .run_with_timeout(["-s", serial, "shell", &cmd], Duration::from_secs(15))
            .with_context(|| format!("Failed to check {}", remote))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(anyhow!("adb shell failed: {}", err.trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).contains("EXISTS"))
    }

    /// Approximate recursive size of a remote path in bytes.
    /// Returns 0 when the size cannot be determined (then the UI just shows
    /// files/bytes transferred without a percentage).
    pub fn remote_size_bytes(&self, serial: &str, remote: &str) -> u64 {
        let cmd = format!("du -sk {} 2>/dev/null", shell_escape(remote));
        let out = match self.run_with_timeout(
            ["-s", serial, "shell", &cmd],
            Duration::from_secs(20),
        ) {
            Ok(out) => out,
            Err(_) => return 0,
        };
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .next()
            .and_then(|kb| kb.parse::<u64>().ok())
            .map(|kb| kb.saturating_mul(1024))
            .unwrap_or(0)
    }

    pub fn pull_dir_recursive(&self, serial: &str, remote: &str, local: &Path) -> Result<PullStats> {
        // `adb pull` handles directories recursively. We use it directly.
        std::fs::create_dir_all(local)?;
        let out = self.run_raw(["-s", serial, "pull", "-a", remote, &local.to_string_lossy()])?;
        pull_stats_from_output(out, local)
    }

    pub fn pull_dir_recursive_with_control(
        &self,
        serial: &str,
        remote: &str,
        local: &Path,
        control: &JobControl,
    ) -> Result<PullStats> {
        std::fs::create_dir_all(local)?;
        let out = self.run_with_control(
            ["-s", serial, "pull", "-a", remote, &local.to_string_lossy()],
            control,
        )?;
        pull_stats_from_output(out, local)
    }

    pub fn push_path(&self, serial: &str, local: &Path, remote: &str) -> Result<String> {
        // Ensure remote parent exists
        if let Some(parent) = Path::new(remote).parent() {
            let parent_str = parent.to_string_lossy();
            if !parent_str.is_empty() && parent_str != "/" {
                let _ = self.shell(serial, &format!("mkdir -p {}", shell_escape(&parent_str)));
            }
        }
        self.push(serial, local, remote)
    }

    pub fn push_path_with_control(
        &self,
        serial: &str,
        local: &Path,
        remote: &str,
        control: &JobControl,
    ) -> Result<String> {
        if let Some(parent) = Path::new(remote).parent() {
            let parent_str = parent.to_string_lossy();
            if !parent_str.is_empty() && parent_str != "/" {
                let _ = self.shell_with_control(
                    serial,
                    &format!("mkdir -p {}", shell_escape(&parent_str)),
                    control,
                );
            }
        }
        self.push_with_control(serial, local, remote, control)
    }

    pub fn scan_file(&self, serial: &str, remote_path: &str) -> Result<()> {
        // Trigger media scanner for a single file
        let uri = format!("file://{}", remote_path);
        let cmd = format!(
            "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d {}",
            shell_escape(&uri)
        );
        let _ = self.shell(serial, &cmd);
        Ok(())
    }

    pub fn scan_folder(&self, serial: &str, remote_folder: &str) -> Result<()> {
        // Best-effort: scan common media extensions by broadcasting on the folder path
        // and also try MEDIA_SCANNER_SCAN_FILE on the folder (works on some devices).
        let uri = format!("file://{}", remote_folder.trim_end_matches('/'));
        let cmd = format!(
            "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d {}",
            shell_escape(&uri)
        );
        let _ = self.shell(serial, &cmd);
        Ok(())
    }

    pub fn open_vcf(&self, serial: &str, remote_vcf: &str) -> Result<String> {
        // Try to open the vcf with VIEW intent
        let uri = format!("file://{}", remote_vcf);
        let cmd = format!(
            "am start -a android.intent.action.VIEW -t \"text/x-vcard\" -d {}",
            shell_escape(&uri)
        );
        self.shell(serial, &cmd)
    }

    pub fn content_query(&self, serial: &str, uri: &str) -> Result<String> {
        let cmd = format!("content query --uri {}", shell_escape(uri));
        self.shell(serial, &cmd)
    }

    pub fn content_query_with_control(
        &self,
        serial: &str,
        uri: &str,
        control: &JobControl,
    ) -> Result<String> {
        let cmd = format!("content query --uri {}", shell_escape(uri));
        self.shell_with_control(serial, &cmd, control)
    }

    pub fn start_server(&self) -> Result<String> {
        self.run(["start-server"])
    }

    pub fn version(&self) -> Result<String> {
        self.run(["version"])
    }
}

#[derive(Debug, Clone, Default)]
pub struct PullStats {
    pub files_pulled: u64,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct MdnsService {
    pub name: String,
    pub service_type: String,
    pub address: String,
}

fn pull_stats_from_output(out: std::process::Output, local: &Path) -> Result<PullStats> {
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let combined = format!("{}\n{}", stdout, stderr);
    // Parse "X files pulled, Y skipped. Z MB/s (A bytes in B)"
    let mut stats = PullStats::default();
    for line in combined.lines() {
        let line = line.trim();
        if line.contains("file") && line.contains("pulled") {
            stats.summary = line.to_string();
            let nums: Vec<u64> = line
                .split(|c: char| !c.is_ascii_digit())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse().ok())
                .collect();
            if !nums.is_empty() {
                stats.files_pulled = nums[0];
            }
        }
    }
    if !out.status.success() {
        // adb pull sometimes returns non-zero but still pulled some files; treat as warning
        if stats.files_pulled == 0 && !local.exists() {
            return Err(anyhow!("adb pull failed: {}", combined.trim()));
        }
        stats.summary = format!("{} (warnings)", combined.trim());
    }
    if stats.summary.is_empty() {
        stats.summary = combined.trim().to_string();
    }
    Ok(stats)
}

fn command_output_to_string(out: std::process::Output, args: &[&str]) -> Result<String> {
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let msg = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        Err(anyhow!("adb {:?} failed: {}", args, msg))
    }
}

fn parse_mdns_services(out: &str) -> Vec<MdnsService> {
    let mut services = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with("List of")
            || line.starts_with("adb:")
            || line.starts_with("error")
        {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0].trim_end_matches('.').to_string();
        let service_type = parts[1].trim_end_matches('.').to_string();
        let address = parts[2].to_string();
        if !address.contains(':') {
            continue;
        }
        services.push(MdnsService {
            name,
            service_type,
            address,
        });
    }
    services
}


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageInfo {
    pub name: String,
    pub path: String,
}

fn platform_adb(dir: PathBuf) -> PathBuf {
    if cfg!(windows) {
        dir.join("adb.exe")
    } else {
        dir.join("adb")
    }
}

fn push_candidate(out: &mut Vec<PathBuf>, seen: &mut Vec<PathBuf>, path: PathBuf) {
    if !path.is_file() {
        return;
    }
    let key = path.canonicalize().unwrap_or_else(|_| path.clone());
    if seen.iter().any(|s| s == &key) {
        return;
    }
    seen.push(key);
    out.push(path);
}

/// Candidate adb binaries, most capable first.
///
/// Official Google platform-tools (Android SDK) are listed before PATH because
/// distro packages can be built without adb's mDNS backend.
fn adb_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();

    // 1) Next to the executable (portable distribution).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            push_candidate(
                &mut out,
                &mut seen,
                platform_adb(dir.join("platform-tools")),
            );
            push_candidate(&mut out, &mut seen, platform_adb(dir.to_path_buf()));
        }
    }
    // 2) Current working directory.
    if let Ok(cwd) = std::env::current_dir() {
        push_candidate(&mut out, &mut seen, platform_adb(cwd.join("platform-tools")));
    }

    // 3) Official Android SDK locations.
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(root) = std::env::var_os(var) {
            push_candidate(
                &mut out,
                &mut seen,
                platform_adb(PathBuf::from(root).join("platform-tools")),
            );
        }
    }
    if let Some(home) = dirs::home_dir() {
        // Linux (Android Studio default), macOS, and a Windows-like layout.
        push_candidate(
            &mut out,
            &mut seen,
            platform_adb(home.join("Android").join("Sdk").join("platform-tools")),
        );
        push_candidate(
            &mut out,
            &mut seen,
            platform_adb(
                home.join("Library")
                    .join("Android")
                    .join("sdk")
                    .join("platform-tools"),
            ),
        );
        push_candidate(
            &mut out,
            &mut seen,
            platform_adb(
                home.join("AppData")
                    .join("Local")
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools"),
            ),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        push_candidate(
            &mut out,
            &mut seen,
            platform_adb(
                PathBuf::from(local)
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools"),
            ),
        );
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        push_candidate(
            &mut out,
            &mut seen,
            platform_adb(
                PathBuf::from(profile)
                    .join("AppData")
                    .join("Local")
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools"),
            ),
        );
    }

    // 4) PATH last.
    let which = if cfg!(windows) { "where" } else { "which" };
    if let Ok(o) = Command::new(which).arg("adb").output() {
        if o.status.success() {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                let p = PathBuf::from(line.trim());
                push_candidate(&mut out, &mut seen, p);
            }
        }
    }

    out
}

fn shell_escape(s: &str) -> String {
    // Simple single-quote escape for adb shell
    if s.is_empty() {
        return "''".to_string();
    }
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-:=@+".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn human_kb(kb: u64) -> String {
    const KB: f64 = 1024.0;
    let kb_f = kb as f64;
    if kb_f >= KB * KB {
        format!("{:.1} GB", kb_f / (KB * KB))
    } else if kb_f >= KB {
        format!("{:.1} MB", kb_f / KB)
    } else {
        format!("{} KB", kb)
    }
}

pub fn ensure_adb_ready(adb: &Adb) -> Result<String> {
    // start server to avoid first-call noise
    let _ = adb.start_server();
    adb.version()
}
