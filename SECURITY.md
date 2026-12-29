# Security Policy

## Supported Versions

Only the latest `0.1.x` release of `memflush` receives security updates.

| Version | Supported |
| :--- | :--- |
| `0.1.x` (latest) | Yes |
| `< 0.1.0` | No |

---

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues.

Report vulnerabilities privately using [GitHub Security Advisories](https://github.com/devxdh/memflush/security/advisories/new).

Include:
- `memflush --version` and OS/architecture
- Steps or a minimal HTTP/JSON payload to reproduce the issue
- Potential impact

As a solo-maintained open-source project, I aim to acknowledge reports within 72 hours and ship a fix as quickly as possible.

---

## Security Design & Threat Boundaries

- **API-key / BYOK only:** `memflush` never reads, intercepts, logs, or modifies consumer OAuth token stores (`~/.claude/.credentials.json`, `~/.codex/auth.json`, or OS Keychains).
- **No secrets written to disk:** Config patchers write environment variable references only (`$VAR`, `${VAR}`, `env_key`, `key_env`, `env: ["VAR"]`). Session fingerprints hash model/system/initial-message shape and never include API keys. Local stats (`stats.tsv`, `0600` on Unix) store only numeric counters and provider/event labels.
- **Loopback-only by default:** `memflush serve` binds to `127.0.0.1:8787` and refuses non-loopback hosts unless `--allow-remote` is explicitly passed.
- **Bounded request handling:** Unknown `/v1/*` routes fail closed with HTTP `404`, unsupported methods return `405`, and request bodies above `32 MiB` return `413` instead of truncating silently.
- **Non-destructive config edits:** Every modified agent config gets a timestamped `.bak.<UTC>` backup recorded in `~/.config/memflush/backups.json`, and JSONC/JSON5 files with comments are refused rather than stripped.
- **Verified installers:** [install.sh](./install.sh) and [install.ps1](./install.ps1) verify `SHA256SUMS.txt` before extracting release binaries and never modify agent configs unless `MEMFLUSH_SETUP=1` is set.
