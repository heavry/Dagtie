# Dagtie

[English](README.md) · [简体中文](README.zh-CN.md)

Dagtie 是一个用 Rust 写的多智能体命令行工具。你来决定哪个模型做哪件事、哪些任务能并行，以及上一个智能体的哪段结果可以交给下一个。想先看它怎么工作，不用买 API，也不用登录任何厂商。

**0.1.0 · Alpha 源码版。** 已在 Apple Silicon Mac 上测试。HTTP、ACP 和混合调度的集成测试使用本机模拟服务，不代表所有厂商的真实客户端都已验证，也不承诺缓存命中率或节省比例。

**许可证：** [GNU Affero General Public License v3.0](LICENSE) · [版权声明](NOTICE)。Dagtie 采用 AGPL-3.0-only 开源许可。可以在遵守许可的前提下商用；分发或通过网络向用户提供修改版时，应遵守相应的源码提供义务。

## 两分钟跑通：三个角色协作

在仓库根目录执行，需要 Git、Python 3 和较新的 Rust 工具链（实测 1.100.1）。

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

这是离线模拟：第一个角色确定接口，再由另外两个角色分别在独立 Git 工作树里处理服务端、客户端，最后可以审查改动。不会把结果自动合进原分支。只想跑一个模拟智能体，用 `(cd "$demo" && "$bin" run "你好")`。默认构建不含 HTTP 客户端。

## 接入你自己的模型

| 入口 | 用途 |
| --- | --- |
| `team` | 自己指定每个角色、模型、先后顺序和并发上限。支持模拟任务，也能显式开启 HTTP。 |
| `run --http` | 使用自己的 API Key 和完整 HTTPS Chat Completions 地址；真实请求可能产生费用。 |
| `acp` | 启动你本机已经装好的、支持 Agent Client Protocol v1 的可信客户端。它自己登录，Dagtie 不索要 OAuth 登录凭据。 |
| `mixed` | 把 HTTP 模型和外部 ACP 客户端编进同一任务图，最多同时跑两路。跨智能体交接需先核对并批准具体内容，不会整段转发聊天或代码。 |

完整构建：`cargo build --locked --all-features`。只把主命令安装进 Cargo 的可执行目录：`cargo install --path . --locked --all-features --bin dagtie`。运行回归：`cargo test --locked --all-features`；依赖已缓存时可加 `--offline`。不同功能组合不要同时构建到同一个 target 目录。

**HTTP：** 先在可信环境里设置 `DAGTIE_ENDPOINT`（完整地址，以 `/chat/completions` 结尾）、`DAGTIE_KEY`（由凭据管理器注入）和 `MODEL_ID`（实际获准使用的模型 ID）。命令接收的是**环境变量名**，不要把密钥填在命令行。这条命令会真的发请求：

```sh
"$bin" run --http DAGTIE_ENDPOINT DAGTIE_KEY --model "${MODEL_ID:?}" \
  --max-turns 1 --max-output 128 --timeout-ms 15000 --retries 0 "只回答 OK"
```

**ACP：** 把[外部客户端配置模板](examples/acp.example.json)复制成私有的 `config.local.acp.json`，把示例里的程序路径换成你信任的客户端绝对路径，核对启动参数和登录账号。另准备可丢弃的工作树及自己写的 `prompt.txt`：

```sh
"$bin" acp run config.local.acp.json antigravity /absolute/path/to/disposable-worktree --allow-external < prompt.txt
```

**混合运行：** 在已有初始提交的临时 Git 仓库里，复制并配置[混合计划](examples/mixed.example.json)和 [HTTP 预算](examples/relay.example.md)。预算和计划的模型 ID 必须匹配，并填写自己的真实单价和限额。`$bin` 仍指向上面完整构建的可执行文件：

```sh
"$bin" budget init trial < config.local.budget.json
"$bin" mixed start demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external < config.local.mixed.json
"$bin" mixed inspect demo contracts
# 先人工看过来源文本，再用刚看到的收据 ID 批准这一次交接
"$bin" mixed approve demo contracts implementation RECEIPT_ID
"$bin" mixed resume demo /absolute/path/to/config.local.acp.json \
  --http-account trial --route review_api DAGTIE_ENDPOINT DAGTIE_KEY --allow-external
```

示例还有一段从 `implementation` 到 `final` 的交接。继续最终审查前，需要另行检查并批准那一段，前一次批准不会自动沿用。

## 费用、隐私和当前边界

- 可以按模型设置上下文窗口、固定规则和摘要，细节不够时按需回看本地原文。多家模型读同一份项目资料，不代表它们共用缓存。
- `agent-tui` 只读本地记录，显示耗时、上下文和用量，打开面板不调模型。HTTP 费用由返回用量和你配置的费率估算；缺数据时显示**未知**，不是免费。外部 ACP 账户的用量不受 HTTP 预算限制。
- 本地保存的原始上下文、交接收据可能含有真实项目文本。不要把它们、私有配置、凭据或日志提交到 Git；跨智能体转发前先看内容。
- Dagtie 默认拒绝新的 ACP 权限请求，不开放文件或终端 RPC。但外部程序仍拥有操作系统赋予它的权限，Git 工作树**不是安全沙箱**。请使用可丢弃的工作树和可信程序。
- 提供可选的[本地插件协议](PLUGINS.md)。本版没有交互式偏好向导、历史项目选择器或自动分配模型；目前在计划文件里设置角色和模型。未验证 Windows 平台或真实厂商 ACP 客户端的兼容性。
