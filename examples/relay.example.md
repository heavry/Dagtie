# 单次中转站验证模板

先独立确认完整 HTTPS Chat Completions 端点、唯一授权账号路由、精确模型 ID 和安全凭据引用。禁用中转站的自动换账号和模型回退。任何一项、费率或额度不明就停止。只在专用空目录用合成数据验证。

让可信凭据管理器向当前进程注入 RELAY_ENDPOINT 和 RELAY_SECRET，另将 MODEL_ID 设为核实过的模型标识。下方参数只传环境变量名。不要在命令行输入密钥或将其写入文件。将下列占位符替换为实际模型 ID 和无引号整数。窗口、输入和输出上限均须符合该模型与本次授权，预留估算误差。

`config.local.profile.json`

```text
{"profile":{"model":"<MODEL_ID>","window_tokens":<WINDOW>,"input_limit":<INPUT_LIMIT>,"output":<OUTPUT>,"margin":<MARGIN>,"tokenizer":"estimate"}}
```

`config.local.budget.json` 的单价为每 Token 纳美元，上限为本次运行纳美元。

```text
{"project_nusd":<PROJECT_CAP>,"model_nusd":{"<MODEL_ID>":<MODEL_CAP>},"rates":{"<MODEL_ID>":{"input":<INPUT_RATE>,"cached":<CACHE_RATE>,"output":<OUTPUT_RATE>}}}
```

将 bin 设为启用 http 的程序绝对路径。以下命令会发出真实请求，限一轮，无工具和自动重试。

```sh
"$bin" run --http RELAY_ENDPOINT RELAY_SECRET --model "${MODEL_ID:?}" \
  --context config.local.profile.json --http-budget config.local.budget.json \
  --max-turns 1 --retries 0 --timeout-ms 15000 "只回答 OK"
```

客户端不能证明服务端路由，也不跨进程累计额度。核对服务端用量、费用和剩余授权后再决定是否继续。中断时先查账，避免重复扣费。
