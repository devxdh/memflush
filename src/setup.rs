//! Interactive/scriptable `memflush setup`, `memflush doctor`, and `memflush uninstall`.
//!
//! Strictly API-key / BYOK only: never reads, logs, or overwrites consumer OAuth tokens
//! (`~/.claude/.credentials.json`, `~/.codex/auth.json`, Keychain, etc.).

use crate::config::{
    BackupEntry, DEFAULT_BASE_HOST_URL, Harness, PatchOptions, Upstream, atomic_write, backup_file,
    load_manifest, patch_harness, save_manifest, unpatch_harness, utc_timestamp_compact,
};
use serde_json::json;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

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
            start_service: false,
            context_window: 128_000,
            max_tokens: 8_192,
        }
    }
}

pub fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "HOME / USERPROFILE environment variable is not set".to_string())
}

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

fn check_opencode_jsonc_guard(
    home: &Path,
    h: Harness,
) -> Option<PathBuf> {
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

pub fn run_setup(args: SetupArgs) -> Result<(), String> {
    let home = home_dir()?;
    let detected = detect_installed_harnesses(&home);

    let targets: Vec<Harness> = match args.harness {
        Some(h) => vec![h],
        None => {
            let found: Vec<Harness> = detected
                .iter()
                .filter(|(_, bin, cfg)| bin.is_some() || *cfg)
                .map(|(h, _, _)| *h)
                .collect();
            if found.is_empty() {
                println!(
                    "No supported coding agents detected on PATH or in standard config paths."
                );
                println!(
                    "Specify one explicitly: memflush setup <claude|codex|pi|opencode|hermes|openclaw>"
                );
                return Ok(());
            }
            println!("Detected coding agents:");
            for (h, bin, cfg) in &detected {
                if bin.is_some() || *cfg {
                    println!(
                        "  - {:8} bin={} config={}",
                        h.as_str(),
                        bin.as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "missing".to_string()),
                        if *cfg { "exists" } else { "new" }
                    );
                }
            }
            if args.yes || args.dry_run {
                found
            } else {
                let mut picked = Vec::new();
                for h in found {
                    if prompt_yes_no(&format!("Configure {}?", h.as_str())) {
                        picked.push(h);
                    }
                }
                picked
            }
        }
    };

    if targets.is_empty() {
        println!("Nothing selected. Exiting without changes.");
        return Ok(());
    }

    // Check proxy status; optionally install & start user service with --start.
    match check_proxy_health(&args.host_url) {
        Ok(stats) => {
            println!(
                "Proxy OK at {} (cliff_tokens={}, flush_cooldown_turns={})",
                args.host_url,
                stats
                    .get("cliff_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("flush_cooldown_turns")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
            );
        }
        Err(_) if args.start_service && !args.dry_run => {
            let port = parse_port_from_url(&args.host_url).unwrap_or(8787);
            run_service("install", port, 55_000, 30)?;
        }
        Err(err) => {
            if err.contains("HTTP 404") {
                println!(
                    "Note: another service is listening at {} (expected memflush /__memflush/stats).",
                    args.host_url
                );
                println!("  Stop the other proxy or run: memflush serve --port 8788");
            } else {
                println!(
                    "Note: memflush proxy is not currently running at {}. Start it with:\n  memflush service install   # background user service\n  memflush serve             # or foreground",
                    args.host_url
                );
            }
        }
    }

    let mut manifest = load_manifest(&home);
    let mut configured = Vec::new();

    for h in targets {
        if let Some(jsonc) = check_opencode_jsonc_guard(&home, h) {
            println!(
                "SKIP opencode: found {} (JSONC comments). Edit manually or migrate to opencode.json to avoid losing comments.",
                jsonc.display()
            );
            continue;
        }
        let upstream = args.upstream.unwrap_or_else(|| default_upstream_for(h));
        let env_key = args
            .env_key
            .clone()
            .unwrap_or_else(|| upstream.default_env_key().to_string());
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
            println!(
                "\n[dry-run] {} -> {} (upstream={})",
                h.as_str(),
                cfg_path.display(),
                upstream.as_str()
            );
            for n in &notes {
                println!("  {n}");
            }
            println!("{new_content}");
            continue;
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
        println!(
            "Configured {} -> {} (upstream={}, key_env={})",
            h.as_str(),
            cfg_path.display(),
            upstream.as_str(),
            env_key
        );
        if let Some(bak) = bak_path {
            println!("  backup: {}", bak.display());
        }
        for n in &notes {
            println!("  {n}");
        }
        configured.push((h, upstream, env_key, model));
    }

    if !args.dry_run && !configured.is_empty() {
        save_manifest(&home, &manifest)?;
    }

    if !args.dry_run && !args.skip_smoke && !configured.is_empty() {
        println!("\nSmoke test check:");
        for (h, upstream, env_key, model) in &configured {
            let key_present = std::env::var(env_key).is_ok_and(|v| !v.trim().is_empty());
            if !key_present {
                println!(
                    "  [SKIP] {} ({}): {} is not set in environment. Export it and run the smoke command below.",
                    h.as_str(),
                    upstream.as_str(),
                    env_key
                );
                print_live_smoke_cmd(&args.host_url, *upstream, env_key, model);
                continue;
            }
            match run_live_smoke(&args.host_url, *upstream, env_key, model) {
                Ok(msg) => println!("  [PASS] {} ({}): {msg}", h.as_str(), upstream.as_str()),
                Err(err) => println!("  [FAIL] {} ({}): {err}", h.as_str(), upstream.as_str()),
            }
        }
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

pub fn run_service(
    action: &str,
    port: u16,
    cliff_tokens: usize,
    flush_cooldown_turns: usize,
) -> Result<(), String> {
    let home = home_dir()?;
    let bin = std::env::current_exe().map_err(|e| format!("locate memflush binary: {e}"))?;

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
                println!("Wrote {}", unit_path.display());
                run_checked("systemctl", &["--user", "daemon-reload"])?;
                run_checked(
                    "systemctl",
                    &["--user", "enable", "--now", "memflush.service"],
                )?;
                println!("Started memflush.service on http://127.0.0.1:{port}");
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
                    "Installed and started launchd agent {}",
                    plist_path.display()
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
        Err("`memflush service` is supported on Linux (systemd --user) and macOS (launchd). On Windows, run `memflush serve` directly.".to_string())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_checked(
    cmd: &str,
    args: &[&str],
) -> Result<(), String> {
    let status = Command::new(cmd)
        .args(args)
        .status()
        .map_err(|e| format!("failed to run {cmd}: {e}"))?;
    if !status.success() {
        return Err(format!("{cmd} {} exited with {status}", args.join(" ")));
    }
    Ok(())
}

fn print_live_smoke_cmd(
    host_url: &str,
    upstream: Upstream,
    env_key: &str,
    model: &str,
) {
    let base = host_url.trim_end_matches('/');
    match upstream {
        Upstream::Anthropic => {
            println!(
                "    curl -sS -N {base}/v1/messages -H 'content-type: application/json' -H 'anthropic-version: 2023-06-01' -H \"x-api-key: ${env_key}\" -d '{{\"model\":\"{model}\",\"max_tokens\":16,\"stream\":true,\"messages\":[{{\"role\":\"user\",\"content\":\"Say OK\"}}]}}'"
            );
        }
        Upstream::Groq | Upstream::OpenAi | Upstream::OpenRouter => {
            let ep = upstream.local_openai_base_url(base);
            println!(
                "    curl -sS -N {ep}/chat/completions -H 'content-type: application/json' -H \"authorization: Bearer ${env_key}\" -d '{{\"model\":\"{model}\",\"max_tokens\":16,\"stream\":true,\"messages\":[{{\"role\":\"user\",\"content\":\"Say OK\"}}]}}'"
            );
        }
    }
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
        rb = rb
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", &secret);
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

pub fn run_doctor(host_url: &str) -> Result<(), String> {
    let home = home_dir()?;
    println!("memflush doctor");
    println!(
        "  binary: {} (on PATH: {})",
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string()),
        if find_binary_in_path("memflush").is_some() {
            "yes"
        } else {
            "no - add ~/.local/bin to PATH"
        }
    );

    match check_proxy_health(host_url) {
        Ok(stats) => {
            println!(
                "  proxy: OK ({host_url}, cliff_tokens={}, flush_cooldown_turns={}, fail_opens={}, bypass={})",
                stats
                    .get("cliff_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("flush_cooldown_turns")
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
        }
        Err(e) if e.contains("HTTP 404") => {
            println!(
                "  proxy: PORT CONFLICT ({host_url} answered HTTP 404 on /__memflush/stats - another proxy is bound here)"
            );
        }
        Err(e) => println!("  proxy: NOT RUNNING ({e})"),
    }

    println!("\nAPI key env vars (presence only, values never printed):");
    let env_vars = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "OPENAI_API_KEY",
        "GROQ_API_KEY",
        "OPENROUTER_API_KEY",
    ];
    for var in env_vars {
        let set = std::env::var(var).is_ok_and(|v| !v.trim().is_empty());
        println!("  {var:22}: {}", if set { "set" } else { "unset" });
    }
    if std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty())
        && std::env::var("ANTHROPIC_AUTH_TOKEN").is_ok_and(|v| !v.trim().is_empty())
    {
        println!(
            "  WARNING: both ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN are set. Claude Code prioritizes ANTHROPIC_AUTH_TOKEN."
        );
    }

    println!("\nHarnesses:");
    for (h, bin, cfg) in detect_installed_harnesses(&home) {
        let p = h.config_path(&home);
        let wired = if cfg {
            std::fs::read_to_string(&p)
                .map(|s| s.contains("127.0.0.1:") || s.contains("memflush"))
                .unwrap_or(false)
        } else {
            false
        };
        let state = if wired {
            "wired"
        } else if cfg {
            "unconfigured"
        } else {
            "missing"
        };
        println!(
            "  {:8}: bin={} config={} ({})",
            h.as_str(),
            if bin.is_some() { "found" } else { "missing" },
            state,
            p.display()
        );
    }

    let manifest = load_manifest(&home);
    if !manifest.entries.is_empty() {
        println!("\nManaged backups ({}):", manifest.entries.len());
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

    Ok(())
}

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
