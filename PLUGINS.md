# 本地插件协议 v1

M8 参考了 [Hermes 的清单和工具注册](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/plugins.md)、[Pi 的事件订阅与信任说明](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/extensions.md) 和 [OpenCode 的版本与作用域控制](https://opencode.ai/docs/plugins/)。本项目只接受声明式本地模板。无需 JS/Python 运行时，默认构建不含插件功能。

## 清单与权限

- 在可信项目的同一目录操作。没有目录扫描、远程安装、脚本入口、动态库加载或自动更新。只从显式提供的普通文件读入最多 4 KiB JSON。
- `abi` 必须为整数 1。插件 ID 和 Agent ID 必须匹配 `[a-z][a-z0-9_]{0,31}`。版本为三个点分十进制整数，各为 0 到 65535，无前导零。不接受版本范围。升级时另用新版本，独立授权。
- `capabilities` 允许一种文本工具（`count_words` 按 Unicode 空白切词，`count_chars` 计 Unicode 标量）和一个只读 `run_finished` 钩子，可单选或组合。未知字段、重复能力、未实现扩展点一律拒绝。见 [示例清单](examples/plugins/words.json)。
- `plugin inspect FILE` 仅校验。显式 `plugin enable FILE --pin ID@VERSION` 把已校验的声明固定到当前目录，不再读取来源。已有版本禁止更换能力。加 `--agent ID` 只修改该 Agent 的覆盖项。Agent 决策优先，未设置时继承项目。项目级 `plugin disable ID@VERSION` 同时撤销已有 Agent 授权，保留显式拒绝。禁用保留版本和审计。
- `plugin list` 查看声明、作用域与最近 128 条操作记录。私有文件 `.agent-plugins.json` 以独立锁和原子替换更新，最多 64 个版本、每版本 64 个覆盖项。只在可信项目使用。该文件是本机状态，没有防同用户篡改或身份认证能力，不能接收他人提供的预授权文件。

## 扩展边界

执行层沿用 Session 的整批工具授权、预检计量和结果配对，独立于 MCP 注册表。运行时必须另选已启用的确切版本。内置可信处理器每次接收一个请求后退出。清空环境、限定协议和进程超时可以减少误用，无法禁止同用户进程访问本机文件或网络。**未提供 OS 沙箱**，因此不能在本版加载第三方可执行程序。

后续协议版本预留以下契约方向。v1 不接受这些能力，无对应实现。

| 预留类型 | 最小输入 | 允许的返回 |
| --- | --- | --- |
| model | 授权消息与预算 | 文本增量、工具提议、用量 |
| context | 计量、分组标识 | 保留或压缩建议 |
| memory | 授权查询、来源范围 | 带来源引用的候选片段 |
| workflow | 任务状态、依赖 | 需重新校验和审批的计划提案 |
| tui | 脱敏快照 | 纯文本行 |

任何新能力需单独定义 ABI 版本、数据边界、规模上限和权限，不能靠清单中的自定义字段绕过。

## 一次调用的线协议

`plugin call ID@VERSION [--agent ID]` 从标准输入读至 EOF。默认 Agent 为 `a`。工具只接受最多 1024 字节 UTF-8，换行也参与字符计数。每次调用重新检查固定版本和授权，以当前程序的内部入口执行。子进程工作目录为 /，不继承父进程环境（macOS 运行库可能自行设置 __CF_USER_TEXT_ENCODING），标准错误丢弃。双向本地套接字映射到标准输入输出，每方向一个 UTF-8 JSON 对象，以 EOF 分隔，请求至多 8192 字节，响应至多 256 字节。每次最多 1 秒，失败和超时回收进程，不自动重试。

| 请求 | 响应 |
| --- | --- |
| `{"abi":1,"body":{"kind":"count_words","text":"one two"}}` | `{"abi":1,"body":{"count":2}}` |
| `{"abi":1,"body":{"kind":"count_chars","text":"你好"}}` | `{"abi":1,"body":{"count":2}}` |
| `{"abi":1,"body":{"kind":"run_finished","success":true}}` | `{"abi":1,"body":"ack"}` |

子进程只知道单次操作与必要参数，不接收完整计划、事件、端点或凭据。审计只保留时间、固定版本、作用域、动作和状态。只有 started 而无完成记录时，结果未知。禁用阻止后续调用，已获准的在途调用允许完成。

## 在会话中使用

`run --agent qa --plugin words@1.0.0` 选择已获准的插件，最多 8 个，同一 ID 只选一个版本。未选择时不读注册表、不启动进程、没有工具描述或插件上下文开销。单 Agent 的本地 mock 和 replay 支持该入口，HTTP 和团队 worktree 暂不支持。Agent ID 是本地配置作用域，不是用户身份验证。

工具名固定为 `plugin_<id>`，只接受 `{"text":"..."}`。描述由宿主按操作生成并按工具名排序，随其他工具一起计入上下文。调用批次全部获准才会执行，结果作为原调用 ID 对应的工具消息返回。任一工具失败即停止本轮，不把错误伪装为计数。会话日志使用通用 plugin 类型，独立插件审计标明版本和 Agent。显式使用 --save-context 会按既有流程在本机另存原始消息。

只声明 run_finished 时没有工具描述。终态写入后，单独发送成功与否，不允许钩子修改请求、调用工具或覆盖会话结果。失败时 CLI 警告并保留原退出状态。钩子耗时不计入已完成会话的墙钟时间。

## 写一个社区模板

1. 复制 [words.json](examples/plugins/words.json)，改为自己的小写 ID，例如 `letters`。要计字符就选择 `["count_chars"]`，只接收终态就用 `["run_finished"]`。不填写路径、脚本、密钥或自由文本描述。
2. 在新临时目录中，使用启用了 plugins 的 dagtie，先运行 `dagtie plugin inspect FILE` 检查清单，再运行 `dagtie plugin enable FILE --pin letters@1.0.0` 授权；最后将文本从 stdin 传给 `dagtie plugin call letters@1.0.0`。使用 `letters@1.0.0`，输入 `你好` 且不加换行时字符计数应为 2。要测试回放，复制 [words.replay](examples/plugins/words.replay)，将函数名改为 `plugin_letters`。回放固定第二轮文本，真实工具结果由集成测试单独核对。
3. 导出清单及合成测试数据即可。不要分发本地注册表、快照或事件。接收者需要审查清单并自己固定版本。固定版本不验证作者身份或签名。
4. 需要新行为时提交源码供维护者审查。能力和授权在 [注册模块](src/plugin/mod.rs)，请求、响应和内置示例处理器在 [wire.rs](src/plugin/wire.rs)。新增操作必须有严格的参数和结果类型、调用前授权、限额及拒绝路径测试。v1 不接受模板外部的代码。扩展不兼容时升级 ABI，不能对旧授权静默增加能力。

调试面板使用 `agent-tui [--once] plugins`。按 1 至 4 查看项目默认状态、已声明能力、Agent 覆盖和最近审计（Unix 毫秒，最新在前）。面板不启动处理器，不向模型发送请求。使用以下命令复验模板、授权和终端。

```sh
cargo test --offline --locked --features plugins,tui --lib --test plugins --test tui
```
