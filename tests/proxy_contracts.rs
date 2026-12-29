use memflush::mask::{MaskConfig, MaskCore, MaskEvent};
use memflush::proxy::{ProxyServer, RouteMode, Upstreams, resolve_route};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone)]
struct CapturedReq {
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl CapturedReq {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn spawn_mock_upstream(
    label: &'static str,
    sse: bool,
    response_body: String,
) -> (String, Arc<Mutex<Vec<CapturedReq>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured);

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
            let mut headers = Vec::new();
            let mut cl = 0usize;
            loop {
                let mut ln = String::new();
                if reader.read_line(&mut ln).unwrap_or(0) == 0 || ln == "\r\n" || ln == "\n" {
                    break;
                }
                if let Some((k, v)) = ln.trim_end().split_once(':') {
                    let ks = k.trim().to_string();
                    let vs = v.trim().to_string();
                    if ks.eq_ignore_ascii_case("content-length") {
                        cl = vs.parse().unwrap_or(0);
                    }
                    headers.push((ks, vs));
                }
            }
            let mut body_buf = vec![0u8; cl];
            if cl > 0 {
                let _ = reader.read_exact(&mut body_buf);
            }
            cap_clone.lock().unwrap().push(CapturedReq {
                path,
                headers,
                body: String::from_utf8_lossy(&body_buf).to_string(),
            });

            let mut w = stream;
            if sse {
                let _ = write!(
                    w,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-Mock-Upstream: {label}\r\nConnection: close\r\n\r\n{response_body}"
                );
            } else {
                let _ = write!(
                    w,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Mock-Upstream: {label}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                    response_body.len()
                );
            }
            let _ = w.flush();
        }
    });

    (format!("http://{addr}"), captured)
}

fn spawn_proxy(upstreams: Upstreams) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = Arc::new(ProxyServer::new(MaskConfig::default(), upstreams));
    thread::spawn(move || {
        let _ = srv.serve_listener(listener);
    });
    thread::sleep(Duration::from_millis(25));
    format!("http://{addr}")
}

#[test]
fn route_resolution_never_sends_responses_to_anthropic() {
    let u = Upstreams::default();
    let r = resolve_route("/v1/responses", &u).unwrap();
    assert_eq!(r.mode, RouteMode::Passthrough);
    assert_eq!(r.upstream_url, "https://api.openai.com/v1/responses");

    let rg = resolve_route("/p/groq/openai/v1/responses", &u).unwrap();
    assert_eq!(rg.mode, RouteMode::Passthrough);
    assert_eq!(rg.upstream_url, "https://api.groq.com/openai/v1/responses");

    let gc = resolve_route("/p/groq/openai/v1/chat/completions", &u).unwrap();
    assert_eq!(
        gc.upstream_url,
        "https://api.groq.com/openai/v1/chat/completions"
    );

    let or = resolve_route("/p/openrouter/api/v1/chat/completions", &u).unwrap();
    assert_eq!(
        or.upstream_url,
        "https://openrouter.ai/api/v1/chat/completions"
    );

    assert!(resolve_route("/v1/unknown-endpoint", &u).is_none());
}

#[test]
fn loopback_contracts_anthropic_groq_responses_sse_and_tools() {
    let anth_sse = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"Bash\",\"input\":{\"command\":\"ls\"}}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":12}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (anth_url, anth_cap) = spawn_mock_upstream("anthropic", true, anth_sse);

    let oai_sse = "data: {\"id\":\"chatcmpl_1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}],\"usage\":{\"prompt_tokens\":50,\"completion_tokens\":8}}\n\ndata: [DONE]\n\n".to_string();
    let (oai_url, oai_cap) = spawn_mock_upstream("openai", true, oai_sse);

    let groq_sse = "data: {\"id\":\"chatcmpl_g\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_g\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"b.rs\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n".to_string();
    let (groq_url, groq_cap) = spawn_mock_upstream("groq", true, groq_sse);

    let proxy_url = spawn_proxy(Upstreams {
        anthropic: anth_url,
        openai: oai_url,
        groq: groq_url,
        openrouter: "http://127.0.0.1:9".to_string(),
    });

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();

    // 1. Anthropic /v1/messages: headers, cache_control, SSE, tool_use preserved verbatim.
    let anth_req = json!({
        "model": "claude-sonnet-4-6",
        "max_tokens": 128,
        "stream": true,
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral"}}],
        "messages": [{"role": "user", "content": "hi"}]
    });
    let mut r1 = agent
        .post(&format!("{proxy_url}/v1/messages"))
        .header("content-type", "application/json")
        .header("x-api-key", "test-anth-key")
        .header("anthropic-version", "2023-06-01")
        .header("anthropic-beta", "prompt-caching-2024-07-31")
        .send(serde_json::to_vec(&anth_req).unwrap().as_slice())
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    let r1_body = r1.body_mut().read_to_string().unwrap();
    assert!(r1_body.contains("\"tool_use\""));
    let c1 = anth_cap.lock().unwrap().remove(0);
    assert_eq!(c1.path, "/v1/messages");
    assert_eq!(c1.header("x-api-key"), Some("test-anth-key"));
    assert_eq!(c1.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(
        c1.header("anthropic-beta"),
        Some("prompt-caching-2024-07-31")
    );
    let c1_json: Value = serde_json::from_str(&c1.body).unwrap();
    assert_eq!(c1_json["system"][0]["cache_control"]["type"], "ephemeral");

    // 2. Groq /p/groq/openai/v1/chat/completions: zero forbidden fields injected, SSE + tool_calls pass.
    let groq_req = json!({
        "model": "openai/gpt-oss-20b",
        "stream": true,
        "messages": [{"role": "user", "content": "hi"}]
    });
    let mut r2 = agent
        .post(&format!("{proxy_url}/p/groq/openai/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("authorization", "Bearer test-groq-key")
        .send(serde_json::to_vec(&groq_req).unwrap().as_slice())
        .unwrap();
    assert_eq!(r2.status().as_u16(), 200);
    let r2_body = r2.body_mut().read_to_string().unwrap();
    assert!(r2_body.contains("tool_calls"));
    let c2 = groq_cap.lock().unwrap().remove(0);
    assert_eq!(c2.path, "/openai/v1/chat/completions");
    assert_eq!(c2.header("authorization"), Some("Bearer test-groq-key"));
    let c2_json: Value = serde_json::from_str(&c2.body).unwrap();
    for forbidden in ["logprobs", "top_logprobs", "logit_bias", "n"] {
        assert!(
            c2_json.get(forbidden).is_none(),
            "unexpected injected field {forbidden}"
        );
    }
    assert!(c2_json["messages"][0].get("name").is_none());

    // 3. OpenAI /v1/responses: hits OpenAI upstream (never Anthropic), byte-identical passthrough.
    let resp_req = r#"{"model":"gpt-5","input":"hi","stream":true,"tools":[{"type":"function","name":"shell"}]}"#;
    let mut r3 = agent
        .post(&format!("{proxy_url}/v1/responses"))
        .header("content-type", "application/json")
        .header("authorization", "Bearer test-oai-key")
        .send(resp_req.as_bytes())
        .unwrap();
    assert_eq!(r3.status().as_u16(), 200);
    assert_eq!(
        r3.headers()
            .get("x-mock-upstream")
            .and_then(|v| v.to_str().ok()),
        Some("openai")
    );
    let _ = r3.body_mut().read_to_string().unwrap();
    let c3 = oai_cap.lock().unwrap().remove(0);
    assert_eq!(c3.path, "/v1/responses");
    assert_eq!(c3.body, resp_req);
    assert!(
        anth_cap.lock().unwrap().is_empty(),
        "responses must never route to Anthropic"
    );

    // 4. Groq /p/groq/openai/v1/responses: passthrough cleanly to Groq.
    let mut r4 = agent
        .post(&format!("{proxy_url}/p/groq/openai/v1/responses"))
        .header("content-type", "application/json")
        .header("authorization", "Bearer test-groq-key")
        .send(resp_req.as_bytes())
        .unwrap();
    assert_eq!(r4.status().as_u16(), 200);
    let _ = r4.body_mut().read_to_string().unwrap();
    let c4 = groq_cap.lock().unwrap().remove(0);
    assert_eq!(c4.path, "/openai/v1/responses");
    assert_eq!(c4.body, resp_req);

    // 5. Unknown /v1 route fails closed with 404 (never falls through to Anthropic).
    let r5 = agent
        .post(&format!("{proxy_url}/v1/does-not-exist"))
        .send(b"{}".as_slice())
        .unwrap();
    assert_eq!(r5.status().as_u16(), 404);
    assert!(anth_cap.lock().unwrap().is_empty());

    // 6. Loopback guard helper accepts localhost and rejects LAN bind addresses.
    assert!(memflush::proxy::is_loopback_host("127.0.0.1"));
    assert!(memflush::proxy::is_loopback_host("localhost"));
    assert!(!memflush::proxy::is_loopback_host("0.0.0.0"));
}

#[test]
fn trace_405_and_get_do_not_mutate_state_and_long_sse_preserves_usage() {
    use memflush::mask::{ProviderKind, est_tokens, extract_usage, is_edit_failure};

    // Long (>64 KB) Anthropic SSE stream where message_start is at the very start.
    let pad = "a".repeat(80_000);
    let long_anth_sse = format!(
        "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":1200,\"cache_read_input_tokens\":900}}}}}}\n\n\
         event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"{pad}\"}}}}\n\n\
         event: message_delta\ndata: {{\"type\":\"message_delta\",\"usage\":{{\"output_tokens\":25}}}}\n\n"
    );
    let (anth_url, _anth_cap) = spawn_mock_upstream("anthropic", true, long_anth_sse);
    let stats_path = std::env::temp_dir().join(format!(
        "mfl-long-sse-{}.tsv",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = Arc::new(
        ProxyServer::new(
            MaskConfig::default(),
            Upstreams {
                anthropic: anth_url,
                openai: "http://127.0.0.1:9".to_string(),
                groq: "http://127.0.0.1:9".to_string(),
                openrouter: "http://127.0.0.1:9".to_string(),
            },
        )
        .with_stats_path(Some(stats_path.clone())),
    );
    let srv_ref = Arc::clone(&srv);
    thread::spawn(move || {
        let _ = srv_ref.serve_listener(listener);
    });
    thread::sleep(Duration::from_millis(25));
    let proxy_url = format!("http://{addr}");

    // TRACE /v1/messages -> 405 WITHOUT incrementing requests or creating a session.
    {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        let body = r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"hi"}]}"#;
        write!(
            s,
            "TRACE /v1/messages HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 405"), "got: {resp}");
        assert_eq!(srv.core.stats().requests, 0);
        assert_eq!(srv.core.stats().active_sessions, 0);
    }

    // Malformed Content-Length -> 400 Bad Request instead of silently reading 0 bytes.
    {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "POST /v1/messages HTTP/1.1\r\nHost: {addr}\r\nContent-Length: notanumber\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 400"), "got: {resp}");
    }

    // Long (>64 KB) Anthropic SSE stream still records message_start prompt/cached tokens.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();
    let req_body = json!({
        "model": "claude-sonnet-4-6",
        "stream": true,
        "messages": [{"role": "user", "content": "hi"}]
    });
    let mut r = agent
        .post(&format!("{proxy_url}/v1/messages"))
        .header("content-type", "application/json")
        .header("x-api-key", "test-key")
        .send(serde_json::to_vec(&req_body).unwrap().as_slice())
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.body_mut().read_to_string().unwrap();

    let st = memflush::stats::load_stats_from_path(&stats_path, None, None);
    assert_eq!(st.requests, 1);
    assert_eq!(st.prompt_tokens, 2_100);
    assert_eq!(st.cached_tokens, 900);
    let _ = std::fs::remove_file(&stats_path);

    // Zero-alloc token estimator, case-insensitive error check, and spaceless SSE data: line.
    assert!(est_tokens(&json!({"a": "hello world", "b": [1, 2, 3]})) >= 6);
    assert!(is_edit_failure(&json!({"text": "File Not Found"})));
    assert!(is_edit_failure(&json!({"error": "boom"})));
    assert!(!is_edit_failure(&json!({"ok": "applied cleanly"})));
    let (pt, ct) = extract_usage(
        ProviderKind::OpenAi,
        br#"data:{"usage":{"prompt_tokens":321,"prompt_tokens_details":{"cached_tokens":200}}}"#,
    );
    assert_eq!((pt, ct), (321, 200));
}

#[test]
fn masking_enforces_cooldown_and_preserves_cache_control_and_sticky_stubs() {
    let core = MaskCore::new(MaskConfig {
        cliff_tokens: 15_000,
        flush_cooldown_turns: 30,
        keep_recent_turns: 2,
        min_item_tokens: 500,
        ..Default::default()
    });

    let big_read = "fn alpha() {}\n".repeat(4_500);
    let make_body = |extra_user: &str| {
        let mut msgs = vec![
            json!({"role":"user","content":"step 1"}),
            json!({"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"src/a.rs"}}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":big_read,"cache_control":{"type":"ephemeral"}}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"done 1"}]}),
            json!({"role":"user","content":"step 2"}),
            json!({"role":"assistant","content":[{"type":"text","text":"done 2"}]}),
            json!({"role":"user","content":"step 3"}),
            json!({"role":"assistant","content":[{"type":"text","text":"done 3"}]}),
            json!({"role":"user","content":extra_user}),
        ];
        if extra_user == "second" {
            let big2 = "fn beta() {}\n".repeat(4_500);
            msgs.splice(
                4..4,
                [
                    json!({"role":"assistant","content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"src/b.rs"}}]}),
                    json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t2","content":big2}]}),
                ],
            );
        }
        json!({"model":"claude-sonnet-4-6","messages":msgs})
    };

    let headers = vec![("x-memflush-session".to_string(), "sess-1".to_string())];
    let mut b1 = make_body("first");
    let o1 = core.transform_anthropic(&mut b1, &headers);
    assert_eq!(o1.event, MaskEvent::Flush);
    assert!(o1.changed);
    // Sibling cache_control on the masked tool_result block stays intact.
    assert_eq!(
        b1["messages"][2]["content"][0]["cache_control"]["type"],
        "ephemeral"
    );
    let stub1 = b1["messages"][2]["content"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(stub1.starts_with("[masked read:"));

    // Second turn immediately after: cooldown blocks flushing t2, while t1 stays sticky.
    let mut b2 = make_body("second");
    let o2 = core.transform_anthropic(&mut b2, &headers);
    assert_eq!(o2.event, MaskEvent::StickyReapply);
    assert_eq!(
        b2["messages"][2]["content"][0]["content"].as_str().unwrap(),
        stub1
    );
    let t2_content = b2["messages"][5]["content"][0]["content"].as_str().unwrap();
    assert!(
        !t2_content.starts_with("[masked "),
        "cooldown must block early second warm flush"
    );
}
