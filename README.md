# Dagtie

[English](README.md) · [简体中文](README.zh-CN.md)

A Rust command-line tool for running a team of coding agents on one project. Pick the model for each role, describe which tasks depend on others, and review exactly what one agent hands to the next. Start with a local simulation; no provider account is needed.

**0.1.0 · Alpha, source release.** Tested on Apple Silicon macOS. The HTTP, ACP and mixed workflows have local, synthetic integration tests. Those tests do not certify compatibility with any live provider, guarantee cache hits, or demonstrate typical cost savings.

**License:** [GNU Affero General Public License v3.0](LICENSE) · [Copyright notice](NOTICE). Dagtie is open-source software under AGPL-3.0-only. Commercial use is allowed under the license; distribution and remote network use of modified versions carry corresponding source-code obligations.

## Try it in two minutes

From the repository root, with Git, Python 3 and a current Rust toolchain (tested with 1.100.1):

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

The simulated team agrees on an interface. Once that task finishes, the server and client tasks can run in parallel in separate Git worktrees. Review the changes; your starting branch is not automatically replaced. For a single simulated response, run `(cd "$demo" && "$bin" run "Hello")`. The default build does not link the HTTP client.

## Choose your route

| Route | What it does |
| --- | --- |
| `team` | Define your own roles and models, order tasks and bound parallelism. Use offline fixtures or explicitly enable HTTP. |
| `run --http` | Bring your own key and full HTTPS Chat Completions endpoint. Requests can incur provider charges. |
| `acp` | Launch a trusted, installed external agent that speaks Agent Client Protocol v1. It handles its own login; Dagtie does not ask for its session token. |
| `mixed` | Mix HTTP and ACP tasks in the same dependency graph. The operator reviews and approves the specific handoff before text crosses agents; entire chats and file trees are not forwarded. Up to two tasks at once. |

Build optional adapters and the read-only terminal dashboard with `cargo build --locked --all-features`. To install just the command: `cargo install --path . --locked --all-features --bin dagtie`. The test suite runs with `cargo test --locked --all-features`; add `--offline` once dependencies are cached. Do not run simultaneous builds with different features into the same target directory.

**HTTP example.** Set `DAGTIE_ENDPOINT` (full URL ending in `/chat/completions`), `DAGTIE_KEY` (through your credential manager), and `MODEL_ID` (the exact authorized model ID) in your shell environment. The arguments below are **variable names**, not key values. Unlike the demo, the command sends a real request:

```sh
"$bin" run --http DAGTIE_ENDPOINT DAGTIE_KEY --model "${MODEL_ID:?}" \
  --max-turns 1 --max-output 128 --timeout-ms 15000 --retries 0 "Reply OK"
```

**ACP example.** Copy [the registry template](examples/acp.example.json) to a private `config.local.acp.json`. Replace the placeholder binary path with your trusted CLI, review its arguments and confirm it is signed into the intended account. Supply an absolute path to a disposable worktree and an operator-authored `prompt.txt`:

```sh
"$bin" acp run config.local.acp.json antigravity /absolute/path/to/disposable-worktree --allow-external < prompt.txt
```

**Mixed example.** In a disposable Git repository with a base commit, configure [the mixed plan](examples/mixed.example.json) and an [HTTP budget](examples/relay.example.md) using the exact model ID, your authorized limit and the current provider rates. In the commands below, `$bin` remains the absolute path of the all-features build:

```sh
"$bin" budget init trial < config.local.budget.json
"$bin" mixed start demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external < config.local.mixed.json
"$bin" mixed inspect demo contracts
# Only after reviewing the returned source text and receipt ID:
"$bin" mixed approve demo contracts implementation RECEIPT_ID
"$bin" mixed resume demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external
```

The sample has a second handoff from `implementation` to `final`. Inspect and approve that new receipt separately if you want the final review to run.

## What the numbers and permissions mean

- Optional context windows, pinned rules and summaries limit what is sent. Source results can be recalled locally. Different providers do not share a model cache.
- View timing, context and usage from local records in `agent-tui`; displaying them does not call an AI. HTTP estimates use returned usage and configured rates. Missing usage/cost is **unknown**, not free. The HTTP budget does not cap an external agent's bill.
- Operator-approved receipts and saved raw context can contain real project text. Keep snapshots, credentials, local configuration and journals out of Git. Inspect each handoff before forwarding it.
- Dagtie denies new ACP permission requests and does not grant file/terminal RPC access. A launched program still has its own OS permissions: a Git worktree is **not** a sandbox. Use disposable worktrees and only trusted binaries.
- Local plugins are optional ([protocol and example](PLUGINS.md)). This snapshot does not include an interactive profile wizard, a recent-project picker, or automatic model assignment. Assign models and roles in the plan; Windows support and real vendor ACP interoperability have not been validated.
