# Neutron Studio RS

面向 Apple Silicon Mac 的本地研究客户端。主窗口直接加载 [Neutron 2.3.5 的 React 入口](../src/renderer/windows/main/entryPoint.tsx)，由 macOS 的 WKWebView 渲染。Rust 负责窗口、模型通信、对话存储、工具调度和系统服务。应用包可直接启动，无需 Chrome、Electron、Node.js、系统 Python 或开发服务器。

## 安装与首次使用

适用于 macOS 14 及以上。将签名的 `Neutron Studio RS.app` 拖入「应用程序」。原有的 Neutron Studio 可以保留。使用 Apple Development 证书构建的应用未公证，能否启动取决于本机信任与管理策略。

打开「设置 → 模型服务」，选择 OpenRouter，检查地址并保存 API 密钥。选择对话模型后即可在助手中开始新话题。模型费用由所选供应商收取。推理档位、模型自身的 Pro、协同推理和多模型并排是不同操作。GPT-6.3 Astra 在界面中显示 Pro，使用 Responses 的持续推理和时钟。

### 协作 Pro

在支持的模型上打开「更多设置 → 协作 Pro」，回到聊天输入框的响应设置，选择 Pro 档位。开始生成后，公开的阶段摘要依次出现在同一个 Reasoning 面板中。正文开始时面板默认收起，点击 Reasoned 可以回看摘要。推理时间从第一段公开摘要出现时起算，推理 Token 数前的「≈」表示估计值。

各路探索和最终汇总使用当前模型。阶段摘要单独调用「设置 → 默认模型」中的快速模型，未指定时使用默认聊天模型。快速模型与当前模型可能属于不同的供应商。单段摘要最多输出 480 个 Token，显式设置的更小上限仍然生效。调用多个模型或多个阶段可能产生多笔费用。

要查看候选结论、依据、失败原因和分项用量，在「设置 → 通用 → 开发者选项」打开「Pro 分支视图」。此选项默认关闭，可以独立于开发者模式使用。切换后对已有分支记录立即生效，不重新提交问题。旧版只读记录只显示已有内容。

在助手名称处打开「编辑助手 → MCP」，启用 `@neutron/python` 可让模型提出 Python 调用。核对代码后选择允许或拒绝。需要直接运行代码块时，在「设置 → 外观 → 代码执行」开启运行按钮并设置超时。Python Worker 内置标准库、NumPy、SymPy 和 Matplotlib。外部 stdio 服务需要自行安装它依赖的可执行程序。

停止后可以在原回答继续生成。重新生成会保留原回答并建立同级分支。工具结果尚未确认时应先核实外部操作状态，避免重复执行。

从「对话 → 快捷助手…」打开独立窗口。窗口可以置顶。启用快捷助手和相应快捷键后，可以从其他应用唤起。剪贴板预览默认关闭，开启后只在主动唤起时读取。隐藏窗口后可以接着聊，点击「保存到话题」才会写入本机资料。「结束临时会话」会释放本次临时对话。

### 搜索和外部工具

「设置 → 内置工具 → 网络搜索」中可选择模型内置搜索，或分别授权客户端搜索、网页抓取和备用服务。联网查询可能将关键词或网页地址发送到所选服务。更换目标地址后要重新确认。

在 MCP 设置中，点击服务名查看详情，右侧开关独立控制连接。支持标准输入输出、流式 HTTP 和旧版 SSE。安装链接及 DXT、MCPB 包需预览确认，导入后默认停用。只启用可信程序。已启用的服务可在应用启动时连接。MCP 应用卡片在本机沙盒显示，依赖外部网络的内容可能不可用。

## 资料和隐私

- 应用标识为 `com.proton1917.neutronstudio.rs`。资料默认在 `~/Library/Application Support/com.proton1917.neutronstudio.rs/`。SQLite 库名为 `neutron.sqlite3`。
- 模型密钥和自定义请求头按端点保存在 RS 专用的 macOS 钥匙串中。密钥默认隐藏，只有手动选择显示或复制时才读取原文。替换端点地址后要重新配置凭据。
- 手动配置的 MCP 请求头和环境变量也保存在专用钥匙串中。修改服务地址或启动命令后需重新填写。连接配置变更后请重新发现工具并核对授权。
- 从「文件 → 旧版资料与导入…」查看旧版助手、话题、分支和工具记录。点击文件名可预览受管图片、PDF、文本和 DOCX 正文。选择话题中的「导入并继续」后，所有分支复制到 RS，当前分支在主聊天中打开。也可以按助手或全部导入。
- Word 文档会保留 DOCX 原件，导入后可从消息或文件库预览并另存。内置 Word 预览上限为 25 MiB。默认发送文件名和提取的正文。对支持相应输入的模型，发送前可以选择「保留版式的 PDF」或「按页发送图片」，保留嵌图、公式和表格。PDF 使用整页图片，本机排版可能与 Word 换行、分页不同。图文输入可能增加模型费用。后续对话沿用当时的选择。旧消息如需改用图文，可以编辑重发，在新分支选择发送方式。
- DOCX 文本提取上限为 16 MiB，排版每份最多 100 页，每次排版结果合计最多 100 MiB。加密文档、宏、外部嵌入资源和部分图表可能无法转换。
- 旧版数据库保持只读。浏览仅显示已写回的数据。导入会在隔离副本中读取写入日志已提交的内容。旧版仍在写入时，请在保存完成后重试。重复导入已存在的话题时保留 RS 当前内容和分支。两版之后各自保存新消息。导入不会复制模型凭据或自动授予工具权限。
- 旧记录保留原模型标识。若原模型未在 RS 配置，发送新问题前请核对选择器中的模型。缺失文件、受管目录外的路径或不支持的附件会在消息中标明。新消息附件合计最多 100 MiB，实际发送还受模型和供应商限制。未发出的草稿仅在当前进程保留。
- 「设置 → 数据 → 导入旧版 ZIP」支持 Neutron Studio 2.3.5 制作的 v7 完整和精简备份。会合并助手、话题、分支、消息及可读取的受管附件。已有话题不会被覆盖。完整备份包含更多文件，如有多个版本，请优先选用完整备份。精简备份未包含的附件不能靠重复导入同一话题补齐。
- 「设置 → 数据」可导出和恢复 RS 的 .nsrs 备份、查看恢复点，以及手动使用 WebDAV、坚果云和 S3 兼容存储。恢复和导入旧版 ZIP 前会保留本地恢复点，最近两份可用。备份内的对话和文件是明文，请妥善保管。模型凭据、服务配置和设备权限不随备份迁移。
- 可在数据页切换目录、清缓存或重置。更换资料目录后需重新配置凭据。Markdown 和 Obsidian 的导出目录可在设置中授权或撤销。Word 导出可保留可编辑公式及本机图片，无法转换的公式保留源文。
- 完整知识库、独立本地语音和 OCR、统一网关、旧资料双向同步及其他操作系统不在此版本的功能范围内。

## 从源码构建

需要 Apple Silicon、Xcode 及其命令行工具、Rust 2024 版工具链、Node.js 24.21.0、pnpm 12.6.0 和 npm。命令均从包含 `rs/` 的仓库或源码包根目录运行。根目录沿用原版工作区的锁文件，RS 的 Tauri 工具和 Pyodide 单独锁定。

```zsh
source .context/env.sh
pnpm install --frozen-lockfile --ignore-scripts
node scripts/validation/postinstall.mjs
npm --prefix rs ci
npm --prefix rs run build
cargo test --manifest-path rs/Cargo.toml --locked --workspace
npm --prefix rs test
```

源码包附带相对路径的 `.context/env.sh`。Git 工作树可执行 `source rs/scripts/environment.zsh` 初始化相同的构建目录。首次构建需要下载锁定的依赖和 Python wheel。离线复建需要预置 npm、pnpm 和 Cargo 缓存，并将对应版本的 wheel 放入 `rs/public/python/`。这些文件已经嵌入应用包。

本机具备有效的 Apple Development 证书和私钥时，可用以下命令构建签名应用。存在多个证书时，先把所选证书的完整名称设为 `APPLE_SIGNING_IDENTITY`。

```zsh
npm --prefix rs run package:mac
zsh rs/scripts/check-app.zsh
node rs/scripts/source-archive.mjs
```

输出位于 `rs/target/release/bundle/macos/Neutron Studio RS.app` 和 `.context/release/`。打包会验证架构、嵌入资源、开发签名、强化运行时和异路径副本。该命令不会安装应用。

## 运行与验收

日常开发可以在设置独立资料目录后运行 `npm --prefix rs run tauri -- dev`。测试时将 `NEUTRON_RS_DATA_DIR` 设为隔离目录的绝对路径。此模式使用非持久 WebKit 存储，旧资料入口只读取隔离目录内的 `CherryStudio/Data/cherrystudio.sqlite`。

- [本机协议回放](tests/loopback/README.md) 用可控的本地服务验证 SSE 分片、断流、到期、停止、重试、审批和用量。
- [签名应用操作](tests/macos/renderer/README.md) 使用独立样本，核对原版入口、点击、存储和进程重开。
- [同机性能测量](tests/performance/README.md) 分开记录启动、响应、内存、长话题切换和包体积。

## 源码结构

| 路径 | 职责 |
| --- | --- |
| `src/renderer`、`packages/ui`、`src/shared` | 原版界面、组件、主题、数据契约和交互 |
| `vite.rs.config.ts` | 原版主窗口与本地 WKWebView 资源的生产构建 |
| `rs/bridge` | React 数据、偏好、消息增量、系统事件与 Tauri 命令之间的适配 |
| `rs/core` | 对话树、协议编解码、传输、恢复、Pro、MCP、Python 和只读旧库 |
| `rs/src-tauri` | 窗口、菜单、文件授权、应用生命周期及原生命令 |
| `rs/src` | 共享消息类型、离线 Worker、附件解析和只读浏览组件 |

授权许可见 [LICENSE](../LICENSE)。
