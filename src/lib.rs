//! `memflush` (`mfl`) is a small local HTTP proxy for API-key coding agents.
//!
//! It sits on `127.0.0.1:8787`, leaves short sessions untouched so native prompt
//! caching stays fast, and only replaces stale tool outputs or applied edits
//! when a clean user turn crosses the cliff threshold (`55,000` tokens by
//! default). Every stub is locked in a sticky map so later turns send the exact
//! same bytes and keep provider caches warm.
//!
//! Modules:
//! - [`mask`]: deterministic masking rules, sticky stub map, cooldown gate, and ROI math.
//! - [`proxy`]: loopback HTTP/1.1 server, TLS forwarding, SSE streaming, and fail-open guards.
//! - [`config`]: safe config patchers, timestamped backups, and rollback manifest.
//! - [`setup`]: user workflows for `mfl init`, `mfl smoke`, `mfl stats`, `mfl doctor`, and `mfl uninstall`.
//! - [`stats`]: private `stats.tsv` ledger, summaries, and shareable SVG/PNG cards.
//! - [`ui`]: `NO_COLOR`-aware terminal palette and typo suggestions.
//! - [`update`]: `mfl update` installer detection and cached background release checks.

pub mod config;
pub mod mask;
pub mod proxy;
pub mod setup;
pub mod stats;
pub mod ui;
pub mod update;
