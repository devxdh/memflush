//! Command-line entrypoint for `mfl` (package `memflush`).
//!
//! Parses subcommands (`init`, `start`, `stop`, `smoke`, `stats`, `doctor`,
//! `serve`, `service`, `update`, `uninstall`, and legacy alias `setup`) with zero heavy
//! CLI framework dependencies.

use memflush::config::{DEFAULT_BASE_HOST_URL, Harness, Upstream};
use memflush::mask::MaskConfig;
use memflush::proxy::{
    DEFAULT_ANTHROPIC_UPSTREAM, DEFAULT_GROQ_UPSTREAM, DEFAULT_OPENAI_UPSTREAM,
    DEFAULT_OPENROUTER_UPSTREAM, ProxyServer, Upstreams, is_loopback_host,
};
use memflush::setup::{
    SetupArgs, SmokeArgs, StatsArgs, run_doctor, run_service, run_setup, run_smoke, run_stats,
    run_uninstall,
};
use memflush::stats::{default_stats_path, parse_rate_spec, parse_since_secs};
use memflush::ui::did_you_mean;
use memflush::update::{check_and_notify, run_background_check, run_update};
use std::path::PathBuf;
use std::sync::Arc;

const SUBCOMMANDS: &[&str] = &[
    "init",
    "start",
    "stop",
    "serve",
    "service",
    "setup",
    "smoke",
    "stats",
    "doctor",
    "update",
    "upgrade",
    "uninstall",
    "version",
    "help",
];

const HARNESS_NAMES: &[&str] = &["claude", "codex", "pi", "opencode", "hermes", "openclaw"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_help();
        return;
    }

    let res = match args[0].as_str() {
        "init" | "setup" => cmd_setup(&args[1..]),
        "start" => run_service("start", 8787, 55_000, 30),
        "stop" => cmd_stop(),
        "serve" => cmd_serve(&args[1..]),
        "service" => cmd_service(&args[1..]),
        "smoke" => cmd_smoke(&args[1..]),
        "stats" => cmd_stats(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "update" | "upgrade" => run_update(&args[1..]),
        "__check-update" => {
            let _ = run_background_check();
            Ok(())
        }
        "uninstall" => cmd_uninstall(&args[1..]),
        "-v" | "--version" | "version" => {
            println!("mfl {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        other => {
            let hint = did_you_mean(other, SUBCOMMANDS)
                .map(|m| format!(" Did you mean `mfl {m}`?"))
                .unwrap_or_default();
            Err(format!(
                "unknown subcommand '{other}'.{hint} Run `mfl --help`."
            ))
        }
    };

    if let Err(err) = res {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn cmd_stop() -> Result<(), String> {
    run_service("stop", 8787, 55_000, 30)?;
    println!(
        "Note: configured agents still point to {DEFAULT_BASE_HOST_URL} (run `mfl start` to resume or `mfl uninstall` to revert configs)."
    );
    Ok(())
}

fn print_help() {
    println!(
        "memflush (mfl) {} - local HTTP proxy for API-key coding agents\n\n\
         Commands:\n  \
           mfl init [tool]       Start proxy service and connect API-key agents\n  \
           mfl start / mfl stop  Start or stop the background proxy service\n  \
           mfl smoke [provider]  Test local proxy and real API keys end to end\n  \
           mfl stats             View saved context, cache hit rate, and cards\n  \
           mfl doctor            Check port, API key env vars, and agent setup\n  \
           mfl serve             Run proxy in foreground on 127.0.0.1:8787\n  \
           mfl service <action>  Manage background service (install|start|stop|status|uninstall)\n  \
           mfl update            Update mfl via Homebrew, Cargo, or installer script\n  \
           mfl uninstall [tool]  Revert config changes cleanly\n  \
           mfl --version         Print version\n\n\
         Quick start:\n  \
           mfl init              Start service and configure detected agents\n  \
           mfl smoke             Verify local proxy + any exported API key\n  \
           mfl stats --card      Export a shareable PNG/SVG stats card\n\n\
         Alias: `mfl setup` is an alias for `mfl init`.\n\
         Run `mfl <command> --help` for flags and defaults.",
        env!("CARGO_PKG_VERSION")
    );
}

/// Reads the value that follows a CLI flag like `--port 8787`.
fn take_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn cmd_serve(args: &[String]) -> Result<(), String> {
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 8787;
    let mut allow_remote = false;
    let mut no_stats = false;
    let mut cfg = MaskConfig::default();
    let mut upstreams = Upstreams::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => host = take_val(args, &mut i, "--host")?,
            "--port" => {
                port = take_val(args, &mut i, "--port")?
                    .parse()
                    .map_err(|_| "invalid --port".to_string())?;
            }
            "--cliff-tokens" => {
                cfg.cliff_tokens = take_val(args, &mut i, "--cliff-tokens")?
                    .parse()
                    .map_err(|_| "invalid --cliff-tokens".to_string())?;
            }
            "--flush-cooldown-turns" => {
                cfg.flush_cooldown_turns = take_val(args, &mut i, "--flush-cooldown-turns")?
                    .parse()
                    .map_err(|_| "invalid --flush-cooldown-turns".to_string())?;
            }
            "--min-item-tokens" => {
                cfg.min_item_tokens = take_val(args, &mut i, "--min-item-tokens")?
                    .parse()
                    .map_err(|_| "invalid --min-item-tokens".to_string())?;
            }
            "--cache-ttl" => {
                cfg.cache_ttl_secs = take_val(args, &mut i, "--cache-ttl")?
                    .parse()
                    .map_err(|_| "invalid --cache-ttl".to_string())?;
            }
            "--keep-recent" => {
                cfg.keep_recent_turns = take_val(args, &mut i, "--keep-recent")?
                    .parse()
                    .map_err(|_| "invalid --keep-recent".to_string())?;
            }
            "--min-roi" => {
                cfg.min_roi_ratio = take_val(args, &mut i, "--min-roi")?
                    .parse()
                    .map_err(|_| "invalid --min-roi".to_string())?;
            }
            "--rate-card" => cfg.rate_card_override = Some(take_val(args, &mut i, "--rate-card")?),
            "--state-dir" => {
                cfg.state_dir = Some(PathBuf::from(take_val(args, &mut i, "--state-dir")?))
            }
            "--bypass" => cfg.bypass = true,
            "--no-stats" => no_stats = true,
            "--allow-remote" => allow_remote = true,
            "--anthropic-upstream" => {
                upstreams.anthropic = take_val(args, &mut i, "--anthropic-upstream")?
            }
            "--openai-upstream" => upstreams.openai = take_val(args, &mut i, "--openai-upstream")?,
            "--groq-upstream" => upstreams.groq = take_val(args, &mut i, "--groq-upstream")?,
            "--openrouter-upstream" => {
                upstreams.openrouter = take_val(args, &mut i, "--openrouter-upstream")?
            }
            "-h" | "--help" => {
                println!(
                    "Usage: mfl serve [--host 127.0.0.1] [--port 8787] [--cliff-tokens 55000] [--flush-cooldown-turns 30]\n  \
                     [--min-item-tokens 1500] [--cache-ttl 270] [--keep-recent 4] [--min-roi 1.15] [--rate-card NAME]\n  \
                     [--state-dir DIR] [--bypass] [--no-stats]\n  \
                     [--anthropic-upstream {DEFAULT_ANTHROPIC_UPSTREAM}]\n  \
                     [--openai-upstream {DEFAULT_OPENAI_UPSTREAM}]\n  \
                     [--groq-upstream {DEFAULT_GROQ_UPSTREAM}]\n  \
                     [--openrouter-upstream {DEFAULT_OPENROUTER_UPSTREAM}]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown flag for serve: {other}")),
        }
        i += 1;
    }

    if !is_loopback_host(&host) && !allow_remote {
        return Err(format!(
            "refusing to bind local API-key proxy to non-loopback host '{host}'. Pass --allow-remote to override."
        ));
    }

    let stats_path = if no_stats {
        None
    } else {
        Some(default_stats_path())
    };
    let srv = Arc::new(ProxyServer::new(cfg, upstreams).with_stats_path(stats_path));
    srv.bind_and_serve(&host, port)
        .map_err(|e| format!("failed to serve on {host}:{port}: {e}"))
}

fn cmd_service(args: &[String]) -> Result<(), String> {
    let mut action = "status".to_string();
    let mut port: u16 = 8787;
    let mut cliff_tokens: usize = 55_000;
    let mut flush_cooldown_turns: usize = 30;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                port = take_val(args, &mut i, "--port")?
                    .parse()
                    .map_err(|_| "invalid --port".to_string())?;
            }
            "--cliff-tokens" => {
                cliff_tokens = take_val(args, &mut i, "--cliff-tokens")?
                    .parse()
                    .map_err(|_| "invalid --cliff-tokens".to_string())?;
            }
            "--flush-cooldown-turns" => {
                flush_cooldown_turns = take_val(args, &mut i, "--flush-cooldown-turns")?
                    .parse()
                    .map_err(|_| "invalid --flush-cooldown-turns".to_string())?;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: mfl service <install|start|stop|status|uninstall> [--port 8787] [--cliff-tokens 55000] [--flush-cooldown-turns 30]"
                );
                return Ok(());
            }
            other if !other.starts_with('-') => action = other.to_string(),
            other => return Err(format!("unknown flag for service: {other}")),
        }
        i += 1;
    }
    run_service(&action, port, cliff_tokens, flush_cooldown_turns)
}

fn cmd_setup(args: &[String]) -> Result<(), String> {
    let mut opts = SetupArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--upstream" => {
                let raw = take_val(args, &mut i, "--upstream")?;
                opts.upstream = Some(Upstream::parse(&raw).ok_or_else(|| {
                    format!(
                        "unknown upstream '{raw}' (expected: anthropic, openai, groq, openrouter)"
                    )
                })?);
            }
            "--env-key" => opts.env_key = Some(take_val(args, &mut i, "--env-key")?),
            "--model" => opts.model = Some(take_val(args, &mut i, "--model")?),
            "--provider-id" => opts.provider_id = take_val(args, &mut i, "--provider-id")?,
            "--host-url" => opts.host_url = take_val(args, &mut i, "--host-url")?,
            "--context-window" => {
                opts.context_window = take_val(args, &mut i, "--context-window")?
                    .parse()
                    .map_err(|_| "invalid --context-window".to_string())?;
            }
            "--max-tokens" => {
                opts.max_tokens = take_val(args, &mut i, "--max-tokens")?
                    .parse()
                    .map_err(|_| "invalid --max-tokens".to_string())?;
            }
            "--dry-run" => opts.dry_run = true,
            "-y" | "--yes" => opts.yes = true,
            "--start" => opts.start_service = true,
            "--no-start" => opts.start_service = false,
            "--skip-smoke" => opts.skip_smoke = true,
            "--verbose" | "-v" => opts.verbose = true,
            "-h" | "--help" => {
                println!(
                    "Usage: mfl init [claude|codex|pi|opencode|hermes|openclaw] [flags]\n  \
                     (alias: `mfl setup`)\n  \
                     --upstream anthropic|openai|groq|openrouter\n  \
                     --env-key VAR_NAME          Env var name (never a raw key)\n  \
                     --model MODEL_ID\n  \
                     --provider-id ID            Default: memflush\n  \
                     --host-url URL              Default: {DEFAULT_BASE_HOST_URL}\n  \
                     --no-start                  Configure agents without installing/starting the background service\n  \
                     --start                     Backwards-compatible alias (enabled by default)\n  \
                     --dry-run                   Print planned changes without writing files\n  \
                     --yes, -y                   Configure all detected harnesses non-interactively\n  \
                     --skip-smoke                Skip live smoke probe\n  \
                     --verbose, -v               Show backup paths and patcher details"
                );
                return Ok(());
            }
            other if !other.starts_with('-') && opts.harness.is_none() => {
                opts.harness = Some(Harness::parse(other).ok_or_else(|| {
                    let hint = did_you_mean(other, HARNESS_NAMES)
                        .map(|m| format!(" Did you mean `{m}`?"))
                        .unwrap_or_default();
                    format!(
                        "unknown harness '{other}'.{hint} Expected: claude, codex, pi, opencode, hermes, openclaw"
                    )
                })?);
            }
            other => return Err(format!("unknown argument for setup: {other}")),
        }
        i += 1;
    }
    run_setup(opts)
}

fn cmd_smoke(args: &[String]) -> Result<(), String> {
    let mut opts = SmokeArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--model" => opts.model = Some(take_val(args, &mut i, "--model")?),
            "--host-url" => opts.host_url = take_val(args, &mut i, "--host-url")?,
            "--port" => {
                let port: u16 = take_val(args, &mut i, "--port")?
                    .parse()
                    .map_err(|_| "invalid --port".to_string())?;
                opts.host_url = format!("http://127.0.0.1:{port}");
            }
            "--env-file" => {
                opts.env_file = Some(PathBuf::from(take_val(args, &mut i, "--env-file")?));
            }
            "--require-daemon" => opts.require_daemon = true,
            "--offline" => opts.offline_only = true,
            "--no-color" => opts.no_color = true,
            "-h" | "--help" => {
                println!(
                    "Usage: mfl smoke [anthropic|openai|groq|openrouter|all] [flags]\n  \
                     --model MODEL_ID            Override probe model ID\n  \
                     --env-file PATH             Read allowed API key env vars from a .env file\n  \
                     --port 8787                 Target a running daemon on this loopback port\n  \
                     --host-url URL              Default: {DEFAULT_BASE_HOST_URL}\n  \
                     --require-daemon            Fail instead of spinning up a temporary loopback proxy\n  \
                     --offline                   Run local proxy contract checks only ($0, no API keys)\n  \
                     --no-color                  Disable ANSI colors"
                );
                return Ok(());
            }
            other if !other.starts_with('-') && opts.provider.is_none() => {
                opts.provider = Some(other.to_string());
            }
            other => return Err(format!("unknown argument for smoke: {other}")),
        }
        i += 1;
    }
    run_smoke(opts)
}

fn cmd_stats(args: &[String]) -> Result<(), String> {
    let mut opts = StatsArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--provider" => opts.provider = Some(take_val(args, &mut i, "--provider")?),
            "--since" => {
                let raw = take_val(args, &mut i, "--since")?;
                opts.since_secs = Some(parse_since_secs(&raw)?);
                opts.since_label = Some(raw);
            }
            "--rate" => {
                let raw = take_val(args, &mut i, "--rate")?;
                opts.rate = parse_rate_spec(&raw)?;
            }
            "--port" => {
                let port: u16 = take_val(args, &mut i, "--port")?
                    .parse()
                    .map_err(|_| "invalid --port".to_string())?;
                opts.host_url = format!("http://127.0.0.1:{port}");
            }
            "--host-url" => opts.host_url = take_val(args, &mut i, "--host-url")?,
            "--no-live" => opts.show_live = false,
            "--json" => opts.json = true,
            "--share" | "--markdown" => opts.share = true,
            "--card" => opts.card = true,
            "--svg" => {
                opts.card = true;
                opts.svg = true;
            }
            "--out" => opts.out_path = Some(PathBuf::from(take_val(args, &mut i, "--out")?)),
            "--reset" => opts.reset = true,
            "--no-color" => opts.no_color = true,
            "-h" | "--help" => {
                println!(
                    "Usage: mfl stats [flags]\n  \
                     --provider NAME             Filter by provider (anthropic, openai, groq, openrouter)\n  \
                     --since WINDOW              Filter time window (e.g. 24h, 7d, 30d)\n  \
                     --rate PRESET|$/1M          Pricing preset (sonnet, opus, haiku, openai, helium, flash_lite)\n  \
                     --share, --markdown         Print compact copy-paste Markdown summary\n  \
                     --card                      Export shareable PNG card (falls back to SVG without rasterizer)\n  \
                     --svg                       Export shareable SVG card directly\n  \
                     --out PATH                  Output path for --card / --svg\n  \
                     --json                      Print machine-readable JSON\n  \
                     --port 8787                 Query live daemon status on this port\n  \
                     --no-live                   Skip querying running daemon\n  \
                     --reset                     Clear local stats ledger\n  \
                     --no-color                  Disable ANSI colors"
                );
                return Ok(());
            }
            other => return Err(format!("unknown flag for stats: {other}")),
        }
        i += 1;
    }
    if !opts.json && !opts.share && !opts.reset {
        check_and_notify(false);
    }
    run_stats(opts)
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let mut host_url = DEFAULT_BASE_HOST_URL.to_string();
    let mut no_color = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host-url" => host_url = take_val(args, &mut i, "--host-url")?,
            "--port" => {
                let port: u16 = take_val(args, &mut i, "--port")?
                    .parse()
                    .map_err(|_| "invalid --port".to_string())?;
                host_url = format!("http://127.0.0.1:{port}");
            }
            "--no-color" => no_color = true,
            "-h" | "--help" => {
                println!(
                    "Usage: mfl doctor [--port 8787] [--host-url {DEFAULT_BASE_HOST_URL}] [--no-color]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown flag for doctor: {other}")),
        }
        i += 1;
    }
    check_and_notify(false);
    run_doctor(&host_url, no_color)
}

fn cmd_uninstall(args: &[String]) -> Result<(), String> {
    let mut harness = None;
    let mut all = false;
    let mut restore_backup = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--all" => all = true,
            "--restore-backup" => restore_backup = true,
            "-h" | "--help" => {
                println!(
                    "Usage: mfl uninstall [claude|codex|pi|opencode|hermes|openclaw] [--all] [--restore-backup]"
                );
                return Ok(());
            }
            other if !other.starts_with('-') && harness.is_none() => {
                harness = Some(Harness::parse(other).ok_or_else(|| {
                    let hint = did_you_mean(other, HARNESS_NAMES)
                        .map(|m| format!(" Did you mean `{m}`?"))
                        .unwrap_or_default();
                    format!("unknown harness '{other}'.{hint}")
                })?);
            }
            other => return Err(format!("unknown argument for uninstall: {other}")),
        }
        i += 1;
    }
    run_uninstall(harness, all, restore_backup)
}
