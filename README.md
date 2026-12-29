<div align="center">

# Dagtie

**Lightweight local-first multi-agent coding CLI & minimalist Web Workbench.**

[English](README.md) · [简体中文](README.zh-CN.md)

[![Version](https://img.shields.io/badge/version-0.2.0-0a84ff?style=flat-square)](https://github.com/heavry/Dagtie/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/heavry/Dagtie/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/heavry/Dagtie/actions)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0--only-30d158?style=flat-square)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-edition%202024-orange?style=flat-square)](Cargo.toml)
[![Unsafe](https://img.shields.io/badge/unsafe__code-forbid-success?style=flat-square)](Cargo.toml)

</div>

---

Dagtie lets you chat directly with locally installed coding agents or coordinate a multi-role team on one Git repository — deciding which model handles each role, which tasks run in parallel in isolated Git worktrees, and reviewing every handoff before it crosses agents.

Start offline with zero API keys, launch the interactive terminal home (`dagtie`), or open the embedded loopback Web Workbench (`dagtie web`) with a 100% opt-in Plugin Marketplace.

### Minimalist Web Workbench (`dagtie web`)

<p align="center">
  <img src="docs/images/web-dark.png" alt="Dagtie Web Workbench — Dark Mode" width="49%" />
  <img src="docs/images/web-light.png" alt="Dagtie Web Workbench — Light Mode" width="49%" />
</p>

<p align="center">
  <img src="docs/images/web-marketplace.png" alt="Dagtie Opt-In Plugin Marketplace" width="82%" />
</p>

## What's new in `v0.2.0`

- **Conversation-first Web Workbench (`dagtie web`)** — Zero-dependency embedded HTTP/1.1 server bound strictly to `127.0.0.1` with per-session CSRF token, `Host`/`Origin` enforcement, Apple-minimal Dark & Light themes, zero-flash reloads, smooth transitions, direct local agent chat, and inline multi-agent DAG plan previews.
- **100% Opt-In Plugin Marketplace** — Add or remove 7 extension types on your terms: official ACP adapters, custom local agents, team blueprints, reusable skills (`/` slash commands), multi-step workflows, custom themes (plus local wallpapers & translucency), and local Dagtie plugins. Ships an offline starter catalog and supports custom local/HTTPS catalog sources with strict provenance checks.
- **Local Agent Auto-Detection & Private Adapter Installer** — Automatically discovers installed coding CLIs on your machine (Antigravity, OpenCode, Codex CLI, Claude Code, Gemini CLI, etc.) without reading OAuth tokens or executing unapproved binaries, and privately installs official ACP adapters into `~/.dagtie/adapters` only after your explicit confirmation.
- **High-Contrast Interactive Terminal Home (`dagtie`)** — Clean bilingual (English / 简体中文) interactive menu that stays readable on translucent terminal backgrounds, with instant `w` shortcut to launch `dagtie web` and return cleanly on `Ctrl+C`.
- **Offline Plan Preview & Context Health (`plan`, `health`)** — Preview task waves, parallelism, and estimated USD cost offline (`0` model calls) with explicit approval tickets, plus local context & cache health diagnostics.

## Quick start

Requirements: Git, Python 3 (for integration tests), and a recent Rust toolchain (`edition = "2024"`).

### 1. Build & install

```sh
git clone https://github.com/heavry/Dagtie.git
cd Dagtie

# Full build (includes HTTP client, ACP adapter runner, local TUI dashboard, and plugins)
cargo install --path . --locked --all-features --bin dagtie
```

### 2. Launch the Web Workbench or Interactive Terminal Home

```sh
# Open the local-only conversation workbench in your browser
dagtie web

# Or launch the interactive terminal home
dagtie
```

### 3. Two-minute offline multi-agent simulation (no API key required)

```sh
cargo build --locked
bin="$PWD/target/debug/dagtie"
plan="$PWD/examples/team.json"
demo=$(mktemp -d)
(
  cd "$demo" || exit 1
  git init -q -b main
  git -c user.name=Demo -c user.email=demo@example.invalid -c core.hooksPath=/dev/null -c commit.gpgSign=false commit --allow-empty -qm base
  "$bin" team start demo --pause-after 1 < "$plan"
  "$bin" team resume demo
  "$bin" team status demo
  "$bin" team review demo client
)
```

The simulated team agrees on an interface first, then runs `server` and `client` in parallel across isolated Git worktrees. Your starting branch is never automatically overwritten.

## CLI routes at a glance

| Command | Purpose |
| --- | --- |
| `dagtie` | Persistent interactive terminal home (teams, tasks, projects, budgets, health, preferences, press `w` for Web UI). |
| `dagtie web [--port PORT] [--no-open]` | Embedded loopback (`127.0.0.1`) conversation workbench & opt-in Plugin Marketplace. |
| `dagtie team` | Define roles, models, dependency waves, and bounded parallelism (`start`, `resume`, `status`, `review`). |
| `dagtie acp` | Run a trusted external agent speaking Agent Client Protocol v1 (`acp run ... --allow-external`). |
| `dagtie mixed` | Mix HTTP models and local ACP agents in one DAG with operator-approved handoff receipts (`inspect` -> `approve` -> `resume`). |
| `dagtie run --http` | Direct single-agent run against your own HTTPS Chat Completions endpoint using env var names (never raw CLI keys). |
| `dagtie budget` | Initialize and inspect local USD spending caps and exact nanodollar rate accounting. |
| `dagtie health` | Inspect token usage, cache coverage, and run health purely from local records (`0` model calls). |
| `dagtie plugin` | Inspect, pin, enable, and invoke optional local capability-gated plugins ([PLUGINS.md](PLUGINS.md)). |

## Direct CLI examples

<details>
<summary><strong>HTTP single-agent call</strong> (sends a real request using env var names)</summary>

Set `DAGTIE_ENDPOINT` (full URL ending in `/chat/completions`), `DAGTIE_KEY`, and `MODEL_ID` in your shell environment. Pass **variable names**, not raw secrets:

```sh
dagtie run --http DAGTIE_ENDPOINT DAGTIE_KEY --model "${MODEL_ID:?}" \
  --max-turns 1 --max-output 128 --timeout-ms 15000 --retries 0 "Reply OK"
```

</details>

<details>
<summary><strong>ACP external agent run</strong></summary>

Copy [examples/acp.example.json](examples/acp.example.json) to a private `config.local.acp.json`, set your trusted binary path, and run in a disposable worktree:

```sh
dagtie acp run config.local.acp.json antigravity /absolute/path/to/disposable-worktree --allow-external < prompt.txt
```

</details>

<details>
<summary><strong>Mixed HTTP + ACP team with explicit handoff approval</strong></summary>

Configure [examples/mixed.example.json](examples/mixed.example.json) and an [HTTP budget](examples/relay.example.md):

```sh
dagtie budget init trial < config.local.budget.json
dagtie mixed start demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external < config.local.mixed.json
dagtie mixed inspect demo contracts
# Only after reviewing the returned text and receipt ID:
dagtie mixed approve demo contracts implementation RECEIPT_ID
dagtie mixed resume demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external
```

</details>

## Security, privacy & boundaries

- **Zero `unsafe` code** (`unsafe_code = "forbid"` in [Cargo.toml](Cargo.toml)) and minimal dependencies — the embedded Web Workbench uses pure `std::net` with zero extra crates.
- **Loopback-only Web UI** — `dagtie web` binds strictly to `127.0.0.1`, checks `Host` and `Origin` headers, enforces a per-session `/dev/urandom` token on every mutation, and ships a strict Content Security Policy.
- **Private local state (`0700`/`0600`)** — Preferences, managed ACP registries, marketplace state, and uploaded wallpapers stay locally under `~/.dagtie` with private permissions. Raw API keys and OAuth tokens are never stored or scraped.
- **Explicit human consent everywhere** — Nothing installs, syncs remotely, executes an external agent, or forwards a cross-agent handoff without your explicit approval. Remote marketplace sources are blocked from supplying custom local executables or local plugin paths.
- **Honest boundaries** — Tested on Apple Silicon macOS (CI checks macOS & Linux). Local HTTP/ACP/mixed integration tests use synthetic fixtures and do not certify every third-party provider or guarantee cache savings. A Git worktree isolates branches, **not** OS privileges — only invoke trusted local binaries.

## Development & testing

```sh
cargo fmt --all -- --check
node --check src/preferences/web_assets/app.js
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features -- --test-threads=1
```

## License

[GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`) · [NOTICE](NOTICE).  
Commercial use is permitted under AGPL-3.0; distribution or remote network offering of modified versions carries corresponding source-code obligations.
