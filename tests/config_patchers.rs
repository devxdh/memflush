use memflush::config::{
    Harness, PatchOptions, Upstream, patch_claude_settings, patch_codex_config,
    patch_hermes_config, patch_openclaw_config, patch_opencode_config, patch_pi_models,
    unpatch_claude_settings, unpatch_codex_config, unpatch_hermes_config, unpatch_openclaw_config,
    unpatch_opencode_config, unpatch_pi_models,
};
use serde_json::Value;

#[test]
fn claude_preserves_hooks_and_existing_auth_token_without_v1_suffix() {
    let existing = r#"{
  "hooks": { "PreToolUse": [{ "matcher": "Bash" }], "PostToolUse": [] },
  "env": { "ANTHROPIC_AUTH_TOKEN": "$MY_BEARER", "FOO": "bar" }
}"#;
    let opts = PatchOptions {
        upstream: Upstream::Anthropic,
        env_key: "ANTHROPIC_API_KEY".to_string(),
        ..Default::default()
    };
    let (out, notes) = patch_claude_settings(Some(existing), &opts).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:8787");
    assert_eq!(v["env"]["ANTHROPIC_AUTH_TOKEN"], "$MY_BEARER");
    assert!(v["env"].get("ANTHROPIC_API_KEY").is_none());
    assert_eq!(v["env"]["FOO"], "bar");
    assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Bash");
    assert!(notes.iter().any(|n| n.contains("ANTHROPIC_AUTH_TOKEN")));

    // Idempotent second run.
    let (out2, _) = patch_claude_settings(Some(&out), &opts).unwrap();
    assert_eq!(out, out2);

    // Unpatch removes only ANTHROPIC_BASE_URL and leaves hooks + user env untouched.
    let reverted = unpatch_claude_settings(&out).unwrap();
    let rv: Value = serde_json::from_str(&reverted).unwrap();
    assert!(rv["env"].get("ANTHROPIC_BASE_URL").is_none());
    assert_eq!(rv["env"]["ANTHROPIC_AUTH_TOKEN"], "$MY_BEARER");
    assert_eq!(rv["env"]["FOO"], "bar");
    assert!(rv["hooks"]["PreToolUse"].is_array());
}

#[test]
fn claude_preserves_api_key_and_warns_if_both_present() {
    let existing = r#"{"env":{"ANTHROPIC_API_KEY":"$K1","ANTHROPIC_AUTH_TOKEN":"$K2"}}"#;
    let opts = PatchOptions {
        upstream: Upstream::Anthropic,
        ..Default::default()
    };
    let (out, notes) = patch_claude_settings(Some(existing), &opts).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["env"]["ANTHROPIC_API_KEY"], "$K1");
    assert_eq!(v["env"]["ANTHROPIC_AUTH_TOKEN"], "$K2");
    assert!(
        notes
            .iter()
            .any(|n| n.contains("prioritizes ANTHROPIC_AUTH_TOKEN"))
    );
}

#[test]
fn codex_merges_toml_preserves_context_limits_and_blocks_reserved_ids() {
    let existing = r#"# user comment
model = "gpt-5"
model_context_window = 200000
model_auto_compact_token_limit = 160000

[projects."/tmp/repo"]
trust_level = "trusted"
"#;
    let opts = PatchOptions {
        upstream: Upstream::OpenAi,
        env_key: "OPENAI_API_KEY".to_string(),
        ..Default::default()
    };
    let (out, notes) = patch_codex_config(Some(existing), &opts).unwrap();
    assert!(out.contains("# user comment"));
    assert!(out.contains("model_provider = \"memflush\""));
    assert!(out.contains("wire_api = \"responses\""));
    assert!(out.contains("base_url = \"http://127.0.0.1:8787/v1\""));
    assert!(out.contains("env_key = \"OPENAI_API_KEY\""));
    assert!(out.contains("model_context_window = 200000"));
    assert!(out.contains("model_auto_compact_token_limit = 160000"));
    assert!(out.contains("trust_level = \"trusted\""));
    assert!(notes.iter().any(|n| n.contains("passthrough")));

    // Reject reserved provider ids.
    for reserved in ["openai", "ollama", "lmstudio"] {
        let bad = PatchOptions {
            provider_id: reserved.to_string(),
            ..opts.clone()
        };
        assert!(patch_codex_config(None, &bad).is_err());
    }

    // Unpatch keeps user settings intact.
    let reverted = unpatch_codex_config(&out, "memflush").unwrap();
    assert!(!reverted.contains("model_providers.memflush"));
    assert!(!reverted.contains("model_provider = \"memflush\""));
    assert!(reverted.contains("model_context_window = 200000"));
    assert!(reverted.contains("trust_level = \"trusted\""));
}

#[test]
fn pi_models_registers_openai_completions_with_env_ref() {
    let existing = r#"{
  "providers": {
    "existing": { "baseUrl": "https://example.com/v1", "api": "openai-completions", "models": [] }
  }
}"#;
    let opts = PatchOptions {
        upstream: Upstream::Groq,
        env_key: "GROQ_API_KEY".to_string(),
        model: "openai/gpt-oss-20b".to_string(),
        context_window: 131_072,
        max_tokens: 4_096,
        ..Default::default()
    };
    let (out, _) = patch_pi_models(Some(existing), &opts).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["$schema"], "https://pi.dev/schemas/models.schema.json");
    assert!(v["providers"]["existing"].is_object());
    assert_eq!(
        v["providers"]["memflush"]["baseUrl"],
        "http://127.0.0.1:8787/p/groq/openai/v1"
    );
    assert_eq!(v["providers"]["memflush"]["api"], "openai-completions");
    assert_eq!(v["providers"]["memflush"]["apiKey"], "$GROQ_API_KEY");
    assert_eq!(v["providers"]["memflush"]["models"][0]["maxTokens"], 4_096);
    assert_eq!(
        v["providers"]["memflush"]["models"][0]["contextWindow"],
        131_072
    );

    let reverted = unpatch_pi_models(&out, "memflush").unwrap();
    let rv: Value = serde_json::from_str(&reverted).unwrap();
    assert!(rv["providers"].get("memflush").is_none());
    assert!(rv["providers"]["existing"].is_object());
}

#[test]
fn opencode_merges_provider_and_refuses_jsonc_comments() {
    let commented = "{\n  // keep me\n  \"model\": \"openai/gpt-5\"\n}\n";
    let opts = PatchOptions {
        upstream: Upstream::OpenRouter,
        env_key: "OPENROUTER_API_KEY".to_string(),
        model: "anthropic/claude-sonnet-4-6".to_string(),
        ..Default::default()
    };
    assert!(patch_opencode_config(Some(commented), &opts).is_err());

    let existing = r#"{"compaction":{"auto":false},"providers":{"other":{"name":"Other"}}}"#;
    let (out, _) = patch_opencode_config(Some(existing), &opts).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["compaction"]["auto"], false);
    assert_eq!(v["providers"]["other"]["name"], "Other");
    assert_eq!(
        v["providers"]["memflush"]["settings"]["baseURL"],
        "http://127.0.0.1:8787/p/openrouter/api/v1"
    );
    assert_eq!(v["providers"]["memflush"]["env"][0], "OPENROUTER_API_KEY");

    let reverted = unpatch_opencode_config(&out, "memflush").unwrap();
    let rv: Value = serde_json::from_str(&reverted).unwrap();
    assert!(rv["providers"].get("memflush").is_none());
    assert_eq!(rv["providers"]["other"]["name"], "Other");
}

#[test]
fn hermes_and_openclaw_round_trip_cleanly() {
    let hermes_existing = "telemetry: false\n";
    let opts = PatchOptions {
        upstream: Upstream::Groq,
        env_key: "GROQ_API_KEY".to_string(),
        model: "openai/gpt-oss-20b".to_string(),
        ..Default::default()
    };
    let (h_out, _) = patch_hermes_config(Some(hermes_existing), &opts).unwrap();
    assert!(h_out.contains("telemetry: false"));
    assert!(h_out.contains("key_env: GROQ_API_KEY"));
    assert!(h_out.contains("base_url: http://127.0.0.1:8787/p/groq/openai/v1"));
    assert!(h_out.contains("transport: chat_completions"));
    let h_rev = unpatch_hermes_config(&h_out);
    assert_eq!(h_rev.trim(), "telemetry: false");

    // OpenClaw refuses JSON5 comments.
    assert!(patch_openclaw_config(Some("{ // comment\n}"), &opts).is_err());

    let claw_existing = r#"{"models":{"providers":{"keep":{"baseUrl":"https://x/v1"}}}}"#;
    let (c_out, _) = patch_openclaw_config(Some(claw_existing), &opts).unwrap();
    let cv: Value = serde_json::from_str(&c_out).unwrap();
    assert!(cv["models"]["providers"]["keep"].is_object());
    assert_eq!(
        cv["models"]["providers"]["memflush"]["apiKey"],
        "${GROQ_API_KEY}"
    );
    assert_eq!(
        cv["agents"]["defaults"]["model"]["primary"],
        "memflush/openai/gpt-oss-20b"
    );
    let c_rev = unpatch_openclaw_config(&c_out, "memflush").unwrap();
    let crv: Value = serde_json::from_str(&c_rev).unwrap();
    assert!(crv["models"]["providers"].get("memflush").is_none());
    assert!(crv["agents"]["defaults"]["model"].get("primary").is_none());
    assert!(crv["models"]["providers"]["keep"].is_object());

    // Sanity check Harness::parse aliases.
    assert_eq!(Harness::parse("claude-code"), Some(Harness::Claude));
    assert_eq!(Harness::parse("codex-cli"), Some(Harness::Codex));
}
