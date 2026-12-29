//! Safe config patchers, timestamped backups, and rollback manifest for
//! API-key / BYOK coding agents.
//!
//! Rules followed by every patcher:
//! - Never read or overwrite consumer OAuth files (`~/.claude/.credentials.json`,
//!   `~/.codex/auth.json`, or OS Keychains).
//! - Store environment-variable references only (`$VAR`, `${VAR}`, `env_key`),
//!   never raw API keys.
//! - Back up existing files as `.bak.<UTC>` before replacing them atomically.
//! - Refuse to rewrite JSONC/JSON5 files with comments so user notes stay intact.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use toml_edit::{DocumentMut, Item, Table, value};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const DEFAULT_BASE_HOST_URL: &str = "http://127.0.0.1:8787";
pub const RESERVED_CODEX_PROVIDERS: &[&str] = &["openai", "ollama", "lmstudio"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Claude,
    Codex,
    Pi,
    OpenCode,
    Hermes,
    OpenClaw,
}

impl Harness {
    pub const ALL: [Harness; 6] = [
        Harness::Claude,
        Harness::Codex,
        Harness::Pi,
        Harness::OpenCode,
        Harness::Hermes,
        Harness::OpenClaw,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Pi => "pi",
            Harness::OpenCode => "opencode",
            Harness::Hermes => "hermes",
            Harness::OpenClaw => "openclaw",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Harness::Claude),
            "codex" | "codex-cli" => Some(Harness::Codex),
            "pi" | "pi.dev" => Some(Harness::Pi),
            "opencode" => Some(Harness::OpenCode),
            "hermes" | "hermes-agent" => Some(Harness::Hermes),
            "openclaw" => Some(Harness::OpenClaw),
            _ => None,
        }
    }

    pub fn config_path(self, home: &Path) -> PathBuf {
        match self {
            Harness::Claude => home.join(".claude").join("settings.json"),
            Harness::Codex => home.join(".codex").join("config.toml"),
            Harness::Pi => home.join(".pi").join("agent").join("models.json"),
            Harness::OpenCode => home.join(".config").join("opencode").join("opencode.json"),
            Harness::Hermes => home.join(".hermes").join("config.yaml"),
            Harness::OpenClaw => home.join(".openclaw").join("openclaw.json"),
        }
    }

    pub fn binary_names(self) -> &'static [&'static str] {
        match self {
            Harness::Claude => &["claude"],
            Harness::Codex => &["codex"],
            Harness::Pi => &["pi"],
            Harness::OpenCode => &["opencode"],
            Harness::Hermes => &["hermes"],
            Harness::OpenClaw => &["openclaw"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upstream {
    Anthropic,
    OpenAi,
    Groq,
    OpenRouter,
}

impl Upstream {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "anthropic" => Some(Upstream::Anthropic),
            "openai" => Some(Upstream::OpenAi),
            "groq" => Some(Upstream::Groq),
            "openrouter" => Some(Upstream::OpenRouter),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Upstream::Anthropic => "anthropic",
            Upstream::OpenAi => "openai",
            Upstream::Groq => "groq",
            Upstream::OpenRouter => "openrouter",
        }
    }

    pub fn default_env_key(self) -> &'static str {
        match self {
            Upstream::Anthropic => "ANTHROPIC_API_KEY",
            Upstream::OpenAi => "OPENAI_API_KEY",
            Upstream::Groq => "GROQ_API_KEY",
            Upstream::OpenRouter => "OPENROUTER_API_KEY",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Upstream::Anthropic => "claude-sonnet-4-6",
            Upstream::OpenAi => "gpt-5",
            Upstream::Groq => "openai/gpt-oss-20b",
            Upstream::OpenRouter => "anthropic/claude-sonnet-4-6",
        }
    }

    /// OpenAI-compatible base URL exposed by the local `memflush` proxy.
    pub fn local_openai_base_url(self, host_url: &str) -> String {
        let base = host_url.trim_end_matches('/');
        match self {
            Upstream::OpenAi => format!("{base}/v1"),
            Upstream::Groq => format!("{base}/p/groq/openai/v1"),
            Upstream::OpenRouter => format!("{base}/p/openrouter/api/v1"),
            Upstream::Anthropic => format!("{base}/v1"),
        }
    }

    /// Anthropic root base URL (Claude Code appends `/v1/messages` automatically).
    pub fn local_anthropic_base_url(self, host_url: &str) -> String {
        host_url.trim_end_matches('/').to_string()
    }
}

#[derive(Debug, Clone)]
pub struct PatchOptions {
    pub host_url: String,
    pub upstream: Upstream,
    pub env_key: String,
    pub model: String,
    pub provider_id: String,
    pub context_window: u64,
    pub max_tokens: u64,
}

impl Default for PatchOptions {
    fn default() -> Self {
        Self {
            host_url: DEFAULT_BASE_HOST_URL.to_string(),
            upstream: Upstream::OpenAi,
            env_key: "OPENAI_API_KEY".to_string(),
            model: "gpt-5".to_string(),
            provider_id: "memflush".to_string(),
            context_window: 128_000,
            max_tokens: 8_192,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BackupManifest {
    pub entries: BTreeMap<String, BackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupEntry {
    pub config_path: String,
    pub backup_path: Option<String>,
    pub existed_before: bool,
    pub timestamp_utc: String,
    pub provider_id: String,
}

pub fn manifest_path(home: &Path) -> PathBuf {
    home.join(".config").join("memflush").join("backups.json")
}

pub fn load_manifest(home: &Path) -> BackupManifest {
    let p = manifest_path(home);
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_manifest(home: &Path, m: &BackupManifest) -> Result<(), String> {
    let p = manifest_path(home);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let content =
        serde_json::to_string_pretty(m).map_err(|e| format!("serialize manifest: {e}"))?;
    atomic_write(&p, format!("{content}\n").as_bytes())
}

pub fn utc_timestamp_compact() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    // Howard Hinnant's civil-from-days algorithm (UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}{m:02}{d:02}T{hour:02}{minute:02}{second:02}Z")
}

/// Create a timestamped `.bak.<UTC>` copy before modifying an existing config file.
pub fn backup_file(path: &Path) -> Result<Option<PathBuf>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let ts = utc_timestamp_compact();
    let bak = PathBuf::from(format!("{}.bak.{ts}", path.display()));
    std::fs::copy(path, &bak)
        .map_err(|e| format!("backup {} -> {}: {e}", path.display(), bak.display()))?;
    Ok(Some(bak))
}

/// Writes `data` atomically using a unique temp file and preserves existing permissions.
///
/// Using `<pid>.<seq>` prevents collisions when two threads write at the same time.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("mfl.tmp.{}.{seq}", std::process::id()));
    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    std::fs::write(&tmp, data).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if let Some(perms) = existing_perms {
        let _ = std::fs::set_permissions(&tmp, perms);
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), path.display()))
}

/// Return true if JSON text likely contains JSONC/JSON5 comments that standard JSON parsing would drop.
pub fn has_json_comments(text: &str) -> bool {
    let mut in_str = false;
    let mut escaped = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && (bytes[i + 1] == b'/' || bytes[i + 1] == b'*') {
            return true;
        }
        i += 1;
    }
    false
}

/// Patch Claude Code `~/.claude/settings.json`.
///
/// Sets `env.ANTHROPIC_BASE_URL` to the root host URL (no `/v1` suffix because Claude Code
/// appends `/v1/messages`). Preserves existing `ANTHROPIC_AUTH_TOKEN` or `ANTHROPIC_API_KEY`,
/// never sets both, and preserves all unrelated keys such as `hooks`.
pub fn patch_claude_settings(
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    let mut root: Value = match existing {
        Some(s) if !s.trim().is_empty() => {
            if has_json_comments(s) {
                return Err(
                    "settings.json contains comments; refusing destructive rewrite".to_string(),
                );
            }
            serde_json::from_str(s).map_err(|e| format!("parse Claude settings.json: {e}"))?
        }
        _ => json!({}),
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "Claude settings.json root must be a JSON object".to_string())?;
    let env_obj = obj
        .entry("env".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "Claude settings.json 'env' must be a JSON object".to_string())?;

    let mut notes = Vec::new();
    let has_auth_token = env_obj
        .get("ANTHROPIC_AUTH_TOKEN")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let has_api_key = env_obj
        .get("ANTHROPIC_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if has_auth_token && has_api_key {
        notes.push(
            "Warning: both ANTHROPIC_AUTH_TOKEN and ANTHROPIC_API_KEY exist in env; Claude Code prioritizes ANTHROPIC_AUTH_TOKEN."
                .to_string(),
        );
    } else if has_auth_token {
        notes.push("Preserved existing ANTHROPIC_AUTH_TOKEN (Bearer auth).".to_string());
    } else if has_api_key {
        notes.push("Preserved existing ANTHROPIC_API_KEY (X-Api-Key auth).".to_string());
    } else {
        notes.push(format!(
            "No Anthropic key env entry written to disk. Export {} (or ANTHROPIC_AUTH_TOKEN) in your shell.",
            opts.env_key
        ));
    }

    let base_url = opts.upstream.local_anthropic_base_url(&opts.host_url);
    env_obj.insert("ANTHROPIC_BASE_URL".to_string(), Value::String(base_url));
    let out = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize Claude settings: {e}"))?;
    Ok((format!("{out}\n"), notes))
}

pub fn unpatch_claude_settings(existing: &str) -> Result<String, String> {
    let mut root: Value =
        serde_json::from_str(existing).map_err(|e| format!("parse Claude settings.json: {e}"))?;
    if let Some(obj) = root.as_object_mut()
        && let Some(env_obj) = obj.get_mut("env").and_then(Value::as_object_mut)
    {
        if env_obj
            .get("ANTHROPIC_BASE_URL")
            .and_then(Value::as_str)
            .is_some_and(|u| {
                u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:")
            })
        {
            env_obj.remove("ANTHROPIC_BASE_URL");
        }
        if env_obj.is_empty() {
            obj.remove("env");
        }
    }
    let out = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize Claude settings: {e}"))?;
    Ok(format!("{out}\n"))
}

/// Patch OpenAI Codex CLI `~/.codex/config.toml` (user scope only).
///
/// Uses `wire_api = "responses"` (required on Codex v0.95.0+), rejects reserved
/// provider ids (`openai`, `ollama`, `lmstudio`), and preserves existing comments,
/// unrelated tables, `model_context_window`, and `model_auto_compact_token_limit`.
pub fn patch_codex_config(
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    let pid = opts.provider_id.trim();
    if pid.is_empty() {
        return Err("provider_id cannot be empty".to_string());
    }
    if RESERVED_CODEX_PROVIDERS.contains(&pid.to_ascii_lowercase().as_str()) {
        return Err(format!(
            "refusing reserved Codex provider id '{pid}' (reserved: {})",
            RESERVED_CODEX_PROVIDERS.join(", ")
        ));
    }

    let mut doc: DocumentMut = match existing {
        Some(s) if !s.trim().is_empty() => s
            .parse::<DocumentMut>()
            .map_err(|e| format!("parse Codex config.toml: {e}"))?,
        _ => DocumentMut::new(),
    };

    let mut notes = Vec::new();
    doc["model_provider"] = value(pid);

    if doc.contains_key("model_context_window") {
        notes.push("Preserved existing model_context_window.".to_string());
    }
    if doc.contains_key("model_auto_compact_token_limit") {
        notes.push("Preserved existing model_auto_compact_token_limit.".to_string());
    }

    let base_url = opts.upstream.local_openai_base_url(&opts.host_url);
    let providers = doc
        .entry("model_providers")
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| "Codex config.toml 'model_providers' must be a table".to_string())?;
    providers.set_implicit(true);

    let entry = providers
        .entry(pid)
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| format!("Codex config.toml 'model_providers.{pid}' must be a table"))?;
    entry["name"] = value(pid);
    entry["base_url"] = value(base_url);
    entry["wire_api"] = value("responses");
    entry["env_key"] = value(opts.env_key.as_str());

    notes.push(
        "Note: /v1/responses is transparent passthrough + SSE streaming only in memflush v1."
            .to_string(),
    );
    Ok((doc.to_string(), notes))
}

pub fn unpatch_codex_config(existing: &str, provider_id: &str) -> Result<String, String> {
    let mut doc: DocumentMut = existing
        .parse::<DocumentMut>()
        .map_err(|e| format!("parse Codex config.toml: {e}"))?;
    if doc.get("model_provider").and_then(Item::as_str) == Some(provider_id) {
        doc.remove("model_provider");
    }
    if let Some(providers) = doc.get_mut("model_providers").and_then(Item::as_table_mut) {
        providers.remove(provider_id);
        if providers.is_empty() {
            doc.remove("model_providers");
        }
    }
    Ok(doc.to_string())
}

/// Patch pi.dev `~/.pi/agent/models.json`.
pub fn patch_pi_models(
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    let mut root: Value = match existing {
        Some(s) if !s.trim().is_empty() => {
            if has_json_comments(s) {
                return Err(
                    "pi models.json contains comments; refusing destructive rewrite".to_string(),
                );
            }
            serde_json::from_str(s).map_err(|e| format!("parse pi models.json: {e}"))?
        }
        _ => json!({ "$schema": "https://pi.dev/schemas/models.schema.json" }),
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "pi models.json root must be a JSON object".to_string())?;
    obj.entry("$schema".to_string())
        .or_insert_with(|| Value::String("https://pi.dev/schemas/models.schema.json".to_string()));
    let providers = obj
        .entry("providers".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "pi models.json 'providers' must be a JSON object".to_string())?;

    let base_url = opts.upstream.local_openai_base_url(&opts.host_url);
    providers.insert(
        opts.provider_id.clone(),
        json!({
            "baseUrl": base_url,
            "api": "openai-completions",
            "apiKey": format!("${}", opts.env_key),
            "models": [
                {
                    "id": opts.model,
                    "name": format!("{} (via memflush)", opts.model),
                    "contextWindow": opts.context_window,
                    "maxTokens": opts.max_tokens
                }
            ]
        }),
    );

    let out = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize pi models.json: {e}"))?;
    Ok((
        format!("{out}\n"),
        vec!["Registered provider with api='openai-completions' and env-var ref.".to_string()],
    ))
}

pub fn unpatch_pi_models(existing: &str, provider_id: &str) -> Result<String, String> {
    let mut root: Value =
        serde_json::from_str(existing).map_err(|e| format!("parse pi models.json: {e}"))?;
    if let Some(providers) = root
        .as_object_mut()
        .and_then(|o| o.get_mut("providers"))
        .and_then(Value::as_object_mut)
    {
        providers.remove(provider_id);
    }
    let out = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize pi models.json: {e}"))?;
    Ok(format!("{out}\n"))
}

/// Patch OpenCode `~/.config/opencode/opencode.json`.
pub fn patch_opencode_config(
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    let mut root: Value = match existing {
        Some(s) if !s.trim().is_empty() => {
            if has_json_comments(s) {
                return Err(
                    "opencode config contains JSONC comments; refusing destructive rewrite (use opencode.json or edit manually)."
                        .to_string(),
                );
            }
            serde_json::from_str(s).map_err(|e| format!("parse opencode.json: {e}"))?
        }
        _ => json!({ "$schema": "https://opencode.ai/config.json" }),
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "opencode.json root must be a JSON object".to_string())?;
    obj.entry("$schema".to_string())
        .or_insert_with(|| Value::String("https://opencode.ai/config.json".to_string()));
    let providers = obj
        .entry("providers".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "opencode.json 'providers' must be a JSON object".to_string())?;

    let base_url = opts.upstream.local_openai_base_url(&opts.host_url);
    providers.insert(
        opts.provider_id.clone(),
        json!({
            "name": format!("{} ({})", opts.provider_id, opts.upstream.as_str()),
            "package": "@opencode/ai/providers/openai-compatible",
            "env": [opts.env_key],
            "settings": {
                "baseURL": base_url
            },
            "models": {
                opts.model.clone(): {
                    "name": format!("{} (via memflush)", opts.model),
                    "capabilities": {
                        "tools": true,
                        "input": ["text"],
                        "output": ["text"]
                    },
                    "limit": {
                        "context": opts.context_window,
                        "output": opts.max_tokens
                    }
                }
            }
        }),
    );

    let out =
        serde_json::to_string_pretty(&root).map_err(|e| format!("serialize opencode.json: {e}"))?;
    Ok((
        format!("{out}\n"),
        vec![format!(
            "Added provider '{}'. Select '{}/{}' or set \"model\" in opencode.json.",
            opts.provider_id, opts.provider_id, opts.model
        )],
    ))
}

pub fn unpatch_opencode_config(existing: &str, provider_id: &str) -> Result<String, String> {
    let mut root: Value =
        serde_json::from_str(existing).map_err(|e| format!("parse opencode.json: {e}"))?;
    if let Some(providers) = root
        .as_object_mut()
        .and_then(|o| o.get_mut("providers"))
        .and_then(Value::as_object_mut)
    {
        providers.remove(provider_id);
    }
    if root
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|m| m.starts_with(&format!("{provider_id}/")))
        && let Some(obj) = root.as_object_mut()
    {
        obj.remove("model");
    }
    let out =
        serde_json::to_string_pretty(&root).map_err(|e| format!("serialize opencode.json: {e}"))?;
    Ok(format!("{out}\n"))
}

const HERMES_BEGIN: &str = "# memflush:begin";
const HERMES_END: &str = "# memflush:end";

/// Patch Hermes Agent `~/.hermes/config.yaml` with a clean managed YAML block.
pub fn patch_hermes_config(
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    let base_url = opts.upstream.local_openai_base_url(&opts.host_url);
    let cleaned = match existing {
        Some(s) => strip_marked_block(s, HERMES_BEGIN, HERMES_END),
        None => String::new(),
    };
    let block = format!(
        "{HERMES_BEGIN}\n\
model:\n\
  default: {model}\n\
  provider: custom:{pid}\n\
providers:\n\
  {pid}:\n\
    base_url: {base_url}\n\
    key_env: {env_key}\n\
    transport: chat_completions\n\
    models:\n\
      {model}: {{}}\n\
{HERMES_END}\n",
        model = opts.model,
        pid = opts.provider_id,
        base_url = base_url,
        env_key = opts.env_key,
    );
    let mut notes = Vec::new();
    let trimmed = cleaned.trim_end();
    if trimmed.contains("\nproviders:")
        || trimmed.starts_with("providers:")
        || trimmed.contains("\nmodel:")
        || trimmed.starts_with("model:")
    {
        notes.push(
            "Warning: existing top-level 'model:' or 'providers:' detected in config.yaml; verify there are no duplicate YAML keys."
                .to_string(),
        );
    }
    let out = if trimmed.is_empty() {
        block
    } else {
        format!("{trimmed}\n\n{block}")
    };
    Ok((out, notes))
}

pub fn unpatch_hermes_config(existing: &str) -> String {
    strip_marked_block(existing, HERMES_BEGIN, HERMES_END)
}

fn strip_marked_block(text: &str, begin: &str, end: &str) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        let t = line.trim();
        if t == begin {
            skipping = true;
            continue;
        }
        if t == end {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push(line);
        }
    }
    let mut joined = out.join("\n");
    while joined.ends_with("\n\n") {
        joined.pop();
    }
    if !joined.is_empty() {
        joined.push('\n');
    }
    joined
}

/// Patch OpenClaw `~/.openclaw/openclaw.json`.
pub fn patch_openclaw_config(
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    let mut root: Value = match existing {
        Some(s) if !s.trim().is_empty() => {
            if has_json_comments(s) {
                return Err(
                    "openclaw.json contains JSON5 comments; refusing destructive rewrite. Remove comments or merge manually."
                        .to_string(),
                );
            }
            serde_json::from_str(s).map_err(|e| format!("parse openclaw.json: {e}"))?
        }
        _ => json!({}),
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "openclaw.json root must be a JSON object".to_string())?;
    let models_obj = obj
        .entry("models".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "openclaw.json 'models' must be a JSON object".to_string())?;
    let providers = models_obj
        .entry("providers".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "openclaw.json 'models.providers' must be a JSON object".to_string())?;

    let base_url = opts.upstream.local_openai_base_url(&opts.host_url);
    providers.insert(
        opts.provider_id.clone(),
        json!({
            "baseUrl": base_url,
            "api": "openai-completions",
            "apiKey": format!("${{{}}}", opts.env_key),
            "models": [
                {
                    "id": opts.model,
                    "name": format!("{} (via memflush)", opts.model),
                    "contextWindow": opts.context_window,
                    "maxTokens": opts.max_tokens
                }
            ]
        }),
    );

    let agents = obj
        .entry("agents".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "openclaw.json 'agents' must be a JSON object".to_string())?;
    let defaults = agents
        .entry("defaults".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "openclaw.json 'agents.defaults' must be a JSON object".to_string())?;
    let model_cfg = defaults
        .entry("model".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "openclaw.json 'agents.defaults.model' must be a JSON object".to_string())?;
    model_cfg.insert(
        "primary".to_string(),
        Value::String(format!("{}/{}", opts.provider_id, opts.model)),
    );

    let out =
        serde_json::to_string_pretty(&root).map_err(|e| format!("serialize openclaw.json: {e}"))?;
    Ok((
        format!("{out}\n"),
        vec!["Configured models.providers entry using ${ENV_VAR} reference.".to_string()],
    ))
}

pub fn unpatch_openclaw_config(existing: &str, provider_id: &str) -> Result<String, String> {
    let mut root: Value =
        serde_json::from_str(existing).map_err(|e| format!("parse openclaw.json: {e}"))?;
    if let Some(providers) = root
        .as_object_mut()
        .and_then(|o| o.get_mut("models"))
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut("providers"))
        .and_then(Value::as_object_mut)
    {
        providers.remove(provider_id);
    }
    if let Some(model_cfg) = root
        .as_object_mut()
        .and_then(|o| o.get_mut("agents"))
        .and_then(Value::as_object_mut)
        .and_then(|a| a.get_mut("defaults"))
        .and_then(Value::as_object_mut)
        .and_then(|d| d.get_mut("model"))
        .and_then(Value::as_object_mut)
        && model_cfg
            .get("primary")
            .and_then(Value::as_str)
            .is_some_and(|p| p.starts_with(&format!("{provider_id}/")))
    {
        model_cfg.remove("primary");
    }
    let out =
        serde_json::to_string_pretty(&root).map_err(|e| format!("serialize openclaw.json: {e}"))?;
    Ok(format!("{out}\n"))
}

/// Patches the given agent config file while keeping unrelated keys intact.
pub fn patch_harness(
    harness: Harness,
    existing: Option<&str>,
    opts: &PatchOptions,
) -> Result<(String, Vec<String>), String> {
    match harness {
        Harness::Claude => patch_claude_settings(existing, opts),
        Harness::Codex => patch_codex_config(existing, opts),
        Harness::Pi => patch_pi_models(existing, opts),
        Harness::OpenCode => patch_opencode_config(existing, opts),
        Harness::Hermes => patch_hermes_config(existing, opts),
        Harness::OpenClaw => patch_openclaw_config(existing, opts),
    }
}

/// Removes `mfl`-managed entries from the given agent config file.
pub fn unpatch_harness(
    harness: Harness,
    existing: &str,
    provider_id: &str,
) -> Result<String, String> {
    match harness {
        Harness::Claude => unpatch_claude_settings(existing),
        Harness::Codex => unpatch_codex_config(existing, provider_id),
        Harness::Pi => unpatch_pi_models(existing, provider_id),
        Harness::OpenCode => unpatch_opencode_config(existing, provider_id),
        Harness::Hermes => Ok(unpatch_hermes_config(existing)),
        Harness::OpenClaw => unpatch_openclaw_config(existing, provider_id),
    }
}
