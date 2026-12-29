//! Lightweight local HTTP proxy for API-key / BYOK coding agents.
//!
//! Applies deterministic baseline masking with a sticky stub map and a
//! cooldown-gated cliff flush (`--cliff-tokens 55000 --flush-cooldown-turns 30`).

pub mod config;
pub mod mask;
pub mod proxy;
pub mod setup;
pub mod stats;
pub mod ui;
