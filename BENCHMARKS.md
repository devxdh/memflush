# memflush Benchmark Report

> **Scope and transparency note:** The multi-repo evaluation below was collected on the Python reference prototype (commit `9f8c9f976636`) prior to porting the exact deterministic masking, sticky-stub, ROI-gate, and 30-turn cooldown logic into Rust (`memflush` `v0.1.0`). Sample sizes are small (`n=1` in Buckets 1 and 2, `n=3` in Bucket 3). Results are separated into distinct buckets and never blended into a single headline percentage.

---

## 1. Methodology

Every task was run as a **paired A/B comparison** starting from the same repository commit and prompt sequence:

- **`raw` (baseline):** Unmodified conversation history relying solely on native provider prompt caching.
- **`memflush` (`cliff`):** Local proxy running with default tuning flags:
  `--cliff-tokens 55000 --flush-cooldown-turns 30 --min-item-tokens 1500 --cache-ttl 270 --keep-recent 4 --min-roi 1.15`.

### Test Setup

| Parameter | Value |
| :--- | :--- |
| Repositories tested | `asyncapi-generator` (JS), `tokrim` (Rust), `rtk` (Rust) |
| Model & endpoint | `gemini-3.5-flash-lite` (OpenAI-compatible endpoint with implicit prompt caching) |
| Per-arm limits | Max `110` requests or `1800s` wall-clock timeout |
| Cost modeling | Logged token counts replayed across four rate cards: `Flash Lite`, `Helium`, `OpenAI GPT`, `Claude Sonnet` |
| Parity labels | `[verified]` = current deterministic test harness; `[legacy_unverified]` = earlier harness run without full parity check |
| Logged traffic | `658` total API requests (`16` result rows across both arms) |

### Why Results Are Split Into Three Buckets

Comparing total cost across runs where one arm passed and another timed out produces misleading percentages. To keep comparisons honest, outcomes are split strictly by run status:

1. **Bucket 1 (Paired Completion):** Tasks where **both** `raw` and `memflush` finished and passed all verification tests.
2. **Bucket 2 (Completion-Rate Wins):** Tasks where one arm completed and passed while the other timed out or failed.
3. **Bucket 3 (Warm $/turn Curve):** All flushed runs (`fl >= 1`), including runs that hit the request or time cap, measured strictly by warm-cache cost per turn.
4. **Non-paired outcomes:** Any run where both arms finished and failed is reported separately so nothing is omitted.

---

## 2. Proxy Health & Cache Stability

Across `658` logged requests:

| Metric | `raw` | `memflush` | Meaning |
| :--- | ---: | ---: | :--- |
| `fail_opens` | `0` | **`0`** | Zero JSON parse or rewrite errors |
| `key_failovers` | `0` | **`0`** | Zero upstream key switches |
| `excluded_arms` | `0` | **`0`** | No runs excluded or cherry-picked |
| `parity_mismatches` | `0` | **`0`** | Request parity checks stayed clean |
| Cold cache misses | `21` | **`9`** | Fewer unexpected prefix invalidations (in `rtk_chain_A_3bugs`: `raw=5` at reqs `[1, 7, 59, 60, 86]` vs `memflush=1` at req `[1]`) |
| Retries | `7` | **`4`** | Fewer upstream retries under capped context size |

---

## 3. Multi-Repo Evaluation Results

### Bucket 1: Paired Completion (`n=1`, both arms passed)

| Task | Repo | Parity | Flushes | Peak Prompt (tok) | Requests | Wall Time |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: |
| `ag_chain_B_config_helpers` | `asyncapi-generator` | `[verified]` | `0` | `89,218 -> 50,272` | `40 -> 31` | `828.5s -> 462.5s` (**-44.2%**) |

| Rate Card | `raw` Total USD | `memflush` Total USD | Total Delta | Warm $/turn Delta | Wilcoxon `p` |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Flash Lite | `$0.0930` (`$0.09297`) | `$0.0547` (`$0.05472`) | **-41.1%** | `-25.4%` (`$0.002307 -> $0.001722`) | `1.0000` (`n=1`) |
| Helium | `$0.8606` (`$0.86055`) | `$0.4787` (`$0.47871`) | **-44.4%** | `-28.8%` (`$0.021679 -> $0.015439`) | `1.0000` (`n=1`) |
| OpenAI GPT | `$0.9137` (`$0.91365`) | `$0.5344` (`$0.53440`) | **-41.5%** | `-25.9%` (`$0.022660 -> $0.016801`) | `1.0000` (`n=1`) |
| Claude Sonnet | `$1.2154` (`$1.21540`) | `$0.7221` (`$0.72213`) | **-40.6%** | `-24.9%` (`$0.030014 -> $0.022553`) | `1.0000` (`n=1`) |

**How to read this:** `ag_chain_B_config_helpers` recorded **`fl=0` flushes** because peak context on the `memflush` arm stayed at `50,272` tokens (below the `55,000` cliff). The `-40.6%` to `-44.4%` total spend reduction came from **baseline masking and a shorter session trajectory, not from a cliff flush**. With `n=1`, `p=1.0000` is directional only.

---

### Bucket 2: Completion-Rate Wins (`n=1`, `memflush=1`, `raw=0`)

| Task | Repo | Parity | `raw` Outcome | `memflush` Outcome |
| :--- | :--- | :--- | :--- | :--- |
| `tkr_chain_A_3bugs` | `tokrim` | `[legacy_unverified]` | `timeout_wall` (`1800.3s`, `55` reqs, peak `127,957`, `$3.8026` SN / `$0.2754` FL) | **`completed` + passed** (`1400.2s`, `69` reqs, peak `78,697`, `fl=1@[40]`, `$2.6197` SN / `$0.2005` FL) |

**How to read this:** `raw` grew past `127K` prompt tokens and hit the `1800s` wall-clock cap after 55 requests. `memflush` flushed once at request 40, stayed under `79K` peak prompt tokens, completed 14 more requests in 400 fewer seconds, and passed all verification tests at `-31.1%` lower Sonnet-modeled spend.

---

### Bucket 3: Warm $/turn Curve (`n=3` flushed runs, including capped runs)

#### Aggregate Warm $/turn (`n=3`)

| Rate Card | `raw` Avg Warm $/turn | `memflush` Avg Warm $/turn | Delta |
| :--- | ---: | ---: | ---: |
| Flash Lite | `$0.00291` (`$0.002909`) | `$0.00207` (`$0.002072`) | **-28.8%** |
| Helium | `$0.02851` (`$0.028513`) | `$0.01952` (`$0.019523`) | **-31.5%** |
| OpenAI GPT | `$0.02798` (`$0.027979`) | `$0.02014` (`$0.020137`) | **-28.0%** |
| Claude Sonnet | `$0.03660` (`$0.036602`) | `$0.02666` (`$0.026659`) | **-27.2%** |

#### Per-Task Breakdown

| Task | Parity | Flush | Peak (tok) | Warm FL/turn | Warm SN/turn | Outcome & Notes |
| :--- | :--- | :--- | ---: | ---: | ---: | :--- |
| `rtk_chain_A_3bugs` | `[verified]` | `fl=1@[51]` | `82,292 -> 83,825` | **`+5.0%`** | **`+5.9%`** | Both `timeout_wall` (`1800.2s`); `raw` stopped at step `2/6` (`90r`) vs `memflush` reached step `5/6` (`84r`). Total spend was still **-19.3% FL / -21.2% SN** (`$0.2452 -> $0.1978` FL, `$3.2670 -> $2.5747` SN). |
| `tkr_chain_A_3bugs` | `[legacy_unverified]` | `fl=1@[40]` | `127,957 -> 78,697` | **-13.3%** | **-13.8%** | `raw` `timeout_wall` vs `memflush` `completed` + passed. |
| `tkr_chain_B_hooks_perms` | `[legacy_unverified]` | `fl=1@[8]` | `116,826 -> 68,342` | **-62.1%** | **-59.7%** | Both hit cap (`raw` `59r / 1800.3s` vs `memflush` `110r / 1261.3s`). |

**Tradeoff explained (`rtk_chain_A_3bugs`):**
At request 51, the cliff flush evicted `23,868` tokens and lowered prompt size from `78,943` (req 50) to `45,978` (req 51). By request 52, the prompt cache was already warm again (`43,946 / 46,071` cached). Because the agent then made rapid progress through steps 3, 4, and 5 of 6, context climbed back toward `83,825` while the `30`-turn cooldown intentionally blocked a second flush. Total spend still ended lower (`-19.3%` FL / `-21.2%` SN) because `raw` suffered 5 cold misses vs 1 on `memflush`, while warm $/turn on that single task edged upward.

---

### Non-Paired Outcome (Reported Separately)

| Task | Repo | Parity | Outcome | Requests | Wall Time | Peak (tok) | Flushes | Modeled Spend |
| :--- | :--- | :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| `ag_chain_C_deep_hooks` | `asyncapi-generator` | `[verified]` | Both completed, both `passed=False (ec=1)` | `23 -> 32` | `312.7s -> 426.7s` | `51,776 -> 52,763` | `0` | FL `$0.0749 -> $0.0540`; SN `$1.0529 -> $0.7142` |

Both arms stayed below the 55K cliff and failed verification with exit code `1`. This run is excluded from Buckets 1 to 3 and listed here for completeness.

---

## 4. Design Validation: Why Naive Periodic Masking Loses (`n=6`, `996` reqs)

Before locking in the cliff + cooldown architecture, we ran a controlled paired ablation on 4 real Rust regression-fix tasks (`gemini-3.5-flash-lite`) comparing periodic masking strategies against cliff-gated semantic masking:

| Method | Wins vs `raw` | Tickets Solved | Median Live USD | Cost / Ticket Solved | Real Cache Hit |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Naive periodic `obs_mask` (`10-13` busts, plain stubs) | `0/3` | `8/12` | `$0.12190` (**`+62.9%`**) | `$0.04692` | `72.3%` |
| Periodic `smart_mask` (`8-10` busts, plain stubs) | `0/3` | `10/12` | `$0.11197` (**`+49.6%`**) | `$0.03289` | `74.5%` |
| `cliff_semantic_mask` (`n=6` combined, `cliff=25K/40K`) | **`5/6`** | **`21/24` (`87.5%`)** vs `16/24` | **`$0.09831`** (**`-44.5%`**) | **`$0.02648`** (**`-58.5%`**) | **`87%-89%`** on flushed runs |

**Statistics (`n=6` paired, two-tailed):** bootstrap 95% CI on mean `(cliff - raw)` is `[-$0.1369, -$0.0105]`, paired t-test `p=0.0360`, exact Wilcoxon `W=2.0, p=0.0938`. Sensitivity check excluding the `ev=0` run (`n=5`): median `-41.7%`, Sonnet modeled `-29.4%`.

**Four design rules derived from this ablation:**
1. **Do not rewrite history on a short rolling cadence:** Mid-session busts cut cache hit rate from `90.2%` to `72%-75%`, doubled fresh input tokens, and added `+52%` to `+58%` extra turns.
2. **Wait for a hard token cliff and a clean task boundary:** Leave short sessions untouched at native prompt caching.
3. **Replay deterministic semantic stubs verbatim:** Store committed stubs in a per-session sticky map so the prompt cache re-warms immediately on the very next request.
4. **Enforce cooldown and ROI gating:** Block back-to-back warm flushes (`--flush-cooldown-turns 30`, `--min-roi 1.15`).

---

## 5. Limitations

- **Prototype gap:** The multi-repo metrics above come from the Python reference prototype (`9f8c9f976636`) prior to the Rust port (`memflush v0.1.0`). The Rust proxy ports the exact deterministic masking, sticky-stub, ROI, and cooldown logic and enforces the same contracts in offline loopback tests.
- **Small sample size:** Buckets 1 and 2 each have `n=1` task (`p=1.0000` in Bucket 1), and two of the three Bucket 3 tasks carry `[legacy_unverified]`. Treat these numbers as directional evidence rather than universal guarantees.
- **Single evaluated model:** Live A/B runs used `gemini-3.5-flash-lite`; Anthropic, OpenAI, and Helium dollar columns apply provider rate cards to the measured token traces.
- **Wire scope in v1:** Masking runs on `POST /v1/messages` and `POST /v1/chat/completions`. `POST /v1/responses` is transparent passthrough + SSE only in v1.

---

## 6. Reproduce Locally

Run offline unit, patcher, and loopback contract tests:

```bash
cargo test --locked
```

Run local proxy checks and optional live TLS + SSE checks:

```bash
memflush smoke --offline          # local contracts only ($0, no API keys)
memflush smoke --env-file .env    # plus live probes for keys in .env
```

Inspect your own local payload reduction, flush counts, and observed provider cache hit rate:

```bash
memflush stats
memflush stats --since 7d --rate sonnet --card
```
