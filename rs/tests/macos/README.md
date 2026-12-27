# 签名应用的辅助功能验收

用 macOS 自带的 Swift、AX 和 lsof 检查当前工作树中的 Neutron Studio RS。辅助功能驱动 `rs-ax` 不安装或启动应用，不申请权限，不发送全局按键，不读剪贴板。请仅在隔离资料中使用公开测试内容，控件树会显示可见消息的部分文本。不要通过命令行输入凭据。

## 构建与定位

从包含 `rs/` 的工作树根目录执行。Swift 源码路径必须为绝对路径，驱动据此定位工作树。

```zsh
source .context/env.sh
mkdir -p "$TMPDIR"
xcrun swiftc -target arm64-apple-macosx14 -warnings-as-errors \
  -module-cache-path "$TMPDIR/ax-cache" -o .context/rs-ax "$PWD/rs/tests/macos/ax.swift"
xcrun swiftc -target arm64-apple-macosx14 -warnings-as-errors \
  -module-cache-path "$TMPDIR/ax-cache" -o .context/rs-launch "$PWD/rs/tests/macos/launch.swift"
.context/rs-ax trust
```

若系统未允许访问，则停在权限检查，不会弹出授权窗口。请先按打包流程验证签名。首次验收时创建隔离资料目录并预检。已有后台实例时沿用它的 `NEUTRON_RS_DATA_DIR` 和 PID，跳过启动。

```zsh
export NEUTRON_RS_BACKGROUND=1
export NEUTRON_RS_DATA_DIR="$(mktemp -d "$PWD/.context/ax-profile.XXXXXXXX")"
.context/rs-launch check
```

预检和启动都会向标准错误输出所选方式。只有系统的 `sandbox_check` 明确报告当前进程无沙箱时，才使用 `mode=workspace`，通过 NSWorkspace 创建独立实例并要求不激活。处于沙箱内、系统缺少此符号或结果不确定时，使用 `mode=direct` 直接执行包内程序，继承调用方的沙箱限制。启动失败后不会换一种方式重试。

预检通过后，在同一个 zsh 中启动。两种方式都会显式指定资料、主目录和临时目录。启动器核对应用身份，确认目标进程持有指定资料库的独占锁、处于 Accessory 模式且未激活后，才输出应用 PID。后台窗口仍可能可见。

```zsh
coproc .context/rs-launch run
launcher=$!
read -p -t 20 p && print -r -- "$p"
```

未读到 PID 时停止操作并检查启动器的错误输出。验收结束后向启动器发送 `kill -TERM "$launcher"`，再执行 `wait "$launcher"`。观察到应用激活时启动器会请求退出并返回 2，启动失败或直启进程异常退出时返回 1。返回 0 表示已核对目标并观察到其退出，期间未观察到激活。NSWorkspace 不提供应用退出码，日志会标明 `status=unavailable`。

启动器先请求应用正常退出。6 秒后仍未退出时，仅在原进程身份、资料锁和后台状态均能确认的情况下发送一次 SIGTERM。12 秒仍未确认退出时保留资料和错误记录。任何一次超时均按失败处理。可用 `python3 -B rs/tests/macos/launch_test.py` 离线检查退出与身份变更场景。

## 离线运行和重新加载

在未启动 RS 的情况下运行 `python3 -B rs/tests/macos/renderer/offline_cold.py --check` 可检查隔离环境和出站限制。使用 `--run` 时，签名应用主进程在禁止出站的沙盒中启动，从代码块运行公开排列计数，执行「显示 → 重新加载」，再运行同一段代码。两次均应得到 120，话题和消息不变。沙盒只覆盖应用及继承规则的子进程，无法证明独立系统服务的网络状态。使用 `--reload-only` 可单独核对重载。

等主窗口加载完成后执行 `.context/rs-ax "$p" tree`。驱动核对程序标识、包与可执行文件路径、该 PID 打开的 `neutron.sqlite3.lock` 和主窗口归属。拒绝其他目录、符号链接重定向和系统面板。重启复测请保留资料目录，更新 PID。

## 操作

先用 `tree` 查看实际角色、名称、位置、尺寸和状态，再逐项操作。名称须精确匹配。同名时在命令末尾附加从 1 开始的序号。以下命令示例按页面状态选用。

```zsh
.context/rs-ax "$p" tree AXButton
.context/rs-ax "$p" press AXButton=新建助手
.context/rs-ax "$p" set AXTextField=助手名称 数学家
.context/rs-ax "$p" tree 创建
.context/rs-ax "$p" press AXButton=创建
printf %s '在 5 × 5 方格中，每行每列各留一个空格。' | .context/rs-ax "$p" set AXTextArea=消息 -
.context/rs-ax "$p" tree 发送
.context/rs-ax "$p" menu 搜索消息…
.context/rs-ax "$p" resize 560 480
.context/rs-ax "$p" tree AXWindow
.context/rs-ax "$p" resize 1160 780
.context/rs-ax "$p" scroll AXButton=复制代码 1
```

- `set` 使用 AXValue，`replace` 通过 AXSelectedTextRange 选中全文，再用 AXSelectedText 替换。两者都回读文本。需结合“创建”或“发送”按钮是否变为可用来确认界面响应。
- `focus` 设置 AXFocused。`select` 适用于支持 AXSelected 的选项。`press` 执行 AXPress。`scroll` 要求目标支持 AXScrollToVisible。控件不支持时会报告 AX 错误，不会重试点击。
- `menu` 支持 RS 的设置、新建话题、搜索、侧栏和“退出 Neutron Studio RS”。退出前请确认隔离窗口的任务已完成。菜单操作无法证明对应快捷键可用。几何位置也无法证明视觉主题与遮挡正确。
- `tree` 省略安全输入框和钥匙串管理组，不展示可编辑框的值。指定操作序号时会在命中后停止遍历。控件匹配限定在指定主窗口的 WebKit 子树。文件选择面板不在范围内。

## 原生窗口截图

只对公开的合成资料截图。PNG 保留窗口内所有可见内容，包括 `tree` 省略的区域。截取前确保没有私人信息或凭据。输出目录须预先建在工作树的 `.context/` 下。

```zsh
mkdir -p "$PWD/.context/rs-notes/compare/rs"
.context/rs-ax "$p" hover AXButton=编辑消息 1
.context/rs-ax "$p" capture "$PWD/.context/rs-notes/compare/rs/hover-user-light-1160.png"
.context/rs-ax "$p" hover-title
```

驱动先静默检查 macOS 截图权限，用测试机的 HIServices 符号 `_AXUIElementGetWindow` 读取已验证的 RS 主窗口编号。它仅向 Core Graphics 查询该窗口的进程与尺寸，再执行系统命令 `screencapture -x -o -a -l`。单窗口图不含阴影、附属窗口或独立原生菜单。驱动校验截图宽高与窗口逻辑尺寸使用相同的整数倍率，成功后原子替换同名 PNG。标准输出为 JSON，包含窗口点数 `viewport`、实际像素数 `pixels`、倍率 `scale` 与窗口编号 `window`。主题、测试输入和操作效果需另行核实。

`hover` 向前台 RS 进程发送控件中心的鼠标移动事件，`hover-title` 发送标题栏位置，`escape` 发送 Escape。驱动只调用 `postToPid`，不会激活应用或请求新权限。事件发出后请用截图或控件树确认结果。`choose 'AXPopUpButton=GPT-6.3 Astra 推理档位' Pro` 要求下拉框支持 AXValue 写入，并回读选中项。
