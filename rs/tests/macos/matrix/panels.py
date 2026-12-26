"""走标题栏、工具栏、搜索、模型和设置入口，保留原消息及模型配置。"""

import stdio
from chat import show_math
from driver import Missing
from sample import FILES, FLASH, INPUT as SAMPLES, MODELS, TOPICS, originals

INPUT = "AXTextArea=消息"
FIND = "搜索所有话题和消息"
MODEL_FIND = "AXTextField=搜索模型"
ASTRA = next(model for model in MODELS if model["id"] == "router-astra")


def drafts(ui):
    ui.wait("AXButton=发送")
    if ui.has("AXButton=~移除 ") or "[不可用]" not in next(ui.lines("AXButton=发送")):
        raise Missing("「矩形覆盖」已有未发送的内容，保留原草稿。")
    try:
        for key in ("draft", "draft-multiline"):
            if key not in ui.todo:
                continue
            ui.fill(INPUT, ui.items[key]["input"])
            ui.wait("AXButton=发送", condition=lambda: "[不可用]" not in next(ui.lines("AXButton=发送"))
                    and len(list(ui.lines("AXStaticText=~ Tokens"))) >= 2)
            ui.shot(key)
    finally:
        ui.fill(INPUT, "")
        ui.wait("AXButton=发送", condition=lambda: "[不可用]" in next(ui.lines("AXButton=发送")))


def pending_files(ui, wait_files):
    expected = ["AXButton=移除 " + name for name in FILES]
    if wait_files and not ui.has("AXButton=~移除 "):
        for name, _, data in originals():
            path = SAMPLES / name
            if path.resolve() != path or not path.is_file() or path.read_bytes() != data:
                raise Missing("公开样本目录中的附件不存在或与旧版样本不符。")
        try:
            input(f"等待向 PID {ui.pid} 的「矩形覆盖」输入框一次拖入 {SAMPLES} 中的 01.txt、02.png、03.pdf。"
                  "请勿发送，添加后在此按回车。")
        except EOFError:
            raise Missing("未确认添加附件。") from None
        ui.wait("AXGroup=矩形覆盖", *expected)
    if not all(ui.has(t) for t in expected):
        raise Missing("「矩形覆盖」未保留 01.txt、02.png、03.pdf 三份未发送附件。未打开系统面板。")
    ui.wait(*expected, "AXButton=提取文字", "AXButton=发送", "=~不支持 PDF 原件", absent=("=~读取中…",))
    actual = [line for line in ui.lines("AXButton=~移除 ") if "移除 " in line]
    if len(actual) != len(expected) or not all(name in line for name, line in zip(FILES, actual)):
        raise Missing("未发送附件的顺序与公开样本不符。")
    if "[不可用]" not in next(ui.lines("AXButton=发送")):
        raise Missing("不支持 PDF 原件时仍可发送。")
    ui.shot("draft-files", "复用同一份未发送草稿，顺序已核实。当前模型不支持 PDF 原件，发送已禁用。")


def model_search(ui):
    with ui.popup("选择模型", MODEL_FIND):
        ui.shot("models")
        if "models-search" in ui.todo:
            ui.fill(MODEL_FIND, ui.items["models-search"]["input"])
            ui.wait("=" + ASTRA["name"], absent=("=" + FLASH["name"],))
            ui.shot("models-search")
        if "models-none" in ui.todo:
            ui.fill(MODEL_FIND, ui.items["models-none"]["input"])
            ui.wait("=~未找到匹配的模型")
            ui.shot("models-none")


def choose_model(ui, key):
    if key == "models-multi":
        with ui.popup("选择模型", MODEL_FIND):
            ui.action("press", "多选")
            ui.wait("=~并排回答将分别计费")
            ui.action("press", ASTRA["name"])
            try:
                ui.wait(condition=lambda: all(
                    any("[已选]" in line for line in ui.lines("=" + model["name"])) for model in (FLASH, ASTRA)))
                ui.shot(key, "同时选中 OpenRouter 的 DeepSeek Flash 1214 和 GPT-6.3 Astra，未发送。")
            finally:
                ui.action("press", "多选")
                ui.wait(absent=("=~并排回答将分别计费",))
        return
    astra = key == "models-astra"
    if astra:
        with ui.popup("选择模型", MODEL_FIND):
            ui.action("press", ASTRA["name"])
            ui.wait("AXTextArea=消息")
    try:
        model = ASTRA if astra else FLASH
        with ui.popup("响应设置", "AXSlider=" + model["name"] + " 推理档位"):
            button = "Pro" if astra else "多路径协同"
            ui.action("press", button)
            try:
                if astra:
                    ui.wait("=~模型自身的 Pro 与协同不能同时启用")
                else:
                    ui.wait(condition=lambda: any('"1"' in line for line in ui.lines("=" + button)))
                ui.shot(key, "OpenRouter 的 GPT-6.3 Astra，选择 Pro，未发送。" if astra else
                        "DeepSeek Flash 1214 开启多路径协同，未发送。")
            finally:
                ui.action("press", "默认" if astra else button)
    finally:
        if astra:
            with ui.popup("选择模型", MODEL_FIND):
                ui.action("press", FLASH["name"])
                ui.wait("AXTextArea=消息")


def search(ui):
    with ui.popup("搜索消息", "=" + FIND):
        ui.wait(condition=lambda: any("[焦点]" in line for line in ui.lines("=" + FIND)))
        ui.shot("search")
        if "search-results" in ui.todo:
            ui.fill(FIND, ui.items["search-results"]["input"])
            ui.wait("=~矩形覆盖", "=~最少矩形数", absent=("=~加载中",))
            ui.shot("search-results")
        if "search-empty" in ui.todo:
            ui.fill(FIND, ui.items["search-empty"]["input"])
            ui.wait("=无结果")
            ui.shot("search-empty")


def archive(ui):
    ui.press("AXCheckBox=已归档")
    try:
        ui.wait("AXButton=" + TOPICS["archive"])
        ui.shot("archive", "从话题页签右上角的归档按钮进入，未恢复或修改话题。")
    finally:
        ui.press("AXCheckBox=已归档")
        ui.wait("AXButton=矩形覆盖")


def assistants(ui):
    ui.press("AXRadioButton=助手")
    try:
        ui.wait("=数学家", "=默认助手")
        ui.shot("assistants")
        if "assistant-new" in ui.todo:
            with ui.dialog("新建助手", "AXButton=创建"):
                ui.shot("assistant-new")
    finally:
        ui.press("AXRadioButton=话题")
        ui.wait("AXButton=矩形覆盖")


def topic_edit(ui):
    with ui.dialog("管理话题「矩形覆盖」", "AXButton=归档", "AXButton=保存"):
        ui.shot("topic-edit", "通过该话题的管理按钮打开编辑窗口，未保存。")


def assistant_edit(ui):
    with ui.dialog("编辑助手: 数学家", "AXButton=保存"):
        ui.shot("assistant-edit", "点击模型选择左侧的数学家。")


def settings(ui):
    with ui.dialog("设置", "AXButton=模型服务", "AXButton=通用"):
        ui.shot("settings")
        if "settings-provider" in ui.todo:
            ui.press("模型服务")
            ui.wait("AXButton=OpenRouter")
            ui.press("OpenRouter")
            ui.wait("=~DeepSeek Flash 1214")
            ui.shot("settings-provider")
        if "settings-proxy" in ui.todo:
            ui.press("通用")
            ui.wait("=~系统代理")
            ui.shot("settings-proxy")


def run(ui, attempt):
    if not any(ui.items[k]["group"] in {"输入与附件", "模型选择", "助手与话题", "设置"}
               for k in ui.todo if k != "attachments"):
        return
    show_math(ui)
    attempt(["draft", "draft-multiline"], lambda: drafts(ui))
    attempt(["models", "models-search", "models-none"], lambda: model_search(ui))
    for key in ("models-multi", "models-pro", "models-astra"):
        attempt([key], lambda: choose_model(ui, key))
    attempt(["assistants", "assistant-new"], lambda: assistants(ui))
    attempt(["assistant-edit"], lambda: assistant_edit(ui))
    attempt(["topic-edit"], lambda: topic_edit(ui))
    attempt(["archive"], lambda: archive(ui))
    attempt(["search", "search-results", "search-empty"], lambda: search(ui))
    attempt(["settings", "settings-provider", "settings-proxy"], lambda: settings(ui))
    attempt(["mcp", "mcp-stdio", "mcp-http"], lambda: stdio.basic(ui))
