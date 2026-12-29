//! Update command (`mfl update`) and non-blocking background release check.
//!
//! Stores `{"last_checked_unix", "latest_version", "last_notified_unix"}` in
//! `$XDG_STATE_HOME/memflush/update.json` (fallback `~/.local/state/memflush/update.json`,
//! or `%LOCALAPPDATA%\memflush\update.json` on Windows). When the cache is older
//! than 24 hours, `mfl stats` and `mfl doctor` spawn a detached
//! `mfl __check-update` child process so CLI commands never wait on the network.
//! Update reminders print only to `stderr` and never appear in HTTP proxy output.

use crate::setup::find_binary_in_path;
use crate::ui::{Palette, did_you_mean};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Minimum seconds between background GitHub release API checks (24h).
pub const CHECK_INTERVAL_SECS: u64 = 86_400;

/// Minimum seconds between rate-limited `stderr` update reminders (24h).
pub const NOTIFY_INTERVAL_SECS: u64 = 86_400;

const RELEASES_LATEST_URL: &str = "https://api.github.com/repos/devxdh/memflush/releases/latest";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Cached update-check state persisted to `update.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateState {
    pub last_checked_unix: u64,
    pub latest_version: Option<String>,
    pub last_notified_unix: u64,
}

/// Detected installation source and matching upgrade command for `mfl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallMethod {
    pub label: &'static str,
    pub program: &'static str,
    pub args: Vec<&'static str>,
}

/// Returns true when the environment opted out of update checks and reminders.
pub fn is_opted_out() -> bool {
    let is_truthy = |name: &str| std::env::var_os(name).is_some_and(|v| v == "true" || v == "1");
    is_truthy("CI") || is_truthy("NO_UPDATE_NOTIFIER") || is_truthy("MEMFLUSH_NO_UPDATE_CHECK")
}

/// Resolves the update cache path (`$XDG_STATE_HOME/memflush/update.json` or fallback).
pub fn default_state_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("memflush").join("update.json");
    }

    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local_app)
                .join("memflush")
                .join("update.json");
        }
    }

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    match home {
        Some(h) => h
            .join(".local")
            .join("state")
            .join("memflush")
            .join("update.json"),
        None => std::env::temp_dir().join("memflush-update.json"),
    }
}

/// Parses a `vX.Y.Z` or `X.Y.Z` version string into `(major, minor, patch)`.
/// Pre-release suffixes (such as `-rc.1`) are rejected so reminders target stable releases only.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    if clean.contains('-') {
        return None;
    }
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns true when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Formats the single-line `stderr` update reminder.
pub fn format_notice(latest: &str, current: &str) -> String {
    let lat = latest.trim().strip_prefix('v').unwrap_or(latest.trim());
    let cur = current.trim().strip_prefix('v').unwrap_or(current.trim());
    format!("[mfl: v{lat} available (current: v{cur}) - run `mfl update`]")
}

/// Reads cached [`UpdateState`] from `path`, returning `None` if absent or malformed.
pub fn read_state(path: &Path) -> Option<UpdateState> {
    let content = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&content).ok()?;
    let last_checked_unix = val
        .get("last_checked_unix")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let latest_version = val
        .get("latest_version")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let last_notified_unix = val
        .get("last_notified_unix")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(UpdateState {
        last_checked_unix,
        latest_version,
        last_notified_unix,
    })
}

/// Atomically writes [`UpdateState`] to `path` (`0600` permissions on Unix).
pub fn write_state(path: &Path, state: &UpdateState) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let payload = json!({
        "last_checked_unix": state.last_checked_unix,
        "latest_version": state.latest_version,
        "last_notified_unix": state.last_notified_unix,
    });
    let bytes =
        serde_json::to_vec(&payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_extension(format!("json.tmp.{}.{}", std::process::id(), seq));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(&tmp_path)?;
    if let Err(e) = file.write_all(&bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    drop(file);
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

/// Pure decision helper returning the `stderr` reminder text when one should be emitted.
pub fn maybe_build_notice(
    state: &UpdateState,
    current: &str,
    now_unix: u64,
    rate_limited: bool,
) -> Option<String> {
    let latest = state.latest_version.as_deref()?;
    if !is_newer_version(current, latest) {
        return None;
    }
    if rate_limited && now_unix.saturating_sub(state.last_notified_unix) < NOTIFY_INTERVAL_SECS {
        return None;
    }
    Some(format_notice(latest, current))
}

/// Checks cached update state, prints a `stderr` reminder if outdated, and spawns
/// a detached background refresh when the cache is older than 24 hours.
pub fn check_and_notify(rate_limited: bool) {
    if is_opted_out() {
        return;
    }
    let path = default_state_path();
    let now = now_unix();
    let current = env!("CARGO_PKG_VERSION");
    let mut state = read_state(&path).unwrap_or_default();

    if let Some(ref notice) = maybe_build_notice(&state, current, now, rate_limited) {
        eprintln!("{notice}");
        if rate_limited {
            state.last_notified_unix = now;
            let _ = write_state(&path, &state);
        }
    }

    if now.saturating_sub(state.last_checked_unix) >= CHECK_INTERVAL_SECS {
        // Record the attempt before spawning so concurrent commands do not fan out.
        state.last_checked_unix = now;
        let _ = write_state(&path, &state);
        spawn_background_check();
    }
}

/// Internal hidden command (`mfl __check-update`) executed detached in the background.
pub fn run_background_check() -> i32 {
    if is_opted_out() {
        return 0;
    }
    let path = default_state_path();
    let now = now_unix();
    let mut state = read_state(&path).unwrap_or_default();
    state.last_checked_unix = now;

    if let Some(latest) = fetch_latest_release_version() {
        state.latest_version = Some(latest);
        state.last_checked_unix = now;
        let _ = write_state(&path, &state);
    }
    0
}

/// Detects whether `exe` came from Homebrew, Cargo, or the official install script.
pub fn detect_install_method(exe: &Path) -> InstallMethod {
    let exe_str = exe.to_string_lossy();
    if exe_str.contains("Cellar") || exe_str.contains("linuxbrew") || exe_str.contains("homebrew") {
        InstallMethod {
            label: "Homebrew",
            program: "brew",
            args: vec!["upgrade", "devxdh/tap/mfl"],
        }
    } else if exe_str.contains(".cargo") {
        InstallMethod {
            label: "Cargo",
            program: "cargo",
            args: vec!["install", "memflush", "--locked"],
        }
    } else {
        #[cfg(unix)]
        {
            InstallMethod {
                label: "install.sh",
                program: "sh",
                args: vec![
                    "-c",
                    "curl -fsSL https://raw.githubusercontent.com/devxdh/memflush/main/install.sh | sh",
                ],
            }
        }
        #[cfg(not(unix))]
        {
            InstallMethod {
                label: "install.ps1",
                program: "powershell",
                args: vec![
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    "irm https://raw.githubusercontent.com/devxdh/memflush/main/install.ps1 | iex",
                ],
            }
        }
    }
}

/// Updates `mfl` using the detected package manager or official installer script,
/// then restarts the background user service if it is currently running.
pub fn run_update(args: &[String]) -> Result<(), String> {
    let mut dry_run = false;
    let mut no_restart = false;
    for arg in args {
        match arg.as_str() {
            "--dry-run" | "--check" => dry_run = true,
            "--no-restart" => no_restart = true,
            "--help" | "-h" => {
                println!(
                    "Usage: mfl update [--dry-run] [--no-restart]\n  \
                     (alias: `mfl upgrade`)\n\n\
                     Detects how mfl was installed (Homebrew, Cargo, or installer script),\n\
                     runs the matching upgrade command, and restarts the background proxy\n\
                     service if it is currently running."
                );
                return Ok(());
            }
            other => {
                let flags = ["--dry-run", "--check", "--no-restart", "--help"];
                let hint = did_you_mean(other, &flags)
                    .map(|sug| format!(" Did you mean '{sug}'?"))
                    .unwrap_or_default();
                return Err(format!("unknown option '{other}' for update.{hint}"));
            }
        }
    }

    let exe = std::env::current_exe().unwrap_or_default();
    let method = detect_install_method(&exe);
    let active_service = if no_restart {
        None
    } else {
        detect_active_service()
    };

    if dry_run {
        println!(
            "[dry-run] detected {} ({}) -> {} {}",
            method.label,
            exe.display(),
            method.program,
            method.args.join(" ")
        );
        if let Some(backend) = active_service {
            println!("[dry-run] then restart running service ({backend})");
        }
        return Ok(());
    }

    let p = Palette::for_stdout(false);
    let old_version = env!("CARGO_PKG_VERSION");
    println!(
        "{}Updating mfl v{} via {}:{} {} {}",
        p.bold,
        old_version,
        method.label,
        p.reset,
        method.program,
        method.args.join(" ")
    );

    // Stream output directly so Cargo builds and installer scripts show live progress.
    let status = Command::new(method.program)
        .args(&method.args)
        .status()
        .map_err(|e| format!("failed to run '{}': {e}", method.program))?;
    if !status.success() {
        let code = status.code().unwrap_or(1);
        return Err(format!(
            "failed to update mfl via {} (exit {code})",
            method.label
        ));
    }

    let new_mfl = find_binary_in_path("mfl").unwrap_or(exe);
    let new_version = Command::new(&new_mfl)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().strip_prefix("mfl ").map(str::to_string));

    match new_version.as_deref() {
        Some(v) if v != old_version => {
            println!(
                "{} Updated mfl via {}: v{old_version} -> v{v}",
                p.ok(),
                method.label
            );
        }
        Some(v) => {
            println!("{} mfl is already up to date (v{v}).", p.ok());
        }
        None => {
            println!("{} Updated mfl via {}.", p.ok(), method.label);
        }
    }

    let version_changed = new_version.as_deref() != Some(old_version);
    if version_changed && let Some(backend) = active_service {
        match restart_service(backend) {
            Ok(()) => println!("  {:<8} restarted ({backend})", "proxy"),
            Err(e) => eprintln!("warning: binary upgraded, but failed to restart service: {e}"),
        }
    }

    Ok(())
}

fn spawn_background_check() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe);
    cmd.arg("__check-update")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Detach so parent commands exit without waiting on network I/O.
    let _ = cmd.spawn();
}

fn fetch_latest_release_version() -> Option<String> {
    // A short global timeout is fine for this small JSON fetch (never used on proxy SSE routes).
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();
    let mut resp = agent
        .get(RELEASES_LATEST_URL)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "memflush-update-check")
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    let val: Value = serde_json::from_str(&body).ok()?;
    let tag = val.get("tag_name").and_then(Value::as_str)?;
    let normalized = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
    parse_semver(normalized)?;
    Some(normalized.to_string())
}

fn detect_active_service() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        let ok = Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", "memflush.service"])
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Some("systemd");
        }
    }
    #[cfg(target_os = "macos")]
    {
        let ok = Command::new("launchctl")
            .args(["list", "io.github.devxdh.memflush"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Some("launchd");
        }
    }
    None
}

fn restart_service(backend: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if backend == "systemd" {
        let out = Command::new("systemctl")
            .args(["--user", "restart", "memflush.service"])
            .output()
            .map_err(|e| format!("run systemctl: {e}"))?;
        if !out.status.success() {
            let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if detail.is_empty() {
                format!("systemctl restart exited with {}", out.status)
            } else {
                detail
            });
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if backend == "launchd" {
        let home = crate::setup::home_dir()?;
        let plist_path = home
            .join("Library")
            .join("LaunchAgents")
            .join("io.github.devxdh.memflush.plist");
        let plist = plist_path.to_string_lossy();
        let _ = Command::new("launchctl")
            .args(["unload", "-w", &plist])
            .output();
        let out = Command::new("launchctl")
            .args(["load", "-w", &plist])
            .output()
            .map_err(|e| format!("run launchctl: {e}"))?;
        if !out.status.success() {
            let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if detail.is_empty() {
                format!("launchctl load exited with {}", out.status)
            } else {
                detail
            });
        }
        return Ok(());
    }
    let _ = backend;
    Ok(())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
