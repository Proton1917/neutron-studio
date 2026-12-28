"""原版 React 控件。静态资料只读展示，操作都经目标 PID 的 rs-ax。"""

from contextlib import contextmanager
import json
from pathlib import Path
import re
from tempfile import TemporaryDirectory
import time

from chat import frame
from frame_check import measure, relative
from driver import Missing
from electron import model_id
from evidence import HOME, IDS
import mcp_panels
import message_actions
from sample import ASTRA, FLASH, MODELS, QUESTION, THINKING, TOPICS

THOUGHT = "AXButton=Thought (3 tokens)"
TOOLS = "AXButton=Tools 1 次工具调用"
REASONING = "=~" + THINKING[:8]
SEARCH = "AXComboBox=搜索对话、任务、助手、智能体、知识库..."
MODEL = "AXTextField=搜索模型..."
PICKER = "AXPopUpButton=已选模型"
SPEED = "AXPopUpButton=响应设置"
ROUTED_ASTRA = ASTRA["name"] + " · OpenRouter"
TOPIC_MARKERS = {
    "empty": ("AXButton=发送",),
    "math": (THOUGHT, "=~7 个矩形", "=~一组最优排列", "AXButton=34 Tokens", "AXStaticText=π", "AXStaticText=R"),
    "markdown": ("=~计算过程", "=~每个矩形内不能有空格", "=~非空格数"),
    "branches": ("AXCheckBox=分支管理", "=~分支"),
    "long": ("=~第 48 轮",),
    "parallel": ("=~2 是偶素数", "=~它只有两个正因数"),
    "stopped": ("=~此时新增的矩形", "AXButton=继续生成"),
    "error": ("=~连接中断",),
    "code": ("AXStaticText=from itertools import permutations", "AXStaticText=print(count)"),
    "tool": (TOOLS, "AXStaticText=120"),
    "rejected": ("=~已取消这次计算",),
    "attachments": ("=~01", "=~03", "=~甲行", "=~乙行"),
}
GROUPS = [
    ("math", "reasoning", "sidebar-hidden"),
    ("branches", "branch-prev"),
    ("long", "long-scroll"),
    ("tool", "tool-open"),
    ("assistants", "assistant-new"),
    ("assistant-edit",),
    ("topic-edit",),
    ("archive",),
    ("code",),
    message_actions.KEYS,
    ("draft", "draft-multiline"),
    ("search", "search-results", "search-empty"),
    ("models", "models-search", "models-none", "models-multi"),
    ("models-pro", "models-astra"),
    ("settings", "settings-provider", "settings-proxy", "mcp", "mcp-stdio"),
    mcp_panels.KEYS,
]
GROUPS += [(key,) for key in TOPIC_MARKERS if not any(key in g for g in GROUPS)]
HOVER = ("usage", "hover-user", "hover-assistant")
GROUPS.extend((key,) for key in HOVER)
AUTOMATIC = {k for group in GROUPS for k in group}


def control(ui, label, roles=("AXButton", "AXCheckBox", "AXRadioButton", "AXPopUpButton",
                              "AXListBoxOption", "AXLink", "AXMenuItem", "AXStaticText", "AXGroup")):
    candidates = [role + "=" + label if label else role for role in roles]
    ui.wait(condition=lambda: any(ui.has(t) for t in candidates))
    return next(t for t in candidates if ui.has(t))


def click(ui, label):
    ui.press(control(ui, label))


def model_target(tree, name):
    # 同一名称可能也出现在消息头。菜单项在 AXList 下，标签后可附换行与能力标签。
    depth = None
    counts = {}
    found = []
    for line in tree.splitlines():
        indent = len(line) - len(line.lstrip())
        if depth is not None and indent <= depth:
            depth = None
        if line.lstrip().startswith("AXList "):
            depth = indent
        match = re.match(r'\s*AXStaticText ("(?:[^"\\]|\\.)*")', line)
        if match and name in match[1]:
            label = json.loads(match[1])
            counts[label] = counts.get(label, 0) + 1
            lines = label.splitlines()
            # A model without an icon exposes a separate one-letter fallback before its name.
            if depth is not None and (lines[0] == name or len(lines)>1 and lines[0]==name[:1] and lines[1]==name):
                found.append(("AXStaticText=" + label, counts[label]))
    if len(found) != 1:
        raise Missing(f"模型菜单中 {name} 命中 {len(found)} 项。")
    return found[0]


def choose_model(ui, name):
    ui.wait(PICKER)
    if not ui.has(MODEL):
        ui.press(PICKER)
    ui.wait(MODEL, "AXList")
    def available():
        try:
            model_target(ui.tree, name)
            return True
        except Missing:
            return False
    if not available():
        # 多模型联调时原版虚拟列表会卸载当前可见区之外的行。
        enter_text(ui, MODEL, name)
        ui.wait(MODEL, "AXList", condition=available)
    ui.press(*model_target(ui.tree, name))
    ui.wait(PICKER, absent=(MODEL,))


def hover_message(ui, role, shot):
    ui.ax("hover-title")
    time.sleep(.25)
    ui.wait("AXButton=编辑", "AXStaticText=" + FLASH["name"])
    dates = [line for line in ui.lines("AXStaticText") if re.search(r'"\d\d/\d\d \d\d:\d\d"', line)]
    if len(dates) != 2:
        raise Missing("未定位到同一问答的两处时间。")
    target = dates[1 if role == "assistant" else 0]
    area = relative(ui.tree, target)
    ui.folder.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=ui.folder) as work:
        before = Path(work) / "before.png"
        initial = json.loads(ui.ax("capture", before))
        if not initial.get("onscreen") or initial["pid"] != int(ui.pid):
            raise Missing("未取得目标窗口的悬停前图像。")

        def check(image, info):
            if any(initial[k] != info[k] for k in ("pid", "window", "scale", "viewport")):
                raise ValueError("悬停期间窗口或倍率发生变化。")
            if target not in ui.tree:
                raise Missing("悬停前后的消息时间位置不一致。")
            a, b = [row[0]["ink"] for row in measure([
                dict(path=str(path), scale=info["scale"], regions=[area]) for path in (before, image)
            ])]
            if b - a < 12:
                raise Missing("目标时间区域未见悬停后新增的文字。")
            info["hover"] = dict(region=area, beforeInk=a, afterInk=b)

        ui.action("hover", "AXStaticText=" + (QUESTION if role == "user" else FLASH["name"]))
        try:
            shot("hover-" + role, THOUGHT, message_actions.MORE, verify_image=check,
                 note="已比较悬停前后的消息时间区域。")
        finally:
            ui.ax("hover-title")


def dismiss(ui, marker):
    ui.wait()
    if ui.has("AXButton=Close"):
        ui.press("AXButton=Close")
    elif marker == MODEL and ui.has(PICKER):
        ui.press(PICKER)
    elif marker == "AXSlider" and ui.has(SPEED):
        ui.press(SPEED)
    elif marker == SEARCH and ui.has(SEARCH):
        enter_text(ui, SEARCH, TOPICS["math"])
        row = "AXStaticText=~矩形覆盖 数学家"
        ui.wait(row, condition=lambda: len(list(ui.lines(row))) == 1)
        ui.press(row)
    else:
        ui.ax("escape")
    ui.wait(*HOME, absent=(marker,))


@contextmanager
def settings(ui):
    ui.press("设置")
    ui.wait("AXButton=返回", "AXButton=模型服务", "AXButton=外观")
    try:
        yield
    except (Missing, ValueError):
        if not getattr(ui, "replay", True):
            folder = ui.folder / f"settings-inspection-{time.time_ns()}"
            folder.mkdir()
            (folder / "window.ax").write_text(ui.tree)
            ui.ax("capture", folder / "window.png")
        raise
    finally:
        ui.press("返回", 1)
        ui.wait(*HOME)


def prepare(ui, item):
    width, height = item["viewport"]
    size = f"AXWindow=~{width}×{height}]"
    ui.wait(*HOME)
    if not ui.has(size):
        ui.ax("resize", width, height)
    ui.wait(size, f"AXWebArea=~{width}×{height}]", *HOME)
    theme = item["theme"]
    if ui.state()["preferences"].get("ui.theme_mode") != theme:
        with settings(ui):
            ui.press("外观")
            option = "AXCheckBox=" + ("深色" if theme == "dark" else "浅色")
            ui.wait(option)
            ui.press(option)
            ui.wait(option, condition=lambda: '"1"' in next(ui.lines(option))
                    and ui.state()["preferences"].get("ui.theme_mode") == theme)


def topic(ui, key):
    row = "AXStaticText=" + TOPICS[key] + " 归档"
    if ui.has("AXCheckBox=显示侧边栏"):
        ui.press("AXCheckBox=显示侧边栏")
    ui.wait("AXCheckBox=话题")
    if '"0"' in next(ui.lines("AXCheckBox=话题")):
        ui.press("AXCheckBox=话题")
    ui.wait(row)
    if "[已选]" not in next(ui.lines(row)):
        ui.press(row)
    ui.wait(*TOPIC_MARKERS[key], PICKER, condition=lambda: ui.state()["topic"] == IDS[key], timeout=12)
    expected = ASTRA if key == "attachments" else FLASH
    if ui.state()["modelId"] != model_id(expected):
        choose_model(ui, expected["name"])
    ui.wait(SPEED, condition=lambda: ui.state()["modelId"] == model_id(expected))


def enter_text(ui, field, value):
    if field == "AXTextArea":
        # 空 TipTap 编辑器不提供可替换的 AXSelectedTextRange。
        ui.action("set", field, value=value)
        ui.wait(field)
        return
    ui.action("set", field, value=value)
    ui.wait(field, condition=lambda: any("[焦点]" in line for line in ui.lines(field)))


def draft_files(ui, items):
    """Select the three public originals once. Keep the same unsent draft for all sizes."""
    from attachments import draft_controls
    from evidence import profile, require
    from sample import FILES, originals

    require(not ui.replay and profile() == ui.db, "仅允许独立静态资料。")
    prepare(ui, dict(theme=items[0]["theme"], viewport=[1160, 780]))
    topic(ui, "math")
    field, send = "AXTextArea", "AXButton=发送"
    shortcut = "AXButton=输入快捷面板"
    ui.wait(field, send, shortcut)
    require(len(list(ui.lines(field))) == 1 and "[不可用]" in next(ui.lines(send)) and
            not draft_controls(ui.tree), "输入框已有内容。")
    before = ui.state()

    def verify():
        require(ui.state()["leaf"] == before["leaf"] and draft_controls(ui.tree) == list(FILES)
                and "[不可用]" not in next(ui.lines(send)), "草稿附件顺序或发送状态有误。")
        return {"files": list(FILES), "source": "NSOpenPanel"}

    with TemporaryDirectory(prefix="composer-", dir=ui.db.parent) as directory:
        path = Path(directory)
        for name, _, raw in originals():
            with (path / name).open("xb") as out:
                out.write(raw)
        ui.ax("check-fixtures", directory)
        ui.press(shortcut)
        pick = control(ui, "上传附件")
        require(len(list(ui.lines(pick))) == 1, "上传附件入口不唯一。")
        require(all((path / n).read_bytes() == data for n, _, data in originals()), "附件原件不符。")
        ui.press(pick)
        ui.ax("pick-fixtures", directory)
        markers = tuple("=" + name for name in FILES)
        ui.wait(*markers, send, condition=lambda: draft_controls(ui.tree) == list(FILES), timeout=12)
        try:
            for item in items:
                require(item["input"] == "、".join(FILES), "附件名称与基准不符。")
                prepare(ui, item)
                ui.take(item, field, send, *markers, topic="math", verify=verify, visible=markers,
                        note="原版拖入三份文件，RS 从输入快捷面板选择同三份文件，均未发送。")
        finally:
            ui.wait(field, send)
            verify()
            clear_draft(ui, field)
            profile()


def clear_draft(ui, field):
    try:
        enter_text(ui, field, "")
    except Missing as error:
        # Empty contenteditable may expose its placeholder as AXValue.
        if "回读输入框内容与目标值不一致" not in str(error):
            raise
    ui.wait(field, "AXStaticText=输入消息，输入 / 选择工具或操作，输入 @ 引用话题", "AXButton=发送",
            condition=lambda: len(list(ui.lines(field))) == 1 and "[不可用]" in next(ui.lines("AXButton=发送")))


def reveal_message(ui, target):
    """Keep the result above the composer even when WebKit exposes scrolled-out text."""
    def readable():
        _, top, _, _ = frame(next(ui.lines("AXWebArea")))
        edge = next(ui.lines("AXSplitter=调整输入框高度"), None) or next(ui.lines("AXTextArea"))
        _, bottom, _, _ = frame(edge)
        _, y, _, h = frame(next(ui.lines(target)))
        return top + 88 <= y and y + h <= bottom

    ui.wait(target, "AXTextArea", "AXWebArea")
    if not readable():
        matches = list(ui.lines(target))
        if len(matches) > 1 and target != "AXStaticText=120":
            raise Missing("无法唯一定位正文。")
        ui.action("scroll", target, 1 if len(matches) > 1 else None)
        ui.wait(target, "AXTextArea", condition=readable)


def collect(ui, group, items):
    if group == message_actions.KEYS:
        message_actions.collect(ui, items)
        return
    if group == mcp_panels.KEYS:
        mcp_panels.collect(ui, items)
        return
    key = group[0]
    base = key if key in TOPIC_MARKERS else "math"
    topic(ui, base)

    def shot(state, *markers, **kwargs):
        if state in items:
            ui.take(items[state], *markers, topic=base, **kwargs)

    if key == "empty":
        shot("empty", "AXButton=发送", absent=("AXButton=重新生成", THOUGHT))
    elif key == "code":
        prefs = ui.state()["preferences"]
        if prefs.get("chat.code.execution.enabled") or prefs.get("chat.code.collapsible"):
            raise Missing("原版展开代码时执行和折叠均关闭。请使用对应的展示样本。")
        reveal_message(ui, message_actions.LAST)
        shot("code", *TOPIC_MARKERS[key], visible=(message_actions.LAST,), absent=("AXButton=运行代码", "AXButton=展开"))
    elif key == "math":
        if ui.has(REASONING):
            ui.press(THOUGHT)
        shot("math", *TOPIC_MARKERS[key], absent=(REASONING,))
        if "reasoning" in items:
            ui.press(THOUGHT)
            try:
                shot("reasoning", REASONING, THOUGHT, visible=(REASONING,))
            finally:
                ui.press(THOUGHT)
                ui.wait(THOUGHT, absent=(REASONING,))
        if "sidebar-hidden" in items:
            click(ui, "隐藏侧边栏")
            try:
                shot("sidebar-hidden", "=显示侧边栏", THOUGHT, absent=("=隐藏侧边栏",))
            finally:
                click(ui, "显示侧边栏")
                ui.wait("=隐藏侧边栏")
    elif key == "usage":
        target, marker = "AXButton=34 Tokens", "AXStaticText=~缓存读取"
        hovered = False
        try:
            try:
                ui.action("hover", target)
                hovered = True
                ui.wait(marker, timeout=1)
                note = "悬停在用量数字上展开详情。"
            except Missing:
                # Radix HoverCard also opens on keyboard focus.
                ui.action("focus", target)
                ui.wait(marker)
                note = "悬停未确认，通过聚焦用量数字展开详情。"
            shot(key, "=~输入", "=~输出", marker, visible=(marker,), note=note)
        finally:
            ui.ax("focus", "AXTextArea")
            if hovered:
                ui.ax("hover-title")
            ui.wait(*HOME, absent=(marker,))
    elif key == "branches":
        from revisit import select_branch
        if ui.has("=~分支一"):
            select_branch(ui, 2)
        ui.wait("=~分支二", absent=("=~分支一",))
        current = ui.state()["leaf"]
        shot("branches", "=~分支二")
        if "branch-prev" in items:
            select_branch(ui, 1)
            ui.wait("=~分支一", condition=lambda: ui.state()["leaf"] != current)
            try:
                shot("branch-prev", "=~分支一", absent=("=~分支二",))
            finally:
                select_branch(ui, 2)
                ui.wait("=~分支二", condition=lambda: ui.state()["leaf"] == current)
    elif key == "long":
        shot("long", "=~第 48 轮")
        if "long-scroll" in items:
            click(ui, "跳转到第 24 轮对话")
            shot("long-scroll", "AXStaticText=~第 24 轮。求前", note="从右侧轮次导航定位第 24 轮。")
            click(ui, "跳转到第 48 轮对话")
    elif key == "tool":
        button = TOOLS
        if ui.has("=~python_execute"):
            ui.press(button)
        shot("tool", button, absent=("=~python_execute",))
        if "tool-open" in items:
            ui.press(button)
            try:
                ui.wait("=~python_execute")
                if not ui.has("=~permutations"):
                    ui.press("AXButton=~python_execute")
                ui.wait("=~permutations", condition=lambda: sum('"120' in line for line in ui.lines("AXStaticText")) > 1)
                reveal_message(ui, "AXStaticText=120")
                shot("tool-open", "=~python_execute", "=~permutations", "AXStaticText=120",
                     visible=("AXStaticText=120",))
            finally:
                ui.press(button)
    elif key in ("hover-user", "hover-assistant"):
        hover_message(ui, key.split("-")[1], shot)
    elif key == "assistant-edit":
        ui.press("编辑助手: 数学家")
        try:
            shot(key, "=~编辑助手", "=~提示词", "AXButton=Close")
        finally:
            dismiss(ui, "AXButton=Close")
    elif key == "topic-edit":
        name = TOPICS["math"]
        row = "AXStaticText=" + name + " 归档"
        ui.wait(row)
        ui.action("focus", row)
        ui.wait(row, condition=lambda: "[焦点]" in next(ui.lines(row)) and "[已选]" in next(ui.lines(row)))
        ui.ax("menu", "重命名话题…")
        # The listbox flattens its active inline editor into the selected option in WKWebView.
        editor = "AXStaticText=编辑对话名"
        ui.wait(editor, absent=(row,), condition=lambda: "[已选]" in next(ui.lines(editor)))
        try:
            shot(key, editor, visible=(editor,), note="选中话题后用「对话 → 重命名话题」进入行内编辑，未改名。")
        finally:
            ui.ax("focus", "AXTextArea")
            ui.wait(row)
    elif key == "archive":
        with settings(ui):
            ui.press("归档")
            shot(key, "=~已归档的证明")
    elif key == "assistants":
        ui.press("AXCheckBox=助手")
        try:
            shot("assistants", "=默认助手 更多 新对话", "=数学家 更多 新对话")
            if "assistant-new" in items:
                click(ui, "添加助手")
                click(ui, "新建助手")
                try:
                    shot("assistant-new", "AXButton=手动创建", "AXButton=自动创建")
                finally:
                    dismiss(ui, "AXButton=手动创建")
        finally:
            ui.press("AXCheckBox=话题")
            ui.wait("AXTextField=搜索对话...")
    elif key == "draft":
        field = control(ui, "", ("AXTextArea",))
        if "[不可用]" not in next(ui.lines("AXButton=发送"), ""):
            raise Missing("当前输入框已有未发送内容。")
        try:
            for name in group:
                if name in items:
                    enter_text(ui, field, items[name]["input"])
                    ui.wait("AXButton=发送", condition=lambda: "[不可用]" not in next(ui.lines("AXButton=发送")))
                    lines = tuple("AXStaticText=~" + text for text in items[name]["input"].splitlines())
                    shot(name, field, "AXButton=发送", visible=lines if all(map(ui.has, lines)) else (field,))
        finally:
            clear_draft(ui, field)
    elif key == "search":
        ui.press("打开全局搜索")
        field = SEARCH
        ui.wait(field, condition=lambda: "[焦点]" in next(ui.lines(field)))
        try:
            shot("search", field, "=~矩形覆盖")
            if "search-results" in items:
                enter_text(ui, field, items["search-results"]["input"])
                shot("search-results", field, "=~矩形覆盖", "=~最少矩形数", "=~对话消息")
            if "search-empty" in items:
                enter_text(ui, field, items["search-empty"]["input"])
                shot("search-empty", field, "=无结果")
        finally:
            dismiss(ui, field)
    elif key == "models":
        ui.press(PICKER)
        field = MODEL
        ui.wait(field, "AXList", "AXCheckBox=多选")
        try:
            shot("models", field, "=~GPT-6.3 Astra")
            if "models-multi" in items:
                multi = "AXCheckBox=多选"
                if '"0"' not in next(ui.lines(multi)):
                    raise Missing("多选已开启，保留现有选择。")
                ui.press(multi)
                try:
                    ui.wait(multi, condition=lambda: '"1"' in next(ui.lines(multi)))
                    ui.press(*model_target(ui.tree, ROUTED_ASTRA))
                    ui.wait(condition=lambda: all(any("[已选]" in line for line in ui.lines("AXStaticText=~" + name))
                                                for name in (FLASH["name"], ROUTED_ASTRA)))
                    shot("models-multi", field, multi, "=~" + ROUTED_ASTRA, note="已选 OpenRouter 两个模型，未发送。")
                finally:
                    ui.press(multi)
                    ui.wait(multi, condition=lambda: '"0"' in next(ui.lines(multi)))
            if "models-search" in items:
                enter_text(ui, field, items["models-search"]["input"])
                shot("models-search", field, "=~GPT-6.3 Astra", absent=("=~Claude Sonnet",))
            if "models-none" in items:
                enter_text(ui, field, items["models-none"]["input"])
                shot("models-none", field, "=无可用模型")
        finally:
            dismiss(ui, field)
    elif key == "models-pro":
        from protocol_flows import set_pro
        if "models-pro" in items:
            ui.press(SPEED)
            try:
                shot("models-pro", "AXSlider", "=~强度", note="查看 Flash 的档位，保留当前默认值。")
            finally:
                dismiss(ui, "AXSlider")
        if "models-astra" in items:
            routed = next(m for m in MODELS if m["id"] == "router-astra")
            choose_model(ui, ROUTED_ASTRA)
            ui.wait(SPEED, condition=lambda: ui.state()["modelId"] == model_id(routed))
            set_pro(ui, True, lambda: shot("models-astra", "AXSlider", "=~Pro", note="选择 OpenRouter 的 Astra Pro，未发送。"))
            ui.wait(SPEED, absent=("AXSlider",))
            set_pro(ui, False)
            choose_model(ui, FLASH["name"])
            ui.wait(SPEED, condition=lambda: ui.state()["modelId"] == model_id(FLASH))
    elif key == "settings":
        with settings(ui):
            click(ui, "模型服务")
            if "settings" in items:
                # The 2.3.5 reference kept the last selected provider for all but its first frame.
                name = "硅基流动" if items["settings"]["slug"] == "settings-light-1160" else "OpenRouter"
                heading = "AXHeading=~" + name
                ui.wait("AXButton=" + name)
                if not ui.has(heading):
                    ui.press("AXButton=" + name)
                ui.wait(heading, "=~API 地址")
                note = f"选择{name}。仅 RS 窄窗。" if items["settings"]["viewport"][0] == 560 else f"与旧版参考图同选{name}。"
                shot("settings", "=~API 地址", heading, note=note)
            if "settings-provider" in items:
                ui.wait("AXButton=OpenRouter")
                if not ui.has("AXHeading=~OpenRouter"):
                    ui.press("AXButton=OpenRouter")
                page = ("AXHeading=~OpenRouter", "=~API 地址", "AXButton=deepseek", "AXButton=openai")
                flash, astra = "AXStaticText=~DeepSeek Flash 1214", "AXStaticText=~GPT-6.3 Astra"
                ui.wait(*page, flash, astra)
                for group, model, other in (("deepseek", flash, astra), ("openai", astra, flash)):
                    ui.press("AXButton=" + group)
                    ui.wait(*page, other, absent=(model,))
                    ui.press("AXButton=" + group)
                    ui.wait(*page, flash, astra)
                from evidence import profile
                profile()
                shot("settings-provider", *page, flash, astra, note="逐组折叠和展开后，两项模型均保留。")
            if "settings-proxy" in items:
                click(ui, "通用")
                shot("settings-proxy", "=~系统代理")
            if "mcp" in items or "mcp-stdio" in items:
                ui.press("ModelContextProtocol MCP")
                shot("mcp", "AXButton=搜索 MCP 服务器", "AXPopUpButton=添加", "AXStaticText=未配置服务器")
                if "mcp-stdio" in items:
                    click(ui, "添加")
                    click(ui, "快速创建")
                    try:
                        shot("mcp-stdio", "=~stdio", "=~命令")
                    finally:
                        ui.press("取消")
                        ui.wait("=返回")
    else:
        shot(key, *TOPIC_MARKERS[key])
