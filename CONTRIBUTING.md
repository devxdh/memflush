# Contributing to `memflush`

Thanks for helping improve `memflush`. Read [ARCHITECTURE.md](./ARCHITECTURE.md) for how the proxy works and [AGENTS.md](./AGENTS.md) for the non-negotiable wire-format, config-patching, and API-key-only invariants before making changes.

---

## 1. Local Setup

You need a recent stable Rust toolchain (`edition = "2024"`):

```bash
git clone https://github.com/devxdh/memflush.git
cd memflush
make check
```

Build the stripped release binary at `target/release/mfl`:

```bash
cargo build --release --locked
```

---

## 2. Codebase Map

| Path | Responsibility |
| :--- | :--- |
| `src/main.rs` | CLI entrypoint (`init`, `start`, `stop`, `setup`, `smoke`, `stats`, `doctor`, `serve`, `service`, `update`, `uninstall`) |
| `src/mask.rs` | Deterministic masking engine, sticky stub map, cooldown gate, ROI math |
| `src/proxy.rs` | Stdlib `TcpListener` HTTP/1.1 server, `ureq`/`rustls` forwarding, SSE chunked streaming |
| `src/config.rs` | Harness detection, `.bak.<UTC>` backups, rollback manifest, JSON/TOML/YAML patchers |
| `src/setup.rs` | `setup`, `smoke`, `stats`, `doctor`, `service`, and `uninstall` workflows |
| `src/stats.rs` | Local `stats.tsv` ledger, terminal/Markdown/JSON summaries, dependency-free SVG/PNG cards |
| `src/ui.rs` | Terminal color palette (`NO_COLOR` aware) and typo suggestions |
| `src/update.rs` | `mfl update` installer detection, service restart, and cached 24h release check |
| `tests/*.rs` | Offline patcher tests, loopback proxy contract tests, and CLI/stats/smoke tests |

---

## 3. Pull Request Workflow

1. Branch from `main` (for example `fix/sse-header`, `docs/benchmarks`).
2. Use Conventional Commits with a lowercase subject (`feat:`, `fix:`, `perf:`, `docs:`, `test:`, `chore:`, `ci:`, `refactor:`). `feat:`, `fix:`, `perf:`, and `revert:` trigger `release-please` version bumps; other types do not.
3. Update `Cargo.lock` in the same commit whenever `Cargo.toml` changes.
4. Keep documentation plain, direct, and free of em-dashes.
5. Run all CI checks locally before pushing:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
cargo test --locked
bash -n install.sh
```
