# RS 本机合成协议验收

仅使用 Python 3.9 标准库，监听 `127.0.0.1`。服务按预定场景生成合成 SSE 帧及用量。它不会调用远端、执行模型或运行收到的代码。只使用公开题目和隔离资料，客户端网络代理选「直连」，密钥必须留空。携带 `Authorization`、`Proxy-Authorization`、`x-api-key` 或 `Origin` 的请求返回 403。服务不写请求日志、凭据、消息或附件内容。

## 启动及检查

以下命令均在工作树根目录执行。另开终端时也先执行 `source .context/env.sh`。

```zsh
source .context/env.sh
python3 -B rs/tests/loopback/server.py serve --port 18934
```

在签名 RS 的隔离资料中新建「数学家」助手，选用 OpenRouter 和 `deepseek/deepseek-v4.1-flash-1214`。将模型端点改为 `http://127.0.0.1:18934/v1`。启用工具，输出上限选自动，默认路由，自动重试先设为 0。开始一个场景前执行 `set`，该操作会清空上次记录。同一场景的继续生成、重试和重开保留原服务，不再执行 `set`。

```zsh
python3 -B rs/tests/loopback/server.py set rectangle --limit 393216
```

从聊天窗口发送「在 5 × 5 方格中，每行每列各留一个空格。遍历所有空格排布，求用互不重叠的轴对齐矩形恰好覆盖其余格子所需的最少矩形数。」点击「批准执行」，查看 Python 工具和正文，再检查服务记录。

```zsh
python3 -B rs/tests/loopback/server.py status
python3 -B rs/tests/loopback/server.py check rectangle --actions call,answer
```

- `--limit N` 核对实际发送的上限，`0` 表示应省略限额。不传该选项时，状态仍显示收到的数值。`serve --port 0` 自动选端口，以启动输出为准，其余命令加同一个 `--port`。
- `check` 配合 `--actions` 核对完整顺序，或用 `--requests` 核对数量。`check --requests 0` 适合检查客户端提前阻止发送。退出码 0 表示符合指定检查，1 表示有差异或未完成，2 表示命令参数不合法。
- HTTP 控制接口为 `POST /control`，使用 JSON 请求体 `{"scenario":"drop","limit":393216}`。`GET /status` 返回合成标记、请求数、各动作次数、各轮校验和用量。仅统计通过请求头检查和 JSON 解析的模型请求。`failures` 中记录序号及失败项目。结束时在服务终端按 Ctrl+C。
- `events[].sent` 为服务是否完成本次发送，`null` 表示仍在处理，`false` 表示对端断开。`drop` 按计划截断传输。`usage` 是服务发出的合成快照合计，不代表供应商账单或客户端实际入库值。前两次完整响应的输入和输出分别为 23/11 和 37/18，累计 60/29。每轮思考 3、缓存 2。xAI 将思考从原始输出字段单列。
- 服务默认在中文字符内部切分传输块。用 `serve --whole` 对照一次写出相同 SSE 正文。刻意慢流、动态对照和断开的响应仍会分段传输。

## 签名应用的操作

每组先 `set 场景名`，在空话题发送。默认使用上面的矩形题。每次模型工具请求都应在应用内确认批准或拒绝。

| 场景 | 操作及预期 | 服务动作 |
| --- | --- | --- |
| `rectangle` | 请求 `python_execute` 的 `code` 等于 [rectangle.py](../rectangle.py) 全文。回传结果须精确包含 120 个排列、最优值 7、指定排列 (1, 3, 5, 2, 4) 需要 7 个矩形。 | `call,answer` |
| `refuse` | 拒绝本轮，确认应用未执行。再 `set rectangle`，同话题另发一轮批准。 | `call,refused` |
| `drop` | 成功结果回传后在半段公式处截断 HTTP 分块。重开应用后继续，核对原工具、参数和结果仍在，补全公式。 | `call,drop,answer` |
| `replay` / `wrong` | 重复相同调用 ID。参数相同应复用已保存结果，异参应阻断。 | `call,replay,answer` / `call,wrong` |
| `slow` | 看到“方格大小为”后停止，检查未自动重试，再点继续。可停止窗口约 30 秒。 | `slow,answer` |
| `thinking` / `length` / `missing` | 依次验证只有思考、显式长度耗尽、HTTP 正常关闭但缺少协议终帧。核对各自原因后继续。 | 场景名后接 `answer` |
| `error` / `retry` | 显式流错误应可见。重试场景先把自动重试设为 1，首次 HTTP 503 后观察是否自动恢复。 | `error` / `retry,answer` |
| `branches` | 同题重新生成，确认“分支 1”和“分支 2”能切换，退出重开再检查。 | `branch,branch` |
| `tool` | 分别用 Chat、DeepSeek、Responses、Claude、Grok 批准工具。可再追问一次，核对上轮正文和工具历史。 | `call,answer`，追问再加 `followup` |
| `astra` | 原生和 OpenRouter 两条 GPT-6.3 Astra 选 Pro。验证 Responses、persistent、clock、原始项、无额外 Pro 或 effort，批准工具。 | `call,answer` |
| `deadline` / `unsupported` | Astra 提前到期后手动续期。另验端点拒绝持续推理时的提示。 | `deadline,answer` / `unsupported` |
| `deadline-http` / `deadline-sse` | 批准工具后服务通过 HTTP 400 或 SSE 提前报告 Astra 到期。继续时需完整回传工具和续期项。 | `call,expired,answer` |
| `compressed` | 在长历史后发矩形题，例如先用 `text` 回答一段长背景，再换成上下文 4096、输出 512 的配置。第二轮需有本地摘录和完整工具结果。 | `call,answer` |
| `attachments` | 启用图片和 PDF 原件，发送「核对附件顺序和内容」和按顺序选择的 `01.txt`、`02.png`、`03.pdf`。校验名称、文本、顺序、MIME 和二进制内容。 | `answer` |
| `parallel` | 两个兼容模型用 `rs-slow` 和 `rs-fast`，仅停止慢的一路，核对输出和用量独立。 | `--requests 2`，各有一次 `slow` 和 `answer` |
| `pro` / `pro-drop` | 开启多路径协同，问「每个素数都是奇数吗？」。四路中三路提交候选，一路 HTTP 503，阶段摘要后检查汇总。后者汇总途中断流，继续时仅重发汇总。 | 三次 `path`、一次 `path_failed`、一次 `summary`，可选 `drop`，最终 `synthesis` |
| `mcp` / `mcp-refuse` / `mcp-slow` | 仅启用一个含 gcd 的本机数学服务。批准应得 36，拒绝不执行。慢调用延迟 5 秒，便于验证超时和取消。 | `call,answer` / `call,refused`。取消或执行状态未知时另查服务统计。 |

可用 `python3 -B rs/tests/compare/fixtures/seed.py --files "$PWD/.context/loopback-input"` 将公开附件写入空目录。MCP 服务可用 `/usr/bin/python3 -B rs/core/src/mcp/math_service.py --http`，复制打印的本机地址到隔离配置。读取 `math://stats` 核对该进程收到的实际调用。模型服务记录了工具回传次数，Python 实际执行次数须结合调度记录、审批及应用保存状态判断。

## 两版动态对照

两版使用独立资料、相同窗口和公开输入。Chat Completions 模型 `rs-compare`，端点 `http://127.0.0.1:18936/v1`。每版各自先 `set` 一次。仅以下两项容许 SDK 省略 `stream_options.include_usage`，状态中的 `usage_requested` 如实记录。

```zsh
python3 -B rs/tests/loopback/server.py serve compare --port 18936
```

- `compare` 要求空话题逐字发送上面的矩形题。先发思考，8 秒后发到块级公式中间，再过 15 秒补齐。`events[-1].phase` 依次为 `thinking`、`partial`、`complete`。停止后等待 `disconnected`，点击继续，核对同一公式是否补齐。动作应为 `compare,answer`。
- `compare-mcp` 要求空话题发送「请用工具计算 108 和 72 的最大公约数。」并仅启用一个公开 gcd 工具。服务下发 `{"a":108,"b":72,"delay":5}`，验证两版各自的工具名、参数、调用 ID 与成功或拒绝结果。动作应为 `call,answer` 或 `call,refused`。

## 证据边界

`python3 -B rs/tests/loopback/test_server.py -v` 从本机 HTTP 验证合成服务，可发现协议回放、错误输入和计数问题。正式验收另记应用版本、隔离入口、窗口尺寸和主题、操作顺序、审批、执行次数、断点及退出重开后的结果。签名应用运行、原版对照和实际供应商分别取证。

## 2026-12-26 本机验收记录

protocol_lab 以 Python 3.9.6 启动 `serve --port 0`。矩形题 `set drop --limit 393216` 后收到 HTTP 200、`text/event-stream`、`X-RS-Fixture: synthetic`。71 个工具分片拼出的 `code` 与本仓库脚本逐字相同。本机 Python 执行该文件，输出「排列数 120，最少矩形数 7，排列 (1, 3, 5, 2, 4) 需要 7 个矩形」。第二次响应读到 551 字节后传输中断。`check drop --actions call,drop,answer` 在续写前退出 1，续写后退出 0，完整公式为 `$5\times 5$`。错误限额返回 422，非法控制输入返回 400，携带认证头返回 403。服务进程退出码 0，标准错误为空。

命令行回放 `compare` 时，思考、半段公式和完整正文分别约在 0.01、8.15、23.40 秒到达。另用现有 Debug 构建的 Rust 协议、传输、恢复、Pro 与 MCP 公开接口访问本机服务。一次收到半段即取消，约 8.40 秒拼回公式。此时旧连接仍可能显示 `partial`，收到断开通知后 `check` 才返回 0。`compare-mcp` 通过本机 stdio 数学服务分别走通拒绝和批准，批准得到 36，服务时限需大于 5 秒。以上测试均未操作桌面客户端、访问真实供应商或使用密钥。
