//! Small terminal UI helpers for user-facing commands (`setup`, `doctor`, `smoke`,
//! `stats`, `service`, `uninstall`).
//!
//! Never used on HTTP proxy responses or `--json` output.

use std::io::{self, IsTerminal};

/// ANSI color palette gated on terminal detection and `NO_COLOR`.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bold: &'static str,
    pub dim: &'static str,
    pub green: &'static str,
    pub yellow: &'static str,
    pub red: &'static str,
    pub cyan: &'static str,
    pub reset: &'static str,
}

impl Palette {
    /// Returns an active palette when `enabled` is true, or empty strings otherwise.
    pub fn new(enabled: bool) -> Self {
        if enabled {
            Self {
                bold: "\x1b[1m",
                dim: "\x1b[2m",
                green: "\x1b[32m",
                yellow: "\x1b[33m",
                red: "\x1b[31m",
                cyan: "\x1b[36m",
                reset: "\x1b[0m",
            }
        } else {
            Self {
                bold: "",
                dim: "",
                green: "",
                yellow: "",
                red: "",
                cyan: "",
                reset: "",
            }
        }
    }

    /// True when `stdout` is a TTY, `NO_COLOR` is unset, and `no_color` is false.
    pub fn for_stdout(no_color: bool) -> Self {
        let enabled = !no_color
            && io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        Self::new(enabled)
    }

    pub fn ok(&self) -> String {
        format!("{}[OK]{}", self.green, self.reset)
    }

    pub fn pass(&self) -> String {
        format!("{}[PASS]{}", self.green, self.reset)
    }

    pub fn warn(&self) -> String {
        format!("{}[WARN]{}", self.yellow, self.reset)
    }

    pub fn skip(&self) -> String {
        format!("{}[SKIP]{}", self.dim, self.reset)
    }

    pub fn fail(&self) -> String {
        format!("{}[FAIL]{}", self.red, self.reset)
    }
}

/// Returns the closest match in `candidates` for a mistyped command, harness, or flag.
pub fn did_you_mean<'a>(input: &str, candidates: &[&'a str]) -> Option<&'a str> {
    if input.is_empty() || candidates.is_empty() {
        return None;
    }
    let needle = input.to_ascii_lowercase();
    let max_dist = if needle.len() <= 3 { 1 } else { 2 };

    let mut best: Option<(&'a str, usize)> = None;
    for &cand in candidates {
        let d = levenshtein(&needle, &cand.to_ascii_lowercase());
        if d > 0 && d <= max_dist && best.is_none_or(|(_, best_d)| d < best_d) {
            best = Some((cand, d));
        }
    }
    best.map(|(c, _)| c)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];

    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}
