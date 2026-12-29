# memflush Benchmark Report

Paired A/B evaluation of `memflush`'s default configuration (`--cliff-tokens 55000 --flush-cooldown-turns 30 --min-item-tokens 1500 --cache-ttl 270 --keep-recent 4 --min-roi 1.15`) against unmodified conversation history (`raw`).

> **Note:** These measurements were collected on the Python reference prototype (commit `9f8c9f976636`) prior to porting the exact deterministic masking, sticky-stub, ROI-gate, and 30-turn cooldown logic into Rust (`memflush` `v0.1.0`). Sample sizes are small (`n=1` in Buckets 1 and 2, `n=3` in Bucket 3). Outcomes are separated by completion status and never blended into one headline percentage.

---

## Summary

| Bucket | Scope | Result (`raw` vs `memflush`) | Notes |
| :--- | :--- | :--- | :--- |
| **Paired completion** | `n=1` (`ag_chain_B_config_helpers`, `[verified]`) | Peak `89,218 -> 50,272`, wall `-44.2%`, Sonnet `$1.2154 -> $0.7221` (**-40.6%**) | `fl=0` flushes; savings came from baseline masking, not a cliff flush (`p=1.0000`). |
| **Completion-rate win** | `n=1` (`tkr_chain_A_3bugs`, `[legacy_unverified]`) | `raw` `timeout_wall` (`1800.3s`, `55r`, `$3.8026` SN) vs `memflush` **passed** (`1400.2s`, `69r`, `$2.6197` SN) | `fl=1@[40]`, peak `127,957 -> 78,697`. |
| **Warm $/turn (flushed runs)** | `n=3` (incl. capped runs) | FL **-28.8%**, Helium **-31.5%**, GPT **-28.0%**, Sonnet **-27.2%** | Includes `rtk_chain_A_3bugs` (`+5.0% FL / +5.9% SN` warm $/turn; `-19.3% / -21.2%` total spend). |
| **Non-paired outcome** | `n=1` (`ag_chain_C_deep_hooks`, `[verified]`) | Both completed, both `passed=False (ec=1)`, `fl=0` | Excluded from Buckets 1 to 3; listed below. |

---

## Methodology

Each task started from the same repository commit and prompt sequence across both arms:

| Parameter | Value |
| :--- | :--- |
| Arms | `raw` (unmodified history, native prompt caching) vs `memflush` (`cliff=55000`, `cooldown=30t`) |
| Repositories | `asyncapi-generator` (JS), `tokrim` (Rust), `rtk` (Rust) |
| Model | `gemini-3.5-flash-lite` (OpenAI-compatible endpoint with implicit prompt caching) |
| Per-arm caps | Max `110` requests or `1800s` wall-clock timeout |
| Rate cards | Logged token counts replayed across `Flash Lite`, `Helium`, `OpenAI GPT`, and `Claude Sonnet` |
| Traffic logged | `658` total requests (`16` result rows across both arms) |
| Parity tags | `[verified]` = current deterministic harness; `[legacy_unverified]` = earlier harness without full parity check |

Outcomes are split into three buckets so runs that timed out are never averaged together with runs that passed.

---

## Proxy Health (`658` requests)

| Metric | `raw` | `memflush` |
| :--- | ---: | ---: |
| `fail_opens` | `0` | **`0`** |
| `key_failovers` | `0` | **`0`** |
| `excluded_arms` | `0` | **`0`** |
| `parity_mismatches` | `0` | **`0`** |
| Cold cache misses | `21` | **`9`** |
| Retries | `7` | **`4`** |

In `rtk_chain_A_3bugs`, `raw` hit 5 cold misses (requests `[1, 7, 59, 60, 86]`) while `memflush` hit 1 (request `[1]`).

---

## Bucket 1: Paired Completion (`n=1`, both arms passed)

| Task | Repo | Parity | Flushes | Peak Prompt | Requests | Wall Time |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: |
| `ag_chain_B_config_helpers` | `asyncapi-generator` | `[verified]` | `0` | `89,218 -> 50,272` | `40 -> 31` | `828.5s -> 462.5s` (**-44.2%**) |

| Rate Card | `raw` Total USD | `memflush` Total USD | Total Delta | Warm $/turn Delta | Wilcoxon `p` |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Flash Lite | `$0.0930` | `$0.0547` | **-41.1%** | `-25.4%` (`$0.002307 -> $0.001722`) | `1.0000` |
| Helium | `$0.8606` | `$0.4787` | **-44.4%** | `-28.8%` (`$0.021679 -> $0.015439`) | `1.0000` |
| OpenAI GPT | `$0.9137` | `$0.5344` | **-41.5%** | `-25.9%` (`$0.022660 -> $0.016801`) | `1.0000` |
| Claude Sonnet | `$1.2154` | `$0.7221` | **-40.6%** | `-24.9%` (`$0.030014 -> $0.022553`) | `1.0000` |

Because `memflush` stayed at `50,272` peak tokens (below `55,000`), zero cliff flushes fired (`fl=0`). This reduction came from **baseline masking**, not a cliff flush.

---

## Bucket 2: Completion-Rate Wins (`n=1`, `memflush=1`, `raw=0`)

| Task | Repo | Parity | `raw` | `memflush` |
| :--- | :--- | :--- | :--- | :--- |
| `tkr_chain_A_3bugs` | `tokrim` | `[legacy_unverified]` | `timeout_wall` (`1800.3s`, `55r`, peak `127,957`, `$3.8026` SN / `$0.2754` FL) | **`completed` + passed** (`1400.2s`, `69r`, peak `78,697`, `fl=1@[40]`, `$2.6197` SN / `$0.2005` FL) |

---

## Bucket 3: Warm $/turn Curve (`n=3` flushed runs, including capped runs)

### Aggregate (`n=3`)

| Rate Card | `raw` Avg Warm $/turn | `memflush` Avg Warm $/turn | Delta |
| :--- | ---: | ---: | ---: |
| Flash Lite | `$0.00291` | `$0.00207` | **-28.8%** |
| Helium | `$0.02851` | `$0.01952` | **-31.5%** |
| OpenAI GPT | `$0.02798` | `$0.02014` | **-28.0%** |
| Claude Sonnet | `$0.03660` | `$0.02666` | **-27.2%** |

### Per-Task Breakdown

| Task | Parity | Flush | Peak Prompt | Warm FL/turn | Warm SN/turn | Outcome |
| :--- | :--- | :--- | ---: | ---: | ---: | :--- |
| `rtk_chain_A_3bugs` | `[verified]` | `fl=1@[51]` | `82,292 -> 83,825` | **`+5.0%`** | **`+5.9%`** | Both `timeout_wall` (`1800.2s`); `raw` stopped at step `2/6` (`90r`) vs `memflush` reached step `5/6` (`84r`). Total spend: **-19.3% FL / -21.2% SN**. |
| `tkr_chain_A_3bugs` | `[legacy_unverified]` | `fl=1@[40]` | `127,957 -> 78,697` | **-13.3%** | **-13.8%** | `raw` `timeout_wall` vs `memflush` **completed + passed**. |
| `tkr_chain_B_hooks_perms` | `[legacy_unverified]` | `fl=1@[8]` | `116,826 -> 68,342` | **-62.1%** | **-59.7%** | Both hit cap (`raw` `59r / 1800.3s` vs `memflush` `110r / 1261.3s`). |

On `rtk_chain_A_3bugs`, the flush at request 51 evicted `23,868` tokens (`78,943 -> 45,978`), and cache re-warmed on request 52 (`43,946 / 46,071` cached). As the agent progressed through steps 3 to 5 of 6, prompt size climbed back to `83,825` while the 30-turn cooldown intentionally blocked a second flush, raising warm $/turn slightly even as total spend fell `-19.3%` FL / `-21.2%` SN.

---

## Non-Paired Run

| Task | Repo | Parity | Outcome | Requests | Wall Time | Peak Prompt | Flushes | Modeled Spend |
| :--- | :--- | :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| `ag_chain_C_deep_hooks` | `asyncapi-generator` | `[verified]` | Both completed, both `passed=False (ec=1)` | `23 -> 32` | `312.7s -> 426.7s` | `51,776 -> 52,763` | `0` | FL `$0.0749 -> $0.0540`; SN `$1.0529 -> $0.7142` |

---

## Reproduce Locally

```bash
cargo test --locked               # offline unit, patcher, and loopback contract tests
memflush smoke --offline          # local proxy contract self-check ($0, no API keys)
memflush smoke --env-file .env    # live TLS + SSE checks for keys in .env
memflush stats --since 7d         # local payload reduction, flushes, and cache hit rate
```
