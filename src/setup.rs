//! Interactive/scriptable `mfl setup`, `mfl doctor`, and `mfl uninstall`.
//!
//! Strictly API-key / BYOK only: never reads, logs, or overwrites consumer OAuth tokens
//! (`~/.claude/.credentials.json`, `~/.codex/auth.json`, Keychain, etc.).

use crate::config::{
    BackupEntry, DEFAULT_BASE_HOST_URL, Harness, PatchOptions, Upstream, atomic_write, backup_file,
    load_manifest, patch_harness, save_manifest, unpatch_harness, utc_timestamp_compact,
};
use crate::mask::MaskConfig;
use crate::proxy::{ProxyServer, Upstreams};
use crate::stats::{
    RateSpec, default_stats_path, load_stats_from_path, render_json, render_share_card,
    render_stats_card, render_svg_card, reset_stats_at, write_card_file,
};
use crate::ui::Palette;
use serde_json::json;
use std::collections::HashMap;
use std::io::{self, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Options passed to `mfl init` (alias: `mfl setup`).
#[derive(Debug, Clone)]
pub struct SetupArgs {
    pub harness: Option<Harness>,
    pub upstream: Option<Upstream>,
    pub env_key: Option<String>,
    pub model: Option<String>,
    pub provider_id: String,
    pub host_url: String,
    pub dry_run: bool,
    pub yes: bool,
    pub skip_smoke: bool,
    pub start_service: bool,
    pub verbose: bool,
    pub context_window: u64,
    pub max_tokens: u64,
}

impl Default for SetupArgs {
    fn default() -> Self {
        Self {
            harness: None,
            upstream: None,
            env_key: None,
            model: None,
            provider_id: "memflush".to_string(),
            host_url: DEFAULT_BASE_HOST_URL.to_string(),
            dry_run: false,
            yes: false,
            skip_smoke: false,
            start_service: true,
            verbose: false,
            context_window: 128_000,
            max_tokens: 8_192,
        }
    }
}

/// Returns the user's home directory (`HOME` on Unix, `USERPROFILE` on Windows).
pub fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "HOME / USERPROFILE environment variable is not set".to_string())
}

/// Searches `PATH` for an executable matching `name`.
pub fn find_binary_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let c = dir.join(format!("{name}.{ext}"));
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

/// Probes each supported agent to see whether its binary or config file exists.
pub fn detect_installed_harnesses(home: &Path) -> Vec<(Harness, Option<PathBuf>, bool)> {
    Harness::ALL
        .iter()
        .map(|&h| {
            let bin = h.binary_names().iter().find_map(|b| find_binary_in_path(b));
            let cfg_exists = h.config_path(home).is_file();
            (h, bin, cfg_exists)
        })
        .collect()
}

/// Calls `GET /__memflush/stats` with a short timeout to check if `mfl` is running.
pub fn check_proxy_health(host_url: &str) -> Result<serde_json::Value, String> {
    let url = format!("{}/__memflush/stats", host_url.trim_end_matches('/'));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .into();
    let mut resp = agent
        .get(&url)
        .call()
        .map_err(|e| format!("proxy unreachable at {url}: {e}"))?;
    if resp.status().as_u16() != 200 {
        return Err(format!(
            "proxy health returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let body: String = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("read proxy health body: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("parse proxy health json: {e}"))
}

fn check_opencode_jsonc_guard(home: &Path, h: Harness) -> Option<PathBuf> {
    if h == Harness::OpenCode {
        let jsonc = home.join(".config").join("opencode").join("opencode.jsonc");
        if jsonc.is_file() {
            return Some(jsonc);
        }
    }
    None
}

fn default_upstream_for(h: Harness) -> Upstream {
    match h {
        Harness::Claude => Upstream::Anthropic,
        Harness::Codex | Harness::Pi | Harness::OpenCode | Harness::Hermes | Harness::OpenClaw => {
            Upstream::OpenAi
        }
    }
}

fn prompt_yes_no(question: &str) -> bool {
    print!("{question} [y/N]: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn env_is_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.trim().is_empty())
}

fn key_status_for(upstream: Upstream, env_key_override: Option<&str>) -> (&'static str, bool) {
    if let Some(ov) = env_key_override {
        let ok = env_is_set(ov);
        // Return static label when it matches a known variable name, else display separately.
        let known = match ov {
            "ANTHROPIC_API_KEY" => "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN" => "ANTHROPIC_AUTH_TOKEN",
            "OPENAI_API_KEY" => "OPENAI_API_KEY",
            "GROQ_API_KEY" => "GROQ_API_KEY",
            "OPENROUTER_API_KEY" => "OPENROUTER_API_KEY",
            _ => "API_KEY",
        };
        return (known, ok);
    }
    match upstream {
        Upstream::Anthropic => {
            if env_is_set("ANTHROPIC_AUTH_TOKEN") {
                ("ANTHROPIC_AUTH_TOKEN", true)
            } else {
                ("ANTHROPIC_API_KEY", env_is_set("ANTHROPIC_API_KEY"))
            }
        }
        Upstream::OpenAi => ("OPENAI_API_KEY", env_is_set("OPENAI_API_KEY")),
        Upstream::Groq => ("GROQ_API_KEY", env_is_set("GROQ_API_KEY")),
        Upstream::OpenRouter => ("OPENROUTER_API_KEY", env_is_set("OPENROUTER_API_KEY")),
    }
}

fn harness_config_status(home: &Path, h: Harness, exists: bool) -> &'static str {
    if !exists {
        return "new";
    }
    let path = h.config_path(home);
    let wired = std::fs::read_to_string(&path)
        .map(|s| s.contains("127.0.0.1:") || s.contains("memflush"))
        .unwrap_or(false);
    if wired { "configured" } else { "existing" }
}

/// Runs `mfl init`: shows detected agents and key status, starts the background
/// service by default (unless `--no-start` or `--dry-run`), patches configs
/// safely, and prints a tight 3-line summary.
pub fn run_setup(args: SetupArgs) -> Result<(), String> {
    let home = home_dir()?;
    let detected = detect_installed_harnesses(&home);

    let known_vars = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "OPENAI_API_KEY",
        "GROQ_API_KEY",
        "OPENROUTER_API_KEY",
    ];
    let present_keys: Vec<&str> = known_vars.into_iter().filter(|v| env_is_set(v)).collect();

    let found: Vec<(Harness, bool)> = detected
        .iter()
        .filter(|(_, bin, cfg)| bin.is_some() || *cfg)
        .map(|(h, _, cfg)| (*h, *cfg))
        .collect();

    let targets: Vec<Harness> = match args.harness {
        Some(h) => {
            let cfg_exists = h.config_path(&home).is_file();
            let upstream = args.upstream.unwrap_or_else(|| default_upstream_for(h));
            let (k_label, k_ok) = key_status_for(upstream, args.env_key.as_deref());
            let k_name = args.env_key.as_deref().unwrap_or(k_label);
            let cfg_state = harness_config_status(&home, h, cfg_exists);
            println!(
                "  {:<8} {:<11} {k_name}: {}",
                h.as_str(),
                cfg_state,
                if k_ok { "set" } else { "missing" }
            );
            vec![h]
        }
        None => {
            if found.is_empty() {
                println!("No supported coding agents detected.");
                println!("Specify one: mfl init <claude|codex|pi|opencode|hermes|openclaw>");
                return Ok(());
            }
            println!("Detected agents:");
            for (h, cfg_exists) in &found {
                let upstream = args.upstream.unwrap_or_else(|| default_upstream_for(*h));
                let (k_label, k_ok) = key_status_for(upstream, args.env_key.as_deref());
                let k_name = args.env_key.as_deref().unwrap_or(k_label);
                let cfg_state = harness_config_status(&home, *h, *cfg_exists);
                println!(
                    "  {:<8} {:<11} {k_name}: {}",
                    h.as_str(),
                    cfg_state,
                    if k_ok { "set" } else { "missing" }
                );
            }
            if args.yes || args.dry_run {
                found.iter().map(|(h, _)| *h).collect()
            } else {
                println!();
                let mut picked = Vec::new();
                for (h, _) in &found {
                    let upstream = args.upstream.unwrap_or_else(|| default_upstream_for(*h));
                    let (k_label, k_ok) = key_status_for(upstream, args.env_key.as_deref());
                    let k_name = args.env_key.as_deref().unwrap_or(k_label);
                    let prompt = if !k_ok {
                        format!("Configure {} ({k_name} is missing)?", h.as_str())
                    } else {
                        format!("Configure {}?", h.as_str())
                    };
                    if prompt_yes_no(&prompt) {
                        picked.push(*h);
                    }
                }
                picked
            }
        }
    };

    if targets.is_empty() {
        println!("Nothing selected. No changes made.");
        return Ok(());
    }

    // Check proxy status; optionally install & start user service quietly with --start.
    let mut proxy_line = None;
    match check_proxy_health(&args.host_url) {
        Ok(_) => {
            proxy_line = Some(format!("running on {}", args.host_url));
            println!("  {:<8} running on {}", "proxy", args.host_url);
        }
        Err(_) if args.start_service && !args.dry_run => {
            let port = parse_port_from_url(&args.host_url).unwrap_or(8787);
            run_service("install", port, 55_000, 30)?;
            proxy_line = Some(format!("http://127.0.0.1:{port}"));
        }
        Err(err) => {
            if err.contains("HTTP 404") {
                println!(
                    "  {:<8} port conflict at {} (try --host-url http://127.0.0.1:8788)",
                    "proxy", args.host_url
                );
            } else if !args.dry_run {
                println!(
                    "  {:<8} not running (start with: mfl start or mfl init)",
                    "proxy"
                );
            }
        }
    }

    let mut manifest = load_manifest(&home);
    let mut configured = Vec::new();
    let mut missing_keys: Vec<String> = Vec::new();

    for h in targets {
        if let Some(jsonc) = check_opencode_jsonc_guard(&home, h) {
            println!(
                "  {:<8} skipped (JSONC comments in {})",
                h.as_str(),
                jsonc.display()
            );
            continue;
        }
        let upstream = args.upstream.unwrap_or_else(|| default_upstream_for(h));
        let (k_label, k_ok) = key_status_for(upstream, args.env_key.as_deref());
        let env_key = args.env_key.clone().unwrap_or_else(|| k_label.to_string());
        let model = args
            .model
            .clone()
            .unwrap_or_else(|| upstream.default_model().to_string());

        let opts = PatchOptions {
            host_url: args.host_url.clone(),
            upstream,
            env_key: env_key.clone(),
            model: model.clone(),
            provider_id: args.provider_id.clone(),
            context_window: args.context_window,
            max_tokens: args.max_tokens,
        };

        let cfg_path = h.config_path(&home);
        let existed = cfg_path.is_file();
        let existing = if existed {
            Some(
                std::fs::read_to_string(&cfg_path)
                    .map_err(|e| format!("read {}: {e}", cfg_path.display()))?,
            )
        } else {
            None
        };

        let (new_content, notes) = patch_harness(h, existing.as_deref(), &opts)?;

        if args.dry_run {
            let warn = if !k_ok {
                format!(" (warn: {env_key} missing)")
            } else {
                String::new()
            };
            println!("\n[dry-run] {} -> {}{warn}", h.as_str(), cfg_path.display());
            if args.verbose {
                for n in &notes {
                    println!("  {n}");
                }
            }
            print!("{new_content}");
            if !k_ok && !missing_keys.contains(&env_key) {
                missing_keys.push(env_key);
            }
            continue;
        }

        if !k_ok {
            println!(
                "  {:<8} warning: {env_key} is unset (agent will need it exported)",
                h.as_str()
            );
            if !missing_keys.contains(&env_key) {
                missing_keys.push(env_key.clone());
            }
        }

        let bak_path = backup_file(&cfg_path)?;
        atomic_write(&cfg_path, new_content.as_bytes())?;
        manifest.entries.insert(
            h.as_str().to_string(),
            BackupEntry {
                config_path: cfg_path.display().to_string(),
                backup_path: bak_path.as_ref().map(|p| p.display().to_string()),
                existed_before: existed,
                timestamp_utc: utc_timestamp_compact(),
                provider_id: args.provider_id.clone(),
            },
        );
        let bak_note = match (&bak_path, args.verbose) {
            (Some(bak), true) => format!(" (backup: {})", bak.display()),
            (Some(_), false) => " (backup saved)".to_string(),
            (None, _) => String::new(),
        };
        println!(
            "  {:<8} configured -> {}{bak_note}",
            h.as_str(),
            cfg_path.display()
        );
        if args.verbose {
            for n in &notes {
                println!("    {n}");
            }
        }
        configured.push((h, upstream, env_key, model));
    }

    if args.dry_run {
        if !missing_keys.is_empty() {
            println!("\nNext: export {}=... && mfl smoke", missing_keys[0]);
        } else if !present_keys.is_empty() {
            println!("\nNext: mfl init && mfl smoke");
        } else {
            println!("\nNext: mfl init");
        }
        return Ok(());
    }

    if !configured.is_empty() {
        save_manifest(&home, &manifest)?;
    }

    let mut smoke_skipped = false;
    if !args.skip_smoke && !configured.is_empty() {
        for (h, upstream, env_key, model) in &configured {
            if !env_is_set(env_key) {
                smoke_skipped = true;
                continue;
            }
            match run_live_smoke(&args.host_url, *upstream, env_key, model) {
                Ok(msg) => println!("  {:<8} smoke pass ({msg})", h.as_str()),
                Err(err) => println!("  {:<8} smoke fail ({err})", h.as_str()),
            }
        }
    }

    if !configured.is_empty() {
        let names: Vec<&str> = configured.iter().map(|(h, _, _, _)| h.as_str()).collect();
        let next_cmd = if smoke_skipped && !missing_keys.is_empty() {
            format!("export {}=... && mfl smoke", missing_keys[0])
        } else if smoke_skipped {
            "mfl doctor".to_string()
        } else {
            "mfl stats".to_string()
        };
        let proxy_summary = proxy_line.unwrap_or_else(|| args.host_url.clone());
        println!("\nDone:");
        println!("  agents   {}", names.join(", "));
        println!("  proxy    {proxy_summary}");
        println!("  next     {next_cmd}");
    }

    Ok(())
}

fn parse_port_from_url(url: &str) -> Option<u16> {
    let after_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host_port = after_scheme.split('/').next()?;
    host_port
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
}

/// Installs, starts, stops, inspects, or removes the user background service
/// (`systemd --user` on Linux, `launchd` on macOS).
pub fn run_service(
    action: &str,
    port: u16,
    cliff_tokens: usize,
    flush_cooldown_turns: usize,
) -> Result<(), String> {
    let home = home_dir()?;
    let bin = std::env::current_exe().map_err(|e| format!("locate mfl binary: {e}"))?;

    #[cfg(target_os = "linux")]
    {
        let unit_dir = home.join(".config").join("systemd").join("user");
        let unit_path = unit_dir.join("memflush.service");
        match action {
            "install" => {
                std::fs::create_dir_all(&unit_dir)
                    .map_err(|e| format!("create {}: {e}", unit_dir.display()))?;
                let unit = format!(
                    "[Unit]\n\
Description=memflush local HTTP proxy for API-key coding agents\n\
After=network-online.target\n\n\
[Service]\n\
Type=simple\n\
ExecStart={bin} serve --port {port} --cliff-tokens {cliff_tokens} --flush-cooldown-turns {flush_cooldown_turns}\n\
Restart=on-failure\n\
RestartSec=2\n\n\
[Install]\n\
WantedBy=default.target\n",
                    bin = bin.display(),
                );
                atomic_write(&unit_path, unit.as_bytes())?;
                run_checked("systemctl", &["--user", "daemon-reload"])?;
                run_checked(
                    "systemctl",
                    &["--user", "enable", "--now", "memflush.service"],
                )?;
                println!(
                    "  {:<8} started on http://127.0.0.1:{port} (systemd)",
                    "proxy"
                );
                Ok(())
            }
            "start" => run_checked("systemctl", &["--user", "start", "memflush.service"]),
            "stop" => run_checked("systemctl", &["--user", "stop", "memflush.service"]),
            "status" => {
                let out = Command::new("systemctl")
                    .args(["--user", "status", "memflush.service", "--no-pager"])
                    .output()
                    .map_err(|e| format!("run systemctl: {e}"))?;
                print!("{}", String::from_utf8_lossy(&out.stdout));
                eprint!("{}", String::from_utf8_lossy(&out.stderr));
                Ok(())
            }
            "uninstall" => {
                let _ = Command::new("systemctl")
                    .args(["--user", "disable", "--now", "memflush.service"])
                    .output();
                if unit_path.is_file() {
                    std::fs::remove_file(&unit_path)
                        .map_err(|e| format!("remove {}: {e}", unit_path.display()))?;
                }
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .output();
                println!("Uninstalled memflush.service");
                Ok(())
            }
            other => Err(format!(
                "unknown service action '{other}' (expected: install, start, stop, status, uninstall)"
            )),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let agents_dir = home.join("Library").join("LaunchAgents");
        let plist_path = agents_dir.join("io.github.devxdh.memflush.plist");
        let log_path = home.join(".config").join("memflush").join("memflush.log");
        match action {
            "install" => {
                std::fs::create_dir_all(&agents_dir)
                    .map_err(|e| format!("create {}: {e}", agents_dir.display()))?;
                if let Some(p) = log_path.parent() {
                    std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                let plist = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n\
  <key>Label</key><string>io.github.devxdh.memflush</string>\n\
  <key>ProgramArguments</key><array>\n\
    <string>{bin}</string><string>serve</string>\n\
    <string>--port</string><string>{port}</string>\n\
    <string>--cliff-tokens</string><string>{cliff_tokens}</string>\n\
    <string>--flush-cooldown-turns</string><string>{flush_cooldown_turns}</string>\n\
  </array>\n\
  <key>RunAtLoad</key><true/>\n\
  <key>KeepAlive</key><true/>\n\
  <key>StandardErrorPath</key><string>{log}</string>\n\
</dict></plist>\n",
                    bin = bin.display(),
                    log = log_path.display(),
                );
                atomic_write(&plist_path, plist.as_bytes())?;
                let _ = run_checked("launchctl", &["load", "-w", &plist_path.to_string_lossy()]);
                println!(
                    "  {:<8} started on http://127.0.0.1:{port} (launchd)",
                    "proxy"
                );
                Ok(())
            }
            "start" => run_checked("launchctl", &["load", "-w", &plist_path.to_string_lossy()]),
            "stop" => run_checked("launchctl", &["unload", &plist_path.to_string_lossy()]),
            "status" => {
                let out = Command::new("launchctl")
                    .args(["list", "io.github.devxdh.memflush"])
                    .output()
                    .map_err(|e| format!("run launchctl: {e}"))?;
                print!("{}", String::from_utf8_lossy(&out.stdout));
                eprint!("{}", String::from_utf8_lossy(&out.stderr));
                Ok(())
            }
            "uninstall" => {
                let _ = Command::new("launchctl")
                    .args(["unload", "-w", &plist_path.to_string_lossy()])
                    .output();
                if plist_path.is_file() {
                    std::fs::remove_file(&plist_path)
                        .map_err(|e| format!("remove {}: {e}", plist_path.display()))?;
                }
                println!("Uninstalled launchd agent io.github.devxdh.memflush");
                Ok(())
            }
            other => Err(format!(
                "unknown service action '{other}' (expected: install, start, stop, status, uninstall)"
            )),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (home, bin, action, port, cliff_tokens, flush_cooldown_turns);
        Err("`mfl service` is supported on Linux (systemd --user) and macOS (launchd). On Windows, run `mfl serve` directly.".to_string())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_checked(cmd: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run {cmd}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            return Err(format!(
                "{cmd} {} exited with {}",
                args.join(" "),
                out.status
            ));
        }
        return Err(format!("{cmd} {} failed: {detail}", args.join(" ")));
    }
    Ok(())
}

fn run_live_smoke(
    host_url: &str,
    upstream: Upstream,
    env_key: &str,
    model: &str,
) -> Result<String, String> {
    let secret = std::env::var(env_key).map_err(|_| format!("{env_key} not set"))?;
    if secret.trim().is_empty() {
        return Err(format!("{env_key} is empty"));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();

    let base = host_url.trim_end_matches('/');
    let (url, body, is_anthropic) = match upstream {
        Upstream::Anthropic => (
            format!("{base}/v1/messages"),
            json!({
                "model": model,
                "max_tokens": 16,
                "stream": true,
                "messages": [{ "role": "user", "content": "Say OK" }]
            }),
            true,
        ),
        _ => (
            format!("{}/chat/completions", upstream.local_openai_base_url(base)),
            json!({
                "model": model,
                "max_tokens": 16,
                "stream": true,
                "messages": [{ "role": "user", "content": "Say OK" }]
            }),
            false,
        ),
    };

    let payload = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let mut rb = agent.post(&url).header("content-type", "application/json");
    if is_anthropic {
        rb = rb.header("anthropic-version", "2023-06-01");
        if env_key == "ANTHROPIC_AUTH_TOKEN" {
            rb = rb.header("authorization", &format!("Bearer {secret}"));
        } else {
            rb = rb.header("x-api-key", &secret);
        }
    } else {
        rb = rb.header("authorization", &format!("Bearer {secret}"));
    }
    let mut resp = rb.send(payload.as_slice()).map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().unwrap_or_default();
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    let has_sse = text.contains("data:");
    Ok(format!("HTTP 200 (stream_data={has_sse})"))
}

/// Prints a quick health report: binary location, proxy status, API key presence
/// (never values), agent wiring, managed backups, and suggested next commands.
pub fn run_doctor(host_url: &str, no_color: bool) -> Result<(), String> {
    let home = home_dir()?;
    let p = Palette::for_stdout(no_color);
    println!(
        "{}{}mfl doctor{} (v{})",
        p.bold,
        p.cyan,
        p.reset,
        env!("CARGO_PKG_VERSION")
    );
    let on_path = find_binary_in_path("mfl").is_some();
    println!(
        "  {} binary: {} (on PATH: {})",
        if on_path { p.ok() } else { p.warn() },
        std::env::current_exe()
            .map(|b| b.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string()),
        if on_path {
            "yes"
        } else {
            "no - add ~/.local/bin to PATH"
        }
    );

    let proxy_up = match check_proxy_health(host_url) {
        Ok(stats) => {
            println!(
                "  {} proxy: {host_url} (cliff_tokens={}, cooldown={}t, sessions={}, fail_opens={}, bypass={})",
                p.ok(),
                stats
                    .get("cliff_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("flush_cooldown_turns")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("active_sessions")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("fail_opens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("bypass")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            );
            true
        }
        Err(e) if e.contains("HTTP 404") => {
            println!(
                "  {} proxy: PORT CONFLICT ({host_url} answered HTTP 404 on /__memflush/stats - another proxy is bound here)",
                p.warn()
            );
            false
        }
        Err(_) => {
            println!(
                "  {} proxy: NOT RUNNING at {host_url} (run `mfl start` or `mfl init`)",
                p.warn()
            );
            false
        }
    };

    let stats_path = default_stats_path();
    let lifetime = load_stats_from_path(&stats_path, None, None);
    if lifetime.requests > 0 {
        println!(
            "  {} stats: {} reqs recorded, {} flushes ({} free), {:.1}% payload cut (`mfl stats`)",
            p.ok(),
            lifetime.requests,
            lifetime.flushes + lifetime.free_flushes,
            lifetime.free_flushes,
            lifetime.payload_cut_pct()
        );
    }

    println!(
        "\n{}API key env vars{} (presence only, values never printed):",
        p.bold, p.reset
    );
    let env_vars = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "OPENAI_API_KEY",
        "GROQ_API_KEY",
        "OPENROUTER_API_KEY",
    ];
    let mut any_key = false;
    for var in env_vars {
        let set = std::env::var(var).is_ok_and(|v| !v.trim().is_empty());
        if set {
            any_key = true;
        }
        println!(
            "  {} {var:22}: {}",
            if set { p.ok() } else { p.skip() },
            if set { "set" } else { "unset" }
        );
    }
    if std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty())
        && std::env::var("ANTHROPIC_AUTH_TOKEN").is_ok_and(|v| !v.trim().is_empty())
    {
        println!(
            "  {} both ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN are set. Claude Code prioritizes ANTHROPIC_AUTH_TOKEN.",
            p.warn()
        );
    }

    println!("\n{}Harnesses:{}", p.bold, p.reset);
    for (h, bin, cfg) in detect_installed_harnesses(&home) {
        let cfg_path = h.config_path(&home);
        let wired = if cfg {
            std::fs::read_to_string(&cfg_path)
                .map(|s| s.contains("127.0.0.1:") || s.contains("memflush"))
                .unwrap_or(false)
        } else {
            false
        };
        let (tag, state) = if wired {
            (p.ok(), "wired")
        } else if cfg || bin.is_some() {
            (p.warn(), "unconfigured")
        } else {
            (p.skip(), "not installed")
        };
        println!(
            "  {} {:8}: bin={} config={} ({})",
            tag,
            h.as_str(),
            if bin.is_some() { "found" } else { "missing" },
            state,
            cfg_path.display()
        );
    }

    let manifest = load_manifest(&home);
    if !manifest.entries.is_empty() {
        println!(
            "\n{}Managed backups{} ({}):",
            p.bold,
            p.reset,
            manifest.entries.len()
        );
        for (name, e) in &manifest.entries {
            println!(
                "  {:8}: {} (backup={})",
                name,
                e.config_path,
                e.backup_path
                    .as_deref()
                    .unwrap_or("none (created by memflush)")
            );
        }
    }

    if let Ok(out) = Command::new("systemctl")
        .args(["--user", "is-active", "memflush.service"])
        .output()
    {
        let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !state.is_empty() {
            println!("\nsystemd user service (memflush.service): {state}");
        }
    }

    println!("\n{}Next steps:{}", p.bold, p.reset);
    if !proxy_up {
        println!("  mfl init                 # start background service and wire detected agents");
    }
    if any_key {
        println!("  mfl smoke                # verify local proxy + live TLS/SSE upstream");
    } else {
        println!(
            "  mfl smoke --offline      # verify local proxy routes without API keys (or pass --env-file .env)"
        );
    }
    println!("  mfl stats                # view local savings summary and cache hit rate");

    Ok(())
}

/// Options passed to `mfl stats`.
#[derive(Debug, Clone)]
pub struct StatsArgs {
    pub provider: Option<String>,
    pub since_secs: Option<u64>,
    pub since_label: Option<String>,
    pub rate: RateSpec,
    pub host_url: String,
    pub show_live: bool,
    pub json: bool,
    pub share: bool,
    pub card: bool,
    pub svg: bool,
    pub out_path: Option<PathBuf>,
    pub reset: bool,
    pub no_color: bool,
}

impl Default for StatsArgs {
    fn default() -> Self {
        Self {
            provider: None,
            since_secs: None,
            since_label: None,
            rate: RateSpec::default(),
            host_url: DEFAULT_BASE_HOST_URL.to_string(),
            show_live: true,
            json: false,
            share: false,
            card: false,
            svg: false,
            out_path: None,
            reset: false,
            no_color: false,
        }
    }
}

/// Prints local savings as a terminal card, Markdown snippet, JSON, or SVG/PNG card.
pub fn run_stats(args: StatsArgs) -> Result<(), String> {
    let path = default_stats_path();
    if args.reset {
        let removed = reset_stats_at(&path).map_err(|e| format!("reset stats: {e}"))?;
        if removed {
            println!("Reset stats ledger at {}", path.display());
        } else {
            println!("No stats ledger found at {}", path.display());
        }
        return Ok(());
    }

    let cutoff = args.since_secs.map(|w| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        now.saturating_sub(w)
    });
    let stats = load_stats_from_path(&path, args.provider.as_deref(), cutoff);
    let live = if args.show_live {
        check_proxy_health(&args.host_url).ok()
    } else {
        None
    };

    if args.card || args.svg {
        let svg = render_svg_card(
            &stats,
            args.provider.as_deref(),
            args.since_label.as_deref(),
            &args.rate,
        );
        let (written, fell_back) = write_card_file(&svg, args.out_path.as_deref(), args.svg)?;
        if fell_back {
            println!(
                "Saved SVG card to {} (no local PNG rasterizer like rsvg-convert/magick found)",
                written.display()
            );
        } else {
            println!("Saved stats card to {}", written.display());
        }
        return Ok(());
    }

    if args.json {
        let val = render_json(&stats, &args.rate, live.as_ref());
        println!(
            "{}",
            serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".to_string())
        );
        return Ok(());
    }

    if args.share {
        print!(
            "{}",
            render_share_card(
                &stats,
                args.provider.as_deref(),
                args.since_label.as_deref(),
                &args.rate,
            )
        );
        return Ok(());
    }

    let color = !Palette::for_stdout(args.no_color).bold.is_empty();
    print!(
        "{}",
        render_stats_card(
            &stats,
            args.provider.as_deref(),
            args.since_label.as_deref(),
            &args.rate,
            live.as_ref(),
            color,
        )
    );
    Ok(())
}

/// Options passed to `mfl smoke`.
#[derive(Debug, Clone)]
pub struct SmokeArgs {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub host_url: String,
    pub env_file: Option<PathBuf>,
    pub require_daemon: bool,
    pub offline_only: bool,
    pub no_color: bool,
}

impl Default for SmokeArgs {
    fn default() -> Self {
        Self {
            provider: None,
            model: None,
            host_url: DEFAULT_BASE_HOST_URL.to_string(),
            env_file: None,
            require_daemon: false,
            offline_only: false,
            no_color: false,
        }
    }
}

/// Reads only allowlisted API key variables from an explicit `--env-file` path.
/// Never prints values and never reads consumer OAuth token stores.
fn load_allowed_env_file(path: &Path) -> Result<HashMap<String, String>, String> {
    const ALLOWED: &[&str] = &[
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "OPENAI_API_KEY",
        "GROQ_API_KEY",
        "OPENROUTER_API_KEY",
    ];
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("read env file {}: {e}", path.display()))?;
    let mut map = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cleaned = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        let Some((k, v)) = cleaned.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if !ALLOWED.contains(&key) {
            continue;
        }
        let val = v.trim();
        let unquoted = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            &val[1..val.len() - 1]
        } else {
            val
        };
        if !unquoted.is_empty() {
            map.insert(key.to_string(), unquoted.to_string());
        }
    }
    Ok(map)
}

fn lookup_key(name: &str, file_env: &HashMap<String, String>) -> Option<String> {
    if let Ok(v) = std::env::var(name)
        && !v.trim().is_empty()
    {
        return Some(v);
    }
    file_env.get(name).cloned()
}

/// Runs offline proxy contract checks and optional live TLS + SSE upstream probes.
/// Reuses a running daemon when available, or spawns a temporary loopback proxy.
pub fn run_smoke(args: SmokeArgs) -> Result<(), String> {
    let p = Palette::for_stdout(args.no_color);
    let file_env = match &args.env_file {
        Some(path) => load_allowed_env_file(path)?,
        None => HashMap::new(),
    };

    println!(
        "{}{}mfl smoke{} (v{})",
        p.bold,
        p.cyan,
        p.reset,
        env!("CARGO_PKG_VERSION")
    );

    // 1. Reuse running daemon or spin up an ephemeral loopback proxy for self-testing.
    let (base_url, mode_label) = match check_proxy_health(&args.host_url) {
        Ok(_) => (
            args.host_url.trim_end_matches('/').to_string(),
            "live daemon",
        ),
        Err(err) if args.require_daemon => {
            return Err(format!(
                "memflush daemon is not running at {}: {err}",
                args.host_url
            ));
        }
        Err(_) => {
            let listener = TcpListener::bind("127.0.0.1:0")
                .map_err(|e| format!("bind ephemeral smoke proxy: {e}"))?;
            let addr = listener
                .local_addr()
                .map_err(|e| format!("ephemeral proxy addr: {e}"))?;
            let srv = Arc::new(ProxyServer::new(
                MaskConfig::default(),
                Upstreams::default(),
            ));
            thread::spawn(move || {
                let _ = srv.serve_listener(listener);
            });
            thread::sleep(Duration::from_millis(25));
            (format!("http://{addr}"), "ephemeral local proxy")
        }
    };
    println!("  target: {base_url} ({mode_label})");

    let mut passed = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .into();

    // 2. Offline local proxy contract self-checks ($0, zero keys needed).
    println!("\n{}Local proxy checks:{}", p.bold, p.reset);
    match agent.get(&format!("{base_url}/__memflush/health")).call() {
        Ok(resp) if resp.status().as_u16() == 200 => {
            println!("  {} GET /__memflush/health -> HTTP 200", p.pass());
            passed += 1;
        }
        Ok(resp) => {
            println!(
                "  {} GET /__memflush/health -> HTTP {}",
                p.fail(),
                resp.status().as_u16()
            );
            failed += 1;
        }
        Err(e) => {
            println!("  {} GET /__memflush/health -> {e}", p.fail());
            failed += 1;
        }
    }

    match agent.get(&format!("{base_url}/__memflush/stats")).call() {
        Ok(resp) if resp.status().as_u16() == 200 => {
            println!("  {} GET /__memflush/stats -> HTTP 200", p.pass());
            passed += 1;
        }
        Ok(resp) => {
            println!(
                "  {} GET /__memflush/stats -> HTTP {}",
                p.fail(),
                resp.status().as_u16()
            );
            failed += 1;
        }
        Err(e) => {
            println!("  {} GET /__memflush/stats -> {e}", p.fail());
            failed += 1;
        }
    }

    match agent
        .post(&format!("{base_url}/v1/not-a-route"))
        .header("content-type", "application/json")
        .send(&b"{}"[..])
    {
        Ok(resp) if resp.status().as_u16() == 404 => {
            println!(
                "  {} POST /v1/not-a-route -> HTTP 404 (fail-closed)",
                p.pass()
            );
            passed += 1;
        }
        Ok(resp) => {
            println!(
                "  {} POST /v1/not-a-route -> HTTP {} (expected 404)",
                p.fail(),
                resp.status().as_u16()
            );
            failed += 1;
        }
        Err(e) => {
            println!("  {} POST /v1/not-a-route -> {e}", p.fail());
            failed += 1;
        }
    }

    match raw_http_status(&base_url, "TRACE", "/v1/messages") {
        Ok(405) => {
            println!(
                "  {} TRACE /v1/messages -> HTTP 405 (method guard)",
                p.pass()
            );
            passed += 1;
        }
        Ok(code) => {
            println!(
                "  {} TRACE /v1/messages -> HTTP {code} (expected 405)",
                p.fail()
            );
            failed += 1;
        }
        Err(e) => {
            println!("  {} TRACE /v1/messages -> {e}", p.fail());
            failed += 1;
        }
    }

    if args.offline_only {
        println!("\nSummary: {passed} passed, {skipped} skipped, {failed} failed");
        return if failed == 0 {
            Ok(())
        } else {
            Err(format!("{failed} smoke check(s) failed"))
        };
    }

    // 3. Live upstream TLS + SSE smoke probes.
    println!("\n{}Live upstream TLS + SSE checks:{}", p.bold, p.reset);
    let targets: Vec<Upstream> = match args.provider.as_deref() {
        None | Some("all") => vec![
            Upstream::Anthropic,
            Upstream::OpenAi,
            Upstream::Groq,
            Upstream::OpenRouter,
        ],
        Some(raw) => {
            let u = Upstream::parse(raw).ok_or_else(|| {
                format!(
                    "unknown provider '{raw}' (expected: anthropic, openai, groq, openrouter, or all)"
                )
            })?;
            vec![u]
        }
    };

    let explicit = args.provider.is_some() && args.provider.as_deref() != Some("all");
    let mut ran_any_live = false;

    for upstream in targets {
        let model = args
            .model
            .clone()
            .unwrap_or_else(|| upstream.default_model().to_string());

        match upstream {
            Upstream::Anthropic => {
                let auth = lookup_key("ANTHROPIC_API_KEY", &file_env)
                    .map(|k| ("x-api-key", k, "ANTHROPIC_API_KEY"))
                    .or_else(|| {
                        lookup_key("ANTHROPIC_AUTH_TOKEN", &file_env).map(|k| {
                            (
                                "authorization",
                                format!("Bearer {k}"),
                                "ANTHROPIC_AUTH_TOKEN",
                            )
                        })
                    });
                let Some((hdr, val, env_name)) = auth else {
                    if explicit {
                        println!(
                            "  {} anthropic (/v1/messages): ANTHROPIC_API_KEY / ANTHROPIC_AUTH_TOKEN unset",
                            p.fail()
                        );
                        failed += 1;
                    } else {
                        println!(
                            "  {} anthropic (/v1/messages): ANTHROPIC_API_KEY unset",
                            p.skip()
                        );
                        skipped += 1;
                    }
                    continue;
                };
                ran_any_live = true;
                let url = format!("{base_url}/v1/messages");
                let body = json!({
                    "model": model,
                    "max_tokens": 16,
                    "stream": true,
                    "messages": [{ "role": "user", "content": "Reply with OK only." }]
                });
                let t0 = Instant::now();
                let res = agent
                    .post(&url)
                    .header("content-type", "application/json")
                    .header("anthropic-version", "2023-06-01")
                    .header(hdr, &val)
                    .send(serde_json::to_vec(&body).unwrap_or_default().as_slice());
                report_live_probe(
                    &p,
                    &format!("anthropic /v1/messages ({env_name}, {model})"),
                    res,
                    t0.elapsed(),
                    &mut passed,
                    &mut failed,
                );
            }
            Upstream::Groq => {
                let Some(key) = lookup_key("GROQ_API_KEY", &file_env) else {
                    if explicit {
                        println!("  {} groq: GROQ_API_KEY unset", p.fail());
                        failed += 1;
                    } else {
                        println!("  {} groq: GROQ_API_KEY unset", p.skip());
                        skipped += 1;
                    }
                    continue;
                };
                ran_any_live = true;

                // 3a. Groq Chat Completions (masking + SSE + Groq strict fields)
                let chat_url = format!("{base_url}/p/groq/openai/v1/chat/completions");
                let chat_body = json!({
                    "model": model,
                    "max_tokens": 16,
                    "stream": true,
                    "messages": [{ "role": "user", "content": "Reply with OK only." }]
                });
                let t0 = Instant::now();
                let res = agent
                    .post(&chat_url)
                    .header("content-type", "application/json")
                    .header("authorization", &format!("Bearer {key}"))
                    .send(
                        serde_json::to_vec(&chat_body)
                            .unwrap_or_default()
                            .as_slice(),
                    );
                report_live_probe(
                    &p,
                    &format!("groq /chat/completions ({model})"),
                    res,
                    t0.elapsed(),
                    &mut passed,
                    &mut failed,
                );

                // 3b. Groq Responses API (transparent passthrough + SSE)
                let resp_url = format!("{base_url}/p/groq/openai/v1/responses");
                let resp_body = json!({
                    "model": model,
                    "input": "Reply with OK only.",
                    "stream": true
                });
                let t1 = Instant::now();
                let res2 = agent
                    .post(&resp_url)
                    .header("content-type", "application/json")
                    .header("authorization", &format!("Bearer {key}"))
                    .send(
                        serde_json::to_vec(&resp_body)
                            .unwrap_or_default()
                            .as_slice(),
                    );
                report_live_probe(
                    &p,
                    &format!("groq /responses passthrough ({model})"),
                    res2,
                    t1.elapsed(),
                    &mut passed,
                    &mut failed,
                );
            }
            Upstream::OpenAi => {
                let Some(key) = lookup_key("OPENAI_API_KEY", &file_env) else {
                    if explicit {
                        println!("  {} openai: OPENAI_API_KEY unset", p.fail());
                        failed += 1;
                    } else {
                        println!("  {} openai: OPENAI_API_KEY unset", p.skip());
                        skipped += 1;
                    }
                    continue;
                };
                ran_any_live = true;
                let url = format!("{base_url}/v1/chat/completions");
                let body = json!({
                    "model": model,
                    "max_tokens": 16,
                    "stream": true,
                    "messages": [{ "role": "user", "content": "Reply with OK only." }]
                });
                let t0 = Instant::now();
                let res = agent
                    .post(&url)
                    .header("content-type", "application/json")
                    .header("authorization", &format!("Bearer {key}"))
                    .send(serde_json::to_vec(&body).unwrap_or_default().as_slice());
                report_live_probe(
                    &p,
                    &format!("openai /v1/chat/completions ({model})"),
                    res,
                    t0.elapsed(),
                    &mut passed,
                    &mut failed,
                );
            }
            Upstream::OpenRouter => {
                let Some(key) = lookup_key("OPENROUTER_API_KEY", &file_env) else {
                    if explicit {
                        println!("  {} openrouter: OPENROUTER_API_KEY unset", p.fail());
                        failed += 1;
                    } else {
                        println!("  {} openrouter: OPENROUTER_API_KEY unset", p.skip());
                        skipped += 1;
                    }
                    continue;
                };
                ran_any_live = true;
                let url = format!("{base_url}/p/openrouter/api/v1/chat/completions");
                let body = json!({
                    "model": model,
                    "max_tokens": 16,
                    "stream": true,
                    "messages": [{ "role": "user", "content": "Reply with OK only." }]
                });
                let t0 = Instant::now();
                let res = agent
                    .post(&url)
                    .header("content-type", "application/json")
                    .header("authorization", &format!("Bearer {key}"))
                    .send(serde_json::to_vec(&body).unwrap_or_default().as_slice());
                report_live_probe(
                    &p,
                    &format!("openrouter /chat/completions ({model})"),
                    res,
                    t0.elapsed(),
                    &mut passed,
                    &mut failed,
                );
            }
        }
    }

    if !ran_any_live && !explicit {
        println!(
            "\n  {}Tip:{} export ANTHROPIC_API_KEY, GROQ_API_KEY, or OPENAI_API_KEY (or pass `--env-file .env`) to run live TLS+SSE checks.",
            p.dim, p.reset
        );
    }

    println!("\nSummary: {passed} passed, {skipped} skipped, {failed} failed");
    if failed == 0 {
        Ok(())
    } else {
        Err(format!("{failed} smoke check(s) failed"))
    }
}

fn raw_http_status(base_url: &str, method: &str, path: &str) -> Result<u16, String> {
    let addr = base_url
        .strip_prefix("http://")
        .unwrap_or(base_url)
        .split('/')
        .next()
        .ok_or_else(|| format!("invalid base_url: {base_url}"))?;
    let mut stream =
        std::net::TcpStream::connect(addr).map_err(|e| format!("connect {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .map_err(|e| format!("write request: {e}"))?;
    stream.flush().map_err(|e| format!("flush request: {e}"))?;
    let mut line = String::new();
    let mut reader = std::io::BufReader::new(stream);
    std::io::BufRead::read_line(&mut reader, &mut line)
        .map_err(|e| format!("read status line: {e}"))?;
    let code = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("unexpected HTTP status line: {}", line.trim()))?;
    Ok(code)
}

fn report_live_probe(
    p: &Palette,
    label: &str,
    res: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    elapsed: Duration,
    passed: &mut usize,
    failed: &mut usize,
) {
    let ms = elapsed.as_millis();
    match res {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let ev = resp
                .headers()
                .get("x-memflush-event")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("none")
                .to_string();
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let sse_events = text.lines().filter(|l| l.starts_with("data:")).count();
            if status == 200 && sse_events > 0 {
                println!(
                    "  {} {label} -> HTTP 200, {sse_events} SSE events, event={ev} ({ms} ms)",
                    p.pass()
                );
                *passed += 1;
            } else if status == 200 {
                println!(
                    "  {} {label} -> HTTP 200, non-SSE body ({} B), event={ev} ({ms} ms)",
                    p.pass(),
                    text.len()
                );
                *passed += 1;
            } else {
                let snippet: String = text.chars().take(160).collect();
                println!(
                    "  {} {label} -> HTTP {status} ({ms} ms): {}",
                    p.fail(),
                    snippet.replace('\n', " ")
                );
                *failed += 1;
            }
        }
        Err(e) => {
            println!("  {} {label} -> error ({ms} ms): {e}", p.fail());
            *failed += 1;
        }
    }
}

/// Removes `mfl` entries from agent configs or restores saved `.bak.<UTC>` backups.
pub fn run_uninstall(
    harness: Option<Harness>,
    all: bool,
    restore_backup: bool,
) -> Result<(), String> {
    let home = home_dir()?;
    let mut manifest = load_manifest(&home);
    let targets: Vec<Harness> = if let Some(h) = harness {
        vec![h]
    } else if all {
        Harness::ALL.to_vec()
    } else {
        manifest
            .entries
            .keys()
            .filter_map(|k| Harness::parse(k))
            .collect()
    };

    if targets.is_empty() {
        println!("No memflush-managed harness configurations found.");
        return Ok(());
    }

    for h in targets {
        let cfg_path = h.config_path(&home);
        let entry = manifest.entries.get(h.as_str()).cloned();
        if restore_backup && let Some(e) = &entry {
            if let Some(bak) = &e.backup_path
                && Path::new(bak).is_file()
            {
                std::fs::copy(bak, &cfg_path)
                    .map_err(|err| format!("restore {bak} -> {}: {err}", cfg_path.display()))?;
                manifest.entries.remove(h.as_str());
                println!("Restored {} from backup {}", h.as_str(), bak);
                continue;
            }
            if !e.existed_before && cfg_path.is_file() {
                let _ = std::fs::remove_file(&cfg_path);
                manifest.entries.remove(h.as_str());
                println!("Removed {} (created by memflush)", cfg_path.display());
                continue;
            }
        }

        if cfg_path.is_file() {
            let pid = entry
                .as_ref()
                .map(|e| e.provider_id.as_str())
                .unwrap_or("memflush");
            let existing = std::fs::read_to_string(&cfg_path)
                .map_err(|e| format!("read {}: {e}", cfg_path.display()))?;
            let updated = unpatch_harness(h, &existing, pid)?;
            if updated.trim().is_empty() && entry.as_ref().is_some_and(|e| !e.existed_before) {
                let _ = std::fs::remove_file(&cfg_path);
                println!("Removed {} (now empty)", cfg_path.display());
            } else {
                atomic_write(&cfg_path, updated.as_bytes())?;
                println!("Removed memflush entries from {}", cfg_path.display());
            }
        }
        manifest.entries.remove(h.as_str());
    }

    save_manifest(&home, &manifest)?;
    Ok(())
}
