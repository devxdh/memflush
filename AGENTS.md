# AGENTS.md - `memflush` Engineering Guidelines

This document is the source of truth for contributors, code reviewers, and AI coding agents working on `memflush`.

---

## 1. Repository Topology

```text
Cargo.toml                    # Package `memflush`, binary `mfl`, zero Python/ML/tokio
src/
  lib.rs                      # Library root exposing modules for integration tests
  main.rs                     # CLI entrypoint: init | start | stop | serve | service | setup | smoke | stats | doctor | uninstall
  mask.rs                     # Deterministic masking engine, sticky stub map, cooldown gate, ROI math
  proxy.rs                    # Stdlib TcpListener HTTP/1.1 server + ureq/rustls forwarding + SSE streaming
  config.rs                   # Harness detection, .bak backups, rollback manifest, JSON/TOML/YAML patchers
  setup.rs                    # `mfl init`, `mfl smoke`, `mfl stats`, `mfl service`, `mfl doctor`, `mfl uninstall`
  stats.rs                    # Local stats.tsv ledger, terminal/Markdown/JSON summaries, SVG/PNG cards
  ui.rs                       # Terminal color palette (NO_COLOR aware) and typo suggestions
tests/
  config_patchers.rs          # Unit tests for all 6 harness patchers, unpatchers, and safety guards
  proxy_contracts.rs          # Loopback contract tests for all 3 wire paths, SSE, Groq rules, cooldown, 404/405/413
  stats_and_cli.rs            # Stats ledger, rate/since parsing, SVG/Markdown cards, and offline smoke tests
  production_reliability.rs   # Concurrency, fail-open, 400/413/502, disk reload, and end-to-end `mfl` binary tests
install.sh / install.ps1      # SHA-256 verified installers for Linux/macOS and Windows
.github/workflows/
  ci.yml                      # Multi-OS fmt, clippy, bash -n install.sh, static musl smoke, cargo test --locked
  release.yml                 # Multi-target release archives + SHA256SUMS.txt + GitHub Release on `v*` tags
  lint-pr-title.yml           # Conventional Commit PR title check
```

---

## 2. Core Contracts (Non-Negotiable Invariants)

1. **API-Key / BYOK Only (No Consumer OAuth Stores)**
   - Never read, intercept, log, or overwrite consumer OAuth token stores (`~/.claude/.credentials.json`, `~/.codex/auth.json`, OS Keychains).
   - Never write or log raw API keys anywhere. Config patchers must always write environment variable references (`$VAR`, `${VAR}`, `env_key`, `key_env`, `env: ["VAR"]`).

2. **Loopback-Only by Default (`src/main.rs`, `src/proxy.rs`)**
   - `mfl serve` binds to `127.0.0.1:8787` and refuses non-loopback hosts unless `--allow-remote` is explicitly passed.

3. **Wire-Format Contracts (`src/proxy.rs`)**
   - `POST /v1/messages` (Anthropic): masking + SSE streaming; preserve `X-Api-Key`, `Authorization: Bearer`, `anthropic-version`, `anthropic-beta`, and `cache_control` markers verbatim.
   - `POST /v1/chat/completions` (OpenAI / Groq / OpenRouter): masking + SSE streaming; never inject `logprobs`, `top_logprobs`, `logit_bias`, `messages[].name`, or `n` (Groq strict rule).
   - `POST /v1/responses` (OpenAI / Groq): transparent passthrough + SSE streaming only in v1. Never route `/v1/responses` to Anthropic.
   - Unknown `/v1/*` routes fail closed with HTTP `404`. Unsupported HTTP methods return `405`. Request bodies exceeding `32 MiB` return `413` instead of truncating silently.

4. **Non-Destructive Config Patching (`src/config.rs`)**
   - Always create a timestamped `.bak.<UTC>` copy before editing an existing user config file and record it in `~/.config/memflush/backups.json`.
   - Claude Code: set `env.ANTHROPIC_BASE_URL` without `/v1`; preserve whichever of `ANTHROPIC_AUTH_TOKEN` or `ANTHROPIC_API_KEY` the user already has (never set both); preserve existing `hooks`.
   - Codex CLI: user scope `~/.codex/config.toml` only, `wire_api = "responses"`, reject reserved ids (`openai`, `ollama`, `lmstudio`), preserve `model_context_window` and `model_auto_compact_token_limit`.
   - OpenCode / OpenClaw: refuse destructive rewrites on files with JSONC/JSON5 comments.

5. **Prefix-Cache Safety (`src/mask.rs`)**
   - Keep default tuning aligned with benchmarked v3 logic: `--cliff-tokens 55000 --flush-cooldown-turns 30 --min-item-tokens 1500 --cache-ttl 270 --keep-recent 4 --min-roi 1.15`.
   - Once a historical tool call or result stub is committed to `SessionState`, always reapply the exact same byte-identical stub on later turns.

6. **Lightweight Single-Binary Footprint**
   - Zero Python, zero ML dependencies, zero async runtime (`tokio`), and zero telemetry.
   - TLS uses `ureq` with `rustls` (`ring` backend + `webpki-roots`) so static Linux `musl` and cross-platform builds require no `cmake`.

---

## 3. Formatting, Linting & CI Rules

- **Formatting:** `cargo fmt --all -- --check`
- **Linting:** `cargo clippy --all-targets --locked -- -D warnings`
- **Tests:** `cargo test --locked`
- **Installers:** `bash -n install.sh` after any shell script edit. Installers must remain SHA-256 verified and must never silently edit agent configs unless `MEMFLUSH_SETUP=1` is set.
- **Docs style:** Keep README and docs plain, direct, and free of em-dashes. Never invent benchmark claims.
- **Lockfile:** Whenever `Cargo.toml` changes, update and commit `Cargo.lock` in the same commit.
- **PR titles:** Conventional Commits (`feat:`, `fix:`, `perf:`, `docs:`, `test:`, `chore:`, `ci:`, `refactor:`) with lowercase subjects.

---

## 4. Testing Rules

- Offline unit tests in `tests/config_patchers.rs` must cover merge preservation, idempotency, rollback, reserved-ID rejection, comment guards, and zero secret leakage.
- Loopback contract tests in `tests/proxy_contracts.rs` must cover `/v1/messages`, `/v1/chat/completions` (Groq forbidden fields), `/v1/responses` (passthrough, never Anthropic), SSE chunked streaming, tool-call passthrough, cooldown gating, and `404`/`405`/`413` responses.
- Before tagging a public release, run at least one live TLS + SSE smoke test against a real upstream HTTPS endpoint.
