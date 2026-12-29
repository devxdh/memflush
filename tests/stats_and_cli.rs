use memflush::setup::{SmokeArgs, run_smoke};
use memflush::stats::{
    RateSpec, StatEvent, load_stats_from_path, parse_rate_spec, parse_since_secs,
    record_event_at_to_path, render_json, render_share_card, render_stats_card, render_svg_card,
    reset_stats_at, write_card_file,
};
use memflush::ui::{Palette, did_you_mean};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_file(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("memflush-test-{name}-{nanos}"))
}

#[test]
fn stats_ledger_filters_cards_and_svg_are_accurate() {
    let path = temp_file("stats.tsv");
    let now = 1_800_000_000u64;

    record_event_at_to_path(
        &path,
        &StatEvent {
            provider: "anthropic",
            event: "flush",
            raw_bytes: 320_000,
            out_bytes: 180_000,
            evicted_tokens: 24_000,
            suffix_busted: 8_000,
            prompt_tokens: 46_000,
            cached_tokens: 8_000,
        },
        now - 7_200,
    )
    .unwrap();

    record_event_at_to_path(
        &path,
        &StatEvent {
            provider: "anthropic",
            event: "sticky_reapply",
            raw_bytes: 320_000,
            out_bytes: 180_000,
            evicted_tokens: 0,
            suffix_busted: 0,
            prompt_tokens: 46_000,
            cached_tokens: 44_000,
        },
        now - 300,
    )
    .unwrap();

    record_event_at_to_path(
        &path,
        &StatEvent {
            provider: "groq",
            event: "passthrough",
            raw_bytes: 1_200,
            out_bytes: 1_200,
            evicted_tokens: 0,
            suffix_busted: 0,
            prompt_tokens: 0,
            cached_tokens: 0,
        },
        now - 100,
    )
    .unwrap();

    let all = load_stats_from_path(&path, None, None);
    assert_eq!(all.requests, 3);
    assert_eq!(all.flushes, 1);
    assert_eq!(all.sticky_turns, 1);
    assert_eq!(all.passthroughs, 1);
    assert_eq!(all.evicted_tokens, 24_000);
    assert_eq!(all.saved_bytes(), 280_000);
    assert_eq!(all.by_provider.len(), 2);

    let recent = load_stats_from_path(&path, Some("anthropic"), Some(now - 1_000));
    assert_eq!(recent.requests, 1);
    assert_eq!(recent.sticky_turns, 1);
    assert_eq!(recent.flushes, 0);

    let rate = parse_rate_spec("sonnet").unwrap();
    let term = render_stats_card(&all, None, None, &rate, None, false);
    assert!(term.contains("memflush v"));
    assert!(term.contains("anthropic"));
    assert!(term.contains("groq"));
    assert!(!term.contains('\u{2014}'));
    assert!(!term.contains("\x1b["));

    let md = render_share_card(&all, None, Some("24h"), &rate);
    assert!(md.contains("**memflush (last 24h)**"));
    assert!(md.contains("`anthropic` (2 reqs)"));
    assert!(md.contains("`groq` (1 req)"));
    assert!(!md.contains("1 reqs"));
    assert!(!md.contains('\u{2014}'));

    let svg = render_svg_card(&all, None, None, &rate);
    assert!(svg.starts_with("<svg "));
    assert!(svg.contains("github.com/devxdh/memflush"));
    assert!(svg.contains("anthropic"));
    assert!(!svg.contains('\u{2014}'));

    let svg_out = temp_file("card.svg");
    let (written, fell_back) = write_card_file(&svg, Some(&svg_out), true).unwrap();
    assert_eq!(written, svg_out);
    assert!(!fell_back);
    assert!(svg_out.is_file());

    let j = render_json(&all, &rate, None);
    assert_eq!(j["requests"], 3);
    assert_eq!(j["fail_opens"], 0);

    assert!(reset_stats_at(&path).unwrap());
    assert!(!path.exists());
    let _ = std::fs::remove_file(&svg_out);
}

#[test]
fn rate_since_and_ui_helpers_work() {
    assert_eq!(parse_since_secs("24h").unwrap(), 86_400);
    assert_eq!(parse_since_secs("7d").unwrap(), 604_800);
    assert!(parse_since_secs("bad").is_err());

    let custom = parse_rate_spec("0.50").unwrap();
    assert_eq!(custom.cache_read_per_1m, 0.50);
    assert_eq!(custom.fresh_per_1m, 5.0);
    assert_eq!(parse_rate_spec("sonnet").unwrap(), RateSpec::default());

    assert_eq!(
        did_you_mean("stast", &["stats", "smoke", "setup"]),
        Some("stats")
    );
    assert_eq!(did_you_mean("claud", &["claude", "codex"]), Some("claude"));
    assert_eq!(did_you_mean("zzzzzz", &["stats", "smoke"]), None);

    let plain = Palette::new(false);
    assert_eq!(plain.ok(), "[OK]");
    assert_eq!(plain.pass(), "[PASS]");
}

#[test]
fn smoke_offline_self_check_passes_with_ephemeral_proxy() {
    let args = SmokeArgs {
        offline_only: true,
        host_url: "http://127.0.0.1:1".to_string(),
        no_color: true,
        ..Default::default()
    };
    run_smoke(args).unwrap();
}
