# AGENTS.md - `memflush` (`mfl`) Engineering Guidelines

This document is the source of truth for contributors, code reviewers, and AI coding agents working on `memflush` (`mfl`).

---

## Referenced Documents

- [README.md](README.md) - user-facing overview, plain-English benchmark summary, install, and command table
- [REPORT.md](REPORT.md) - rigorous paired A/B benchmark methodology, 3-bucket tables, and caveats
- [ARCHITECTURE.md](ARCHITECTURE.md) - request flow, masking rules, module map, failure matrix, and security boundaries
- [CONTRIBUTING.md](CONTRIBUTING.md) - local setup, codebase map, and PR workflow
- [SECURITY.md](SECURITY.md) - supported versions and threat boundaries
- [ci.yml](.github/workflows/ci.yml) - multi-OS format, clippy, rustdoc, static musl smoke, and test checks
- [macos-nightly.yml](.github/workflows/macos-nightly.yml) - scheduled weekly native macOS test job (keeps main CI fast)
- [release.yml](.github/workflows/release.yml) - multi-target `mfl` archives, `SHA256SUMS.txt`, GitHub Release, optional crates.io and Homebrew tap jobs
- [release-please.yml](.github/workflows/release-please.yml) - automated Release PRs, version bumps, `CHANGELOG.md`, and `v*` tag creation
- [lint-pr-title.yml](.github/workflows/lint-pr-title.yml) - enforces Conventional Commit PR titles with lowercase subjects

---

## 1. Repository Topology

```text
Cargo.toml                    # Package `memflush`, binary `mfl`, zero Python/ML/tokio
rustfmt.toml                  # Pins edition=2024 and fn_params_layout=Tall to match CI
Makefile                      # Developer shortcuts: check, fmt, lint, doc, test, build, smoke
src/
  lib.rs                      # Library root exposing modules for integration tests
  main.rs                     # CLI entrypoint: init | start | stop | serve | service | setup | smoke | stats | doctor | update | uninstall
  mask.rs                     # Deterministic masking engine, sticky stub map, cooldown gate, ROI math
  proxy.rs                    # Stdlib TcpListener HTTP/1.1 proxy + ureq/rustls forwarding + SSE streaming
  config.rs                   # Harness detection, .bak.<UTC> backups, rollback manifest, JSON/TOML/YAML patchers
  setup.rs                    # `mfl init`, `mfl smoke`, `mfl stats`, `mfl service`, `mfl doctor`, `mfl uninstall`
  stats.rs                    # Local stats.tsv ledger, terminal/Markdown/JSON summaries, SVG/PNG cards
  ui.rs                       # Terminal color palette (NO_COLOR aware) and Levenshtein typo hints
  update.rs                   # `mfl update` installer detection, service restart, and 24h release check
tests/
  config_patchers.rs          # Unit tests for all 6 harness patchers, unpatchers, and safety guards
  proxy_contracts.rs          # Loopback contract tests for all 3 wire paths, SSE, Groq rules, cooldown, 400/404/405/413
  stats_and_cli.rs            # Stats ledger, rate/since parsing, SVG/Markdown cards, singular plurals, offline smoke
  production_reliability.rs   # Concurrency, fail-open, 400/413/502/429/500, disk reload, route security, end-to-end `mfl` binary
assets/
  demo/mfl-demo.gif           # Animated README demo showing init, smoke, cliff flush, and stats
  images/stats-card.png       # Sample exported `mfl stats --card` image
scripts/demo/
  render_demo.py              # Reproducible Pillow/ffmpeg generator for `assets/demo/mfl-demo.gif`
install.sh / install.ps1      # SHA-256 verified installers (install `mfl`, fallback to `memflush-*` for <= v0.2.0)
```

---

## 2. Core Contracts (Non-Negotiable Invariants)

1. **API-Key / BYOK Only (No Consumer OAuth Stores)**
   - Never read, intercept, log, or overwrite consumer OAuth token stores (`~/.claude/.credentials.json`, `~/.codex/auth.json`, OS Keychains).
   - Never write or log raw API keys anywhere. Config patchers must always write environment variable references (`$VAR`, `${VAR}`, `env_key`, `key_env`, `env: ["VAR"]`).

2. **Loopback-Only by Default (`src/main.rs`, `src/proxy.rs`)**
   - `mfl serve` binds to `127.0.0.1:8787` and refuses non-loopback hosts unless `--allow-remote` is explicitly passed.

3. **Wire-Format & Availability Contracts (`src/proxy.rs`)**
   - `POST /v1/messages` (Anthropic): masking + SSE streaming; preserve `X-Api-Key`, `Authorization: Bearer`, `anthropic-version`, `anthropic-beta`, and `cache_control` markers verbatim.
   - `POST /v1/chat/completions` (OpenAI / Groq / OpenRouter): masking + SSE streaming; never inject `logprobs`, `top_logprobs`, `logit_bias`, `messages[].name`, or `n` (Groq strict rule).
   - `POST /v1/responses` (OpenAI / Groq): transparent passthrough + SSE streaming only in v1. Never route `/v1/responses` to Anthropic.
   - Reject unknown `/v1/*` and malformed `/p/<prefix>` routes with `404`. Reject unsupported methods with `405` *before* masking or counting. Reject malformed `Content-Length` or chunk headers with `400`. Reject request bodies above `32 MiB` with `413`.
   - Never use `timeout_global` on the upstream `ureq` agent (it kills long SSE streams mid-response). Use connect/send/recv-response/per-read timeouts with `timeout_recv_body(None)`.
   - Capture both stream `head` (`16 KiB`) and `tail` (`32 KiB`) during SSE streaming so Anthropic `message_start` cache tokens are preserved on >64 KB streams.

4. **Non-Destructive Config Patching (`src/config.rs`)**
   - Always create a timestamped `.bak.<UTC>` copy before editing an existing user config file and record it in `~/.config/memflush/backups.json`.
   - Use `<pid>.<seq>` temp filenames (`AtomicU64`) and preserve existing file permissions on atomic replacement.
   - Claude Code: set `env.ANTHROPIC_BASE_URL` without `/v1`; preserve whichever of `ANTHROPIC_AUTH_TOKEN` or `ANTHROPIC_API_KEY` the user already has (never set both); preserve existing `hooks`.
   - Codex CLI: user scope `~/.codex/config.toml` only, `wire_api = "responses"`, reject reserved ids (`openai`, `ollama`, `lmstudio`), preserve `model_context_window` and `model_auto_compact_token_limit`.
   - OpenCode / OpenClaw: refuse destructive rewrites on files with JSONC/JSON5 comments.

5. **Prefix-Cache Safety & Hot-Path Performance (`src/mask.rs`)**
   - Keep default tuning aligned with measured behavior: `--cliff-tokens 55000 --flush-cooldown-turns 30 --min-item-tokens 1500 --cache-ttl 270 --keep-recent 4 --min-roi 1.15`.
   - Once a historical tool call or result stub is committed to `SessionState`, always reapply the exact same byte-identical stub on later turns.
   - Never serialize whole JSON trees just to estimate tokens or scan for edit error strings; use `est_json_bytes` / `est_obj_tokens` and recursive `is_edit_failure`.
   - Keep `prune_expired_sessions` active so long-running daemons never leak memory. Recover mutex locks with `unwrap_or_else(|e| e.into_inner())`.

6. **CLI UX & Naming (`src/main.rs`, `src/setup.rs`, `src/stats.rs`)**
   - Product and crates.io package name is `memflush`; CLI binary name is `mfl`.
   - Primary setup command is `mfl init` (auto-starts the background service by default, `--no-start` to opt out); `mfl setup` and `--start` stay as aliases.
   - Suppress noisy `systemctl` / `launchctl` stdout on success and never dump raw multi-line `curl` commands during `mfl init`.
   - Keep `mfl stats --card` honest and cache-aware (subtract warm cache-bust penalty from gross cache-read savings).

7. **Lightweight Single-Binary Footprint**
   - Zero Python, zero ML dependencies, zero async runtime (`tokio`), and zero telemetry.
   - TLS uses `ureq` with `rustls` (`ring` backend + `webpki-roots`) so static Linux `musl` and cross-platform builds require no `cmake`.

---

## 3. Formatting, Linting & CI Rules

- **Formatting:** `cargo fmt --all -- --check` (uses repo `rustfmt.toml` with `fn_params_layout = "Tall"`).
- **Linting:** `cargo clippy --all-targets --locked -- -D warnings`
- **Docs:** `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked`
- **Tests:** `cargo test --locked`
- **Installers:** `bash -n install.sh` after any shell script edit. Installers must remain SHA-256 verified and must never silently edit agent configs unless `MEMFLUSH_SETUP=1` is set.
- **Writing style:** Plain, direct English with simple vocabulary and **zero em-dashes** in code comments, docs, README, REPORT, and launch drafts. Never invent benchmark claims or blend separate benchmark buckets into one headline percentage.
- **Lockfile:** Whenever `Cargo.toml` changes, update and commit `Cargo.lock` in the same commit.

---

## 4. Testing Rules

- Offline tests in `tests/config_patchers.rs` cover merge preservation, idempotency, rollback, reserved-ID rejection, comment guards, and zero secret leakage.
- Loopback contract tests in `tests/proxy_contracts.rs` cover `/v1/messages`, `/v1/chat/completions` (Groq forbidden fields), `/v1/responses` (passthrough, never Anthropic), SSE chunked streaming, tool-call passthrough, cooldown gating, `TRACE 405` non-mutation, and long SSE `message_start` preservation.
- Reliability tests in `tests/production_reliability.rs` cover concurrency, fail-open, `400`/`413`/`502`/`429`/`500`, disk reload, route security, idempotency, and end-to-end execution of the real `mfl` binary.
- Stats and CLI tests in `tests/stats_and_cli.rs` cover TSV filtering, rate/since parsing, singular/plural formatting, SVG/Markdown cards, typo suggestions, and `mfl smoke --offline`.
- Before publishing a major wire-format change, run `mfl smoke <provider> --env-file .env` against a real upstream HTTPS endpoint.

---

## 5. Code Comment & Release Hygiene

- **Code comments:** Write clear `//!` module docs explaining what each file does and why it exists. Add short `///` doc comments on public types and functions using plain words. Use inline comments only for non-obvious *why* (for example, why `ring` is chosen over `aws-lc-sys`, or why `head` is saved alongside `tail`).
- **PR titles & branches:** Work on feature/fix/docs branches instead of pushing directly to `main`. Use Conventional Commits (`feat:`, `fix:`, `perf:`, `docs:`, `test:`, `chore:`, `ci:`, `refactor:`) with lowercase subjects.
- **Releases:** Automated by `release-please` (`.github/workflows/release-please.yml`). Merge `feat:` / `fix:` PRs -> `release-please` opens/updates the Release PR -> merge the Release PR to create the `v*` tag and trigger `.github/workflows/release.yml`. Do **not** push `v*` tags manually when `release-please` is active.
