# memflush Benchmark Report

> **Transparency note:** All v3 overnight proxy benchmarks below were collected on the Python reference prototype (`exp_mask/proxy.py` and `exp_mask/mask_engine.py`, `sliceread` commit `9f8c9f976636`) prior to porting the exact deterministic masking, sticky-stub, ROI-gate, and 30-turn cooldown logic into Rust (`memflush` `v0.1.0`). Sample sizes in the v3 multi-repo run are small (`n=1` per bucket for Buckets 1 and 2, `n=3` for Bucket 3), and tasks are explicitly tagged `[verified]` or `[legacy_unverified]`. Buckets are reported separately and never blended into one headline percentage.

---

## 1. v3 Multi-Repo Proxy Benchmark (`cliff=55000`, `cooldown=30t`)

Source data: `sliceread/exp_mask/overnight_out_v3/summary.json` (commit `9f8c9f976636`).
Default flags tested: `--cliff-tokens 55000 --flush-cooldown-turns 30 --min-item-tokens 1500 --cache-ttl 270 --keep-recent 4 --min-roi 1.15`.
Model harness: `gemini-3.5-flash-lite` (max `110` requests or `1800s` wall timeout per arm), modeled across four provider rate cards (`Flash Lite`, `Helium`, `OpenAI GPT`, `Claude Sonnet`).

### Proxy Health & Cache Stability (`658` logged requests)

| Metric | `raw` | `cliff` (`memflush`) | Notes |
| :--- | ---: | ---: | :--- |
| Requests logged | 658 total | (both arms) | 16 total result rows across 3 repos (`asyncapi-generator`, `tokrim`, `rtk`) |
| `fail_opens` | 0 | **0** | Zero JSON parse or rewrite failures |
| `key_failovers` | 0 | **0** | Zero upstream key switches |
| `excluded_arms` | 0 | **0** | No arms excluded from summary |
| `parity_mismatches` | 0 | **0** | Zero parity mismatches |
| Cold cache misses | 21 | **9** | In `rtk_chain_A_3bugs`: `raw=5` at reqs `[1, 7, 59, 60, 86]` vs `cliff=1` at req `[1]` |
| Retries | 7 | **4** | Fewer upstream stalls and retries under capped prompt size |

---

### Bucket 1: Paired Completion (`n=1`, both arms passed)

Only tasks where **both** `raw` and `cliff` completed and passed all verification tests enter Bucket 1.

| Task | Parity | Flushes | Peak Prompt (tok) | Reqs | Wall Time |
| :--- | :--- | ---: | ---: | ---: | ---: |
| `ag_chain_B_config_helpers` (`asyncapi-generator`) | `[verified]` | `0` | `89,218 -> 50,272` | `40 -> 31` | `828.5s -> 462.5s` (**-44.2%**) |

| Rate Card | `raw` Total USD | `cliff` Total USD | Delta | Warm $/turn Delta | Wilcoxon `p` |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Flash Lite | `$0.0930` (`$0.09297`) | `$0.0547` (`$0.05472`) | **-41.1%** | `-25.4%` (`$0.002307 -> $0.001722`) | `1.0000` (`n=1`) |
| Helium | `$0.8606` (`$0.86055`) | `$0.4787` (`$0.47871`) | **-44.4%** | `-28.8%` (`$0.021679 -> $0.015439`) | `1.0000` (`n=1`) |
| OpenAI GPT | `$0.9137` (`$0.91365`) | `$0.5344` (`$0.53440`) | **-41.5%** | `-25.9%` (`$0.022660 -> $0.016801`) | `1.0000` (`n=1`) |
| Claude Sonnet | `$1.2154` (`$1.21540`) | `$0.7221` (`$0.72213`) | **-40.6%** | `-24.9%` (`$0.030014 -> $0.022553`) | `1.0000` (`n=1`) |

**Important caveat:** `ag_chain_B_config_helpers` triggered **`fl=0` flushes** because `cliff` peak context stayed at `50,272` tokens (below the `55,000` cliff). The `-40.6%` to `-44.4%` total spend drop came from **baseline masking and shorter session trajectory, not from a cliff flush**. With `n=1`, `p=1.0000` is purely directional.

---

### Bucket 2: Completion-Rate Wins (`n=1`, `cliff_wins=1`, `raw_wins=0`)

Tasks where one arm completed and passed tests while the other timed out or failed.

| Task | Parity | `raw` Outcome | `cliff` Outcome |
| :--- | :--- | :--- | :--- |
| `tkr_chain_A_3bugs` (`tokrim`) | `[legacy_unverified]` | `timeout_wall` (`1800.3s`, `55` reqs, peak `127,957`, `$3.8026` SN / `$0.2754` FL) | **`completed` + passed** (`1400.2s`, `69` reqs, peak `78,697`, `fl=1@[40]`, `$2.6197` SN / `$0.2005` FL) |

`raw` crossed `127K` prompt tokens and hit the `1800s` wall-clock cap after 55 requests. `cliff` flushed once at request 40, kept peak prompt under `79K`, executed 14 more requests in 400 fewer seconds, and passed all checks at `-31.1%` lower Sonnet-modeled spend.

---

### Bucket 3: Warm $/turn Curve (`n=3` flushed runs including wall/request caps)

Measures warm-turn unit economics across all three runs where a cliff flush actually fired (`fl=1`), regardless of whether the run finished before the `1800s` / `110`-request cap.

#### Aggregate Warm $/turn (`n=3`)

| Rate Card | `raw` Avg Warm $/turn | `cliff` Avg Warm $/turn | Delta |
| :--- | ---: | ---: | ---: |
| Flash Lite | `$0.00291` (`$0.002909`) | `$0.00207` (`$0.002072`) | **-28.8%** |
| Helium | `$0.02851` (`$0.028513`) | `$0.01952` (`$0.019523`) | **-31.5%** |
| OpenAI GPT | `$0.02798` (`$0.027979`) | `$0.02014` (`$0.020137`) | **-28.0%** |
| Claude Sonnet | `$0.03660` (`$0.036602`) | `$0.02666` (`$0.026659`) | **-27.2%** |

#### Per-Task Breakdown (Including the `rtk_chain_A_3bugs` Tradeoff)

| Task | Parity | Flush | Peak (tok) | Warm FL/turn | Warm SN/turn | Outcome & Notes |
| :--- | :--- | :--- | ---: | ---: | ---: | :--- |
| `rtk_chain_A_3bugs` (`rtk`) | `[verified]` | `fl=1@[51]` | `82,292 -> 83,825` | **`+5.0%`** | **`+5.9%`** | Both `timeout_wall` (`1800.2s`); `raw` stuck at step `2/6` (`90r`) vs `cliff` reached step `5/6` (`84r`). Total spend still **-19.3% FL / -21.2% SN** (`$0.2452 -> $0.1978` FL, `$3.2670 -> $2.5747` SN). |
| `tkr_chain_A_3bugs` (`tokrim`) | `[legacy_unverified]` | `fl=1@[40]` | `127,957 -> 78,697` | **-13.3%** | **-13.8%** | `raw` `timeout_wall` vs `cliff` `completed` + passed. |
| `tkr_chain_B_hooks_perms` (`tokrim`) | `[legacy_unverified]` | `fl=1@[8]` | `116,826 -> 68,342` | **-62.1%** | **-59.7%** | Both hit cap (`raw` `59r / 1800.3s` vs `cliff` `110r / 1261.3s`). |

**Why `rtk_chain_A_3bugs` had a `+5.0% / +5.9%` warm $/turn increase:**
At request 51, the cliff flush evicted `23,868` tokens and dropped prompt size from `78,943` (req 50) down to `45,978` (req 51), with cache immediately re-warming by req 52 (`43,946 / 46,071` cached). Because `cliff` then progressed rapidly through steps 3, 4, and 5 of 6, the prompt climbed back toward `83,825` during the next 30 turns while the `30`-turn cooldown intentionally blocked a second flush. Total spend was still lower (`-19.3%` FL / `-21.2%` SN) because `raw` suffered 5 cold misses (`[1, 7, 59, 60, 86]`) vs 1 cold miss on `cliff` (`[1]`), but warm $/turn on that task edged slightly upward.

---

### Non-Paired Run Included for Completeness

| Task | Parity | Outcome | Reqs | Wall Time | Peak (tok) | Flushes | Modeled Spend |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| `ag_chain_C_deep_hooks` (`asyncapi-generator`) | `[verified]` | Both completed, both `passed=False (ec=1)` | `23 -> 32` | `312.7s -> 426.7s` | `51,776 -> 52,763` | `0` | FL `$0.0749 -> $0.0540`; SN `$1.0529 -> $0.7142` |

Both arms finished cleanly without crossing the 55K cliff, and both failed the verification command with exit code `1`. It is excluded from Buckets 1-3 and reported here so no run is hidden.

---

## 2. Motivating Design Study: Why Naive Periodic Masking Loses (`n=6`, `996` reqs)

Prior to building the v3 proxy, we ran controlled paired ablations on 4 real `tokrim` regression bugs (`sliceread/EXP_REPORT.md`, `gemini-3.5-flash-lite`) to understand why standard history compactors often raise bills under modern `~90%` prefix caching:

| Method | Wins vs `raw` | Tickets Solved | Median Live USD | Cost / Ticket Solved | Real Cache Hit |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Naive periodic `obs_mask` (`10-13` busts, dumb stubs) | `0/3` | `8/12` | `$0.12190` (**`+62.9%`**) | `$0.04692` | `72.3%` |
| Periodic `smart_mask` (`8-10` busts, dumb stubs) | `0/3` | `10/12` | `$0.11197` (**`+49.6%`**) | `$0.03289` | `74.5%` |
| `cliff_semantic_mask` (`n=6` combined, `cliff=25K/40K`) | **`5/6`** | **`21/24` (`87.5%`)** vs `16/24` | **`$0.09831`** (**`-44.5%`**) | **`$0.02648`** (**`-58.5%`**) | **`87%-89%`** on flushed runs |

**Key design lessons built directly into `memflush`:**
1. **Mid-session periodic masking destroys prompt caches:** Busting the prefix 8-13 times dropped cache hit rate from `90.2%` to `72%-75%`, doubled fresh input tokens, and added `+52%` to `+58%` extra turns.
2. **Wait for a hard token cliff and a clean task boundary:** Leave normal short sessions untouched at native `90%` caching.
3. **Lock deterministic semantic stubs in a sticky map:** Once a stale tool result or applied edit call is replaced, replay the exact byte-identical stub on every later turn so the cache re-warms immediately on the very next request.
4. **Gate warm flushes with a 30-turn cooldown and ROI math:** Never trigger back-to-back cache busts while context is actively churning (`n=6` paired stats: bootstrap 95% CI `[-$0.1369, -$0.0105]`, paired t-test `p=0.0360`, exact Wilcoxon `W=2.0, p=0.0938`; excluding the `ev=0` run `n=5`: median `-41.7%`, Sonnet modeled `-29.4%`).

---

## 3. How to Measure on Your Own Machine

Run offline wire-format and cooldown contract tests:

```bash
cargo test --locked
```

Test your local proxy and real upstream TLS/SSE endpoints in one command:

```bash
memflush smoke                    # local proxy contracts + any exported API key
memflush smoke --env-file .env    # or load API keys from a local .env file
```

Inspect your own local payload reduction, flush counts, and observed provider cache hit rate:

```bash
memflush stats
memflush stats --since 7d --rate sonnet --card
```
