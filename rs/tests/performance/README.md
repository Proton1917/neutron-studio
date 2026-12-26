# Neutron Studio 2.3.5 与 RS 同机测量

`probe.swift` 只观察已指定的测试进程。`run-rs.py` 会启动本工作树的 RS 签名包并操作测试窗口。回放仅监听本机。普通运行不依赖这些测试文件。

## RS 自动测量

从工作树根目录编译 [后台启动器](../macos/launch.swift) 并运行预检。已有本工作树的最新启动器时可跳过编译。默认只核对 Apple 签名、arm64 架构、Swift 驱动、启动器、辅助功能权限、隔离设置和应用包体积，不打开窗口或监听端口。

```zsh
export TMPDIR="$PWD/.context/tmp"
mkdir -p "$TMPDIR"
xcrun swiftc -target arm64-apple-macosx14 -warnings-as-errors \
  -module-cache-path "$TMPDIR/bench-cache" -o .context/rs-launch "$PWD/rs/tests/macos/launch.swift"
python3 -B rs/tests/performance/run-rs.py --check
```

执行 `python3 -B rs/tests/performance/run-rs.py --run` 会通过后台启动器启动一次签名应用。请使用已支持 `NEUTRON_RS_BACKGROUND=1` 的测试包。此模式配合独立资料目录使用，窗口放在普通窗口之下，仍可能显示在桌面上。启动器只观察本次返回的目标进程，在 `launch.log` 中记录该进程的激活和退出状态。脚本在计时终点发现应用到了前台会停止，启动器报告任何激活也会将本批作废。需要已有的辅助功能权限和空闲端口 18935，窗口可见时需要截图权限，不请求新权限。`--runs` 仅控制热调用取样次数。

脚本在 `.context/tmp/` 下新建独立的用户目录、临时目录和测试资料。它通过 [seed.py](../compare/fixtures/seed.py) 写入唯一的本机直连模型，核对默认助手、浅色主题和 1160 × 780 网页区域。单次冷启动含首次建库，标为 `fresh_profile`。随后在同一个窗口预热一次，另测 5 轮。每轮用 [辅助功能驱动](../macos/README.md) 填入题目、按下发送、核对本机回放和成功保存的消息数。第二轮起先按下「新对话」。脚本退出时关闭自己启动的进程并清除测试资料。

每批在 `.context/rs-notes/performance/rs-<UTC时间>/` 保留包信息和逐次 JSONL。观察到屏幕上的主窗口时再保存初始空窗口和末次回答截图。所有轮次均完成且程序修改时间未变才生成 `medians.json`，注明每组样本数。预热行标有 `warmup: true`，不参加中位数。逐行 `frames` 分开记录原生窗口和网页尺寸。若冷启动的网页尺寸不符，保留初始实测值，标记 `viewport_matched: false`，热测前才调整并核实尺寸。RS 的 `press_to_request_ms`、`press_to_body_ms` 和 `press_to_done_ms` 从驱动发出 AXPress 前一刻起算，分别量到本机请求解析、正文首次出现和本轮完成。原版与 RS 的比较统一使用下文的 `latency_ms`。

指定 `NEUTRON_RS_AX_ONLY=1` 可关闭截图。无法截图或关闭截图时，仅保留公开测试资料的控件树，并标记 `screenshot: false`。此时不能确认视觉效果。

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

建议每版在同一进程中取五次热调用，保留原始值及中位数。冷启动按实际启动次数与建库情况分别报告。旧版若使用 Inspector，需注明等待首行断点与设置隔离路径等时间，无法直接推算日常启动耗时。窗口隐藏时只能报告能观察到的控件时序，不能据此推断首屏绘制耗时。关闭其他测试实例，避开打包构建和休眠。用 `target` 指定 `rs` 或 `2.3.5`，`profile` 为上表中的绝对路径，`pid` 为测试应用主进程 PID。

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
