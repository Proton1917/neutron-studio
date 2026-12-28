# 原版 React 入口验收

在工作树根目录执行 `source .context/env.sh`。按 [macOS 验收说明](../README.md) 编译 `.context/rs-ax` 和 `.context/rs-launch`。辅助功能操作仅针对本工作树中持有隔离资料库锁的后台签名实例。通过控件树确认「打开全局搜索」和「显示侧边栏」或「隐藏侧边栏」。采集时保持屏幕解锁。

## 联合回放

```zsh
live=rs/tests/macos/renderer/live.py
python3 -B "$live" --list
python3 -B "$live" --check
python3 -B "$live" --run --hold --reopen
```

`--check` 在临时目录创建和回读公开样本，检查回放地址、模型和专项模块，不启动应用或监听端口。`--run` 独占 `127.0.0.1:18936`，只启动一个后台签名实例。各组共用同一 PID、资料和无凭据的回放服务。默认依次执行 Python、协议、并排与 Pro、MCP、资料和动态对照。单独执行例如 `--run --suite routes --only responses astra-http`。附件验证单独使用 `--run --suite attachments --hold`，此模式会在隔离资料中显示「文件」入口。

`--hold` 启动后等待输入，每行执行一个命令。单项失败后保留窗口和证据。重新输入该命令可在同一进程重试。用 `--list` 查看各组的用例名称。

| 命令 | 操作 |
| --- | --- |
| `python cold` | 从预置代码块统计 120 种排列。需冷启数据时作为首项执行。 |
| `routes responses claude` | 依次核对指定协议的实际请求与回复。 |
| `pro branches`、`mcp gcd`、`library search-jump` | 分别检查回答分支、工具审批或搜索跳转。 |
| `pro stages` | 四路先返回进度，等第一段公开摘要出现后再提交候选。检查单个 Reasoned 面板、两段带标题的摘要、推理时间与用量，核对七次本机回执。 |
| `pro pro` | 模拟一路失败和汇总中断，继续后在通用设置切换 Pro 分支视图，确认选中的回答与请求数不变。 |
| `compare chat light`、`compare tools dark` | 指定场景和主题。单独输入 `compare` 会完成两种主题下的聊天与工具对照。 |
| `attachments prepare` | 准备公开附件草稿。按 [附件说明](attachments.py) 逐步操作。 |
| `attachments edit`、`attachments regenerate` | 在附件专项打开已有消息，检查文本、图片和 PDF，取消后按当前模型重新生成。 |
| `all` | 运行当前会话中的自动验收组，附件需单独操作。 |
| `tree`、`status` | 检查控件树或 PID、选中话题、回放状态。 |
| `stop`、`escape`、`light` | 停止当前操作、关闭弹层或恢复浅色常规窗口。 |
| `reload` | 重新读取专项脚本。模型配置变化时拒绝热重载。 |
| `ax-only` | 仅保存控件树和执行证据，画面仍待验。 |
| `reopen` | 需带 `--reopen` 启动。在确认旧实例已退出后重开一次，核对已保存分支与调用记录。 |
| `review` | 重开后的控件定位失败时，在原进程中重新核对已保存的记录。只有库内容和请求计数未变才可重试。 |
| `quit` | 结束当前后台实例并停止回放服务。输入结束时也会退出。交互模式等待指令超过两分钟会自动退出，运行专项时不计等待时间。 |

未使用 `--hold` 时，`--reopen` 在所选组完成后集中执行一次。动态对照有 18 个操作时点，另外 4 个时点需真正退出重开。对照使用「数学家」和公开回放回复，基准使用「默认助手」。每次尝试单独保存到 `.context/rs-notes/renderer/<BUILD>/sessions/<会话>/`，含启动器活动记录、分组结果和失败原因。正常退出后清理临时资料。未能确认实例退出时保留资料并停止重启。

单独运行 `--suite recovery --hold --reopen` 时，先用 `recovery compact checkpoint` 检查短窗口压缩和断线后的工具检查点。输入 `reopen` 重开，核对没有自动重放后再通过窗口继续生成。

离屏运行 `python3 -B rs/tests/macos/renderer/web_parallel.py stages` 可在探索期间切换视图，检查切换前后的回答、请求次序、两段摘要和重启后的公式。将参数改为 `pro` 可核对中断、重开、继续与显示偏好的持久化。隐藏窗口的动画可能停在首帧，界面展示效果应以签名应用实拍为准。

## 静态样本

`python3 -B rs/tests/macos/renderer/showcase.py --check` 会在独立目录中验证样本。用 `--run --reopen` 启动一个后台签名实例。此模式附带待写回的 SQLite 旧数据和删除确认设置。输入 `legacy` 检查只读旧库，`files` 检查消息附件预览，`quick` 检查主菜单的快捷助手。使用下方采集命令时指定该进程输出的资料目录和 PID，不要重复执行 `--seed`。

采集后可输入 `settings`，从设置页修改默认模型、代理、主题、字体和快捷键。输入 `reopen` 只重开一次，并在核对保存值后退出。不测试重开时，输入 `quit` 结束本次运行。连续两分钟没有指令或新采集结果时自动退出。

```zsh
driver=rs/tests/macos/renderer
python3 -B "$driver" --list
export NEUTRON_RS_DATA_DIR="$RS_ROOT/.context/renderer-$(uuidgen)"
export NEUTRON_RS_BACKGROUND=1
python3 -B "$driver" --seed "$NEUTRON_RS_DATA_DIR" --theme light
python3 -B "$driver" --check-profile
```

`--seed` 只接受尚不存在的目录。原版公开样本包含数学家、13 个话题和 120 条消息。数学家与 12 个话题预选 OpenRouter 的 DeepSeek Flash 1214，「附件顺序」预选 OpenAI 的 GPT-6.3 Astra。该资料仅供展示，不发送提问。初始设置为简体中文和 100% 缩放。主题通过原版设置页「外观」切换。先用此目录启动后台签名包，再执行以下命令。`p` 为应用本身的 PID。

```zsh
python3 -B "$driver" --tree "$p"
python3 -B "$driver" --run "$p" --theme light --width 1160 --only math reasoning
python3 -B "$driver" --run "$p" --resume
```

第一次先核实控件名称、页面和截屏。自动流程从壳层、话题、消息、模型、搜索、设置和 MCP 入口操作。故障时停在首次未确认的步骤，重新读取控件树。只对同一版有效截图使用 `--resume`。若要更新某个状态，省略 `--resume` 并用 `--only`、`--theme`、`--width` 限定范围。

## 专项截图

从主聊天入口运行 `python3 -B "$driver" --hold "$p"`，保持终端输入。完成操作后，输入 `--list` 中标为「专项」的完整名称，如 `draft-files-light-1160`。输入 `tree` 查看控件，`quit` 或输入结束只会关闭驱动。按清单选择相同尺寸、主题、输入、模型与话题。删除确认状态停在对话框，不提交。

- 附件草稿在「矩形覆盖」中使用公开的 01.txt、02.png、03.pdf，按此顺序添加，保留未发送。保存附件的对照另用「附件顺序」。
- 代码默认未启用折叠和执行。采集默认展开状态后再开启相应开关，只对「Python 枚举」公开代码执行，预期输出为 120。
- MCP 只使用 `/usr/bin/python3`，参数逐行填写 `-B` 和 `rs/tests/compare/fixtures/mcp-math.py` 的绝对路径。检查工具停用、时限和服务状态时先返回列表并重新打开详情。HTTP 仅查看未填写地址的创建页。

人工操作的界面记录不证明全部按键经过或触发次数。悬停时脚本比较消息时间区域前后的像素，未识别到变化时停止。另看原始图和操作记录。

## 观察公开回放

独立观察器和联合回放使用不同的资料目录。`--seed-replay` 仅写入一份新资料，模型为本机 18936 端口的 rs-compare，无凭据。需另行运行服务，并从应用界面完成发送、审批和重启。

```zsh
export NEUTRON_RS_DATA_DIR="$RS_ROOT/.context/renderer-replay-$(uuidgen)"
python3 -B "$driver" --seed-replay "$NEUTRON_RS_DATA_DIR" --theme light
```

在主聊天界面先用回放应用 PID 运行观察器再操作。每个时点等待上限为 45 秒。观察器只读控件树、截图和 SQLite。出现截图提示后再进入下一步。

```zsh
python3 -B "$driver" --watch "$p" --theme light --only live-thinking live-partial live-stop live-resume live-regenerate
python3 -B "$driver" --watch "$p" --theme light --only live-approval live-deny live-running live-result
```

实际退出重开后，在同一资料中选中对应话题。使用新的应用 PID 分别核对 `live-reopen` 和 `live-tool-reopen`。工具重开需展开 gcd 结果。观察器比较前后 PID、话题、问题、回答、调用 ID、参数、审批和结果，不发起重启。原版部分基准只有页面重载，保留其参考标记。

## 同版报告

`--run` 打印的 BUILD 为本次签名可执行文件的修改时间（纳秒）。`python3 -B "$driver" --report "$BUILD"` 只读取 `.context/rs-notes/compare/old` 和同一 BUILD 下新采的原图。输出在 `.context/rs-notes/renderer/<BUILD>/index.html`，图片和记录位于同级 `rs/`。旧 RS 图片不会用来填补缺项。离屏图只作诊断，未采集、输入或尺寸有差异的状态会在报告中标出。

需要同时查看离屏样本时，使用 `python3 -B "$driver/gallery.py" "$BUILD" --probe web-messages-<编号> web-panels-<编号>`，把示例中的编号替换为实际采集目录名。只有缺少同版实拍的项目才会使用指定的离屏图。输出 `gallery.html` 及每一项的来源 `sources.json`，可以通过页面中的状态标记区分。仅供参考的图像也可按相同视口和倍率叠放。
