//! Zero-allocation-friendly helpers and core engine for `mfl`.
//!
//! The idea is simple: rewriting chat history every few turns breaks provider
//! prompt caching and raises your bill. Instead, this module:
//! 1. Reapplies any previously saved stub byte-for-byte ("sticky map").
//! 2. Waits for a clean user turn boundary and either a big prompt
//!    (`cliff_tokens`, default `55,000`) or an idle cold cache (`cache_ttl_secs`).
//! 3. Respects a turn cooldown (`flush_cooldown_turns`, default `30`) and
//!    checks break-even ROI before busting a warm cache.
//! 4. Keeps recent turns, failed edits, and sibling `cache_control` markers intact.
//!
//! No ML models, no background LLM calls, and no raw API keys are ever stored.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

static SESSION_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Pricing tuple: `(fresh_or_write_per_1m, cache_read_per_1m, output_per_1m)`.
#[derive(Debug, Clone, Copy)]
pub struct RateCard {
    pub fresh_per_1m: f64,
    pub cache_read_per_1m: f64,
    pub output_per_1m: f64,
}

/// Looks up a built-in provider pricing card (`fresh`, `cache_read`, `output` per 1M tokens).
/// Falls back to a low-cost Flash Lite style card for unknown names.
pub fn rate_card(name: &str) -> RateCard {
    match name {
        "claude_sonnet" | "anthropic" => RateCard {
            fresh_per_1m: 3.75,
            cache_read_per_1m: 0.30,
            output_per_1m: 15.0,
        },
        "openai_gpt" | "openai" => RateCard {
            fresh_per_1m: 2.50,
            cache_read_per_1m: 0.25,
            output_per_1m: 10.0,
        },
        "gemini_helium" => RateCard {
            fresh_per_1m: 1.25,
            cache_read_per_1m: 0.3125,
            output_per_1m: 10.0,
        },
        _ => RateCard {
            fresh_per_1m: 0.25,
            cache_read_per_1m: 0.025,
            output_per_1m: 1.50,
        },
    }
}

/// Wire shape used by a request body (`Anthropic` Messages vs `OpenAI` Chat Completions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Anthropic,
    OpenAi,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::OpenAi => "openai",
        }
    }
}

/// Tuning knobs for baseline masking, cliff flushes, cooldown, and disk persistence.
#[derive(Debug, Clone)]
pub struct MaskConfig {
    pub cliff_tokens: usize,
    pub flush_cooldown_turns: usize,
    pub keep_recent_turns: usize,
    pub min_item_tokens: usize,
    pub min_edit_arg_tokens: usize,
    pub min_cold_evict_tokens: usize,
    pub min_roi_ratio: f64,
    pub cache_ttl_secs: u64,
    pub max_horizon_turns: usize,
    pub state_ttl_secs: u64,
    pub rate_card_override: Option<String>,
    pub state_dir: Option<PathBuf>,
    pub bypass: bool,
}

impl Default for MaskConfig {
    fn default() -> Self {
        Self {
            cliff_tokens: 55_000,
            flush_cooldown_turns: 30,
            keep_recent_turns: 4,
            min_item_tokens: 1_500,
            min_edit_arg_tokens: 200,
            min_cold_evict_tokens: 2_000,
            min_roi_ratio: 1.15,
            cache_ttl_secs: 270,
            max_horizon_turns: 60,
            state_ttl_secs: 86_400,
            rate_card_override: None,
            state_dir: None,
            bypass: false,
        }
    }
}

/// Per-session state persisted as JSON when `--state-dir` is enabled.
/// Stores committed stubs verbatim so later turns keep the prompt prefix identical.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionState {
    pub turn_count: usize,
    pub evictions: usize,
    pub free_flushes: usize,
    pub gate_skips: usize,
    pub tokens_evicted: usize,
    pub last_prompt_tok: usize,
    pub last_cached_tok: usize,
    pub last_flush_turn: usize,
    pub resp_stubs: BTreeMap<String, String>,
    pub arg_stubs: BTreeMap<String, Value>,
    pub last_seen: f64,
}

/// Live in-memory counters returned by `GET /__memflush/stats`.
#[derive(Debug, Clone, Serialize)]
pub struct ProxyStats {
    pub requests: usize,
    pub active_sessions: usize,
    pub fail_opens: usize,
    pub total_evictions: usize,
    pub total_free_flushes: usize,
    pub total_gate_skips: usize,
    pub total_tokens_evicted: usize,
    pub total_suffix_busted: usize,
    pub cliff_tokens: usize,
    pub min_item_tokens: usize,
    pub cache_ttl_secs: u64,
    pub flush_cooldown_turns: usize,
    pub keep_recent_turns: usize,
    pub bypass: bool,
}

/// Decision label recorded in `X-Memflush-Event` and `stats.tsv` for each request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskEvent {
    Pass,
    Flush,
    FreeFlush,
    StickyReapply,
    SkipGate,
}

impl MaskEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            MaskEvent::Pass => "pass",
            MaskEvent::Flush => "flush",
            MaskEvent::FreeFlush => "free_flush",
            MaskEvent::StickyReapply => "sticky_reapply",
            MaskEvent::SkipGate => "skip_gate",
        }
    }
}

/// Result returned after inspecting and optionally rewriting one request body.
#[derive(Debug, Clone)]
pub struct TransformOutcome {
    pub changed: bool,
    pub event: MaskEvent,
    pub session_key: String,
    pub evicted_tokens: usize,
    pub suffix_busted: usize,
}

struct Inner {
    sessions: HashMap<String, SessionState>,
    requests: usize,
    fail_opens: usize,
    total_evictions: usize,
    total_free_flushes: usize,
    total_gate_skips: usize,
    total_tokens_evicted: usize,
    total_suffix_busted: usize,
}

/// Thread-safe masking engine shared across all proxy connection threads.
pub struct MaskCore {
    pub cfg: MaskConfig,
    inner: Mutex<Inner>,
}

impl MaskCore {
    pub fn new(cfg: MaskConfig) -> Self {
        Self {
            cfg,
            inner: Mutex::new(Inner {
                sessions: HashMap::new(),
                requests: 0,
                fail_opens: 0,
                total_evictions: 0,
                total_free_flushes: 0,
                total_gate_skips: 0,
                total_tokens_evicted: 0,
                total_suffix_busted: 0,
            }),
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn inc_requests(&self) {
        let mut g = self.lock_inner();
        g.requests += 1;
    }

    pub fn inc_fail_opens(&self) {
        let mut g = self.lock_inner();
        g.fail_opens += 1;
    }

    pub fn stats(&self) -> ProxyStats {
        let g = self.lock_inner();
        ProxyStats {
            requests: g.requests,
            active_sessions: g.sessions.len(),
            fail_opens: g.fail_opens,
            total_evictions: g.total_evictions,
            total_free_flushes: g.total_free_flushes,
            total_gate_skips: g.total_gate_skips,
            total_tokens_evicted: g.total_tokens_evicted,
            total_suffix_busted: g.total_suffix_busted,
            cliff_tokens: self.cfg.cliff_tokens,
            min_item_tokens: self.cfg.min_item_tokens,
            cache_ttl_secs: self.cfg.cache_ttl_secs,
            flush_cooldown_turns: self.cfg.flush_cooldown_turns,
            keep_recent_turns: self.cfg.keep_recent_turns,
            bypass: self.cfg.bypass,
        }
    }

    pub fn record_usage(&self, session_key: &str, prompt_tok: usize, cached_tok: usize) {
        if session_key.is_empty() || prompt_tok == 0 {
            return;
        }
        let mut g = self.lock_inner();
        if let Some(st) = g.sessions.get_mut(session_key) {
            st.last_prompt_tok = prompt_tok;
            st.last_cached_tok = cached_tok;
        }
    }

    fn session_key(
        &self,
        provider: ProviderKind,
        headers: &[(String, String)],
        body: &Value,
    ) -> String {
        for name in [
            "x-memflush-session",
            "x-sliceread-session",
            "anthropic-session-id",
            "x-session-id",
        ] {
            if let Some(v) = find_header(headers, name)
                && !v.trim().is_empty()
            {
                return format!("{}:{}", provider.as_str(), v.trim());
            }
        }
        // Fingerprint uses provider, model, system, tool count, and first 2 messages.
        // Never includes API keys.
        let msgs = body
            .get("messages")
            .and_then(Value::as_array)
            .map(|a| Value::Array(a.iter().take(2).cloned().collect()))
            .unwrap_or_else(|| Value::Array(vec![]));
        let seed = json!({
            "p": provider.as_str(),
            "model": body.get("model").and_then(Value::as_str).unwrap_or(""),
            "sys": body.get("system").cloned().unwrap_or(Value::Null),
            "tools_n": body.get("tools").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0),
            "m01": msgs,
        });
        let encoded = serde_json::to_vec(&seed).unwrap_or_default();
        let digest = sha256_hex(&encoded);
        format!("{}:{}", provider.as_str(), &digest[..20])
    }

    fn state_path(&self, key: &str) -> Option<PathBuf> {
        let dir = self.cfg.state_dir.as_ref()?;
        let digest = sha256_hex(key.as_bytes());
        Some(dir.join(format!("{}.json", &digest[..24])))
    }

    fn load_session_from_disk(&self, key: &str) -> Option<SessionState> {
        let p = self.state_path(key)?;
        let raw = std::fs::read_to_string(&p).ok()?;
        let st: SessionState = serde_json::from_str(&raw).ok()?;
        if now_secs() - st.last_seen > self.cfg.state_ttl_secs as f64 {
            let _ = std::fs::remove_file(&p);
            return None;
        }
        Some(st)
    }

    fn save_session(&self, key: &str, st: &SessionState) {
        let Some(p) = self.state_path(key) else {
            return;
        };
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let seq = SESSION_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = p.with_extension(format!("tmp.{}.{seq}", std::process::id()));
        if let Ok(data) = serde_json::to_vec(st)
            && std::fs::write(&tmp, data).is_ok()
        {
            set_mode_600(&tmp);
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    fn prune_expired_sessions(&self, sessions: &mut HashMap<String, SessionState>, now: f64) {
        if sessions.len() <= 64 {
            return;
        }
        let ttl = self.cfg.state_ttl_secs as f64;
        sessions.retain(|_, st| now - st.last_seen <= ttl);
    }

    fn active_rate_card(&self, provider: ProviderKind) -> RateCard {
        match provider {
            ProviderKind::Anthropic => rate_card("claude_sonnet"),
            ProviderKind::OpenAi => {
                if let Some(ov) = &self.cfg.rate_card_override
                    && ov != "claude_sonnet"
                {
                    return rate_card(ov);
                }
                rate_card("openai_gpt")
            }
        }
    }

    fn horizon(&self, turn_num: usize, evictions: usize) -> usize {
        if evictions == 0 && turn_num < 30 {
            (turn_num / 2).clamp(6, 12)
        } else {
            turn_num.clamp(10, self.cfg.max_horizon_turns)
        }
    }

    fn min_warm_evict_tokens(&self) -> usize {
        (self.cfg.cliff_tokens / 3).clamp(3_000, 15_000)
    }

    fn in_cooldown(&self, st: &SessionState) -> bool {
        self.cfg.flush_cooldown_turns > 0
            && st.last_flush_turn > 0
            && st.turn_count.saturating_sub(st.last_flush_turn) < self.cfg.flush_cooldown_turns
    }

    fn should_fire_gate(
        &self,
        provider: ProviderKind,
        turn_num: usize,
        total_evict_tok: usize,
        surv_suffix_tok: usize,
        evictions: usize,
        cache_is_cold: bool,
    ) -> bool {
        if cache_is_cold {
            return total_evict_tok >= self.cfg.min_cold_evict_tokens;
        }
        if total_evict_tok < self.min_warm_evict_tokens() {
            return false;
        }
        let rc = self.active_rate_card(provider);
        let h = self.horizon(turn_num, evictions) as f64;
        let expected_saved = (total_evict_tok as f64 * h * rc.cache_read_per_1m) / 1_000_000.0;
        let bust_penalty = (surv_suffix_tok as f64
            * (rc.fresh_per_1m - rc.cache_read_per_1m).max(0.0))
            / 1_000_000.0;
        expected_saved > bust_penalty * self.cfg.min_roi_ratio
    }

    #[allow(clippy::type_complexity)]
    fn select_optimal_cut(
        &self,
        msg_toks: &[usize],
        cand_resps: &[(usize, String, String, usize)],
        cand_args: &[(usize, String, Value, usize)],
        provider: ProviderKind,
        st: &SessionState,
        cache_is_cold: bool,
    ) -> Option<(
        Vec<(usize, String, String, usize)>,
        Vec<(usize, String, Value, usize)>,
        usize,
        usize,
    )> {
        let mut starts: Vec<usize> = cand_resps
            .iter()
            .map(|c| c.0)
            .chain(cand_args.iter().map(|c| c.0))
            .collect();
        starts.sort_unstable();
        starts.dedup();
        if starts.is_empty() {
            return None;
        }

        let mut suf = vec![0usize; msg_toks.len() + 1];
        for i in (0..msg_toks.len()).rev() {
            suf[i] = suf[i + 1] + msg_toks[i];
        }

        let rc = self.active_rate_card(provider);
        let h = self.horizon(st.turn_count, st.evictions) as f64;
        let mut best_net = -1.0_f64;
        let mut best_choice: Option<(usize, usize, usize)> = None;

        for s_mi in starts {
            let evict: usize = cand_resps
                .iter()
                .filter(|c| c.0 >= s_mi)
                .map(|c| c.3)
                .sum::<usize>()
                + cand_args
                    .iter()
                    .filter(|c| c.0 >= s_mi)
                    .map(|c| c.3)
                    .sum::<usize>();
            let surv_suffix = suf[s_mi].saturating_sub(evict);
            if !self.should_fire_gate(
                provider,
                st.turn_count,
                evict,
                surv_suffix,
                st.evictions,
                cache_is_cold,
            ) {
                continue;
            }
            let net = if cache_is_cold {
                (evict as f64 * (rc.fresh_per_1m + h * rc.cache_read_per_1m)) / 1_000_000.0
            } else {
                let saved = evict as f64 * h * rc.cache_read_per_1m;
                let bust = surv_suffix as f64
                    * (rc.fresh_per_1m - rc.cache_read_per_1m).max(0.0)
                    * self.cfg.min_roi_ratio;
                (saved - bust) / 1_000_000.0
            };
            if net > best_net {
                best_net = net;
                best_choice = Some((s_mi, evict, surv_suffix));
            }
        }
        let (best_mi, evict, surv_suffix) = best_choice?;
        let sub_r: Vec<_> = cand_resps
            .iter()
            .filter(|c| c.0 >= best_mi)
            .cloned()
            .collect();
        let sub_a: Vec<_> = cand_args
            .iter()
            .filter(|c| c.0 >= best_mi)
            .cloned()
            .collect();
        Some((sub_r, sub_a, evict, surv_suffix))
    }

    pub fn transform_anthropic(
        &self,
        body: &mut Value,
        headers: &[(String, String)],
    ) -> TransformOutcome {
        let key = self.session_key(ProviderKind::Anthropic, headers, body);
        let sys_tok = body.get("system").map(est_tokens).unwrap_or(0)
            + body.get("tools").map(est_tokens).unwrap_or(0);
        let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
            return TransformOutcome {
                changed: false,
                event: MaskEvent::Pass,
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        };
        if messages.is_empty() {
            return TransformOutcome {
                changed: false,
                event: MaskEvent::Pass,
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let mut g = self.lock_inner();
        let now = now_secs();
        self.prune_expired_sessions(&mut g.sessions, now);
        let loaded = if !g.sessions.contains_key(&key) {
            self.load_session_from_disk(&key)
        } else {
            None
        };
        let st = g.sessions.entry(key.clone()).or_insert_with(|| {
            loaded.unwrap_or_else(|| SessionState {
                last_seen: now,
                ..Default::default()
            })
        });
        let idle_secs = if st.turn_count > 0 {
            (now - st.last_seen).max(0.0)
        } else {
            0.0
        };
        st.last_seen = now;
        st.turn_count += 1;
        let cache_is_cold =
            self.cfg.cache_ttl_secs > 0 && idle_secs >= self.cfg.cache_ttl_secs as f64;

        // 1. Reapply previously committed sticky stubs so prefix stays byte-identical.
        // Only mutates `input` / `content` keys, preserving sibling `cache_control` verbatim.
        let mut changed = false;
        let mut tool_meta: HashMap<String, ToolMeta> = HashMap::new();
        for msg in messages.iter_mut() {
            if let Some(blks) = msg.get_mut("content").and_then(Value::as_array_mut) {
                for blk in blks.iter_mut() {
                    let Some(obj) = blk.as_object_mut() else {
                        continue;
                    };
                    let btype = obj.get("type").and_then(Value::as_str).unwrap_or("");
                    if btype == "tool_use" {
                        let tid = obj
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !tid.is_empty() {
                            let tname = obj.get("name").and_then(Value::as_str).unwrap_or("");
                            if let Some(targs) = obj.get("input").and_then(Value::as_object) {
                                tool_meta.insert(tid.clone(), ToolMeta::from_args(tname, targs));
                            }
                            if let Some(stub) = st.arg_stubs.get(&tid) {
                                obj.insert("input".to_string(), stub.clone());
                                changed = true;
                            }
                        }
                    } else if btype == "tool_result" {
                        let tid = obj
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !tid.is_empty()
                            && let Some(stub) = st.resp_stubs.get(&tid)
                        {
                            obj.insert("content".to_string(), Value::String(stub.clone()));
                            changed = true;
                        }
                    }
                }
            }
        }

        // 2. Only evaluate new flush at clean user task boundary.
        let Some(last) = messages.last() else {
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::Pass
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        };
        if !anthropic_is_task_boundary(last) {
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::Pass
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let msg_toks: Vec<usize> = messages.iter().map(est_tokens).collect();
        let est_active = sys_tok + msg_toks.iter().sum::<usize>();
        let active_tok = est_active.max(st.last_prompt_tok);
        if !cache_is_cold && (active_tok < self.cfg.cliff_tokens || self.in_cooldown(st)) {
            st.gate_skips += 1;
            g.total_gate_skips += 1;
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::SkipGate
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let cutoff_msg = messages
            .len()
            .saturating_sub(self.cfg.keep_recent_turns * 2);
        if cutoff_msg == 0 {
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::Pass
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let mut failed_ids = HashSet::new();
        let mut seen_result_ids = HashSet::new();
        for msg in messages.iter() {
            if let Some(blks) = msg.get("content").and_then(Value::as_array) {
                for blk in blks {
                    if blk.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let tid = blk
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !tid.is_empty() {
                            seen_result_ids.insert(tid.clone());
                            let is_err = blk
                                .get("is_error")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if is_err || is_edit_failure(blk.get("content").unwrap_or(&Value::Null))
                            {
                                failed_ids.insert(tid);
                            }
                        }
                    }
                }
            }
        }

        let mut cand_resps = Vec::new();
        let mut cand_args = Vec::new();
        for (mi, msg) in messages.iter().take(cutoff_msg).enumerate() {
            let Some(blks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for blk in blks {
                let btype = blk.get("type").and_then(Value::as_str).unwrap_or("");
                if btype == "tool_use" {
                    let tid = blk.get("id").and_then(Value::as_str).unwrap_or("");
                    let tname = blk.get("name").and_then(Value::as_str).unwrap_or("");
                    if !tid.is_empty()
                        && !st.arg_stubs.contains_key(tid)
                        && seen_result_ids.contains(tid)
                        && !failed_ids.contains(tid)
                        && is_edit_name(tname)
                        && let Some(targs) = blk.get("input").and_then(Value::as_object)
                    {
                        let stub = stub_edit_args(canon_tool(tname), targs);
                        let saved = est_obj_tokens(targs).saturating_sub(est_tokens(&stub));
                        if saved >= self.cfg.min_edit_arg_tokens {
                            cand_args.push((mi, tid.to_string(), stub, saved));
                        }
                    }
                } else if btype == "tool_result" {
                    let tid = blk.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                    if !tid.is_empty() && !st.resp_stubs.contains_key(tid) {
                        let raw_c = blk.get("content").unwrap_or(&Value::Null);
                        let raw_str = flatten_anthropic_content(raw_c);
                        let stub_str = match tool_meta.get(tid) {
                            Some(m) => m.stub_response(&raw_str),
                            None => format!(
                                "[masked tool result ({}B)]",
                                raw_str.len().saturating_add(13)
                            ),
                        };
                        let saved = est_tokens(raw_c).saturating_sub(est_str_tokens(&stub_str));
                        if saved >= self.cfg.min_item_tokens {
                            cand_resps.push((mi, tid.to_string(), stub_str, saved));
                        }
                    }
                }
            }
        }

        let Some((sel_resps, sel_args, total_evict, surv_suffix)) = self.select_optimal_cut(
            &msg_toks,
            &cand_resps,
            &cand_args,
            ProviderKind::Anthropic,
            st,
            cache_is_cold,
        ) else {
            st.gate_skips += 1;
            g.total_gate_skips += 1;
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::SkipGate
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        };

        for (_, tid, stub_str, _) in sel_resps {
            st.resp_stubs.insert(tid, stub_str);
        }
        for (_, tid, stub_val, _) in sel_args {
            st.arg_stubs.insert(tid, stub_val);
        }

        for msg in messages.iter_mut() {
            if let Some(blks) = msg.get_mut("content").and_then(Value::as_array_mut) {
                for blk in blks.iter_mut() {
                    let Some(obj) = blk.as_object_mut() else {
                        continue;
                    };
                    let btype = obj.get("type").and_then(Value::as_str).unwrap_or("");
                    if btype == "tool_use" {
                        if let Some(tid) = obj.get("id").and_then(Value::as_str)
                            && let Some(stub) = st.arg_stubs.get(tid)
                        {
                            obj.insert("input".to_string(), stub.clone());
                        }
                    } else if btype == "tool_result"
                        && let Some(tid) = obj.get("tool_use_id").and_then(Value::as_str)
                        && let Some(stub) = st.resp_stubs.get(tid)
                    {
                        obj.insert("content".to_string(), Value::String(stub.clone()));
                    }
                }
            }
        }

        st.evictions += 1;
        st.tokens_evicted += total_evict;
        let bust_applied = if cache_is_cold {
            st.free_flushes += 1;
            0
        } else {
            st.last_flush_turn = st.turn_count;
            surv_suffix
        };
        let st_snap = st.clone();
        g.total_evictions += 1;
        if cache_is_cold {
            g.total_free_flushes += 1;
        }
        g.total_tokens_evicted += total_evict;
        g.total_suffix_busted += bust_applied;
        drop(g);
        self.save_session(&key, &st_snap);

        TransformOutcome {
            changed: true,
            event: if cache_is_cold {
                MaskEvent::FreeFlush
            } else {
                MaskEvent::Flush
            },
            session_key: key,
            evicted_tokens: total_evict,
            suffix_busted: bust_applied,
        }
    }

    pub fn transform_openai(
        &self,
        body: &mut Value,
        headers: &[(String, String)],
    ) -> TransformOutcome {
        let key = self.session_key(ProviderKind::OpenAi, headers, body);
        let tools_tok = body.get("tools").map(est_tokens).unwrap_or(0);
        let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
            return TransformOutcome {
                changed: false,
                event: MaskEvent::Pass,
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        };
        if messages.is_empty() {
            return TransformOutcome {
                changed: false,
                event: MaskEvent::Pass,
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let mut g = self.lock_inner();
        let now = now_secs();
        self.prune_expired_sessions(&mut g.sessions, now);
        let loaded = if !g.sessions.contains_key(&key) {
            self.load_session_from_disk(&key)
        } else {
            None
        };
        let st = g.sessions.entry(key.clone()).or_insert_with(|| {
            loaded.unwrap_or_else(|| SessionState {
                last_seen: now,
                ..Default::default()
            })
        });
        let idle_secs = if st.turn_count > 0 {
            (now - st.last_seen).max(0.0)
        } else {
            0.0
        };
        st.last_seen = now;
        st.turn_count += 1;
        let cache_is_cold =
            self.cfg.cache_ttl_secs > 0 && idle_secs >= self.cfg.cache_ttl_secs as f64;

        let mut changed = false;
        let mut tool_meta: HashMap<String, ToolMeta> = HashMap::new();
        for msg in messages.iter_mut() {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "assistant" {
                if let Some(tcs) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    for tc in tcs.iter_mut() {
                        let Some(tc_obj) = tc.as_object_mut() else {
                            continue;
                        };
                        let tid = tc_obj
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !tid.is_empty()
                            && let Some(fn_obj) =
                                tc_obj.get_mut("function").and_then(Value::as_object_mut)
                        {
                            let tname = fn_obj.get("name").and_then(Value::as_str).unwrap_or("");
                            let targs =
                                safe_json_obj(fn_obj.get("arguments").unwrap_or(&Value::Null));
                            tool_meta.insert(tid.clone(), ToolMeta::from_args(tname, &targs));
                            if let Some(stub) = st.arg_stubs.get(&tid) {
                                fn_obj.insert(
                                    "arguments".to_string(),
                                    Value::String(serde_json::to_string(stub).unwrap_or_default()),
                                );
                                changed = true;
                            }
                        }
                    }
                }
            } else if role == "tool"
                && let Some(obj) = msg.as_object_mut()
            {
                let tid = obj
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !tid.is_empty()
                    && let Some(stub) = st.resp_stubs.get(&tid)
                {
                    obj.insert("content".to_string(), Value::String(stub.clone()));
                    changed = true;
                }
            }
        }

        let is_user_boundary = messages
            .last()
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("user");
        if !is_user_boundary {
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::Pass
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let msg_toks: Vec<usize> = messages.iter().map(est_tokens).collect();
        let est_active = tools_tok + msg_toks.iter().sum::<usize>();
        let active_tok = est_active.max(st.last_prompt_tok);
        if !cache_is_cold && (active_tok < self.cfg.cliff_tokens || self.in_cooldown(st)) {
            st.gate_skips += 1;
            g.total_gate_skips += 1;
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::SkipGate
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let cutoff_msg = messages
            .len()
            .saturating_sub(self.cfg.keep_recent_turns * 2);
        if cutoff_msg == 0 {
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::Pass
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        }

        let mut failed_ids = HashSet::new();
        let mut seen_result_ids = HashSet::new();
        for msg in messages.iter() {
            if msg.get("role").and_then(Value::as_str) == Some("tool") {
                let tid = msg
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !tid.is_empty() {
                    seen_result_ids.insert(tid.clone());
                    if is_edit_failure(msg.get("content").unwrap_or(&Value::Null)) {
                        failed_ids.insert(tid);
                    }
                }
            }
        }

        let mut cand_resps = Vec::new();
        let mut cand_args = Vec::new();
        for (mi, msg) in messages.iter().take(cutoff_msg).enumerate() {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "assistant" {
                let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) else {
                    continue;
                };
                for tc in tcs {
                    let tid = tc.get("id").and_then(Value::as_str).unwrap_or("");
                    let Some(fn_obj) = tc.get("function") else {
                        continue;
                    };
                    let tname = fn_obj.get("name").and_then(Value::as_str).unwrap_or("");
                    let targs = safe_json_obj(fn_obj.get("arguments").unwrap_or(&Value::Null));
                    if !tid.is_empty()
                        && !st.arg_stubs.contains_key(tid)
                        && seen_result_ids.contains(tid)
                        && !failed_ids.contains(tid)
                        && is_edit_name(tname)
                        && !targs.is_empty()
                    {
                        let stub = stub_edit_args(canon_tool(tname), &targs);
                        let saved = est_obj_tokens(&targs).saturating_sub(est_tokens(&stub));
                        if saved >= self.cfg.min_edit_arg_tokens {
                            cand_args.push((mi, tid.to_string(), stub, saved));
                        }
                    }
                }
            } else if role == "tool" {
                let tid = msg
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !tid.is_empty() && !st.resp_stubs.contains_key(tid) {
                    let raw_c = msg.get("content").unwrap_or(&Value::Null);
                    let raw_str = raw_c.as_str().map(str::to_string).unwrap_or_else(|| {
                        if raw_c.is_null() {
                            String::new()
                        } else {
                            serde_json::to_string(raw_c).unwrap_or_default()
                        }
                    });
                    let stub_str = match tool_meta.get(tid) {
                        Some(m) => m.stub_response(&raw_str),
                        None => format!(
                            "[masked tool result ({}B)]",
                            raw_str.len().saturating_add(13)
                        ),
                    };
                    let saved = est_tokens(raw_c).saturating_sub(est_str_tokens(&stub_str));
                    if saved >= self.cfg.min_item_tokens {
                        cand_resps.push((mi, tid.to_string(), stub_str, saved));
                    }
                }
            }
        }

        let Some((sel_resps, sel_args, total_evict, surv_suffix)) = self.select_optimal_cut(
            &msg_toks,
            &cand_resps,
            &cand_args,
            ProviderKind::OpenAi,
            st,
            cache_is_cold,
        ) else {
            st.gate_skips += 1;
            g.total_gate_skips += 1;
            return TransformOutcome {
                changed,
                event: if changed {
                    MaskEvent::StickyReapply
                } else {
                    MaskEvent::SkipGate
                },
                session_key: key,
                evicted_tokens: 0,
                suffix_busted: 0,
            };
        };

        for (_, tid, stub_str, _) in sel_resps {
            st.resp_stubs.insert(tid, stub_str);
        }
        for (_, tid, stub_val, _) in sel_args {
            st.arg_stubs.insert(tid, stub_val);
        }

        for msg in messages.iter_mut() {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "assistant" {
                if let Some(tcs) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    for tc in tcs.iter_mut() {
                        let Some(tc_obj) = tc.as_object_mut() else {
                            continue;
                        };
                        let tid = tc_obj
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Some(stub) = st.arg_stubs.get(&tid)
                            && let Some(fn_obj) =
                                tc_obj.get_mut("function").and_then(Value::as_object_mut)
                        {
                            fn_obj.insert(
                                "arguments".to_string(),
                                Value::String(serde_json::to_string(stub).unwrap_or_default()),
                            );
                        }
                    }
                }
            } else if role == "tool"
                && let Some(obj) = msg.as_object_mut()
            {
                let tid = obj
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(stub) = st.resp_stubs.get(&tid) {
                    obj.insert("content".to_string(), Value::String(stub.clone()));
                }
            }
        }

        st.evictions += 1;
        st.tokens_evicted += total_evict;
        let bust_applied = if cache_is_cold {
            st.free_flushes += 1;
            0
        } else {
            st.last_flush_turn = st.turn_count;
            surv_suffix
        };
        let st_snap = st.clone();
        g.total_evictions += 1;
        if cache_is_cold {
            g.total_free_flushes += 1;
        }
        g.total_tokens_evicted += total_evict;
        g.total_suffix_busted += bust_applied;
        drop(g);
        self.save_session(&key, &st_snap);

        TransformOutcome {
            changed: true,
            event: if cache_is_cold {
                MaskEvent::FreeFlush
            } else {
                MaskEvent::Flush
            },
            session_key: key,
            evicted_tokens: total_evict,
            suffix_busted: bust_applied,
        }
    }
}

/// Zero-allocation byte-length estimator for JSON values.
pub fn est_json_bytes(val: &Value) -> usize {
    match val {
        Value::Null => 4,
        Value::Bool(b) => {
            if *b {
                4
            } else {
                5
            }
        }
        Value::Number(_) => 8,
        Value::String(s) => s.len() + 2,
        Value::Array(arr) => {
            let mut n = 2usize;
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    n += 1;
                }
                n += est_json_bytes(item);
            }
            n
        }
        Value::Object(map) => {
            let mut n = 2usize;
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    n += 1;
                }
                n += k.len() + 3 + est_json_bytes(v);
            }
            n
        }
    }
}

/// Estimates token count (`~bytes / 4`) without serializing the JSON value.
pub fn est_obj_tokens(map: &Map<String, Value>) -> usize {
    let mut n = 2usize;
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            n += 1;
        }
        n += k.len() + 3 + est_json_bytes(v);
    }
    (n / 4).max(1)
}

/// Estimates token count (`~bytes / 4`) for any JSON value without allocating.
pub fn est_tokens(val: &Value) -> usize {
    match val {
        Value::Null => 0,
        Value::String(s) => est_str_tokens(s),
        other => (est_json_bytes(other) / 4).max(1),
    }
}

/// Estimates token count (`~bytes / 4`) for a plain string slice.
pub fn est_str_tokens(s: &str) -> usize {
    (s.len() / 4).max(1)
}

fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    let h = haystack.as_bytes();
    if needle_lower.is_empty() || h.len() < needle_lower.len() {
        return false;
    }
    let first = needle_lower[0];
    let limit = h.len() - needle_lower.len();
    for i in 0..=limit {
        if h[i].to_ascii_lowercase() == first
            && h[i..i + needle_lower.len()]
                .iter()
                .zip(needle_lower.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return true;
        }
    }
    false
}

/// Returns true if a tool result looks like a failed edit or error output.
///
/// Failed edits are kept verbatim so the model never forgets what went wrong.
pub fn is_edit_failure(resp: &Value) -> bool {
    const NEEDLES: &[&[u8]] = &[
        b"not found",
        b"error:",
        b"failed",
        b"could not apply",
        b"exit=1",
        b"exit=101",
    ];
    match resp {
        Value::String(s) => {
            NEEDLES.iter().any(|n| contains_ascii_ci(s, n)) || contains_ascii_ci(s, b"\"error")
        }
        Value::Array(arr) => arr.iter().any(is_edit_failure),
        Value::Object(map) => map.iter().any(|(k, v)| {
            contains_ascii_ci(k, b"error")
                || NEEDLES.iter().any(|n| contains_ascii_ci(k, n))
                || is_edit_failure(v)
        }),
        _ => false,
    }
}

struct ToolMeta {
    canon_name: String,
    path: Option<String>,
    start_line: Option<u64>,
    end_line: Option<u64>,
    cmd: Option<String>,
}

impl ToolMeta {
    fn from_args(tname: &str, args: &Map<String, Value>) -> Self {
        let path = first_str(args, &["Path", "file_path", "path"]).map(str::to_string);
        let start_line = args
            .get("StartLine")
            .or_else(|| args.get("offset"))
            .and_then(Value::as_u64);
        let end_line = args.get("EndLine").and_then(Value::as_u64);
        let cmd = first_str(args, &["CommandLine", "command"]).map(str::to_string);
        Self {
            canon_name: canon_tool(tname).to_string(),
            path,
            start_line,
            end_line,
            cmd,
        }
    }

    fn stub_response(&self, raw_text: &str) -> String {
        let mut args = Map::new();
        if let Some(ref p) = self.path {
            args.insert("Path".to_string(), Value::String(p.clone()));
        }
        if let Some(sl) = self.start_line {
            args.insert("StartLine".to_string(), Value::from(sl));
        }
        if let Some(el) = self.end_line {
            args.insert("EndLine".to_string(), Value::from(el));
        }
        if let Some(ref c) = self.cmd {
            args.insert("CommandLine".to_string(), Value::String(c.clone()));
        }
        stub_tool_response(&self.canon_name, &args, raw_text)
    }
}

fn is_edit_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "edit" | "edit_file" | "write" | "write_file" | "replace" | "str_replace_editor"
    )
}

fn canon_tool(name: &str) -> &str {
    match name.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "view_file" => "read_file",
        "bash" | "shell" | "run_command" | "exec" => "run_command",
        "edit" | "edit_file" => "edit_file",
        "write" | "write_file" => "write_file",
        _ => name,
    }
}

fn anthropic_is_task_boundary(msg: &Value) -> bool {
    if msg.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    match msg.get("content") {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(blks)) => {
            let has_text = blks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("text"));
            let has_tool_res = blks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"));
            has_text && !has_tool_res
        }
        _ => false,
    }
}

fn flatten_anthropic_content(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(blks) => blks
            .iter()
            .filter_map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    b.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn safe_json_obj(raw: &Value) -> Map<String, Value> {
    match raw {
        Value::Object(m) => m.clone(),
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    }
}

fn first_str<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = map.get(*k).and_then(Value::as_str)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn compact_diff_summary(target: &str, repl: &str, max_chars: usize) -> String {
    let t_lines: Vec<&str> = target
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let r_lines: Vec<&str> = repl
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let t_set: HashSet<&str> = t_lines.iter().copied().collect();
    let r_set: HashSet<&str> = r_lines.iter().copied().collect();
    let removed: Vec<String> = t_lines
        .iter()
        .filter(|l| !r_set.contains(*l))
        .take(2)
        .map(|l| truncate_chars(l, 60))
        .collect();
    let added: Vec<String> = r_lines
        .iter()
        .filter(|l| !t_set.contains(*l))
        .take(3)
        .map(|l| truncate_chars(l, 60))
        .collect();
    let mut parts = Vec::new();
    if !removed.is_empty() {
        parts.push(format!("-{}", removed.join(" | ")));
    }
    if !added.is_empty() {
        parts.push(format!("+{}", added.join(" | ")));
    }
    let summary = if parts.is_empty() {
        format!("-{}L/+{}L", t_lines.len(), r_lines.len())
    } else {
        parts.join(" ; ")
    };
    truncate_chars(&summary, max_chars)
}

fn extract_syms(text: &str, limit: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let mut s = line.trim();
        if let Some((num, rest)) = s.split_once(':')
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
        {
            s = rest.trim();
        }
        // Strip common leading modifiers.
        for prefix in [
            "pub(crate) ",
            "pub(super) ",
            "pub ",
            "async ",
            "unsafe ",
            "export ",
            "default ",
        ] {
            if let Some(rest) = s.strip_prefix(prefix) {
                s = rest.trim_start();
            }
        }
        for kw in [
            "fn ",
            "struct ",
            "enum ",
            "trait ",
            "impl ",
            "class ",
            "def ",
            "func ",
            "function ",
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                let ident: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !ident.is_empty()
                    && !matches!(ident.as_str(), "new" | "default" | "fmt")
                    && seen.insert(ident.clone())
                {
                    out.push(ident);
                    if out.len() >= limit {
                        return out;
                    }
                }
                break;
            }
        }
    }
    out
}

/// Builds a short semantic stub for a successfully applied edit or write call.
/// Keeps the file path, line count, key symbols, or a tiny diff summary.
pub fn stub_edit_args(name: &str, args: &Map<String, Value>) -> Value {
    let path = first_str(args, &["Path", "TargetFile", "path", "file_path"]).unwrap_or("?");
    if name == "write_file" {
        let content = first_str(args, &["Content", "content"]).unwrap_or("");
        let n_lines = content.matches('\n').count() + usize::from(!content.is_empty());
        let syms = extract_syms(content, 6);
        let sym_note = if syms.is_empty() {
            String::new()
        } else {
            format!(" | syms: {}", syms.join(", "))
        };
        return json!({
            "Path": path,
            "_pruned": format!("write applied ({n_lines}L, {}B{sym_note})", content.len())
        });
    }
    let target = first_str(
        args,
        &["Target", "TargetContent", "oldString", "old_string"],
    )
    .unwrap_or("");
    let repl = first_str(
        args,
        &[
            "Replacement",
            "ReplacementContent",
            "newString",
            "new_string",
        ],
    )
    .unwrap_or("");
    if target.is_empty()
        && let Some(edits) = args.get("Edits").and_then(Value::as_array)
    {
        let snippets: Vec<String> = edits
            .iter()
            .take(2)
            .map(|e| {
                let t = e.get("Target").and_then(Value::as_str).unwrap_or("");
                let r = e.get("Replacement").and_then(Value::as_str).unwrap_or("");
                compact_diff_summary(t, r, 80)
            })
            .collect();
        return json!({
            "Path": path,
            "_pruned": format!("edit applied ({} edits): {}", edits.len(), snippets.join(" || "))
        });
    }
    let ds = compact_diff_summary(target, repl, 220);
    json!({
        "Path": path,
        "_pruned": format!("edit applied: {ds}")
    })
}

/// Builds a short semantic stub for an old tool result (file read, shell output, etc.).
/// Keeps path, line range, symbols, exit line, and key test/error summary lines.
pub fn stub_tool_response(name: &str, args: &Map<String, Value>, raw_text: &str) -> String {
    let raw_b = serde_json::to_vec(&json!({ "output": raw_text }))
        .map(|b| b.len())
        .unwrap_or(raw_text.len());
    if name == "read_file" {
        let path = first_str(args, &["Path", "path", "file_path"]).unwrap_or("?");
        let sl = args.get("StartLine").and_then(Value::as_u64);
        let el = args.get("EndLine").and_then(Value::as_u64);
        let rng = match (sl, el) {
            (Some(a), Some(b)) => format!(" L{a}-{b}"),
            (Some(a), None) => format!(" L{a}-"),
            (None, Some(b)) => format!(" L-{b}"),
            (None, None) => String::new(),
        };
        let first_hint = raw_text
            .lines()
            .next()
            .filter(|l| l.starts_with("Showing lines "))
            .map(|l| format!(" [{l}]"))
            .unwrap_or_default();
        let syms = extract_syms(raw_text, 6);
        let sym_note = if syms.is_empty() {
            String::new()
        } else {
            format!(" | syms: {}", syms.join(", "))
        };
        return format!("[masked read: {path}{rng}{first_hint}{sym_note} ({raw_b}B)]");
    }
    if name == "run_command" {
        let cmd = first_str(args, &["CommandLine", "command"]).unwrap_or("");
        let cmd_short = truncate_chars(cmd, 90);
        let exit_hint = raw_text
            .lines()
            .next()
            .filter(|l| l.starts_with("exit=") || l.starts_with("Command exited"))
            .map(|l| format!(" [{}]", truncate_chars(l, 32)))
            .unwrap_or_default();
        let key_lines: Vec<String> = raw_text
            .lines()
            .filter(|ln| {
                ln.contains("test result:")
                    || ln.contains("passed;")
                    || ln.contains("FAILED")
                    || ln.contains("error[E")
                    || ln.contains("files changed")
                    || ln.contains("file changed")
            })
            .take(2)
            .map(|ln| truncate_chars(ln.trim(), 120))
            .collect();
        let extra = if key_lines.is_empty() {
            String::new()
        } else {
            format!(" | {}", key_lines.join(" ; "))
        };
        return format!("[masked cmd: `{cmd_short}`{exit_hint}{extra} ({raw_b}B)]");
    }
    format!("[masked {name} result ({raw_b}B)]")
}

/// Extract normalized `(prompt_tok, cached_tok)` from JSON or SSE usage events.
pub fn extract_usage(provider: ProviderKind, body_bytes: &[u8]) -> (usize, usize) {
    let text = String::from_utf8_lossy(body_bytes);
    let trimmed = text.trim();
    let mut candidates: Vec<Value> = Vec::new();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            candidates.push(v);
        }
    } else {
        for ln in text.lines() {
            if let Some(payload) = ln.strip_prefix("data:") {
                let p = payload.trim();
                if p.starts_with('{')
                    && p.contains("usage")
                    && let Ok(v) = serde_json::from_str::<Value>(p)
                {
                    candidates.push(v);
                }
            }
        }
    }

    let mut prompt_tok = 0usize;
    let mut cached_tok = 0usize;
    for obj in candidates {
        match provider {
            ProviderKind::OpenAi => {
                if let Some(u) = obj.get("usage").and_then(Value::as_object) {
                    let pt = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let ct = u
                        .get("prompt_tokens_details")
                        .and_then(|d| d.get("cached_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    if pt > 0 || ct > 0 {
                        prompt_tok = pt;
                        cached_tok = ct;
                    }
                }
            }
            ProviderKind::Anthropic => {
                // Anthropic SSE splits usage across `message_start` and `message_delta`; merge.
                let u = obj
                    .get("usage")
                    .or_else(|| obj.get("message").and_then(|m| m.get("usage")))
                    .and_then(Value::as_object);
                if let Some(u) = u {
                    let has_in = u.contains_key("input_tokens")
                        || u.contains_key("cache_creation_input_tokens")
                        || u.contains_key("cache_read_input_tokens");
                    if has_in {
                        let inp =
                            u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let cw = u
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as usize;
                        let cr = u
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as usize;
                        if inp + cw + cr > 0 {
                            prompt_tok = inp + cw + cr;
                            cached_tok = cr;
                        }
                    }
                }
            }
        }
    }
    (prompt_tok, cached_tok)
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    let digest = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(unix)]
fn set_mode_600(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_mode_600(_path: &Path) {}
