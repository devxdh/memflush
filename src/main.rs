use memflush::config::{DEFAULT_BASE_HOST_URL, Harness, Upstream};
use memflush::mask::MaskConfig;
use memflush::proxy::{
    DEFAULT_ANTHROPIC_UPSTREAM, DEFAULT_GROQ_UPSTREAM, DEFAULT_OPENAI_UPSTREAM,
    DEFAULT_OPENROUTER_UPSTREAM, ProxyServer, Upstreams, is_loopback_host,
};
use memflush::setup::{SetupArgs, run_doctor, run_service, run_setup, run_uninstall};
use std::path::PathBuf;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_help();
        return;
    }

    let res = match args[0].as_str() {
        "serve" => cmd_serve(&args[1..]),
        "service" => cmd_service(&args[1..]),
        "setup" => cmd_setup(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "uninstall" => cmd_uninstall(&args[1..]),
        "-v" | "--version" | "version" => {
            println!("memflush {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        other => Err(format!(
            "unknown subcommand '{other}'. Run `memflush --help`."
        )),
    };

    if let Err(err) = res {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn print_help() {
    println!(
        "memflush {} - local HTTP proxy for API-key coding agents\n\n\
         Usage:\n  \
           memflush serve [flags]            Start proxy on 127.0.0.1:8787\n  \
           memflush service <action> [flags] Manage background service (install|start|stop|status|uninstall)\n  \
           memflush setup [tool] [flags]     Detect and configure API-key harnesses\n  \
           memflush doctor [flags]           Check proxy health, env vars, and configs\n  \
           memflush uninstall [tool]         Revert memflush changes cleanly\n  \
           memflush --version                Print version\n\n\
         Supported tools: claude, codex, pi, opencode, hermes, openclaw\n\
         Wire routes:\n  \
           /v1/messages          Anthropic Messages API (masking + SSE)\n  \
           /v1/chat/completions  OpenAI / Groq / OpenRouter (masking + SSE)\n  \
           /v1/responses         OpenAI / Groq Responses API (passthrough + SSE only in v1)\n\n\
         Defaults: --cliff-tokens 55000 --flush-cooldown-turns 30 --min-item-tokens 1500 --cache-ttl 270 --keep-recent 4",
        env!("CARGO_PKG_VERSION")
    );
}

fn take_val(
    args: &[String],
    i: &mut usize,
    flag: &str,
) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn cmd_serve(args: &[String]) -> Result<(), String> {
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 8787;
    let mut allow_remote = false;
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
                    "Usage: memflush serve [--host 127.0.0.1] [--port 8787] [--cliff-tokens 55000] [--flush-cooldown-turns 30]\n  \
                     [--min-item-tokens 1500] [--cache-ttl 270] [--keep-recent 4] [--min-roi 1.15] [--rate-card NAME]\n  \
                     [--state-dir DIR] [--bypass]\n  \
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

    let srv = Arc::new(ProxyServer::new(cfg, upstreams));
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
                    "Usage: memflush service <install|start|stop|status|uninstall> [--port 8787] [--cliff-tokens 55000] [--flush-cooldown-turns 30]"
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
            "--skip-smoke" => opts.skip_smoke = true,
            "-h" | "--help" => {
                println!(
                    "Usage: memflush setup [claude|codex|pi|opencode|hermes|openclaw] [flags]\n  \
                     --upstream anthropic|openai|groq|openrouter\n  \
                     --env-key VAR_NAME          Env var name (never a raw key)\n  \
                     --model MODEL_ID\n  \
                     --provider-id ID            Default: memflush\n  \
                     --host-url URL              Default: {DEFAULT_BASE_HOST_URL}\n  \
                     --start                     Install and start background user service if not running\n  \
                     --dry-run                   Print planned changes without writing files\n  \
                     --yes, -y                   Configure all detected harnesses non-interactively\n  \
                     --skip-smoke                Skip live smoke probe"
                );
                return Ok(());
            }
            other if !other.starts_with('-') && opts.harness.is_none() => {
                opts.harness = Some(
                    Harness::parse(other)
                        .ok_or_else(|| format!("unknown harness '{other}' (expected: claude, codex, pi, opencode, hermes, openclaw)"))?,
                );
            }
            other => return Err(format!("unknown argument for setup: {other}")),
        }
        i += 1;
    }
    run_setup(opts)
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let mut host_url = DEFAULT_BASE_HOST_URL.to_string();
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
            "-h" | "--help" => {
                println!(
                    "Usage: memflush doctor [--port 8787] [--host-url {DEFAULT_BASE_HOST_URL}]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown flag for doctor: {other}")),
        }
        i += 1;
    }
    run_doctor(&host_url)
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
                    "Usage: memflush uninstall [claude|codex|pi|opencode|hermes|openclaw] [--all] [--restore-backup]"
                );
                return Ok(());
            }
            other if !other.starts_with('-') && harness.is_none() => {
                harness = Some(
                    Harness::parse(other).ok_or_else(|| format!("unknown harness '{other}'"))?,
                );
            }
            other => return Err(format!("unknown argument for uninstall: {other}")),
        }
        i += 1;
    }
    run_uninstall(harness, all, restore_backup)
}
