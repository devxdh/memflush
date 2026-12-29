<h1 align="center">memflush</h1>

<p align="center">
  <strong>Cap coding-agent context growth without breaking your prompt cache.</strong>
  <br>
  A single local Rust proxy that runs deterministic baseline masking and cooldown-gated cliff flushes for API-key coding agents.
</p>

<p align="center">
  <a href="https://github.com/devxdh/memflush/actions/workflows/ci.yml"><img src="https://github.com/devxdh/memflush/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/devxdh/memflush/releases"><img src="https://img.shields.io/github/v/release/devxdh/memflush" alt="Release"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
  <a href="#install"><img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-blue" alt="Platforms"></a>
</p>

<p align="center">
  <a href="#install">Install</a> &bull;
  <a href="#wire-formats">Wire formats</a> &bull;
  <a href="#supported-agents">Agents</a> &bull;
  <a href="#smoke-tests">Smoke tests</a> &bull;
  <a href="#commands">Commands</a> &bull;
  <a href="./AGENTS.md">AGENTS.md</a>
</p>

Long coding sessions keep resending old file reads, command logs, and applied edits on every turn. **memflush** sits locally at `http://127.0.0.1:8787`, waits until a clean task boundary crosses your cliff threshold (`55000` tokens by default), replaces stale payloads with compact semantic stubs, and locks those stubs in a per-session sticky map so provider prompt caches stay warm. A 30-turn cooldown prevents unprofitable back-to-back cache busts.

Built for **API-key, BYOK, and custom-gateway users only.** It does not read, intercept, or overwrite consumer OAuth subscription tokens (Claude Pro/Max, ChatGPT Plus/Pro). Zero Python, zero ML, zero telemetry, and no raw API keys written to disk. MIT licensed.

---

## Install

Pick whichever method you already use:

```bash
# Linux & macOS (SHA-256 verified release binary)
curl -fsSL https://raw.githubusercontent.com/devxdh/memflush/main/install.sh | bash

# Rust (Cargo from GitHub)
cargo install --git https://github.com/devxdh/memflush.git --tag v0.1.0 --locked
```

```powershell
# Windows (PowerShell, SHA-256 verified)
irm https://raw.githubusercontent.com/devxdh/memflush/main/install.ps1 | iex
```

<details>
<summary>Build from source</summary>

```bash
git clone https://github.com/devxdh/memflush.git
cd memflush
cargo build --release --locked
cp target/release/memflush ~/.local/bin/memflush
```

</details>

### One-line setup

Start the background user service and configure detected API-key agents in one command:

```bash
memflush setup --start
```

Or target one agent and upstream directly:

```bash
memflush setup claude --upstream anthropic --start
memflush setup codex --upstream openai --env-key OPENAI_API_KEY
memflush setup opencode --upstream groq --env-key GROQ_API_KEY --model openai/gpt-oss-20b
memflush setup pi --upstream openrouter --env-key OPENROUTER_API_KEY
```

You can also opt into auto-setup during install with `MEMFLUSH_SETUP=1`. Restart your agent afterward. Every modified config gets a timestamped `.bak.<UTC>` backup before editing, and `memflush uninstall` reverts cleanly.

---

## Wire formats

One `memflush` daemon on `127.0.0.1:8787` handles three wire paths plus explicit provider prefixes:

| Path | Mode in v1 | Upstream | Notes |
| :--- | :--- | :--- | :--- |
| `POST /v1/messages` | Masking + SSE streaming | `https://api.anthropic.com` | Preserves `X-Api-Key`, `Authorization: Bearer`, `anthropic-version`, `anthropic-beta`, and `cache_control` verbatim. |
| `POST /v1/chat/completions` | Masking + SSE streaming | OpenAI, Groq, or OpenRouter | Never injects `logprobs`, `top_logprobs`, `logit_bias`, `messages[].name`, or `n` (Groq-safe). |
| `POST /v1/responses` | **Passthrough + SSE only** | OpenAI or Groq | **Transparent passthrough only in v1 (no masking yet).** Routes to OpenAI/Groq Responses upstreams and never falls through to Anthropic. |

Unknown `/v1/*` routes fail closed with HTTP `404`. Unsupported HTTP methods return `405`. Request bodies above `32 MiB` return `413` instead of truncating silently.

### Provider prefixes (multi-upstream on one port)

Use these base URLs when routing multiple API-key providers through a single daemon on `:8787`:

- Anthropic: `http://127.0.0.1:8787` (or `/p/anthropic`)
- OpenAI: `http://127.0.0.1:8787/v1` (or `/p/openai/v1`)
- Groq: `http://127.0.0.1:8787/p/groq/openai/v1` (Chat Completions and Responses API)
- OpenRouter: `http://127.0.0.1:8787/p/openrouter/api/v1`

### Groq strict rules

When forwarding to `https://api.groq.com/openai/v1`, `memflush` never injects `logprobs`, `top_logprobs`, `logit_bias`, or `messages[].name` (all cause HTTP `400` on Groq). It never sets `n`; if your client supplies `n`, it must be `1`.

---

## Supported agents

| Agent | Config file | What `memflush setup` writes |
| :--- | :--- | :--- |
| **Claude Code** | `~/.claude/settings.json` | Sets `env.ANTHROPIC_BASE_URL` to `http://127.0.0.1:8787` (no `/v1`; Claude Code appends `/v1/messages`). Preserves existing `ANTHROPIC_AUTH_TOKEN` or `ANTHROPIC_API_KEY`, never sets both, and keeps existing `hooks`. |
| **OpenAI Codex CLI** (`v0.95.0+`) | `~/.codex/config.toml` | Sets `model_provider = "memflush"` and `[model_providers.memflush]` with `wire_api = "responses"` (`"chat"` was removed in Codex 0.95.0) and `env_key`. Refuses reserved ids (`openai`, `ollama`, `lmstudio`), keeps `model_context_window` and `model_auto_compact_token_limit`, and never touches `~/.codex/auth.json`. |
| **pi.dev** | `~/.pi/agent/models.json` | Adds `providers.memflush` with `baseUrl`, `api: "openai-completions"`, `apiKey: "$ENV_VAR"`, and model limits (`contextWindow`, `maxTokens`). |
| **OpenCode** | `~/.config/opencode/opencode.json` | Adds `providers.memflush` using `@opencode/ai/providers/openai-compatible`, `env: ["ENV_VAR"]`, and `settings.baseURL`. Skips `opencode.jsonc` files with comments so nothing is wiped. |
| **Hermes Agent** | `~/.hermes/config.yaml` | Adds a marked `# memflush:begin` / `# memflush:end` YAML block with `model.provider: custom:memflush` and `providers.memflush` (`base_url`, `key_env`, `transport: chat_completions`). |
| **OpenClaw** | `~/.openclaw/openclaw.json` | Adds `models.providers.memflush` with `api: "openai-completions"` and `apiKey: "${ENV_VAR}"`, plus `agents.defaults.model.primary`. Refuses files containing JSON5 comments. |

Every config file stores environment variable references only (`$ENV_VAR`, `${ENV_VAR}`, `env_key`, `key_env`, or `env: ["VAR"]`), never raw API keys.

---

## Smoke tests

All wire contracts (`/v1/messages`, `/v1/chat/completions` with Groq forbidden-field checks, `/v1/responses` routing and passthrough, SSE streaming, tool-call passthrough, and `404`/`405`/`413` responses) are verified offline against loopback mock upstreams:

```bash
cargo test --locked
```

Once you export your real API keys, run these one-line live smoke tests against a running `memflush serve`:

```bash
# Anthropic Messages API (streaming SSE, X-Api-Key)
curl -sS -N http://127.0.0.1:8787/v1/messages -H 'content-type: application/json' -H 'anthropic-version: 2023-06-01' -H "x-api-key: $ANTHROPIC_API_KEY" -d '{"model":"claude-sonnet-4-6","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"Say OK"}]}'

# Groq Chat Completions API (streaming SSE, Bearer auth)
curl -sS -N http://127.0.0.1:8787/p/groq/openai/v1/chat/completions -H 'content-type: application/json' -H "authorization: Bearer $GROQ_API_KEY" -d '{"model":"openai/gpt-oss-20b","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"Say OK"}]}'

# Groq Responses API (transparent passthrough + SSE)
curl -sS -N http://127.0.0.1:8787/p/groq/openai/v1/responses -H 'content-type: application/json' -H "authorization: Bearer $GROQ_API_KEY" -d '{"model":"openai/gpt-oss-20b","input":"Say OK","stream":true}'
```

---

## Commands

```bash
memflush serve [--port 8787] [--cliff-tokens 55000] [--flush-cooldown-turns 30]
memflush service <install|start|stop|status|uninstall> [--port 8787]
memflush setup [claude|codex|pi|opencode|hermes|openclaw] [--upstream provider] [--env-key VAR] [--model ID] [--start] [--dry-run] [--yes]
memflush doctor [--port 8787] [--host-url http://127.0.0.1:8787]
memflush uninstall [tool] [--all] [--restore-backup]
```

Live counters are available at `GET http://127.0.0.1:8787/__memflush/stats` and health at `GET http://127.0.0.1:8787/__memflush/health`.

### Default tuning flags

| Flag | Default | Purpose |
| :--- | ---: | :--- |
| `--cliff-tokens` | `55000` | Minimum prompt size before a warm task-boundary flush can fire |
| `--flush-cooldown-turns` | `30` | Minimum turns between warm flushes |
| `--min-item-tokens` | `1500` | Small tool outputs below this size stay untouched |
| `--cache-ttl` | `270` | Idle seconds before a flush counts as cache-cold (free flush) |
| `--keep-recent` | `4` | Recent tool turns kept verbatim |
| `--min-roi` | `1.15` | Required break-even ratio for cache-bust math |
