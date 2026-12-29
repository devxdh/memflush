//! Local HTTP/1.1 reverse proxy supporting 3 wire formats with SSE passthrough:
//!
//! 1. `POST /v1/messages` (Anthropic Messages API) - masking + SSE passthrough
//! 2. `POST /v1/chat/completions` (OpenAI / Groq / OpenRouter) - masking + SSE passthrough
//! 3. `POST /v1/responses` (OpenAI / Groq Responses API) - transparent passthrough + SSE ONLY in v1
//!
//! Also supports provider prefixes so one daemon on `127.0.0.1:8787` can serve
//! multiple API-key upstreams at once:
//! - `/p/anthropic/...` -> `anthropic` upstream (default `https://api.anthropic.com`)
//! - `/p/openai/...` -> `openai` upstream (default `https://api.openai.com`)
//! - `/p/groq/...` -> `groq` upstream (default `https://api.groq.com`)
//! - `/p/openrouter/...` -> `openrouter` upstream (default `https://openrouter.ai`)
//!
//! Unknown `/v1/...` routes fail closed with HTTP 404 instead of silently
//! falling through to Anthropic.

use crate::mask::{MaskConfig, MaskCore, MaskEvent, ProviderKind, extract_usage};
use crate::stats::{StatEvent, record_event_to_path};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::thread;
use std::time::Duration;

static INSTALL_TLS_PROVIDER: Once = Once::new();

fn ensure_tls_provider() {
    INSTALL_TLS_PROVIDER.call_once(|| {
        // Why: keep `ring` over `aws-lc-sys` so static Linux musl and cross-platform
        // release builds compile cleanly without requiring `cmake`.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Return true if `host` refers to a loopback interface (`127.0.0.1`, `localhost`, `::1`).
pub fn is_loopback_host(host: &str) -> bool {
    matches!(host.trim(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
        || host.trim().starts_with("127.")
}

pub const DEFAULT_ANTHROPIC_UPSTREAM: &str = "https://api.anthropic.com";
pub const DEFAULT_OPENAI_UPSTREAM: &str = "https://api.openai.com";
pub const DEFAULT_GROQ_UPSTREAM: &str = "https://api.groq.com";
pub const DEFAULT_OPENROUTER_UPSTREAM: &str = "https://openrouter.ai";

const SKIP_REQ_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "accept-encoding",
    "expect",
];
const SKIP_RESP_HEADERS: &[&str] = &[
    "transfer-encoding",
    "connection",
    "content-length",
    "content-encoding",
];
const MAX_REQ_BYTES: usize = 32 * 1024 * 1024;

/// Upstream base URLs for each supported API-key provider.
#[derive(Debug, Clone)]
pub struct Upstreams {
    pub anthropic: String,
    pub openai: String,
    pub groq: String,
    pub openrouter: String,
}

impl Default for Upstreams {
    fn default() -> Self {
        Self {
            anthropic: DEFAULT_ANTHROPIC_UPSTREAM.to_string(),
            openai: DEFAULT_OPENAI_UPSTREAM.to_string(),
            groq: DEFAULT_GROQ_UPSTREAM.to_string(),
            openrouter: DEFAULT_OPENROUTER_UPSTREAM.to_string(),
        }
    }
}

/// How a matched route handles the request body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteMode {
    /// Apply deterministic masking + sticky stubs on JSON request body.
    Mask(ProviderKind),
    /// Forward request and response bytes verbatim (used for `/v1/responses` in v1).
    Passthrough,
}

/// Resolved upstream URL and handling mode for one incoming HTTP path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTarget {
    pub mode: RouteMode,
    pub upstream_url: String,
}

/// Resolve an incoming request path to an upstream URL and handling mode.
///
/// Guarantees `/v1/responses` (and `/responses`) NEVER falls through to Anthropic.
pub fn resolve_route(raw_path: &str, upstreams: &Upstreams) -> Option<RouteTarget> {
    let (path_no_q, query) = match raw_path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_path, None),
    };

    // 1. Explicit provider prefix routes (`/p/<provider>/...`).
    if let Some(rest) = path_no_q.strip_prefix("/p/") {
        if let Some(sub) = rest.strip_prefix("anthropic") {
            let clean_sub = if sub.is_empty() { "/" } else { sub };
            if !clean_sub.starts_with('/') {
                return None;
            }
            let mode = if is_messages_path(clean_sub) {
                RouteMode::Mask(ProviderKind::Anthropic)
            } else {
                RouteMode::Passthrough
            };
            return Some(RouteTarget {
                mode,
                upstream_url: join_url(&upstreams.anthropic, clean_sub, query),
            });
        }
        if let Some(sub) = rest.strip_prefix("openai") {
            let clean_sub = if sub.is_empty() { "/" } else { sub };
            if !clean_sub.starts_with('/') {
                return None;
            }
            let mode = if is_chat_completions_path(clean_sub) {
                RouteMode::Mask(ProviderKind::OpenAi)
            } else {
                RouteMode::Passthrough
            };
            return Some(RouteTarget {
                mode,
                upstream_url: join_url(&upstreams.openai, clean_sub, query),
            });
        }
        if let Some(sub) = rest.strip_prefix("groq") {
            let clean_sub = if sub.is_empty() { "/" } else { sub };
            if !clean_sub.starts_with('/') {
                return None;
            }
            let mode = if is_chat_completions_path(clean_sub) {
                RouteMode::Mask(ProviderKind::OpenAi)
            } else {
                RouteMode::Passthrough
            };
            return Some(RouteTarget {
                mode,
                upstream_url: join_url(&upstreams.groq, clean_sub, query),
            });
        }
        if let Some(sub) = rest.strip_prefix("openrouter") {
            let clean_sub = if sub.is_empty() { "/" } else { sub };
            if !clean_sub.starts_with('/') {
                return None;
            }
            let mode = if is_chat_completions_path(clean_sub) {
                RouteMode::Mask(ProviderKind::OpenAi)
            } else {
                RouteMode::Passthrough
            };
            return Some(RouteTarget {
                mode,
                upstream_url: join_url(&upstreams.openrouter, clean_sub, query),
            });
        }
        return None;
    }

    // 2. Standard unprefixed wire paths.
    if is_messages_path(path_no_q) {
        return Some(RouteTarget {
            mode: RouteMode::Mask(ProviderKind::Anthropic),
            upstream_url: join_url(&upstreams.anthropic, path_no_q, query),
        });
    }
    if is_chat_completions_path(path_no_q) {
        return Some(RouteTarget {
            mode: RouteMode::Mask(ProviderKind::OpenAi),
            upstream_url: join_url(&upstreams.openai, path_no_q, query),
        });
    }
    if is_responses_path(path_no_q) {
        // Explicit v1 rule: transparent passthrough + SSE streaming to OpenAI upstream.
        // Never falls through to Anthropic.
        return Some(RouteTarget {
            mode: RouteMode::Passthrough,
            upstream_url: join_url(&upstreams.openai, path_no_q, query),
        });
    }
    if path_no_q == "/v1/models" || path_no_q == "/models" {
        return Some(RouteTarget {
            mode: RouteMode::Passthrough,
            upstream_url: join_url(&upstreams.openai, path_no_q, query),
        });
    }

    None
}

fn is_messages_path(p: &str) -> bool {
    p == "/v1/messages"
        || p.starts_with("/v1/messages/")
        || p == "/messages"
        || p.starts_with("/messages/")
}

fn is_chat_completions_path(p: &str) -> bool {
    p.ends_with("/chat/completions") || p.contains("/chat/completions/")
}

fn is_responses_path(p: &str) -> bool {
    p == "/v1/responses"
        || p.starts_with("/v1/responses/")
        || p == "/responses"
        || p.starts_with("/responses/")
        || p.ends_with("/openai/v1/responses")
}

/// Join upstream base URL and forwarded path without duplicating trailing `/v1` or `/openai/v1`.
pub fn join_url(base: &str, fwd_path: &str, query: Option<&str>) -> String {
    let b = base.trim_end_matches('/');
    let mut p = fwd_path;
    if (b.ends_with("/v1")
        || b.ends_with("/openai/v1")
        || b.ends_with("/api/v1")
        || b.ends_with("/openai"))
        && p.starts_with("/v1/")
    {
        p = &p[3..];
    } else if b.ends_with("/openai") && p.starts_with("/openai/") {
        p = &p[7..];
    }
    let mut full = if p.starts_with('/') {
        format!("{b}{p}")
    } else {
        format!("{b}/{p}")
    };
    if let Some(q) = query
        && !q.is_empty()
    {
        full.push('?');
        full.push_str(q);
    }
    full
}

/// Local loopback HTTP/1.1 proxy server sharing one [`MaskCore`] and [`ureq::Agent`].
pub struct ProxyServer {
    pub core: Arc<MaskCore>,
    pub upstreams: Arc<Upstreams>,
    pub stats_path: Option<PathBuf>,
    agent: ureq::Agent,
}

impl ProxyServer {
    pub fn new(mask_cfg: MaskConfig, upstreams: Upstreams) -> Self {
        ensure_tls_provider();
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_send_request(Some(Duration::from_secs(60)))
            .timeout_recv_response(Some(Duration::from_secs(180)))
            .timeout_per_read(Some(Duration::from_secs(180)))
            .timeout_recv_body(None)
            .build();
        Self {
            core: Arc::new(MaskCore::new(mask_cfg)),
            upstreams: Arc::new(upstreams),
            stats_path: None,
            agent: config.into(),
        }
    }

    /// Enables persistent local request/savings stats recording to `path` (TSV).
    pub fn with_stats_path(mut self, path: Option<PathBuf>) -> Self {
        self.stats_path = path;
        self
    }

    /// Binds a TCP listener on `host:port` and serves requests forever.
    pub fn bind_and_serve(self: Arc<Self>, host: &str, port: u16) -> std::io::Result<()> {
        let listener = TcpListener::bind((host, port))?;
        eprintln!(
            "mfl listening on http://{host}:{port} (cliff_tokens={}, flush_cooldown_turns={}, /v1/responses=passthrough)",
            self.core.cfg.cliff_tokens, self.core.cfg.flush_cooldown_turns
        );
        self.serve_listener(listener)
    }

    /// Serves incoming connections from an already-bound listener (handy for tests).
    pub fn serve_listener(self: Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    let srv = Arc::clone(&self);
                    thread::spawn(move || {
                        let _ = srv.handle_conn(stream);
                    });
                }
                Err(e) => {
                    eprintln!("accept error: {e}");
                }
            }
        }
        Ok(())
    }

    fn handle_conn(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(180)));

        let req = match read_http_request(&mut stream) {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                let body = serde_json::to_vec(&json!({
                    "error": {
                        "type": "invalid_request",
                        "message": e.to_string()
                    }
                }))
                .unwrap_or_default();
                return write_simple_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    "application/json",
                    &body,
                    &[],
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let body = serde_json::to_vec(&json!({
                    "error": {
                        "type": "payload_too_large",
                        "message": e.to_string()
                    }
                }))
                .unwrap_or_default();
                return write_simple_response(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    "application/json",
                    &body,
                    &[],
                );
            }
            Err(e) => return Err(e),
        };

        let path_no_q = req
            .path
            .split_once('?')
            .map(|(p, _)| p)
            .unwrap_or(&req.path);
        if req.method == "GET"
            && (path_no_q == "/__memflush/stats" || path_no_q == "/__sliceread/stats")
        {
            let body =
                serde_json::to_vec_pretty(&self.core.stats()).unwrap_or_else(|_| b"{}".to_vec());
            return write_simple_response(&mut stream, 200, "OK", "application/json", &body, &[]);
        }

        if req.method == "GET" && path_no_q == "/__memflush/health" {
            let body = serde_json::to_vec(&json!({
                "status": "ok",
                "version": env!("CARGO_PKG_VERSION"),
                "routes": {
                    "/v1/messages": "mask+sse",
                    "/v1/chat/completions": "mask+sse",
                    "/v1/responses": "passthrough+sse",
                }
            }))
            .unwrap_or_default();
            return write_simple_response(&mut stream, 200, "OK", "application/json", &body, &[]);
        }

        let Some(route) = resolve_route(&req.path, &self.upstreams) else {
            let body = serde_json::to_vec(&json!({
                "error": {
                    "type": "not_found",
                    "message": format!("unsupported memflush route: {}", path_no_q)
                }
            }))
            .unwrap_or_default();
            return write_simple_response(
                &mut stream,
                404,
                "Not Found",
                "application/json",
                &body,
                &[],
            );
        };

        if !matches!(
            req.method.as_str(),
            "GET" | "HEAD" | "OPTIONS" | "DELETE" | "PUT" | "PATCH" | "POST"
        ) {
            let body = serde_json::to_vec(&json!({
                "error": {
                    "type": "method_not_allowed",
                    "message": format!("unsupported HTTP method: {}", req.method)
                }
            }))
            .unwrap_or_default();
            return write_simple_response(
                &mut stream,
                405,
                "Method Not Allowed",
                "application/json",
                &body,
                &[],
            );
        }

        self.core.inc_requests();

        let content_type = find_header(&req.headers, "content-type")
            .unwrap_or("")
            .to_ascii_lowercase();
        let bypass_env = std::env::var("MEMFLUSH_BYPASS").as_deref() == Ok("1")
            || std::env::var("SLICEREAD_BYPASS").as_deref() == Ok("1");

        let raw_bytes = req.body.len();
        let mut out_body = req.body;
        let mut did_mask = false;
        let mut mask_event = MaskEvent::Pass;
        let mut sess_key = String::new();
        let mut usage_provider: Option<ProviderKind> = None;
        let mut evicted_tokens: usize = 0;
        let mut suffix_busted: usize = 0;
        let mut did_fail_open = false;
        let provider_label = classify_provider_label(path_no_q, &route.mode);

        if req.method == "POST"
            && let RouteMode::Mask(provider) = route.mode
        {
            usage_provider = Some(provider);
            if !self.core.cfg.bypass
                && !bypass_env
                && !out_body.is_empty()
                && content_type.contains("application/json")
            {
                match serde_json::from_slice::<Value>(&out_body) {
                    Ok(mut parsed) if parsed.is_object() => {
                        let outcome = match provider {
                            ProviderKind::Anthropic => {
                                self.core.transform_anthropic(&mut parsed, &req.headers)
                            }
                            ProviderKind::OpenAi => {
                                self.core.transform_openai(&mut parsed, &req.headers)
                            }
                        };
                        sess_key = outcome.session_key;
                        mask_event = outcome.event;
                        evicted_tokens = outcome.evicted_tokens;
                        suffix_busted = outcome.suffix_busted;
                        if outcome.changed {
                            if let Ok(encoded) = serde_json::to_vec(&parsed) {
                                out_body = encoded;
                                did_mask = true;
                            } else {
                                self.core.inc_fail_opens();
                                did_fail_open = true;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {
                        self.core.inc_fail_opens();
                        did_fail_open = true;
                    }
                }
            }
        }
        let out_bytes = out_body.len();

        // Build upstream request preserving auth, anthropic-version, anthropic-beta, etc. verbatim.
        let mut upstream_res = match req.method.as_str() {
            "GET" => {
                let mut rb = self.agent.get(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.call()
            }
            "HEAD" => {
                let mut rb = self.agent.head(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.call()
            }
            "OPTIONS" => {
                let mut rb = self.agent.options(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.call()
            }
            "DELETE" => {
                let mut rb = self.agent.delete(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.call()
            }
            "PUT" => {
                let mut rb = self.agent.put(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.send(out_body.as_slice())
            }
            "PATCH" => {
                let mut rb = self.agent.patch(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.send(out_body.as_slice())
            }
            "POST" => {
                let mut rb = self.agent.post(&route.upstream_url);
                for (k, v) in &req.headers {
                    if !should_skip_req_header(k) {
                        rb = rb.header(k, v);
                    }
                }
                rb.send(out_body.as_slice())
            }
            other => {
                let body = serde_json::to_vec(&json!({
                    "error": {
                        "type": "method_not_allowed",
                        "message": format!("unsupported HTTP method: {other}")
                    }
                }))
                .unwrap_or_default();
                return write_simple_response(
                    &mut stream,
                    405,
                    "Method Not Allowed",
                    "application/json",
                    &body,
                    &[],
                );
            }
        };

        let mut resp = match upstream_res.as_mut() {
            Ok(_) => upstream_res.unwrap(),
            Err(err) => {
                let body = serde_json::to_vec(&json!({
                    "error": {
                        "type": "upstream_error",
                        "message": format!("upstream request failed: {err}")
                    }
                }))
                .unwrap_or_default();
                return write_simple_response(
                    &mut stream,
                    502,
                    "Bad Gateway",
                    "application/json",
                    &body,
                    &[],
                );
            }
        };

        let status = resp.status().as_u16();
        let reason = resp.status().canonical_reason().unwrap_or("OK");
        let mut resp_headers: Vec<(String, String)> = Vec::new();
        let mut is_sse = false;
        for (k, v) in resp.headers() {
            let kl = k.as_str().to_ascii_lowercase();
            let Ok(vs) = v.to_str() else { continue };
            if kl == "content-type" && vs.to_ascii_lowercase().contains("text/event-stream") {
                is_sse = true;
            }
            if SKIP_RESP_HEADERS.contains(&kl.as_str()) {
                continue;
            }
            resp_headers.push((k.as_str().to_string(), vs.to_string()));
        }
        resp_headers.push((
            "X-Memflush-Masked".to_string(),
            if did_mask { "1" } else { "0" }.to_string(),
        ));
        resp_headers.push((
            "X-Memflush-Event".to_string(),
            mask_event.as_str().to_string(),
        ));

        let mut prompt_tokens = 0usize;
        let mut cached_tokens = 0usize;
        let ev_name = if did_fail_open {
            "fail_open"
        } else if matches!(route.mode, RouteMode::Passthrough) {
            "passthrough"
        } else {
            mask_event.as_str()
        };

        if is_sse {
            write!(stream, "HTTP/1.1 {status} {reason}\r\n")?;
            for (k, v) in &resp_headers {
                write!(stream, "{k}: {v}\r\n")?;
            }
            write!(
                stream,
                "Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            )?;
            stream.flush()?;

            let mut reader = resp.body_mut().as_reader();
            let mut buf = [0u8; 4096];
            // Preserve the start of the stream so Anthropic `message_start` usage
            // (input_tokens / cache_read_input_tokens) is never dropped on >64 KB streams.
            let mut head: Vec<u8> = Vec::with_capacity(8192);
            let mut tail: Vec<u8> = Vec::new();
            const HEAD_CAP: usize = 16_384;
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                if head.len() < HEAD_CAP {
                    let take = (HEAD_CAP - head.len()).min(n);
                    head.extend_from_slice(&buf[..take]);
                }
                if tail.len() < 65_536 {
                    tail.extend_from_slice(&buf[..n]);
                } else {
                    let keep = 32_768usize.min(tail.len());
                    tail.drain(..tail.len() - keep);
                    tail.extend_from_slice(&buf[..n]);
                }
                write!(stream, "{n:x}\r\n")?;
                stream.write_all(&buf[..n])?;
                write!(stream, "\r\n")?;
                stream.flush()?;
            }

            if let Some(p) = usage_provider {
                let (pt_t, ct_t) = extract_usage(p, &tail);
                if pt_t > 0 || ct_t > 0 {
                    prompt_tokens = pt_t;
                    cached_tokens = ct_t;
                } else {
                    let (pt_h, ct_h) = extract_usage(p, &head);
                    prompt_tokens = pt_h;
                    cached_tokens = ct_h;
                }
                self.core
                    .record_usage(&sess_key, prompt_tokens, cached_tokens);
            }

            // Record stats before sending the terminal chunk so readers inspecting
            // `stats.tsv` immediately after EOF never race the writer thread.
            if let Some(ref stats_path) = self.stats_path {
                let _ = record_event_to_path(
                    stats_path,
                    &StatEvent {
                        provider: provider_label,
                        event: ev_name,
                        raw_bytes,
                        out_bytes,
                        evicted_tokens,
                        suffix_busted,
                        prompt_tokens,
                        cached_tokens,
                    },
                );
            }

            write!(stream, "0\r\n\r\n")?;
            stream.flush()?;
        } else {
            let mut body = Vec::new();
            resp.body_mut().as_reader().read_to_end(&mut body)?;

            if let Some(p) = usage_provider {
                let (pt, ct) = extract_usage(p, &body);
                prompt_tokens = pt;
                cached_tokens = ct;
                self.core.record_usage(&sess_key, pt, ct);
            }

            // Record stats before flushing the response so callers that inspect
            // `stats.tsv` right after receiving HTTP 200 never see a stale row count.
            if let Some(ref stats_path) = self.stats_path {
                let _ = record_event_to_path(
                    stats_path,
                    &StatEvent {
                        provider: provider_label,
                        event: ev_name,
                        raw_bytes,
                        out_bytes,
                        evicted_tokens,
                        suffix_busted,
                        prompt_tokens,
                        cached_tokens,
                    },
                );
            }

            write!(stream, "HTTP/1.1 {status} {reason}\r\n")?;
            for (k, v) in &resp_headers {
                write!(stream, "{k}: {v}\r\n")?;
            }
            write!(
                stream,
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            stream.write_all(&body)?;
            stream.flush()?;
        }

        Ok(())
    }
}

fn classify_provider_label(path_no_q: &str, mode: &RouteMode) -> &'static str {
    if let Some(rest) = path_no_q.strip_prefix("/p/") {
        if rest.starts_with("anthropic") {
            return "anthropic";
        }
        if rest.starts_with("groq") {
            return "groq";
        }
        if rest.starts_with("openrouter") {
            return "openrouter";
        }
        if rest.starts_with("openai") {
            return "openai";
        }
    }
    match mode {
        RouteMode::Mask(ProviderKind::Anthropic) => "anthropic",
        RouteMode::Mask(ProviderKind::OpenAi) => "openai",
        RouteMode::Passthrough => "openai",
    }
}

struct HttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<HttpRequest>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    let n = reader.read_line(&mut req_line)?;
    if n == 0 {
        return Ok(None);
    }
    let parts: Vec<&str> = req_line
        .trim_end_matches(&['\r', '\n'][..])
        .split_whitespace()
        .collect();
    if parts.len() < 2 {
        return Ok(None);
    }
    let method = parts[0].to_string();
    let path = parts[1].to_string();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    let mut is_chunked = false;
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.trim_end_matches(&['\r', '\n'][..]).split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("invalid Content-Length header: {val}"),
                    )
                })?;
            } else if key.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
            headers.push((key, val));
        }
    }

    let body = if is_chunked {
        read_chunked_body(&mut reader)?
    } else if content_length > MAX_REQ_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("request body {content_length} bytes exceeds MAX_REQ_BYTES ({MAX_REQ_BYTES})"),
        ));
    } else if content_length > 0 {
        let mut buf = vec![0u8; content_length];
        reader.read_exact(&mut buf)?;
        buf
    } else {
        Vec::new()
    };

    Ok(Some(HttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn read_chunked_body(reader: &mut impl BufRead) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        if reader.read_line(&mut size_line)? == 0 {
            break;
        }
        let hex = size_line.trim().split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(hex, 16).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid chunk size: {hex}"),
            )
        })?;
        if size == 0 {
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        if out.len() + size > MAX_REQ_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "request body exceeds MAX_REQ_BYTES",
            ));
        }
        let start = out.len();
        out.resize(start + size, 0);
        reader.read_exact(&mut out[start..])?;
        let mut crlf = String::new();
        let _ = reader.read_line(&mut crlf);
    }
    Ok(out)
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    write!(stream, "HTTP/1.1 {status} {reason}\r\n")?;
    write!(stream, "Content-Type: {content_type}\r\n")?;
    for (k, v) in extra {
        write!(stream, "{k}: {v}\r\n")?;
    }
    write!(
        stream,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn should_skip_req_header(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    SKIP_REQ_HEADERS.contains(&low.as_str())
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}
