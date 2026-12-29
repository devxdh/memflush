use memflush::config::{Harness, PatchOptions, Upstream, patch_harness, unpatch_harness};
use memflush::mask::{MaskConfig, MaskCore, MaskEvent};
use memflush::proxy::{ProxyServer, RouteMode, Upstreams, join_url, resolve_route};
use memflush::stats::load_stats_from_path;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn temp_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("mfl-prod-{label}-{}-{nanos}", std::process::id()))
}

fn spawn_echo_or_status_upstream(
    status: u16,
    reason: &'static str,
    body_override: Option<String>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut cl = 0usize;
            loop {
                let mut ln = String::new();
                if reader.read_line(&mut ln).unwrap_or(0) == 0 || ln == "\r\n" || ln == "\n" {
                    break;
                }
                if let Some((k, v)) = ln.trim_end().split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    cl = v.trim().parse().unwrap_or(0);
                }
            }
            let mut req_body = vec![0u8; cl];
            if cl > 0 {
                let _ = reader.read_exact(&mut req_body);
            }
            let resp_body = match &body_override {
                Some(b) => b.clone(),
                None => json!({
                    "id": "msg_ok",
                    "usage": {"input_tokens": 120, "cache_read_input_tokens": 80, "prompt_tokens": 120, "prompt_tokens_details": {"cached_tokens": 80}},
                    "echo_len": req_body.len(),
                    "echo_body": String::from_utf8_lossy(&req_body),
                })
                .to_string(),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = stream.flush();
        }
    });
    format!("http://{addr}")
}

fn spawn_proxy(
    cfg: MaskConfig,
    upstreams: Upstreams,
    stats_path: Option<PathBuf>,
) -> (String, Arc<ProxyServer>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = Arc::new(ProxyServer::new(cfg, upstreams).with_stats_path(stats_path));
    let srv_ref = Arc::clone(&srv);
    thread::spawn(move || {
        let _ = srv_ref.serve_listener(listener);
    });
    thread::sleep(Duration::from_millis(25));
    (format!("http://{addr}"), srv)
}

#[test]
fn concurrent_requests_and_disk_state_have_zero_races() {
    let upstream = spawn_echo_or_status_upstream(200, "OK", None);
    let state_dir = temp_path("state-dir");
    let stats_path = temp_path("stats.tsv");
    let (proxy_url, srv) = spawn_proxy(
        MaskConfig {
            state_dir: Some(state_dir.clone()),
            ..Default::default()
        },
        Upstreams {
            anthropic: upstream.clone(),
            openai: upstream.clone(),
            groq: upstream.clone(),
            openrouter: upstream,
        },
        Some(stats_path.clone()),
    );

    let mut handles = Vec::new();
    for t in 0..12 {
        let url = proxy_url.clone();
        handles.push(thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(10)))
                .build()
                .into();
            for j in 0..2 {
                let is_anth = (t + j) % 2 == 0;
                let endpoint = if is_anth {
                    format!("{url}/v1/messages")
                } else {
                    format!("{url}/v1/chat/completions")
                };
                let body = json!({
                    "model": "test-model",
                    "messages": [{"role": "user", "content": format!("hello {t}-{j}")}]
                });
                let resp = agent
                    .post(&endpoint)
                    .header("content-type", "application/json")
                    .header("x-memflush-session", format!("shared-{}", t % 3))
                    .send(serde_json::to_vec(&body).unwrap().as_slice())
                    .unwrap();
                assert_eq!(resp.status().as_u16(), 200);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(srv.core.stats().requests, 24);
    assert_eq!(srv.core.stats().fail_opens, 0);

    let ledger = load_stats_from_path(&stats_path, None, None);
    assert_eq!(ledger.requests, 24);
    assert_eq!(ledger.fail_opens, 0);

    // Ensure no orphaned temp files remain in state_dir if created.
    if state_dir.is_dir() {
        for entry in std::fs::read_dir(&state_dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(!name.contains(".tmp."), "leftover tmp file: {name}");
        }
    }

    let _ = std::fs::remove_dir_all(&state_dir);
    let _ = std::fs::remove_file(&stats_path);
}

#[test]
fn malformed_json_fail_opens_cleanly_without_breaking_proxy() {
    let upstream = spawn_echo_or_status_upstream(200, "OK", None);
    let stats_path = temp_path("failopen.tsv");
    let (proxy_url, srv) = spawn_proxy(
        MaskConfig::default(),
        Upstreams {
            anthropic: upstream.clone(),
            openai: upstream.clone(),
            groq: upstream.clone(),
            openrouter: upstream,
        },
        Some(stats_path.clone()),
    );

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();

    for ep in ["/v1/messages", "/v1/chat/completions"] {
        let mut r = agent
            .post(&format!("{proxy_url}{ep}"))
            .header("content-type", "application/json")
            .send(b"{not-valid-json".as_slice())
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let parsed: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        assert_eq!(parsed["echo_body"], "{not-valid-json");
    }
    assert_eq!(srv.core.stats().fail_opens, 2);

    // Next valid request still works normally.
    let ok = agent
        .post(&format!("{proxy_url}/v1/messages"))
        .header("content-type", "application/json")
        .send(
            br#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"ok"}]}"#
                .as_slice(),
        )
        .unwrap();
    assert_eq!(ok.status().as_u16(), 200);

    let ledger = load_stats_from_path(&stats_path, None, None);
    assert_eq!(ledger.requests, 3);
    assert_eq!(ledger.fail_opens, 2);
    let _ = std::fs::remove_file(&stats_path);
}

#[test]
fn oversize_413_bad_chunked_400_and_valid_chunked_request() {
    let upstream = spawn_echo_or_status_upstream(200, "OK", None);
    let (proxy_url, _srv) = spawn_proxy(
        MaskConfig::default(),
        Upstreams {
            anthropic: upstream.clone(),
            openai: upstream.clone(),
            groq: upstream.clone(),
            openrouter: upstream,
        },
        None,
    );
    let addr = proxy_url.strip_prefix("http://").unwrap();

    // 1. Over 32 MiB Content-Length -> HTTP 413 immediately without OOM.
    {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "POST /v1/messages HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 33554433\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 413"), "got: {resp}");
    }

    // 2. Malformed chunked transfer-encoding -> HTTP 400 Bad Request.
    {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "POST /v1/messages HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nZZZ\r\nhello\r\n0\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 400"), "got: {resp}");
    }

    // 3. Valid chunked request body -> decoded and forwarded cleanly.
    {
        let body =
            r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"chunked"}]}"#;
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "POST /v1/messages HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200"), "got: {resp}");
        assert!(resp.contains("chunked"));
    }

    // 4. Health endpoint remains healthy after bad inputs.
    {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "GET /__memflush/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200"), "got: {resp}");
    }
}

#[test]
fn upstream_errors_return_502_or_preserve_429_500_verbatim() {
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        format!("http://127.0.0.1:{p}")
    };
    let rate_limited = spawn_echo_or_status_upstream(
        429,
        "Too Many Requests",
        Some(r#"{"error":{"message":"rate limit hit"}}"#.to_string()),
    );
    let server_err = spawn_echo_or_status_upstream(
        500,
        "Internal Server Error",
        Some(r#"{"error":{"message":"boom"}}"#.to_string()),
    );

    let (proxy_url, _srv) = spawn_proxy(
        MaskConfig::default(),
        Upstreams {
            anthropic: closed_port,
            openai: rate_limited,
            groq: server_err,
            openrouter: "http://127.0.0.1:9".to_string(),
        },
        None,
    );

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();

    let r502 = agent
        .post(&format!("{proxy_url}/v1/messages"))
        .header("content-type", "application/json")
        .send(br#"{"messages":[{"role":"user","content":"hi"}]}"#.as_slice())
        .unwrap();
    assert_eq!(r502.status().as_u16(), 502);

    let mut r429 = agent
        .post(&format!("{proxy_url}/v1/chat/completions"))
        .header("content-type", "application/json")
        .send(br#"{"messages":[{"role":"user","content":"hi"}]}"#.as_slice())
        .unwrap();
    assert_eq!(r429.status().as_u16(), 429);
    assert!(
        r429.body_mut()
            .read_to_string()
            .unwrap()
            .contains("rate limit hit")
    );

    let mut r500 = agent
        .post(&format!("{proxy_url}/p/groq/openai/v1/chat/completions"))
        .header("content-type", "application/json")
        .send(br#"{"messages":[{"role":"user","content":"hi"}]}"#.as_slice())
        .unwrap();
    assert_eq!(r500.status().as_u16(), 500);
    assert!(r500.body_mut().read_to_string().unwrap().contains("boom"));
}

#[test]
fn openai_sticky_stubs_survive_disk_reload_and_preserve_failed_edits() {
    let state_dir = temp_path("oai-reload");
    let big_read = "fn worker() { let x = 1; }\n".repeat(3_500);
    let big_ok_edit = "old_line\n".repeat(600);
    let big_fail_edit = "missing_line\n".repeat(120);

    let make_body = || {
        json!({
            "model": "gpt-5",
            "messages": [
                {"role": "user", "content": "start"},
                {
                    "role": "assistant",
                    "tool_calls": [
                        {"id": "c_read", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"}},
                        {"id": "c_ok", "type": "function", "function": {"name": "edit_file", "arguments": json!({"path": "a.rs", "old_string": big_ok_edit, "new_string": "new_line\n"}).to_string()}},
                        {"id": "c_fail", "type": "function", "function": {"name": "edit_file", "arguments": json!({"path": "b.rs", "old_string": big_fail_edit, "new_string": "x\n"}).to_string()}}
                    ]
                },
                {"role": "tool", "tool_call_id": "c_read", "content": big_read},
                {"role": "tool", "tool_call_id": "c_ok", "content": "applied cleanly"},
                {"role": "tool", "tool_call_id": "c_fail", "content": "Error: target string not found in b.rs"},
                {"role": "assistant", "content": "step done"},
                {"role": "user", "content": "next task"},
                {"role": "assistant", "content": "ack"},
                {"role": "user", "content": "another turn"},
                {"role": "assistant", "content": "ack2"},
                {"role": "user", "content": "boundary"}
            ]
        })
    };

    let cfg = MaskConfig {
        cliff_tokens: 10_000,
        flush_cooldown_turns: 30,
        keep_recent_turns: 2,
        min_item_tokens: 500,
        min_edit_arg_tokens: 100,
        state_dir: Some(state_dir.clone()),
        ..Default::default()
    };
    let headers = vec![("x-memflush-session".to_string(), "reload-sess".to_string())];

    let core1 = MaskCore::new(cfg.clone());
    let mut b1 = make_body();
    let o1 = core1.transform_openai(&mut b1, &headers);
    assert_eq!(o1.event, MaskEvent::Flush);

    let read_stub = b1["messages"][2]["content"].as_str().unwrap().to_string();
    let ok_stub = b1["messages"][1]["tool_calls"][1]["function"]["arguments"]
        .as_str()
        .unwrap()
        .to_string();
    let fail_args = b1["messages"][1]["tool_calls"][2]["function"]["arguments"]
        .as_str()
        .unwrap()
        .to_string();

    assert!(read_stub.starts_with("[masked read:"));
    assert!(ok_stub.contains("_pruned"));
    assert!(
        !fail_args.contains("_pruned") && fail_args.contains("missing_line"),
        "failed edit_file arguments must never be pruned"
    );

    // Simulate daemon restart: brand-new MaskCore loads sticky stubs from disk.
    let core2 = MaskCore::new(cfg);
    let mut b2 = make_body();
    let o2 = core2.transform_openai(&mut b2, &headers);
    assert_eq!(o2.event, MaskEvent::StickyReapply);
    assert_eq!(b2["messages"][2]["content"].as_str().unwrap(), read_stub);
    assert_eq!(
        b2["messages"][1]["tool_calls"][1]["function"]["arguments"]
            .as_str()
            .unwrap(),
        ok_stub
    );
    assert_eq!(
        b2["messages"][1]["tool_calls"][2]["function"]["arguments"]
            .as_str()
            .unwrap(),
        fail_args
    );

    let _ = std::fs::remove_dir_all(&state_dir);
}

#[test]
fn route_security_and_join_url_matrix() {
    let u = Upstreams::default();
    assert!(resolve_route("/p/anthropicfoo/v1/messages", &u).is_none());
    assert!(resolve_route("/p/openaifoo/v1/chat/completions", &u).is_none());
    assert!(resolve_route("/p/groqfoo/openai/v1/chat/completions", &u).is_none());
    assert!(resolve_route("/p/unknown/v1/messages", &u).is_none());
    assert!(resolve_route("/v1/embeddings", &u).is_none());

    let r = resolve_route("/p/openrouter/api/v1/chat/completions?foo=bar", &u).unwrap();
    assert_eq!(
        r.upstream_url,
        "https://openrouter.ai/api/v1/chat/completions?foo=bar"
    );
    let resp = resolve_route("/responses?stream=true", &u).unwrap();
    assert_eq!(resp.mode, RouteMode::Passthrough);
    assert_eq!(
        resp.upstream_url,
        "https://api.openai.com/responses?stream=true"
    );
    assert_eq!(
        join_url("https://api.openai.com/v1", "/v1/chat/completions", None),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(
        join_url(
            "https://api.groq.com/openai/v1",
            "/v1/responses",
            Some("a=1")
        ),
        "https://api.groq.com/openai/v1/responses?a=1"
    );
}

#[test]
fn all_harness_patchers_are_idempotent_and_leak_zero_secrets() {
    let fake_secret = "sk-super-secret-value-99999";
    for h in Harness::ALL {
        let upstream = if h == Harness::Claude {
            Upstream::Anthropic
        } else {
            Upstream::OpenAi
        };
        let opts = PatchOptions {
            host_url: "http://127.0.0.1:8787".to_string(),
            upstream,
            env_key: upstream.default_env_key().to_string(),
            model: upstream.default_model().to_string(),
            provider_id: "memflush".to_string(),
            context_window: 128_000,
            max_tokens: 8_192,
        };
        let (first, _) = patch_harness(h, None, &opts).unwrap();
        let (second, _) = patch_harness(h, Some(&first), &opts).unwrap();
        assert_eq!(
            first,
            second,
            "patcher for {} must be idempotent",
            h.as_str()
        );
        assert!(!first.contains(fake_secret));
        assert!(!first.contains("sk-"));
        let reverted = unpatch_harness(h, &second, "memflush").unwrap();
        assert!(!reverted.contains("127.0.0.1:8787"));
    }
}

#[test]
fn mfl_binary_end_to_end_cli_smoke_init_uninstall_and_stats() {
    let bin = env!("CARGO_BIN_EXE_mfl");
    let home = temp_path("cli-home");
    let stats_file = temp_path("cli-stats.tsv");
    let svg_out = temp_path("cli-card.svg");
    std::fs::create_dir_all(&home).unwrap();

    // --version
    let ver = Command::new(bin).arg("--version").output().unwrap();
    assert!(ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ver.stdout).trim(),
        format!("mfl {}", env!("CARGO_PKG_VERSION"))
    );

    // --help
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_txt = String::from_utf8_lossy(&help.stdout);
    for cmd in [
        "mfl init",
        "mfl start",
        "mfl stop",
        "mfl smoke",
        "mfl stats",
        "mfl doctor",
    ] {
        assert!(
            help_txt.contains(cmd),
            "missing '{cmd}' in help:\n{help_txt}"
        );
    }
    assert!(!help_txt.contains('\u{2014}'));

    // Typo suggestion
    let typo = Command::new(bin).arg("statz").output().unwrap();
    assert!(!typo.status.success());
    assert!(String::from_utf8_lossy(&typo.stderr).contains("Did you mean `mfl stats`?"));

    // mfl init claude --dry-run (no writes)
    let dry = Command::new(bin)
        .args(["init", "claude", "--dry-run", "--upstream", "anthropic"])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .output()
        .unwrap();
    assert!(dry.status.success());
    assert!(!home.join(".claude/settings.json").exists());

    // mfl init claude --no-start --skip-smoke (writes valid settings, no /v1, no raw key)
    let init = Command::new(bin)
        .args([
            "init",
            "claude",
            "--no-start",
            "--skip-smoke",
            "--upstream",
            "anthropic",
        ])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("ANTHROPIC_API_KEY", "sk-ant-do-not-write-this")
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let settings = std::fs::read_to_string(home.join(".claude/settings.json")).unwrap();
    assert!(settings.contains("http://127.0.0.1:8787"));
    assert!(!settings.contains("8787/v1"));
    assert!(!settings.contains("sk-ant-do-not-write-this"));
    assert!(String::from_utf8_lossy(&init.stdout).contains("Done:"));

    // mfl uninstall claude --restore-backup (clean removal)
    let un = Command::new(bin)
        .args(["uninstall", "claude", "--restore-backup"])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .output()
        .unwrap();
    assert!(un.status.success());
    assert!(!home.join(".claude/settings.json").exists());

    // mfl smoke --offline
    let smoke = Command::new(bin)
        .args(["smoke", "--offline", "--no-color"])
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(
        smoke.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&smoke.stdout)
    );
    assert!(String::from_utf8_lossy(&smoke.stdout).contains("4 passed, 0 skipped, 0 failed"));

    // mfl stats (--json, --share, --svg)
    let stats_json = Command::new(bin)
        .args(["stats", "--json", "--no-live"])
        .env("MEMFLUSH_STATS_FILE", &stats_file)
        .output()
        .unwrap();
    assert!(stats_json.status.success());
    let parsed: Value = serde_json::from_slice(&stats_json.stdout).unwrap();
    assert_eq!(parsed["version"], env!("CARGO_PKG_VERSION"));

    let stats_svg = Command::new(bin)
        .args(["stats", "--svg", "--no-live", "--out"])
        .arg(&svg_out)
        .env("MEMFLUSH_STATS_FILE", &stats_file)
        .output()
        .unwrap();
    assert!(stats_svg.status.success());
    let svg_txt = std::fs::read_to_string(&svg_out).unwrap();
    assert!(svg_txt.starts_with("<svg ") && svg_txt.contains("</svg>"));

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_file(&stats_file);
    let _ = std::fs::remove_file(&svg_out);
}
