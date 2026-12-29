# `memflush` (`mfl`) Architecture

`memflush` (`mfl`) is a small local HTTP proxy written in Rust. It sits between your API-key coding agent and your model provider, keeps long conversations from growing forever, and protects your prompt cache while doing it.

It uses **no Python**, **no ML models**, **no async runtime (`tokio`)**, **no extra LLM calls**, and **no telemetry**. On Linux release builds, it is statically linked with `musl` and ships as a single `~3.1 MB` binary.

---

## 1. The Big Picture

```text
Coding Agent (Claude Code, Codex, OpenCode, pi, Hermes, OpenClaw)
        |
        |  http://127.0.0.1:8787  (loopback only by default)
        v
+-------------------------------------------------------------------+
|  1. HTTP Listener & Guard (src/proxy.rs)                          |
|     - Parses request line, headers, Content-Length / chunked body |
|     - Rejects >32 MiB (413), malformed framing (400),             |
|       unknown routes (404), unsupported methods (405)             |
|     - Serves /__memflush/health and /__memflush/stats locally     |
+-------------------------------------------------------------------+
        |
        v
+-------------------------------------------------------------------+
|  2. Route & Mode Resolver (src/proxy.rs)                          |
|     - POST /v1/messages            -> Mask(Anthropic) + SSE       |
|     - POST /v1/chat/completions    -> Mask(OpenAi) + SSE          |
|     - POST /v1/responses           -> Passthrough + SSE (v1)      |
|     - /p/{anthropic,openai,groq,openrouter}/... multi-upstream    |
+-------------------------------------------------------------------+
        |
        v
+-------------------------------------------------------------------+
|  3. Deterministic Masking Engine (src/mask.rs)                    |
|     - Reapplies saved sticky stubs byte-for-byte first            |
|     - Only considers new cuts at a clean user task boundary       |
|     - Waits for cliff (55K tok) or cold cache (270s idle)         |
|     - Checks 30-turn cooldown + ROI break-even math (1.15x)       |
|     - Never touches recent turns, errors, or cache_control        |
|     - Fail-opens to original body if JSON cannot be parsed        |
+-------------------------------------------------------------------+
        |
        |  TLS via ureq + rustls (ring + webpki-roots, no cmake)
        v
Upstream API (Anthropic, OpenAI, Groq, OpenRouter)
        |
        |  SSE stream or JSON response (forwarded immediately)
        v
+-------------------------------------------------------------------+
|  4. Stream & Usage Recorder (src/proxy.rs, src/stats.rs)          |
|     - Streams chunks straight to the agent as they arrive         |
|     - Captures head (16 KiB) + tail (32 KiB) so Anthropic         |
|       message_start cache tokens are never lost on >64 KB streams |
|     - Appends one numeric row (0600, no prompts/keys) to stats.tsv|
+-------------------------------------------------------------------+
```

---

## 2. Why `mfl` Works This Way

Long coding sessions mostly resend old file reads, big command outputs, and applied edit payloads on every turn. That sounds wasteful, so naive trimmers delete old text every few turns.

Under modern prompt caching, that backfires: **rewriting history mid-session invalidates the cached prefix**, so you end up paying full price to re-cache the rest of the conversation again and again.

`mfl` avoids that trap with four plain rules:

1. **Wait for a real cliff:** Leave short and medium sessions untouched until the prompt crosses `--cliff-tokens 55000` (or the cache has already gone cold after `--cache-ttl 270` idle seconds, making a cleanup free).
2. **Cut only at a clean boundary:** Only start a new flush on a user turn boundary, never in the middle of a tool-call loop.
3. **Lock every stub forever (sticky map):** Once a stale tool result or applied edit call is replaced with a short semantic stub (keeping file paths, line ranges, symbols, diff summary, or command exit status), save that exact string in `SessionState` and replay it byte-for-byte on every later turn so the cache re-warms right away.
4. **Enforce cooldown and break-even math:** Wait `--flush-cooldown-turns 30` turns between warm flushes, and only flush when expected cache-read savings beat the one-time prefix rewrite cost by `--min-roi 1.15`.

---

## 3. Module Map (`src/`)

| File | Job in plain English |
| :--- | :--- |
| `src/lib.rs` | Exposes all modules so integration tests can test the engine and proxy directly. |
| `src/main.rs` | CLI parser and command router (`init`, `start`, `stop`, `serve`, `service`, `setup`, `smoke`, `stats`, `doctor`, `update`, `uninstall`). |
| `src/mask.rs` | The core masking engine: zero-allocation token estimator, error detector, ROI cut picker, sticky stub builders, session disk persistence, TTL cleanup, and SSE/JSON usage parser. |
| `src/proxy.rs` | Multi-threaded stdlib `TcpListener` HTTP/1.1 proxy with `ureq`/`rustls` forwarding, provider-prefix routing, method/size guards, chunked streaming, and fail-open handling. |
| `src/config.rs` | Safe config file patchers and unpatchers for 6 agents (Claude Code, Codex CLI, pi.dev, OpenCode, Hermes Agent, OpenClaw), plus `.bak.<UTC>` backups and `backups.json` rollback manifest. |
| `src/setup.rs` | User workflows for `mfl init` (with quiet `systemd`/`launchd` service setup), `mfl smoke` (offline + live TLS/SSE), `mfl doctor`, `mfl stats`, and `mfl uninstall`. |
| `src/stats.rs` | Local `0600` append-only `stats.tsv` ledger, rate-card math, terminal summary table, Markdown `--share` snippet, JSON output, and dependency-free SVG/PNG card exporter. |
| `src/ui.rs` | `NO_COLOR`-aware ANSI color palette, status tags (`[OK]`, `[PASS]`, `[WARN]`, `[SKIP]`, `[FAIL]`), and Levenshtein typo hints. |
| `src/update.rs` | `mfl update` installer detection (Homebrew, Cargo, install script), active-service restart, and 24h background GitHub release check. |

---

## 4. Wire-Format & Provider Rules

| Route | Mode in v1 | Upstream | Key guarantees |
| :--- | :--- | :--- | :--- |
| `POST /v1/messages` | Masking + SSE | `api.anthropic.com` | Keeps `X-Api-Key`, `Authorization: Bearer`, `anthropic-version`, `anthropic-beta`, and sibling `cache_control` markers verbatim. |
| `POST /v1/chat/completions` | Masking + SSE | OpenAI, Groq, or OpenRouter | Never injects `logprobs`, `top_logprobs`, `logit_bias`, `messages[].name`, or `n` (required for Groq). |
| `POST /v1/responses` | Passthrough + SSE | OpenAI or Groq | Forwarded byte-for-byte in v1. Never routed to Anthropic. |
| `GET /v1/models` | Passthrough | OpenAI | Passes model listing through cleanly. |

Provider prefixes let one daemon on `:8787` handle multiple providers at once:
- `/p/anthropic/...` -> Anthropic
- `/p/openai/...` -> OpenAI
- `/p/groq/...` -> Groq
- `/p/openrouter/...` -> OpenRouter

Prefix boundaries are checked strictly (for example `/p/anthropicfoo/...` returns `404`, not Anthropic).

---

## 5. Failure Handling Matrix

`mfl` is designed to fail safely and never corrupt a session or crash the daemon:

| Situation | Response | State effect |
| :--- | :--- | :--- |
| Request body > `32 MiB` | HTTP `413 Payload Too Large` | Rejected before allocating body; proxy stays healthy. |
| Invalid `Content-Length` or bad chunk size | HTTP `400 Bad Request` | Rejected cleanly; proxy stays healthy. |
| Unknown path (`/v1/embeddings`, `/p/bad/...`) | HTTP `404 Not Found` | Fails closed; never falls through to Anthropic. |
| Unsupported HTTP method (`TRACE`, etc.) | HTTP `405 Method Not Allowed` | Checked *before* masking or counting; zero state mutation. |
| Non-`POST` request on masking route | Forwarded without masking | Session state untouched. |
| Invalid JSON body on `POST` masking route | Raw body forwarded verbatim (fail-open) | `fail_opens` incremented and logged in `stats.tsv`. |
| Upstream unreachable / DNS failure | HTTP `502 Bad Gateway` JSON error | Other sessions continue normally. |
| Upstream HTTP `429` / `500` / `4xx` | Status code and body passed through verbatim | Agent sees exact provider error. |
| Long SSE stream (> `64 KiB`) | Streamed live with no global timeout cutoff | Head (`16 KiB`) + tail (`32 KiB`) both kept so `message_start` cache tokens are recorded. |
| Poisoned mutex after unexpected panic | Recovered with `unwrap_or_else(into_inner)` | Daemon stays alive. |

---

## 6. Performance & Concurrency Design

- **Zero-allocation hot path:** Token estimation (`est_json_bytes`, `est_obj_tokens`) and edit-error detection (`is_edit_failure`) walk `serde_json::Value` directly instead of serializing entire JSON trees into strings or byte vectors.
- **Lightweight tool metadata:** `ToolMeta` stores only `{canon_name, path, start_line, end_line, cmd}` instead of cloning large `edit_file` / `write_file` payloads on every turn.
- **Single-pass cut selection:** `select_optimal_cut` reuses precomputed message token counts and filters candidate lists once at the end instead of cloning inside the loop.
- **Bounded memory:** `prune_expired_sessions` lazily drops sessions older than `state_ttl_secs` (24h default) when active sessions exceed 64.
- **Race-free atomic writes:** Session files, user configs, and temp card SVGs use `<pid>.<seq>` temp names via `AtomicU64` so concurrent threads in the same process never collide. Existing Unix file permissions are preserved on config replacement.

---

## 7. Security & Privacy Boundaries

- **API-key / BYOK only:** Never reads, intercepts, logs, or writes consumer OAuth token stores (`~/.claude/.credentials.json`, `~/.codex/auth.json`, OS Keychains).
- **No raw secrets on disk:** Config patchers store env-var references only (`$VAR`, `${VAR}`, `env_key`, `key_env`, `env: ["VAR"]`). Session fingerprints hash model, system, tool count, and first two messages, never API keys.
- **Private local stats:** `$XDG_STATE_HOME/memflush/stats.tsv` (`0600` on Unix) stores only timestamp, provider label, event name, and numeric byte/token counters.
- **Loopback-only default:** Refuses non-loopback `--host` binds unless `--allow-remote` is explicitly passed.
- **Non-destructive config edits:** Saves a timestamped `.bak.<UTC>` backup before editing any existing config, records it in `~/.config/memflush/backups.json`, and refuses to rewrite JSONC/JSON5 files with comments.
- **Verified installers:** `install.sh` and `install.ps1` verify `SHA256SUMS.txt` before extracting and never edit agent configs unless `MEMFLUSH_SETUP=1` is set.
