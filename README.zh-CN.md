<div align="center">

# Dagtie

**轻量级本地优先多智能体编程命令行与极简网页工作台。**

[English](README.md) · [简体中文](README.zh-CN.md)

[![Version](https://img.shields.io/badge/version-0.2.0-0a84ff?style=flat-square)](https://github.com/heavry/Dagtie/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/heavry/Dagtie/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/heavry/Dagtie/actions)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0--only-30d158?style=flat-square)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-edition%202024-orange?style=flat-square)](Cargo.toml)
[![Unsafe](https://img.shields.io/badge/unsafe__code-forbid-success?style=flat-square)](Cargo.toml)

</div>

---

Dagtie 让你在同一个项目仓库里，既可以直接和本机已安装的编程助手对话，也能把多个本机助手或在线模型编成协作团队：自己决定每个角色用谁、哪些步骤在独立 Git 工作树里并行，并在每次跨智能体交接前先审核确认。

默认离线即可跑通演示，无需购买 API；你可以用简洁的命令行首页（`dagtie`），也可以一键打开内嵌的本地网页工作台（`dagtie web`），配合 100% 由你自行决定的插件市场按需扩展。

### 极简网页工作台（`dagtie web`）

<p align="center">
  <img src="docs/images/web-dark.png" alt="Dagtie 网页工作台 — 深色模式" width="49%" />
  <img src="docs/images/web-light.png" alt="Dagtie 网页工作台 — 浅色模式" width="49%" />
</p>

<p align="center">
  <img src="docs/images/web-marketplace.png" alt="Dagtie 自主插件市场" width="82%" />
</p>

## `v0.2.0` 核心升级

- **对话优先的极简网页工作台（`dagtie web`）** — 零额外依赖内嵌本地服务，严格仅监听 `127.0.0.1` 并带会话令牌与来源校验；苹果克制风格的深/浅双色模式，首屏无闪烁刷新与平滑过渡，支持直连本机助手对话、输入 `/` 呼出技能与快捷指令、以及对话内离线预览团队协作方案。
- **100% 自主可控的插件市场** — 支持 7 类扩展自由装卸与导入/导出/自创：官方适配器、自定义本机助手、团队蓝图、技能提示词、多步骤协作流程、主题皮肤（含本地壁纸与透明度调节）、以及本机 Dagtie 插件。内置离线入门目录，也支持自定义本地/HTTPS 市场源并拦截高风险远程来源。
- **本机助手自动识别与私密适配器安装** — 自动扫描本机已安装的编程助手（Antigravity、OpenCode、Codex CLI、Claude Code、Gemini CLI 等），不读取账号登录态、不擅自执行程序；经你明确勾选同意后，可将官方适配器私密安装到 `~/.dagtie/adapters`。
- **高对比度交互式终端首页（`dagtie`）** — 中英双语菜单，适配半透明终端背景依然清晰可读；按 `w` 一键启动 `dagtie web`，按 `Ctrl+C` 干净回到命令行首页。
- **离线协作方案预览与上下文体检（`plan`、`health`）** — 零模型调用即可预先查看并行波次与美元预算估算，带显式批准凭据；支持基于本地记录查看耗时、上下文与缓存命中情况。

## 快速开始

环境要求：Git、Python 3（用于集成测试）以及较新的 Rust 工具链（`edition = "2024"`）。

### 1. 编译安装

```sh
git clone https://github.com/heavry/Dagtie.git
cd Dagtie

# 完整安装（包含 HTTP 客户端、ACP 外部助手接入、本地 TUI 面板和插件能力）
cargo install --path . --locked --all-features --bin dagtie
```

### 2. 打开网页工作台或命令行首页

```sh
# 在浏览器中打开仅限本机访问的对话工作台
dagtie web

# 或直接打开命令行交互首页
dagtie
```

### 3. 两分钟离线跑通三人协作演示（无需 API Key）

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

第一个角色先确定接口，之后服务端和客户端两个角色分别在独立 Git 工作树里并行实现，最后可逐项审查改动，绝不会静默覆盖你的原始分支。

## 命令行入口一览

| 命令 | 用途 |
| --- | --- |
| `dagtie` | 交互式命令行首页（团队配置、新建任务、历史项目、本地预算、上下文体检，按 `w` 启动网页版）。 |
| `dagtie web [--port PORT] [--no-open]` | 内嵌仅限本机访问的网页对话工作台与自主插件市场。 |
| `dagtie team` | 定义角色、模型、任务依赖波次与并行上限（`start`、`resume`、`status`、`review`）。 |
| `dagtie acp` | 调用本机已安装且可信的 ACP v1 外部编程助手（`acp run ... --allow-external`）。 |
| `dagtie mixed` | 将在线 HTTP 模型与本机 ACP 助手编进同一任务图，跨智能体交接需人工核对并放行（`inspect` → `approve` → `resume`）。 |
| `dagtie run --http` | 直连你的 HTTPS Chat Completions 接口，只传环境变量名，不在命令行暴露原始密钥。 |
| `dagtie budget` | 创建并查看本地美元预算上限与精确费率核算。 |
| `dagtie health` | 基于本地记录查看上下文与缓存体检报告（零模型调用）。 |
| `dagtie plugin` | 审查、固定版本、启用并调用本地权限隔离插件（详见 [PLUGINS.md](PLUGINS.md)）。 |

## 进阶命令行示例

<details>
<summary><strong>直连在线模型（HTTP）</strong>（会发出真实请求）</summary>

先在环境变量中配置 `DAGTIE_ENDPOINT`（以 `/chat/completions` 结尾的完整 HTTPS 地址）、`DAGTIE_KEY` 和 `MODEL_ID`，命令行只传入**变量名**：

```sh
dagtie run --http DAGTIE_ENDPOINT DAGTIE_KEY --model "${MODEL_ID:?}" \
  --max-turns 1 --max-output 128 --timeout-ms 15000 --retries 0 "只回答 OK"
```

</details>

<details>
<summary><strong>调用本机 ACP 外部助手</strong></summary>

复制 [examples/acp.example.json](examples/acp.example.json) 为私有配置 `config.local.acp.json`，填写可信程序绝对路径并在临时工作树中执行：

```sh
dagtie acp run config.local.acp.json antigravity /absolute/path/to/disposable-worktree --allow-external < prompt.txt
```

</details>

<details>
<summary><strong>HTTP + 本机 ACP 混合协作（人工交接审核）</strong></summary>

参考 [examples/mixed.example.json](examples/mixed.example.json) 与 [examples/relay.example.md](examples/relay.example.md) 配置预算与计划：

```sh
dagtie budget init trial < config.local.budget.json
dagtie mixed start demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external < config.local.mixed.json
dagtie mixed inspect demo contracts
# 先查看交接原文和收据 ID，再明确放行：
dagtie mixed approve demo contracts implementation RECEIPT_ID
dagtie mixed resume demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external
```

</details>

## 安全、隐私与当前边界

- **禁止不安全内存代码**（[Cargo.toml](Cargo.toml) 强制 `unsafe_code = "forbid"`），依赖极简，网页工作台直接使用 Rust 标准库网络实现，不引入冗余框架。
- **网页端严格仅限本机访问** — `dagtie web` 只绑定 `127.0.0.1`，每次写操作均校验 `Host`、`Origin` 与随机生成的会话令牌，并启用严格内容安全策略。
- **私有目录严格权限（`0700`/`0600`）** — 偏好设置、助手清单、插件市场状态与本地壁纸均保存在 `~/.dagtie`，不保存原始密钥，也不读取任何第三方工具的 OAuth 登录凭据。
- **凡涉及外部动作均需显式确认** — 未经你勾选确认，不会自动安装适配器、同步网络源、调用外部助手或放行跨角色交接；来自网络的市场源禁止提供本地自定义可执行程序或本地插件路径。
- **边界说明** — 已在 Apple Silicon macOS 上实测（CI 同时验证 macOS 与 Linux）。集成测试采用本机模拟环境，不代表所有第三方厂商服务的兼容性或缓存节省比例。Git 工作树用于隔离分支而非操作系统沙箱，请只接入你信任的本机程序。

## 本地开发与测试

```sh
cargo fmt --all -- --check
node --check src/preferences/web_assets/app.js
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features -- --test-threads=1
```

## 开源许可

[GNU Affero General Public License v3.0](LICENSE)（`AGPL-3.0-only`）· [版权声明](NOTICE)。  
在遵守 AGPL-3.0 许可的前提下允许商用；分发或通过网络对外提供修改版本时，需遵守相应的源码公开义务。
