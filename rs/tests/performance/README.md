# Neutron Studio 2.3.5 与 RS 同机测量

`probe.swift` 只观察已指定的测试进程。`run-rs.py` 会启动本工作树的 RS 签名包并操作测试窗口。回放仅监听本机。普通运行不依赖这些测试文件。

## RS 自动测量

从工作树根目录编译 [后台启动器](../macos/launch.swift) 并运行预检。已有本工作树的最新启动器时可跳过编译。默认只核对 Apple 签名、arm64 架构、Swift 驱动、启动器、辅助功能权限、隔离设置和应用包体积，不打开窗口或监听端口。

```zsh
source .context/env.sh
mkdir -p "$TMPDIR"
xcrun swiftc -target arm64-apple-macosx14 -warnings-as-errors \
  -module-cache-path "$TMPDIR/bench-cache" -o .context/rs-launch "$PWD/rs/tests/macos/launch.swift"
python3 -B rs/tests/performance/test_driver.py -v
python3 -B rs/tests/performance/run-rs.py --check
```

实际测量由签名包验收人员安排。工作树根目录先执行 `source .context/env.sh`，再运行以下命令。需要已解锁且具备辅助功能权限的本机会话，后台模式不主动激活应用，窗口仍可能显示。

```zsh
python3 -B rs/tests/performance/run-rs.py --run
```

- 只启动一次本工作树的 RS 签名应用，全程核对进程创建时刻、PID、包路径及独立数据库锁。启动器只观察该目标，任一阶段发现目标激活，本批无效。使用 127.0.0.1:18935，拒绝认证头、工具和其他模型。退出时关闭该实例、回放与观察器，清理临时资料。不会调用旧版启动脚本。
- 在 `.context/tmp/` 创建新的临时资料，使用 [seed.py](../compare/fixtures/seed.py) 的 rs-perf 配置和现有 SQLite 迁移预建一份空库。与原版 React [验收样本](../macos/renderer/evidence.py) 一样使用简体中文、浅色、100% 缩放，禁用自动命名。只给默认助手和初始空话题指定此模型，不预载长对话。冷启动包含原版前端及资料初始化，首次建表在启动前完成。
- 从原版「打开全局搜索」「编辑助手」「已选模型」「新对话」、唯一的无名 AXTextArea 和「发送」确认入口。首个网页尺寸不是 1160 × 780 时保留实测结果并标注 `viewport_matched: false`，热测前调整至目标。若首次观察已就绪，冷启只给 `latency_upper_bound_ms`，有效样本数为零。
- 一次预热后默认做 3 轮单题热调用，与历史有效轮数一致。用 AXValue 录入公开题目，按下发送，核对本机回放、实际模型与 SQLite 正文。第二轮起先按「新对话」。`press_to_request_ms`、`press_to_body_ms`、`press_to_done_ms` 从 AXPress 前一刻分别计到本机请求解析、正文首见和末行就绪。`--runs N` 同时调整热调用及交互重复次数。
- 热测完成后，在同一窗口新建话题，逐轮发送 [公开样本](../compare/fixtures/sample.py) 中的 48 道等差数列求和题。回放服务每轮核对全部先前问答，每 8 轮输出进度，末尾从隔离 SQLite 逐条复核 96 条消息。建对话耗时不计入切换指标。默认合计 52 次本机合成请求。
- 交互前预先启动观察器，记录 AXPress 至首次看到目标控件的时间。`topics`、`assistants` 分别检查话题搜索框和默认助手行。`short`、`long` 分别检查单轮末行 RS235DONE、第 48 轮提问及回答中的「由等差数列求和公式」，均须有输入框与发送按钮，再核对 SQLite 选中内容。窗口控件树、回执和截图只能说明采集时点的情况。
- `idle` 在最后一次热调用后独立观察，`short`、`long` 在各自就绪后观察。各自记录第 3、4、5 秒的进程树 RSS。三次进程归属均足够时给中位数 `settled_rss_kib` 及极差 `rss_range_kib`，不能据此断言已达长期稳定值。单次冷启和每次热调用仍沿用原版第 3 秒读数。缺失角色只列观测值，不补零。

每次执行在 `.context/rs-notes/performance/rs-<UTC时间>/` 保存 `bundle.json`、`launch.log`、`metrics.jsonl` 和关键状态的控件树。可截图时保留 PNG，检查 `onscreen` 区分实际显示与离屏。可设 `NEUTRON_RS_AX_ONLY=1` 关闭截图。完成完整流程且进程和包身份核对成功才写 `medians.json` 和 `comparison.json`。中断时以 `incomplete.json` 和已写的逐次记录定位，不能将部分样本当成整组结论。

## 同一进程分别测量全树与定点观察

```zsh
source .context/env.sh
python3 -B rs/tests/performance/run-rs.py --both --check
NEUTRON_RS_AX_ONLY=1 python3 -B rs/tests/performance/run-rs.py --both --run --runs 3
```

`--both` 只启动一次签名应用。先按历史基准的顺序做全树遍历，再做定点查询。每组单独预热 1 次，随后在新话题中重复同一矩形题 3 次。两组使用同一进程、同一隔离资料和固定的本机响应。每次回放只启用一个计时观察器，定点组开始时已保存全树组的 4 个话题。最后在该进程中测量空闲内存、侧栏和长短话题切换。默认共 56 次本机请求，含新建长话题的 48 轮。上述命令关闭截图，仍保存 AX 树。

结果在 `.context/rs-notes/performance/rs-both-<UTC时间>/`。`metrics.jsonl` 中 `request` 按实际短答请求连续编号，两组的 `round` 各从 0 开始，预热行不计入中位数。`warm_tree` 与 `warm_targeted` 分别汇总，结束状态分别保存在 `answer-tree.ax` 与 `answer-targeted.ax`。旧版 2.3.5 的 `warm` 只与全树组采用相同的遍历和起止条件。

短答与切换的 AX 首见读数以 `*_upper_bound_ms` 标明上界。`bounds.ready` 给出就绪的观察区间，`samples` 为排除预热后的总次数，`count` 只计起点后曾观测到目标尚未出现的次数。全树下界取前次未命中遍历的起点，切换时从按键时刻起算。若首次检查即命中，或前次遍历早于按键，下界为 0，计入 `upper_bound_only_count`。原有 `last_probe_interval_ms` 仍按相邻遍历结束时间计算。每组仅报告观察范围，不能将首次命中时刻视作完成绘制的时间，也不能从两个上界计算提速。

## 侧栏切换的逐次诊断

```zsh
source .context/env.sh
python3 -B rs/tests/performance/run-rs.py --both --diagnose-sidebar --check
python3 -B rs/tests/performance/run-rs.py --both --diagnose-sidebar --run --runs 3
```

`--diagnose-sidebar` 启用双观察器流程，在同一进程、窗口和资料中测量三组「话题 → 助手」页签切换，每组默认 3 对。`early` 在最后一次短答和空闲采样后执行，`long` 在逐条核对 48 轮问答后执行，`settled` 在上一组结束并静置 6 秒后执行。每次切换均检查选中话题、回答和消息数未变。最后仍切换真实长短话题。前一组已访问过侧栏，后两组测量的是再次挂载。独立的 `--both` 保留首次打开话题栏在 48 轮之后的顺序。

查看 `.context/rs-notes/performance/rs-sidebar-<UTC时间>/metrics.jsonl` 中各组的 `*_topics` 和 `*_assistants`。计时均从发送页签 AXPress 前一刻开始。

- `press_call_ms` 只覆盖 AXPress 调用，系统可能先返回，也可能在观察器命中目标后才返回。
- `tab_upper_bound_ms` 是目标页签的 AXValue 首次为 1 的观察上界。`content_upper_bound_ms` 是搜索框或默认助手行首见上界。`latency_upper_bound_ms` 沿用完整遍历的结束条件，还要求网页、输入框和「发送」按钮同时存在。
- `scans` 从操作前的预检开始，保存每次遍历的起止时刻、控件命中情况、节点数、读取失败数与最长单次读取耗时。`controls` 中的时刻与 `pressed_ns` 同用 `CLOCK_UPTIME_RAW`，单位为纳秒。遍历可在点击之前开始。只用点击后成功读取、明确看到目标页签仍未选中的遍历起点约束下界。消息正文不进入诊断记录。

诊断会额外读取两个页签的 AXValue。比较时应同时说明观察方式、扫描范围和最慢一轮。后台辅助功能树的更新时间无法代表前台合成帧的时间。

## 短答的定点 AX 观察

```zsh
source .context/env.sh
python3 -B rs/tests/performance/run-rs.py --targeted --check
python3 -B rs/tests/performance/run-rs.py --targeted --run --runs 3
```

定点模式在独立的 `.context/rs-notes/performance/rs-targeted-<UTC时间>/` 留原始记录。保留一次冷启、一次预热和三轮热调用，跳过侧栏和长对话。默认 `--run` 仍采用原有全树观察。两种模式都使用同一公开题目、响应内容和 `CLOCK_UPTIME_RAW`，输入沿用 AXValue。以下各项均从回放服务解析完整请求体的原始 `received_ns` 起算，包含服务端处理时间和进程间调度。按钮按下到该起点的耗时另记。

- 正文首见 `first_body_ms` 要求目标网页内的 AXStaticText 含「【本机回放】」，末行首见 `last_line_ms` 要求含「RS235DONE」。两个文字节点均需有与网页相交的非空矩形。就绪时间 `latency_ms` 另要求输入框可用、发送按钮存在，沿用原有结束条件。读取这些时点后才做完整控件树复核。程序另核对隔离数据库中的实际问题和回答。
- 发问前定位消息区域、网页和输入控件，订阅它们的 AX 变化。通知只唤醒检测，不能当作正文出现的凭据。无通知时每次检测后最多等 4 ms 再查，实际间隔还包含读取与系统调度。先用存在的发送按钮和不存在的末行校验 AX 文字查找。支持时 `method=ax_search`，否则查询「消息」区域的短答段落，跳过深层公式节点，记为 `message_region`。发问后 500 ms 仍未完整命中并转用消息区域时，记录 `search_fallback=true`。两种方法分开审阅。
- `metrics.jsonl` 逐次列出订阅数、各类通知数、检查次数、读取失败数、首次检查相对起点的延迟及最长一次检测耗时。`bounds` 给出各事件最后一次确认未出现的检查起点与首次确认出现的读完时间。若第一轮已命中，只能给出从 0 到首次命中的上界，标记 `upper_bound_only`。就绪条件的下界也可由末行仍不存在的观察确定。单次回放一次写完，首段和末行可能在同一轮检查内到达，不能由读取顺序推断显示间隔。
- `medians.json` 对排除预热后的样本，分别统计下界和上界的中位数、最宽观察区间和只能给上界的次数。这些区间描述 AX 探测分辨率，无法约束从屏幕绘制到辅助功能树更新的延迟。可见性限于 AX 内容与位置，实际像素、透明度和遮挡仍需另验。`comparison.json` 只并列旧读数，不用不同观察器推算提速。既有 2.3.5 没有定点数据。若独立安排两端同口径重测，手动命令也可将下文的 `warm` 换为 `observe`，目标缺少所需的 AX 能力时会明确失败。

## 已有 2.3.5 基准的限制

只读 `.context/old-profile/metrics.jsonl`，排除各组预热项后按字段重新计算中位数。没有原始文件时仍可独立测 RS。历史有效样本为 5 次冷启、3 次热调用。冷启中位数 4708.88 ms，进程创建至 Inspector 放行中位数为 3885.60 ms。RS 在后台启动、只采一次，两版隔离方式和可见性不同。不得把冷启动差值归因于框架或简单扣减后宣称日用提速。

旧版热调用按相同回放首次解析至 AX 末行就绪的中位数为 75.71 ms，最后一次探测间隔中位数为 22.17 ms。比较文件保留两版数值、样本数和差异是否落入较大探测间隔。旧版没有同口径的侧栏、长短切换及连续内存采样。旧版记录来自独立批次，不代表当前同一时刻的负载。

## 准备两份隔离资料

从工作树根目录编译观察器，源码使用绝对路径。先按各自打包流程核实签名和 arm64 架构。保留签名状态、构建记录、系统版本、屏幕比例与每次测量的原始 JSON。

```zsh
source .context/env.sh
mkdir -p "$TMPDIR"
xcrun swiftc -target arm64-apple-macosx14 -warnings-as-errors \
  -module-cache-path "$TMPDIR/bench-cache" -o .context/bench "$PWD/rs/tests/performance/probe.swift"
.context/bench 2.3.5 size
.context/bench rs size
```

| 目标 | 只接受工作树中的这些 .app | 传给观察器的资料目录 |
| --- | --- | --- |
| 2.3.5 | `.context/performance/2.3.5/Neutron Studio.app` | `$PWD/.context/old-profile/benchmark/userData` |
| rs | `rs/target/release/bundle/macos/Neutron Studio RS.app` | `NEUTRON_RS_DATA_DIR` 指向的独立 `.context/` 子目录 |

启动由签名包验收人员负责。2.3.5 须沿用已审核的隔离启动流程，限制对外网络并隔离用户目录、临时目录、偏好与钥匙串。打包版忽略 `CS_DEV_PROFILE_ROOT`，单独传入 `--user-data-dir` 仍会读取其他路径的启动配置。观察器核对程序路径、标识和进程实际打开的 `Data/cherrystudio.sqlite` 或 `neutron.sqlite3.lock`。若隔离条件不成立，保留该版本待验，不使用日用实例。

热测前两版均完成一次初始化，设为简体中文、1160 × 780、同主题、同助手、新空话题、无系统提示、无工具或附件。仅设置直连的 Chat Completions 兼容模型 `rs-perf`，地址 `http://127.0.0.1:18935/v1`，密钥留空。旧版使用允许空密钥的 LM Studio 兼容端点，回放服务拒绝带认证头的请求。停用自动命名等额外模型调用。两边保留同样数量的历史话题。

## 计时

历史基准采用一次预热和三次热调用，保留原始值及中位数。冷启动按实际启动次数与建库情况分别报告。旧版若使用 Inspector，需注明等待首行断点与设置隔离路径等时间，无法直接推算日常启动耗时。窗口隐藏时只能报告能观察到的控件时序，不能据此推断首屏绘制耗时。关闭其他测试实例，避开打包构建和休眠。用 `target` 指定 `rs` 或 `2.3.5`，`profile` 为上表中的绝对路径，`pid` 为测试应用主进程 PID。

**冷启动**测量独立新进程，不清系统文件缓存。先运行以下命令，读到标准输出 `ready` 后启动测试应用，立刻向观察器标准输入写入应用 PID 和换行。也可在刚启动时直接把 `-` 换成 PID。数字 PID 模式不输出 `ready`。如果系统回传 PID 后的首次检查就已就绪，预先布置的 RS 观察器仅记录 `latency_upper_bound_ms`，不生成冷启动 `latency_ms`，有效次数为零。同一进程仍可继续热测。其余首次即就绪的样本拒收。

```zsh
.context/bench "$target" cold - "$profile"
```

`latency_ms` 从内核记录的主进程创建时刻开始，到主窗口的辅助功能树同时出现网页、多行输入框和「发送」按钮为止。包含同一 PID 在启动入口执行的初始化，不计启动器创建进程之前的时间。核实隔离资料后，`first_window_ms` 记录首次查到主窗口已在屏幕上，`first_web_ms` 记录首次检测到网页区域。窗口首见可能晚于实际出现，内容也可能仍在加载。观察期间无需输入。请等内存样本输出后再操作。RS 在指定隔离目录后使用非持久 WebKit 会话，2.3.5 使用隔离目录中的 PersonalSession。两者重启时可复用的浏览器缓存有差异，报告中应一并说明。

**热调用**使用相同应用进程。先新建空话题，执行下方命令，在终端出现回放地址、题目和「观察已就绪」后，将打印的完整题目发送至本机回放服务。可用 [RS 辅助功能驱动](../macos/README.md) 操作 RS。下方命令每次只接受一个请求，等待连接最多 90 秒。每次重新打开空话题并重跑该命令，丢弃第一次预热。

```zsh
python3 -B rs/tests/performance/replay.py | .context/bench "$target" warm "$pid" "$profile"
```

- 两版使用相同矩形题、相同合成思考与含公式的正文。回放核对模型、单轮题面、无工具及流式请求，将固定 SSE 一次写出，包含末行 `RS235DONE` 与结束帧。响应中的用量是测试常量。
- 热调用 `latency_ms` 从本机服务读完并解析请求体开始，到辅助功能树出现新末行、输入框和「发送」按钮为止。含服务端 `server_ms`，不含点击至请求到达、真实推理或 Python 枚举。终点表示辅助功能树可见，不能证明画面绘制已完成。
- `first_body_ms` 以同一请求解析时刻起算，终点为辅助功能树首见「【本机回放】」。同一次写入的流里包含全部内容，首段和末行可能在同一轮观察中都已出现。进程间共用 macOS `CLOCK_UPTIME_RAW`。每轮检查后等待 10 ms，`last_probe_interval_ms` 另计遍历和调度开销。小于观察间隔的差异不作速度结论。

## 内存与体积

每次计时终点后等待 3 秒，`memory_after_3s` 记录主进程与所有子孙进程的 RSS，并按网页 PID 或 macOS 负责进程归属补入 launchd 代管的 WebKit 服务。逐 PID 去重，保留进程名与 KiB。缺少 Electron Renderer 或 WebKit 的 WebContent、GPU、Networking 任一服务时，列出 `missing_roles` 并只给出 `observed_rss_kib`。核对逐进程清单后再报告总计。RSS 可能重复计算共享页，这是固定时点的进程总和，不能等同独占物理内存或峰值。

`size` 用 `du -Aks` 和 `du -ks` 统计整个应用包逻辑体积和分配空间，单位 KiB。APFS 克隆共享块，分配空间不能当作新增占用。缺包、权限不足、目标资料不符、未检测到控件和回放失败均不得补零或用其他测量替代。
