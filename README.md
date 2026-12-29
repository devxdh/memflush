<h1 align="center">memflush</h1>

<p align="center">
  <strong>Cap coding-agent context growth without breaking your prompt cache.</strong>
  <br>
  A single local Rust proxy that runs deterministic baseline masking, sticky semantic stubs, and cooldown-gated cliff flushes for API-key coding agents.
</p>

<p align="center">
  <a href="https://github.com/devxdh/memflush/actions/workflows/ci.yml"><img src="https://github.com/devxdh/memflush/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/devxdh/memflush/releases"><img src="https://img.shields.io/github/v/release/devxdh/memflush" alt="Release"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
  <a href="#install"><img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-blue" alt="Platforms"></a>
</p>

<p align="center">
  <a href="#benchmarks">Benchmarks</a> &bull;
  <a href="#install">Install</a> &bull;
  <a href="#wire-formats">Wire formats</a> &bull;
  <a href="#supported-agents">Agents</a> &bull;
  <a href="#smoke-tests">Smoke tests</a> &bull;
  <a href="#see-your-own-savings">Stats</a> &bull;
  <a href="#questions">FAQ</a>
</p>

Long coding sessions resend old file reads, command logs, and applied edits on every turn. Naive periodic trimming makes bills worse under modern prompt caching because every mid-session rewrite busts the cached prefix. **memflush** sits locally at `http://127.0.0.1:8787`, waits until a clean task boundary crosses your cliff threshold (`55000` tokens by default), replaces stale payloads with compact deterministic semantic stubs, and locks those stubs in a per-session sticky map so provider prompt caches stay warm. A 30-turn cooldown prevents unprofitable back-to-back cache busts.

Built strictly for **API-key, BYOK, and custom-gateway users only.** It never reads, intercepts, or overwrites consumer OAuth subscription tokens (Claude Pro/Max, ChatGPT Plus/Pro). Single stripped Rust binary (`~3.1 MB`), zero Python, zero ML, zero async runtime, zero telemetry, and no raw API keys written to disk. MIT licensed.

---

## Benchmarks

Full methodology, 3-bucket tables, flush traces, and ablation study: [`BENCHMARKS.md`](./BENCHMARKS.md).

Summary of the multi-repo paired A/B evaluation (`--cliff-tokens 55000 --flush-cooldown-turns 30`, `658` requests logged, `0` fail-opens, `0` key failovers, `0` parity mismatches, cold cache misses `21 -> 9`, retries `7 -> 4`):

| Bucket | Scope | Result (`raw` vs `memflush`) | Important Context |
| :--- | :--- | :--- | :--- |
| **1. Paired Completion** | `n=1` (`ag_chain_B_config_helpers`, `[verified]`) | Peak `89,218 -> 50,272`, Wall `-44.2%`, Sonnet USD `$1.2154 -> $0.7221` (**-40.6%**) | **`fl=0` flushes.** Stayed under 55K, so savings came from baseline masking, not a cliff flush (`p=1.0000`). |
| **2. Completion-Rate Win** | `n=1` (`tkr_chain_A_3bugs`, `[legacy_unverified]`) | `raw` hit `1800s` timeout (`55r`, `$3.8026` SN) vs `memflush` completed (`1400s`, `69r`, `$2.6197` SN) | `fl=1@[40]`, peak `127,957 -> 78,697`, `cliff_wins=1, raw_wins=0`. |
| **3. Warm $/turn Curve** | `n=3` flushed runs (incl. caps) | Avg warm $/turn **-28.8%** FL / **-31.5%** Helium / **-28.0%** GPT / **-27.2%** Sonnet | Includes `rtk_chain_A_3bugs` (`[verified]`) where warm $/turn rose **+5.0% FL / +5.9% SN** while total spend fell **-19.3% / -21.2%** and progress rose from step `2/6` to `5/6`. |
| **Non-paired run** | `n=1` (`ag_chain_C_deep_hooks`, `[verified]`) | Both completed, both `passed=False (ec=1)`, `fl=0` | Reported transparently; excluded from Buckets 1-3. |

**How to read these numbers:**
- **Prototype footnote:** Multi-repo numbers were collected on the Python reference prototype (commit `9f8c9f976636`) prior to porting the exact deterministic logic into Rust (`memflush` `v0.1.0`).
- **Small sample size:** Buckets 1 and 2 are `n=1` (`[verified]` and `[legacy_unverified]` tagged explicitly), and buckets are never blended into one headline percentage.
- **Real tradeoffs shown:** On `rtk_chain_A_3bugs`, flushing at request 51 evicted `23,868` tokens (`78,943 -> 45,978`), then the 30-turn cooldown intentionally blocked a second flush as prompt size climbed to `83,825`, causing a slight `+5.9%` Sonnet warm-turn uptick even though total spend dropped `-21.2%`.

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

## Smoke tests

Verify your local proxy and real upstream TLS + SSE connections in one command:

```bash
# Local proxy contract self-check ($0, no API keys needed)
memflush smoke --offline

# Local proxy + live TLS/SSE probes for every exported API key
memflush smoke

# Or target one provider (or read keys from a local .env file without exporting)
memflush smoke groq --env-file .env
memflush smoke anthropic
```

If `memflush` is already running on `127.0.0.1:8787`, `memflush smoke` tests your live daemon directly. Otherwise it spins up an ephemeral loopback proxy so you can verify everything before touching agent configs.

<details>
<summary>Manual one-line curl smoke tests</summary>

```bash
# Anthropic Messages API (streaming SSE, X-Api-Key)
curl -sS -N http://127.0.0.1:8787/v1/messages -H 'content-type: application/json' -H 'anthropic-version: 2023-06-01' -H "x-api-key: $ANTHROPIC_API_KEY" -d '{"model":"claude-sonnet-4-6","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"Say OK"}]}'

# Groq Chat Completions API (streaming SSE, Bearer auth)
curl -sS -N http://127.0.0.1:8787/p/groq/openai/v1/chat/completions -H 'content-type: application/json' -H "authorization: Bearer $GROQ_API_KEY" -d '{"model":"openai/gpt-oss-20b","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"Say OK"}]}'

# Groq Responses API (transparent passthrough + SSE)
curl -sS -N http://127.0.0.1:8787/p/groq/openai/v1/responses -H 'content-type: application/json' -H "authorization: Bearer $GROQ_API_KEY" -d '{"model":"openai/gpt-oss-20b","input":"Say OK","stream":true}'
```

</details>

---

## See your own savings

Every proxied request appends one numeric counter row (`0600` permissions, zero prompt text, zero keys) to `$XDG_STATE_HOME/memflush/stats.tsv`. View your local summary anytime:

```bash
memflush stats                          # terminal summary + per-provider table + live daemon check
memflush stats --since 7d --rate sonnet # filter by time window and pricing card
memflush stats --share                  # copy-paste Markdown summary
memflush stats --card --rate sonnet     # export a shareable PNG card (falls back to SVG)
memflush stats --svg --out stats.svg    # export SVG directly
memflush stats --json                   # machine-readable JSON
```

Live daemon counters are also exposed at `GET http://127.0.0.1:8787/__memflush/stats` and health at `GET http://127.0.0.1:8787/__memflush/health`.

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

## Commands

```bash
memflush setup [claude|codex|pi|opencode|hermes|openclaw] [--upstream provider] [--env-key VAR] [--model ID] [--start] [--dry-run] [--yes]
memflush smoke [anthropic|openai|groq|openrouter|all] [--env-file .env] [--offline] [--require-daemon]
memflush stats [--provider NAME] [--since 7d] [--rate sonnet] [--share] [--card] [--svg] [--json] [--reset]
memflush doctor [--port 8787] [--host-url http://127.0.0.1:8787]
memflush serve [--port 8787] [--cliff-tokens 55000] [--flush-cooldown-turns 30] [--bypass]
memflush service <install|start|stop|status|uninstall> [--port 8787]
memflush uninstall [tool] [--all] [--restore-backup]
```

### Default tuning flags

| Flag | Default | Purpose |
| :--- | ---: | :--- |
| `--cliff-tokens` | `55000` | Minimum prompt size before a warm task-boundary flush can fire |
| `--flush-cooldown-turns` | `30` | Minimum turns between warm flushes |
| `--min-item-tokens` | `1500` | Small tool outputs below this size stay untouched |
| `--cache-ttl` | `270` | Idle seconds before a flush counts as cache-cold (free flush) |
| `--keep-recent` | `4` | Recent tool turns kept verbatim |
| `--min-roi` | `1.15` | Required break-even ratio for cache-bust math |

---

## Questions

**Does this work with Claude Pro/Max or ChatGPT Plus/Pro subscriptions?**
No. `memflush` is strictly for API-key, BYOK, and custom-gateway setups. It never reads, intercepts, or modifies `~/.claude/.credentials.json`, `~/.codex/auth.json`, or OS Keychains.

**Why doesn't this break prompt caching like other history trimmers?**
Two reasons: (1) normal short sessions stay untouched until context crosses `--cliff-tokens 55000` at a clean task boundary, and (2) once a stale tool result or applied edit call is stubbed, `memflush` stores the exact stub in a per-session sticky map and replays it byte-for-byte on every subsequent turn. A 30-turn cooldown prevents rapid cache busts.

**Why is `/v1/responses` passthrough-only in v1?**
OpenAI Responses API uses a different item/state model (`input` items and `previous_response_id`) than Messages or Chat Completions. Rather than shipping fragile partial masking, v1 passes `/v1/responses` + SSE through cleanly to OpenAI/Groq and never lets it fall through to Anthropic.

**How does `memflush` relate to `tokrim` (`tkr`)?**
They are separate tools solving different layers. [`tokrim`](https://github.com/devxdh/tokrim) compacts noisy shell command outputs (`gh`, `git`, `cargo`, `pytest`, `curl`) before they ever enter the transcript. `memflush` is an HTTP proxy for API-key coding agents that caps long-session history growth across turns.

**How do I bypass or uninstall cleanly?**
Pass `--bypass` (or set `MEMFLUSH_BYPASS=1`) to turn off masking immediately without changing agent configs. Run `memflush uninstall --all --restore-backup` to restore every `.bak.<UTC>` backup and remove `memflush` entries.

---

## Contributing & Security

Read [CONTRIBUTING.md](./CONTRIBUTING.md), [SECURITY.md](./SECURITY.md), and [AGENTS.md](./AGENTS.md). Licensed under [MIT](./LICENSE).
