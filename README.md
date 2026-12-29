<h1 align="center">memflush (<code>mfl</code>)</h1>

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
  <a href="#smoke-tests">Smoke tests</a> &bull;
  <a href="#wire-formats">Wire formats</a> &bull;
  <a href="#supported-agents">Agents</a> &bull;
  <a href="#questions">FAQ</a> &bull;
  <a href="./REPORT.md">Report</a> &bull;
  <a href="./ARCHITECTURE.md">Architecture</a>
</p>

<p align="center">
  <img src="./assets/demo/mfl-demo.gif" alt="Terminal demo showing mfl init configuring OpenCode with Groq, mfl smoke verifying local and live TLS/SSE routes, an OpenCode prompt running through the local proxy, and mfl stats displaying cache hit rate, evicted tokens, and payload reduction." width="840">
</p>

Long coding sessions resend old file reads, command logs, and applied edits on every turn. Naive periodic trimming makes bills worse under modern prompt caching because every mid-session rewrite busts the cached prefix. **memflush** sits locally at `http://127.0.0.1:8787`, waits until a clean task boundary crosses your cliff threshold (`55000` tokens by default), replaces stale payloads with compact deterministic semantic stubs, and locks those stubs in a per-session sticky map so provider prompt caches stay warm. A 30-turn cooldown prevents unprofitable back-to-back cache busts.

Built strictly for **API-key, BYOK, and custom-gateway users only.** It never reads, intercepts, or overwrites consumer OAuth subscription tokens (Claude Pro/Max, ChatGPT Plus/Pro). Single stripped Rust binary (`~3.1 MB`), zero Python, zero ML, zero async runtime, zero telemetry, and no raw API keys written to disk. MIT licensed.

---

## Benchmarks

Full numbers and methodology: [`REPORT.md`](./REPORT.md).

In long coding sessions, **memflush** keeps your prompt size smaller without constantly resetting your provider's prompt cache. In our paired A/B tests (`658` requests, `0` errors, cold cache misses dropped from `21` to `9`):

| What happened | `raw` (no proxy) | With **`memflush`** | Why it matters |
| :--- | :--- | :--- | :--- |
| **Same task passed on both** | 13.8 min, `$1.22` | **7.7 min (-44%), `$0.72` (-41%)** | Trimming stale context cut time and cost even before hitting the 55K flush threshold. |
| **Hard multi-bug task** | Timed out at 30 min (`$3.80`) | **Finished & passed in 23 min (`$2.62`)** | One clean flush kept the prompt under `79K` instead of growing past `128K`. |
| **Long sessions (avg cost/turn)** | Baseline | **27% to 32% cheaper per turn** | Measured across 3 flushed runs (lower on Flash Lite, Helium, GPT, and Sonnet rate cards). |

**A few caveats:**
- **Early small sample:** These numbers come from a small test set run on our Python prototype before porting the exact same logic to Rust. Full per-task breakdowns (including one task that failed on both setups) are in [`REPORT.md`](./REPORT.md).
- **One tradeoff worth knowing:** On one long task (`rtk_chain_A_3bugs`), cost per turn ticked up about **5% to 6%** while the 30-turn cooldown waited before flushing again, even though total spend was still **19% to 21% lower** and the agent got further (step 5/6 vs 2/6).
- **Not blended together:** We keep completed, timed-out, and per-turn numbers separate instead of claiming one flashy headline percentage.

---

## Install

Pick whichever method you already use:

```bash
# Linux & macOS (SHA-256 verified release binary)
curl -fsSL https://raw.githubusercontent.com/devxdh/memflush/main/install.sh | bash

# Rust (crates.io)
cargo install memflush

# Or directly from GitHub tag
cargo install --git https://github.com/devxdh/memflush.git --tag v0.3.0 --locked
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
cp target/release/mfl ~/.local/bin/mfl
```

</details>

### One-line setup

Start the background user service and configure detected API-key agents in one command:

```bash
mfl init
```

Or target one agent and upstream directly:

```bash
mfl init claude --upstream anthropic
mfl init codex --upstream openai --env-key OPENAI_API_KEY
mfl init opencode --upstream groq --env-key GROQ_API_KEY --model openai/gpt-oss-20b
mfl init pi --upstream openrouter --env-key OPENROUTER_API_KEY
```

(`mfl setup` and `--start` remain supported as aliases; pass `--no-start` to patch configs without installing a background service.) You can also opt into auto-setup during install with `MEMFLUSH_SETUP=1`. Restart your agent afterward. Every modified config gets a timestamped `.bak.<UTC>` backup before editing, and `mfl uninstall` reverts cleanly.

---

## Smoke tests

Verify your local proxy and real upstream TLS + SSE connections in one command:

```bash
# Local proxy contract self-check ($0, no API keys needed)
mfl smoke --offline

# Local proxy + live TLS/SSE probes for every exported API key
mfl smoke

# Or target one provider (or read keys from a local .env file without exporting)
mfl smoke groq --env-file .env
mfl smoke anthropic
```

If `memflush` is already running on `127.0.0.1:8787`, `mfl smoke` tests your live daemon directly. Otherwise it spins up an ephemeral loopback proxy so you can verify everything before touching agent configs.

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

Every proxied request appends one numeric counter row (`0600` permissions, zero prompt text, zero keys) to `$XDG_STATE_HOME/memflush/stats.tsv`. View your local summary or export a shareable PNG/SVG card anytime:

<p align="center">
  <img src="./assets/images/stats-card.png" alt="Sample memflush stats card showing tokens trimmed, cache-aware estimated net savings, observed prompt cache hit rate, request payload reduction, flushes and sticky turns, proxy reliability, and per-provider bars." width="820">
</p>

```bash
mfl stats                          # terminal summary + per-provider table + live daemon check
mfl stats --since 7d --rate sonnet # filter by time window and pricing card
mfl stats --share                  # copy-paste Markdown summary
mfl stats --card --rate sonnet     # export a shareable PNG card (falls back to SVG)
mfl stats --svg --out stats.svg    # export SVG directly
mfl stats --json                   # machine-readable JSON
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

| Agent | Config file | What `mfl init` writes |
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

Most users only need three commands: `init`, `smoke`, and `stats`.

| Command | What it does | Handy flags |
| :--- | :--- | :--- |
| `mfl init` | Starts the local proxy service and connects your detected API-key agents (alias: `mfl setup`) | `--no-start`, `--dry-run`, `--yes`, `--upstream`, `--env-key`, `--model` |
| `mfl start` / `mfl stop` | Starts or stops the background proxy service | `mfl service status` |
| `mfl smoke` | Checks that the proxy and your real API keys work end to end | `--offline`, `--env-file .env`, `anthropic` / `groq` / `openai` |
| `mfl stats` | Shows how much context you saved, cache hit rate, and cards | `--since 7d`, `--rate sonnet`, `--share`, `--card`, `--svg`, `--json` |
| `mfl doctor` | Diagnoses port conflicts, missing API key env vars, and agent setup | `--port 8787` |
| `mfl serve` | Runs the proxy in the foreground (useful for debugging) | `--port 8787`, `--bypass`, `--cliff-tokens 55000` |
| `mfl service` | Manages the background service (`install`, `start`, `stop`, `status`, `uninstall`) | `--port 8787` |
| `mfl update` | Updates `mfl` via Homebrew, Cargo, or the installer script (alias: `mfl upgrade`) | `--dry-run`, `--no-restart` |
| `mfl uninstall` | Cleanly removes `memflush` from your agent configs | `--all`, `--restore-backup` |

Run `mfl <command> --help` anytime to see every option for a single command.

<details>
<summary>Default tuning flags (advanced)</summary>

| Flag | Default | What it controls |
| :--- | ---: | :--- |
| `--cliff-tokens` | `55000` | Prompt size required before a warm task-boundary flush can run |
| `--flush-cooldown-turns` | `30` | Turns to wait between warm flushes |
| `--min-item-tokens` | `1500` | Small tool outputs below this size are left untouched |
| `--cache-ttl` | `270` | Idle seconds before a flush counts as cache-cold (free flush) |
| `--keep-recent` | `4` | Recent tool turns always kept verbatim |
| `--min-roi` | `1.15` | Minimum break-even ratio before busting a warm cache |

</details>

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
Pass `--bypass` (or set `MEMFLUSH_BYPASS=1`) to turn off masking immediately without changing agent configs. Run `mfl uninstall --all --restore-backup` to restore every `.bak.<UTC>` backup and remove `memflush` entries.

---

## Contributing & Security

Read [ARCHITECTURE.md](./ARCHITECTURE.md), [CONTRIBUTING.md](./CONTRIBUTING.md), [SECURITY.md](./SECURITY.md), and [AGENTS.md](./AGENTS.md). Licensed under [MIT](./LICENSE).
