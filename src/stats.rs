//! Persistent local request/savings tracker and shareable card renderer (`mfl stats`).
//!
//! Each proxied request appends one TSV row to `$XDG_STATE_HOME/memflush/stats.tsv`
//! (with `0o600` permissions on Unix). Records only numeric byte/token counters,
//! provider name, and mask event tag. Never stores prompt text, headers, or API keys.

use crate::ui::Palette;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static CARD_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Pricing card for local cache-aware savings estimates ($ per 1M tokens).
#[derive(Debug, Clone, PartialEq)]
pub struct RateSpec {
    pub label: String,
    pub fresh_per_1m: f64,
    pub cache_read_per_1m: f64,
}

impl Default for RateSpec {
    fn default() -> Self {
        Self {
            label: "sonnet".to_string(),
            fresh_per_1m: 3.75,
            cache_read_per_1m: 0.30,
        }
    }
}

/// Parses `--rate <preset|$/1M>`.
///
/// Named presets match `mask.rs` rate cards (`sonnet`, `openai`, `helium`, `flash_lite`).
/// A numeric value sets `cache_read_per_1m` directly with a 10x cache-bust ratio.
pub fn parse_rate_spec(raw: &str) -> Result<RateSpec, String> {
    let key = raw.trim().to_ascii_lowercase();
    match key.as_str() {
        "sonnet" | "claude_sonnet" | "anthropic" => Ok(RateSpec {
            label: "sonnet".to_string(),
            fresh_per_1m: 3.75,
            cache_read_per_1m: 0.30,
        }),
        "opus" => Ok(RateSpec {
            label: "opus".to_string(),
            fresh_per_1m: 18.75,
            cache_read_per_1m: 1.50,
        }),
        "haiku" => Ok(RateSpec {
            label: "haiku".to_string(),
            fresh_per_1m: 1.00,
            cache_read_per_1m: 0.08,
        }),
        "openai" | "openai_gpt" | "gpt" => Ok(RateSpec {
            label: "openai".to_string(),
            fresh_per_1m: 2.50,
            cache_read_per_1m: 0.25,
        }),
        "helium" | "gemini_helium" => Ok(RateSpec {
            label: "helium".to_string(),
            fresh_per_1m: 1.25,
            cache_read_per_1m: 0.3125,
        }),
        "flash_lite" | "flash-lite" | "groq" => Ok(RateSpec {
            label: "flash_lite".to_string(),
            fresh_per_1m: 0.25,
            cache_read_per_1m: 0.025,
        }),
        _ => {
            let v: f64 = key.parse().map_err(|_| {
                format!(
                    "unknown --rate '{raw}' (expected sonnet, opus, haiku, openai, helium, flash_lite, or a number like 0.30)"
                )
            })?;
            if !v.is_finite() || v < 0.0 {
                return Err(format!("invalid --rate '{raw}': must be non-negative"));
            }
            Ok(RateSpec {
                label: format!("${v:.3}/1M cache"),
                fresh_per_1m: v * 10.0,
                cache_read_per_1m: v,
            })
        }
    }
}

/// Parses `--since <window>` such as `30m`, `24h`, `7d`, `2w`. Returns seconds.
pub fn parse_since_secs(raw: &str) -> Result<u64, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.len() < 2 {
        return Err(format!(
            "invalid --since '{raw}' (expected e.g. 30m, 24h, 7d, 2w)"
        ));
    }
    let (num_str, unit) = s.split_at(s.len() - 1);
    let n: u64 = num_str.parse().map_err(|_| {
        format!("invalid --since '{raw}' (expected number + s/m/h/d/w, e.g. 24h or 7d)")
    })?;
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        "w" => 604_800,
        _ => {
            return Err(format!(
                "invalid --since unit '{unit}' in '{raw}' (expected s, m, h, d, or w)"
            ));
        }
    };
    Ok(n.saturating_mul(mult))
}

#[derive(Debug, Clone)]
pub struct StatEvent<'a> {
    pub provider: &'a str,
    pub event: &'a str,
    pub raw_bytes: usize,
    pub out_bytes: usize,
    pub evicted_tokens: usize,
    pub suffix_busted: usize,
    pub prompt_tokens: usize,
    pub cached_tokens: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProviderStats {
    pub provider: String,
    pub requests: u64,
    pub flushes: u64,
    pub free_flushes: u64,
    pub sticky_turns: u64,
    pub gate_skips: u64,
    pub passthroughs: u64,
    pub fail_opens: u64,
    pub raw_bytes: u64,
    pub out_bytes: u64,
    pub evicted_tokens: u64,
    pub warm_bust_tokens: u64,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DetailedStats {
    pub requests: u64,
    pub flushes: u64,
    pub free_flushes: u64,
    pub sticky_turns: u64,
    pub gate_skips: u64,
    pub passthroughs: u64,
    pub fail_opens: u64,
    pub raw_bytes: u64,
    pub out_bytes: u64,
    pub evicted_tokens: u64,
    pub warm_bust_tokens: u64,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub by_provider: Vec<ProviderStats>,
}

impl DetailedStats {
    pub fn saved_bytes(&self) -> u64 {
        self.raw_bytes.saturating_sub(self.out_bytes)
    }

    pub fn payload_cut_pct(&self) -> f64 {
        if self.raw_bytes == 0 {
            0.0
        } else {
            (self.saved_bytes() as f64 / self.raw_bytes as f64) * 100.0
        }
    }

    pub fn est_saved_tokens(&self) -> u64 {
        self.saved_bytes() / 4
    }

    pub fn cache_hit_pct(&self) -> Option<f64> {
        if self.prompt_tokens == 0 {
            None
        } else {
            Some((self.cached_tokens as f64 / self.prompt_tokens as f64) * 100.0)
        }
    }

    /// Cache-aware estimated net USD saved:
    /// saved payload tokens re-sent across turns * cache_read rate, minus warm cache-bust penalty.
    pub fn est_net_usd(&self, rate: &RateSpec) -> f64 {
        let gross = (self.est_saved_tokens() as f64 / 1_000_000.0) * rate.cache_read_per_1m;
        let bust_delta = (rate.fresh_per_1m - rate.cache_read_per_1m).max(0.0);
        let penalty = (self.warm_bust_tokens as f64 / 1_000_000.0) * bust_delta;
        gross - penalty
    }
}

/// Resolves the stats ledger path under `$XDG_STATE_HOME/memflush/stats.tsv`.
pub fn default_stats_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("MEMFLUSH_STATS_FILE").filter(|s| !s.is_empty()) {
        return PathBuf::from(custom);
    }
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME")
        && !state_home.is_empty()
    {
        return PathBuf::from(state_home).join("memflush").join("stats.tsv");
    }
    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
            return PathBuf::from(local_app).join("memflush").join("stats.tsv");
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("memflush")
            .join("stats.tsv");
    }
    std::env::temp_dir().join("memflush-stats.tsv")
}

fn open_stats_append(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

pub fn record_event_to_path(path: &Path, ev: &StatEvent<'_>) -> io::Result<()> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    record_event_at_to_path(path, ev, ts)
}

pub fn record_event_at_to_path(path: &Path, ev: &StatEvent<'_>, unix_secs: u64) -> io::Result<()> {
    let safe_provider = ev.provider.replace(['\t', '\n', '\r'], "");
    let safe_event = ev.event.replace(['\t', '\n', '\r'], "");
    let line = format!(
        "{unix_secs}\t{safe_provider}\t{safe_event}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        ev.raw_bytes,
        ev.out_bytes,
        ev.evicted_tokens,
        ev.suffix_busted,
        ev.prompt_tokens,
        ev.cached_tokens,
    );
    let mut file = open_stats_append(path)?;
    file.write_all(line.as_bytes())
}

pub fn reset_stats_at(path: &Path) -> io::Result<bool> {
    if path.is_file() {
        fs::remove_file(path)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn load_stats_from_path(
    path: &Path,
    provider_filter: Option<&str>,
    since_cutoff_unix: Option<u64>,
) -> DetailedStats {
    let Ok(raw) = fs::read_to_string(path) else {
        return DetailedStats::default();
    };
    let filter_low = provider_filter.map(|s| s.to_ascii_lowercase());
    let mut total = DetailedStats::default();
    let mut per_provider: BTreeMap<String, ProviderStats> = BTreeMap::new();

    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 9 {
            continue;
        }
        let Ok(ts) = cols[0].parse::<u64>() else {
            continue;
        };
        if let Some(cutoff) = since_cutoff_unix
            && ts < cutoff
        {
            continue;
        }
        let provider = cols[1].trim().to_ascii_lowercase();
        if let Some(ref f) = filter_low
            && provider != *f
        {
            continue;
        }
        let event = cols[2].trim();
        let raw_b = cols[3].parse::<u64>().unwrap_or(0);
        let out_b = cols[4].parse::<u64>().unwrap_or(0);
        let evicted = cols[5].parse::<u64>().unwrap_or(0);
        let bust = cols[6].parse::<u64>().unwrap_or(0);
        let prompt_tok = cols[7].parse::<u64>().unwrap_or(0);
        let cached_tok = cols[8].parse::<u64>().unwrap_or(0);

        let entry = per_provider
            .entry(provider.clone())
            .or_insert_with(|| ProviderStats {
                provider: provider.clone(),
                ..Default::default()
            });

        entry.requests += 1;
        entry.raw_bytes += raw_b;
        entry.out_bytes += out_b;
        entry.evicted_tokens += evicted;
        entry.prompt_tokens += prompt_tok;
        entry.cached_tokens += cached_tok;

        total.requests += 1;
        total.raw_bytes += raw_b;
        total.out_bytes += out_b;
        total.evicted_tokens += evicted;
        total.prompt_tokens += prompt_tok;
        total.cached_tokens += cached_tok;

        match event {
            "flush" => {
                entry.flushes += 1;
                entry.warm_bust_tokens += bust;
                total.flushes += 1;
                total.warm_bust_tokens += bust;
            }
            "free_flush" => {
                entry.free_flushes += 1;
                total.free_flushes += 1;
            }
            "sticky_reapply" => {
                entry.sticky_turns += 1;
                total.sticky_turns += 1;
            }
            "skip_gate" => {
                entry.gate_skips += 1;
                total.gate_skips += 1;
            }
            "passthrough" => {
                entry.passthroughs += 1;
                total.passthroughs += 1;
            }
            "fail_open" => {
                entry.fail_opens += 1;
                total.fail_opens += 1;
            }
            _ => {}
        }
    }

    let mut by_provider: Vec<ProviderStats> = per_provider.into_values().collect();
    by_provider.sort_by(|a, b| {
        let sa = a.raw_bytes.saturating_sub(a.out_bytes);
        let sb = b.raw_bytes.saturating_sub(b.out_bytes);
        sb.cmp(&sa)
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.provider.cmp(&b.provider))
    });
    total.by_provider = by_provider;
    total
}

/// Renders the plain terminal summary table and optional live daemon footer.
pub fn render_stats_card(
    stats: &DetailedStats,
    provider_filter: Option<&str>,
    since_label: Option<&str>,
    rate: &RateSpec,
    live_stats: Option<&Value>,
    color: bool,
) -> String {
    let p = Palette::new(color);
    let saved_b = stats.saved_bytes();
    let pct = stats.payload_cut_pct();
    let pct_u = pct.round().clamp(0.0, 100.0) as u64;
    let est_tok = stats.est_saved_tokens();
    let est_usd = stats.est_net_usd(rate);
    let pct_color = if pct_u >= 30 {
        p.green
    } else if pct_u >= 10 {
        p.yellow
    } else {
        p.dim
    };

    let scope = match (provider_filter, since_label) {
        (Some(pr), Some(w)) => format!("stats ({pr}, last {w})"),
        (Some(pr), None) => format!("stats ({pr})"),
        (None, Some(w)) => format!("proxy summary (last {w})"),
        (None, None) => "proxy summary".to_string(),
    };
    let title = format!("memflush v{} | {scope}", env!("CARGO_PKG_VERSION"));
    let rule = "--------------------------------------------------------------------";

    let mut out = String::new();
    out.push_str(&format!("{}{}{}{}\n", p.bold, p.cyan, title, p.reset));
    out.push_str(&format!("{}{rule}{}\n", p.dim, p.reset));

    let usd_str = if est_usd >= 0.0 {
        format!("${est_usd:.2}")
    } else {
        format!("-${:.2}", est_usd.abs())
    };
    let cache_str = match stats.cache_hit_pct() {
        Some(c) => format!("{c:.1}%"),
        None => "n/a".to_string(),
    };

    out.push_str(&format!(
        "  {}Requests{}   {:>10}      {}Raw payload{}   {:>10}\n",
        p.dim,
        p.reset,
        fmt_count(stats.requests),
        p.dim,
        p.reset,
        fmt_bytes(stats.raw_bytes)
    ));
    out.push_str(&format!(
        "  {}Flushes{}    {:>10}      {}Sent payload{}  {:>10}\n",
        p.dim,
        p.reset,
        format!(
            "{} ({} free)",
            fmt_count(stats.flushes),
            fmt_count(stats.free_flushes)
        ),
        p.dim,
        p.reset,
        fmt_bytes(stats.out_bytes)
    ));
    out.push_str(&format!(
        "  {}Sticky{}     {:>10}      {}Trimmed{}       {:>10}\n",
        p.dim,
        p.reset,
        fmt_count(stats.sticky_turns),
        p.dim,
        p.reset,
        fmt_bytes(saved_b)
    ));
    out.push_str(&format!(
        "  {}Evicted{}    {:>10}      {}Cache hit{}     {:>10}\n",
        p.dim,
        p.reset,
        fmt_tokens(stats.evicted_tokens),
        p.dim,
        p.reset,
        cache_str
    ));
    out.push_str(&format!(
        "  {}Est. net{}   {:>10}      {}Payload cut{}   {pct_color}{} {:>4.1}%{}\n",
        p.dim,
        p.reset,
        usd_str,
        p.dim,
        p.reset,
        render_bar(pct_u, 10),
        pct,
        p.reset
    ));

    if stats.gate_skips > 0 || stats.fail_opens > 0 || stats.passthroughs > 0 {
        out.push_str(&format!(
            "  {}Guards{}     gate_skips={}  passthrough={}  fail_opens={}\n",
            p.dim, p.reset, stats.gate_skips, stats.passthroughs, stats.fail_opens
        ));
    }

    if !stats.by_provider.is_empty() {
        out.push_str(&format!("{}{rule}{}\n", p.dim, p.reset));
        out.push_str(&format!(
            "  {}{:<11} {:>5} {:>5} {:>6} {:>9} {:>9} {:>7}  {}{}\n",
            p.dim, "Provider", "Reqs", "Flush", "Sticky", "Raw", "Out", "Cache%", "Cut", p.reset
        ));
        for pr in &stats.by_provider {
            let ps = pr.raw_bytes.saturating_sub(pr.out_bytes);
            let pp = if pr.raw_bytes > 0 {
                (ps as f64 / pr.raw_bytes as f64) * 100.0
            } else {
                0.0
            };
            let pp_u = pp.round().clamp(0.0, 100.0) as u64;
            let bar_col = if pp_u >= 30 {
                p.green
            } else if pp_u >= 10 {
                p.yellow
            } else {
                p.dim
            };
            let pc = if pr.prompt_tokens > 0 {
                format!(
                    "{:.1}%",
                    (pr.cached_tokens as f64 / pr.prompt_tokens as f64) * 100.0
                )
            } else {
                "n/a".to_string()
            };
            out.push_str(&format!(
                "  {}{:<11}{} {:>5} {:>5} {:>6} {:>9} {:>9} {:>7}  {bar_col}{} {:>3}%{}\n",
                p.bold,
                pr.provider,
                p.reset,
                fmt_count(pr.requests),
                fmt_count(pr.flushes + pr.free_flushes),
                fmt_count(pr.sticky_turns),
                fmt_bytes(pr.raw_bytes),
                fmt_bytes(pr.out_bytes),
                pc,
                render_bar(pp_u, 8),
                pp_u,
                p.reset
            ));
        }
    } else if stats.requests == 0 {
        out.push_str(&format!(
            "\n  {}No requests recorded yet. Start `mfl serve` (or `mfl setup --start`)\n  and run `mfl smoke` to test your upstream.{}\n",
            p.dim, p.reset
        ));
    }

    if let Some(live) = live_stats {
        out.push_str(&format!("{}{rule}{}\n", p.dim, p.reset));
        out.push_str(&format!(
            "  {}Live proxy{} sessions={}  cliff={}  cooldown={}t  fail_opens={}  bypass={}\n",
            p.cyan,
            p.reset,
            live.get("active_sessions")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            live.get("cliff_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(55_000),
            live.get("flush_cooldown_turns")
                .and_then(Value::as_u64)
                .unwrap_or(30),
            live.get("fail_opens").and_then(Value::as_u64).unwrap_or(0),
            live.get("bypass").and_then(Value::as_bool).unwrap_or(false),
        ));
    }

    out.push_str(&format!("{}{rule}{}\n", p.dim, p.reset));
    out.push_str(&format!(
        "{}Est. tokens trimmed (~{}) = saved bytes / 4 | Est. net = @{} (${:.2}/1M cache, ${:.2}/1M fresh)\nLocal estimate only; verify exact spend against provider invoices.{}\n",
        p.dim,
        fmt_tokens(est_tok),
        rate.label,
        rate.cache_read_per_1m,
        rate.fresh_per_1m,
        p.reset
    ));
    out
}

/// Renders a compact, copy-paste-ready Markdown summary (`--share` / `--markdown`).
pub fn render_share_card(
    stats: &DetailedStats,
    provider_filter: Option<&str>,
    since_label: Option<&str>,
    rate: &RateSpec,
) -> String {
    let heading = match (provider_filter, since_label) {
        (Some(pr), Some(w)) => format!("**memflush ({pr}, last {w})**"),
        (Some(pr), None) => format!("**memflush ({pr})**"),
        (None, Some(w)) => format!("**memflush (last {w})**"),
        (None, None) => "**memflush (lifetime local proxy stats)**".to_string(),
    };
    let est_usd = stats.est_net_usd(rate);
    let usd_str = if est_usd >= 0.0 {
        format!("~${est_usd:.2}")
    } else {
        format!("-${:.2}", est_usd.abs())
    };
    let cache_part = match stats.cache_hit_pct() {
        Some(c) => format!(" | observed cache hit: **{c:.1}%**"),
        None => String::new(),
    };

    let req_word = if stats.requests == 1 {
        "request"
    } else {
        "requests"
    };
    let mut out = format!(
        "{heading}\n\
         {} {req_word} | {} -> {} (**{:.1}%** payload cut, ~{} tokens trimmed across turns)\n\
         Flushes: {} ({} free) | Sticky turns: {} | Tokens evicted: {} | Fail-opens: {}{cache_part}\n\
         Est. net savings: {usd_str} (@ {}, ${:.2}/1M cache, ${:.2}/1M fresh)\n",
        fmt_count(stats.requests),
        fmt_bytes(stats.raw_bytes),
        fmt_bytes(stats.out_bytes),
        stats.payload_cut_pct(),
        fmt_tokens(stats.est_saved_tokens()),
        fmt_count(stats.flushes),
        fmt_count(stats.free_flushes),
        fmt_count(stats.sticky_turns),
        fmt_tokens(stats.evicted_tokens),
        fmt_count(stats.fail_opens),
        rate.label,
        rate.cache_read_per_1m,
        rate.fresh_per_1m,
    );
    if provider_filter.is_none() && !stats.by_provider.is_empty() {
        let parts: Vec<String> = stats
            .by_provider
            .iter()
            .take(4)
            .map(|pr| {
                let unit = if pr.requests == 1 { "req" } else { "reqs" };
                format!("`{}` ({} {unit})", pr.provider, fmt_count(pr.requests))
            })
            .collect();
        out.push_str(&format!("Providers: {}\n", parts.join(", ")));
    }
    out
}

/// Renders a clean, dependency-free SVG savings card (`1000x540`, dark slate + emerald).
/// Every `<text>` element carries explicit inline `font-family` and `fill` attributes
/// so GitHub, X, Discord, and local rasterizers render identically.
pub fn render_svg_card(
    stats: &DetailedStats,
    provider_filter: Option<&str>,
    since_label: Option<&str>,
    rate: &RateSpec,
) -> String {
    let saved_b = stats.saved_bytes();
    let pct_f = stats.payload_cut_pct();
    let est_tok = stats.est_saved_tokens();
    let est_usd = stats.est_net_usd(rate);
    let usd_str = if est_usd >= 0.0 {
        format!("~${est_usd:.2}")
    } else {
        format!("-${:.2}", est_usd.abs())
    };
    let (hero_right_val, hero_right_lbl, hero_bar_pct) = match stats.cache_hit_pct() {
        Some(c) => (
            format!("{c:.1}%"),
            "observed prompt cache hit".to_string(),
            c,
        ),
        None => (
            format!("{pct_f:.1}%"),
            "average payload reduction".to_string(),
            pct_f,
        ),
    };

    let scope = match (provider_filter, since_label) {
        (Some(pr), Some(w)) => format!("{pr} | Last {w}"),
        (Some(pr), None) => format!("{pr} Stats"),
        (None, Some(w)) => format!("Last {w} Stats"),
        (None, None) => "Lifetime Stats".to_string(),
    };
    let header_right = format!(
        "{scope} | {} (${:.2}/1M cache)",
        rate.label, rate.cache_read_per_1m
    );

    let top_providers: Vec<&ProviderStats> = if provider_filter.is_none() {
        stats.by_provider.iter().take(4).collect()
    } else {
        Vec::new()
    };

    let has_providers = !top_providers.is_empty();
    let height: usize = if has_providers { 520 } else { 408 };
    let footer_div_y = height - 62;
    let footer_y = height - 30;
    let hero_bar_w = ((hero_bar_pct.clamp(0.0, 100.0) / 100.0) * 240.0).round();

    const SANS: &str =
        "ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, Helvetica, Arial, sans-serif";
    const MONO: &str = "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";

    let mut svg = String::with_capacity(6144);
    svg.push_str(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="{height}" viewBox="0 0 1000 {height}" role="img" aria-label="memflush proxy stats card">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#0b1018"/>
      <stop offset="100%" stop-color="#0f1522"/>
    </linearGradient>
    <linearGradient id="emeraldBar" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="#079f6e"/>
      <stop offset="100%" stop-color="#17e396"/>
    </linearGradient>
  </defs>

  <rect x="0.5" y="0.5" width="999" height="{h_border}" rx="16" fill="url(#bg)" stroke="#263244" stroke-width="1.2"/>

  <!-- Header -->
  <rect x="34" y="25" width="38" height="38" rx="9" fill="#08241d" stroke="#164e3e" stroke-width="1.2"/>
  <text x="53" y="50" font-family="{MONO}" font-size="16" font-weight="800" fill="#10d88b" text-anchor="middle">mf</text>
  <text x="88" y="51" font-family="{SANS}" font-size="22" font-weight="700" fill="#f8fafc" letter-spacing="-0.3">memflush</text>
  <text x="966" y="49" font-family="{SANS}" font-size="15" font-weight="500" fill="#cbd5e1" text-anchor="end">{header_right}</text>

  <line x1="34" y1="84" x2="966" y2="84" stroke="#1f2a3a" stroke-width="1"/>

  <!-- Hero 3-column row -->
  <text x="184" y="158" font-family="{MONO}" font-size="46" font-weight="800" fill="#f8fafc" text-anchor="middle" letter-spacing="-1.5">{tokens}</text>
  <text x="184" y="186" font-family="{SANS}" font-size="16" fill="#94a3b8" text-anchor="middle">tokens trimmed</text>

  <line x1="336" y1="112" x2="336" y2="206" stroke="#1f2a3a" stroke-width="1"/>

  <text x="500" y="158" font-family="{MONO}" font-size="46" font-weight="800" fill="#10d88b" text-anchor="middle" letter-spacing="-1.5">{usd_str}</text>
  <text x="500" y="186" font-family="{SANS}" font-size="16" fill="#94a3b8" text-anchor="middle">estimated net saved</text>

  <line x1="664" y1="112" x2="664" y2="206" stroke="#1f2a3a" stroke-width="1"/>

  <text x="816" y="158" font-family="{MONO}" font-size="46" font-weight="800" fill="#f8fafc" text-anchor="middle" letter-spacing="-1.5">{hero_right_val}</text>
  <text x="816" y="186" font-family="{SANS}" font-size="16" fill="#94a3b8" text-anchor="middle">{hero_right_lbl}</text>
  <rect x="696" y="201" width="240" height="8" rx="4" fill="#243041"/>
  <rect x="696" y="201" width="{hero_bar_w}" height="8" rx="4" fill="url(#emeraldBar)"/>

  <!-- 3 Metric tiles -->
  <rect x="34" y="232" width="298" height="106" rx="12" fill="#111926" stroke="#253244" stroke-width="1.2"/>
  <text x="58" y="264" font-family="{SANS}" font-size="15" font-weight="600" fill="#e2e8f0">Request Payload</text>
  <text x="58" y="298" font-family="{MONO}" font-size="21" font-weight="700" fill="#f8fafc">{raw_sz} <tspan fill="#94a3b8">-&gt;</tspan> <tspan fill="#10d88b">{out_sz}</tspan></text>
  <text x="58" y="321" font-family="{SANS}" font-size="13" fill="#94a3b8">{saved_sz} trimmed ({pct_f:.1}%)</text>

  <rect x="351" y="232" width="298" height="106" rx="12" fill="#111926" stroke="#253244" stroke-width="1.2"/>
  <text x="375" y="264" font-family="{SANS}" font-size="15" font-weight="600" fill="#e2e8f0">Flushes &amp; Sticky Map</text>
  <text x="375" y="298" font-family="{MONO}" font-size="22" font-weight="700" fill="#f8fafc">{flushes} flush / {sticky} sticky</text>
  <text x="375" y="321" font-family="{SANS}" font-size="13" fill="#94a3b8">{evicted} tokens evicted ({free_fl} free)</text>

  <rect x="668" y="232" width="298" height="106" rx="12" fill="#111926" stroke="#253244" stroke-width="1.2"/>
  <text x="692" y="264" font-family="{SANS}" font-size="15" font-weight="600" fill="#e2e8f0">Proxy Reliability</text>
  <text x="692" y="298" font-family="{MONO}" font-size="22" font-weight="700" fill="#f8fafc">{reqs} reqs</text>
  <text x="692" y="321" font-family="{SANS}" font-size="13" fill="#94a3b8">{fail_opens} fail-opens | {gate_skips} gate skips</text>
"##,
        height = height,
        h_border = height - 1,
        SANS = SANS,
        MONO = MONO,
        header_right = xml_escape(&header_right),
        tokens = xml_escape(&fmt_tokens(est_tok)),
        usd_str = xml_escape(&usd_str),
        hero_right_val = xml_escape(&hero_right_val),
        hero_right_lbl = xml_escape(&hero_right_lbl),
        hero_bar_w = hero_bar_w,
        raw_sz = xml_escape(&fmt_bytes(stats.raw_bytes)),
        out_sz = xml_escape(&fmt_bytes(stats.out_bytes)),
        saved_sz = xml_escape(&fmt_bytes(saved_b)),
        pct_f = pct_f,
        flushes = xml_escape(&fmt_count(stats.flushes + stats.free_flushes)),
        sticky = xml_escape(&fmt_count(stats.sticky_turns)),
        evicted = xml_escape(&fmt_tokens(stats.evicted_tokens)),
        free_fl = xml_escape(&fmt_count(stats.free_flushes)),
        reqs = xml_escape(&fmt_count(stats.requests)),
        fail_opens = xml_escape(&fmt_count(stats.fail_opens)),
        gate_skips = xml_escape(&fmt_count(stats.gate_skips)),
    ));

    if has_providers {
        svg.push_str(&format!(
            r##"  <text x="34" y="376" font-family="{SANS}" font-size="13" font-weight="700" fill="#cbd5e1" letter-spacing="0.4">BY PROVIDER <tspan font-weight="400" fill="#94a3b8">(payload cut)</tspan></text>
"##
        ));
        for (idx, pr) in top_providers.iter().enumerate() {
            let col = idx / 2;
            let row = idx % 2;
            let y = 406 + row * 30;
            let name_x = if col == 0 { 34 } else { 516 };
            let bar_x = name_x + 128;
            let pct_x = bar_x + 216;
            let ps = pr.raw_bytes.saturating_sub(pr.out_bytes);
            let pp = if pr.raw_bytes > 0 {
                (ps as f64 / pr.raw_bytes as f64) * 100.0
            } else {
                0.0
            };
            let w = ((pp.clamp(0.0, 100.0) / 100.0) * 196.0).round();
            svg.push_str(&format!(
                r##"  <text x="{name_x}" y="{y}" font-family="{MONO}" font-size="14" font-weight="600" fill="#e2e8f0">{name}</text>
  <rect x="{bar_x}" y="{bar_y}" width="196" height="8" rx="4" fill="#243041"/>
  <rect x="{bar_x}" y="{bar_y}" width="{w}" height="8" rx="4" fill="url(#emeraldBar)"/>
  <text x="{pct_x}" y="{y}" font-family="{MONO}" font-size="13" font-weight="600" fill="#94a3b8">{pp:.1}% ({reqs}r)</text>
"##,
                name = xml_escape(&pr.provider),
                bar_y = y - 10,
                w = w,
                pp = pp,
                reqs = xml_escape(&fmt_count(pr.requests)),
            ));
        }
    }

    svg.push_str(&format!(
        r##"  <line x1="34" y1="{footer_div_y}" x2="966" y2="{footer_div_y}" stroke="#1f2a3a" stroke-width="1"/>
  <text x="34" y="{footer_y}" font-family="{SANS}" font-size="13" fill="#94a3b8">Local loopback proxy | zero telemetry | API-key only</text>
  <text x="966" y="{footer_y}" font-family="{MONO}" font-size="13" fill="#64748b" text-anchor="end">github.com/devxdh/memflush</text>
</svg>
"##,
        footer_div_y = footer_div_y,
        footer_y = footer_y,
        SANS = SANS,
        MONO = MONO,
    ));
    svg
}

/// Builds machine-readable JSON for `mfl stats --json`.
pub fn render_json(stats: &DetailedStats, rate: &RateSpec, live_stats: Option<&Value>) -> Value {
    let providers: Vec<Value> = stats
        .by_provider
        .iter()
        .map(|pr| {
            let saved = pr.raw_bytes.saturating_sub(pr.out_bytes);
            json!({
                "provider": pr.provider,
                "requests": pr.requests,
                "flushes": pr.flushes,
                "free_flushes": pr.free_flushes,
                "sticky_turns": pr.sticky_turns,
                "gate_skips": pr.gate_skips,
                "passthroughs": pr.passthroughs,
                "fail_opens": pr.fail_opens,
                "raw_bytes": pr.raw_bytes,
                "out_bytes": pr.out_bytes,
                "saved_bytes": saved,
                "evicted_tokens": pr.evicted_tokens,
                "prompt_tokens": pr.prompt_tokens,
                "cached_tokens": pr.cached_tokens,
            })
        })
        .collect();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "requests": stats.requests,
        "flushes": stats.flushes,
        "free_flushes": stats.free_flushes,
        "sticky_turns": stats.sticky_turns,
        "gate_skips": stats.gate_skips,
        "passthroughs": stats.passthroughs,
        "fail_opens": stats.fail_opens,
        "raw_bytes": stats.raw_bytes,
        "out_bytes": stats.out_bytes,
        "saved_bytes": stats.saved_bytes(),
        "payload_cut_pct": stats.payload_cut_pct(),
        "est_saved_tokens": stats.est_saved_tokens(),
        "evicted_tokens": stats.evicted_tokens,
        "warm_bust_tokens": stats.warm_bust_tokens,
        "prompt_tokens": stats.prompt_tokens,
        "cached_tokens": stats.cached_tokens,
        "cache_hit_pct": stats.cache_hit_pct(),
        "est_net_usd": stats.est_net_usd(rate),
        "rate": {
            "label": rate.label,
            "fresh_per_1m": rate.fresh_per_1m,
            "cache_read_per_1m": rate.cache_read_per_1m,
        },
        "by_provider": providers,
        "live": live_stats,
    })
}

/// Writes an SVG or PNG card to disk. If PNG is requested and no local SVG rasterizer
/// (`rsvg-convert`, `magick`, `inkscape`, `convert`) is installed, falls back to writing
/// an `.svg` file and returns `(written_path, true)`.
pub fn write_card_file(
    svg: &str,
    out_path: Option<&Path>,
    as_svg: bool,
) -> Result<(PathBuf, bool), String> {
    if as_svg {
        let target = match out_path {
            Some(p) => p.to_path_buf(),
            None => next_available_path("memflush-stats", "svg"),
        };
        write_bytes_create_parent(&target, svg.as_bytes())?;
        return Ok((target, false));
    }

    let png_target = match out_path {
        Some(p) => p.to_path_buf(),
        None => next_available_path("memflush-stats", "png"),
    };
    if let Some(parent) = png_target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }

    let seq = CARD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_svg = std::env::temp_dir().join(format!("mfl-card-{}-{seq}.svg", std::process::id()));
    fs::write(&tmp_svg, svg.as_bytes()).map_err(|e| format!("write temp svg: {e}"))?;

    let rasterized = try_rasterize_svg(&tmp_svg, &png_target);
    let _ = fs::remove_file(&tmp_svg);

    if rasterized {
        Ok((png_target, false))
    } else {
        let svg_fallback = png_target.with_extension("svg");
        write_bytes_create_parent(&svg_fallback, svg.as_bytes())?;
        Ok((svg_fallback, true))
    }
}

fn try_rasterize_svg(svg_path: &Path, png_path: &Path) -> bool {
    let svg_s = svg_path.to_string_lossy().to_string();
    let png_s = png_path.to_string_lossy().to_string();
    let attempts: &[(&str, &[&str])] = &[
        ("rsvg-convert", &["-o", &png_s, &svg_s]),
        ("magick", &[&svg_s, &png_s]),
        ("inkscape", &[&svg_s, "--export-filename", &png_s]),
        ("convert", &[&svg_s, &png_s]),
    ];
    for (bin, args) in attempts {
        if let Ok(status) = Command::new(bin).args(*args).status()
            && status.success()
            && png_path.is_file()
        {
            return true;
        }
    }
    false
}

fn write_bytes_create_parent(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    fs::write(path, data).map_err(|e| format!("write {}: {e}", path.display()))
}

fn next_available_path(stem: &str, ext: &str) -> PathBuf {
    let base = PathBuf::from(format!("{stem}.{ext}"));
    if !base.exists() {
        return base;
    }
    for n in 2..=999 {
        let cand = PathBuf::from(format!("{stem}-{n}.{ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    base
}

fn render_bar(pct: u64, width: usize) -> String {
    let filled = ((pct.min(100) as usize) * width + 50) / 100;
    let empty = width.saturating_sub(filled);
    format!("{}{}", "#".repeat(filled), "-".repeat(empty))
}

fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        fmt_count(n)
    }
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
