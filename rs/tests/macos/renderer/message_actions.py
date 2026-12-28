"""采集签名窗口的消息编辑、删除确认及公开 Python 样本。"""

from contextlib import closing
import json
import sqlite3

KEYS = ("edit-user", "edit-assistant", "delete-message", "code-collapsed", "code-output")
CANCEL_EDIT = "AXButton=取消编辑"
CONFIRM = "=~确定要删除此消息"
CANCEL = "AXButton=取消"
MORE = "=更多操作"  # WebKit 将带菜单的按钮表示为 AXPopUpButton。
FOLD = "chat.code.collapsible"
EXECUTE = "chat.code.execution.enabled"
FOLD_SWITCH = "AXCheckBox=代码块可折叠"
HINT = "可执行的代码块工具栏中会显示运行按钮"
COPY = "AXButton=复制源代码"
FIRST = "AXStaticText=from itertools import permutations"
LAST = "AXStaticText=print(count)"
RUN = "AXButton=运行代码"
RESULT = "AXStaticText=120"
EXPAND = "AXButton=展开"
COLLAPSE = "AXButton=收起"


def _check(ui, topic):
    from evidence import IDS, profile, require
    from sample import topics

    require(not ui.replay and profile() == ui.db, "仅允许公开的静态对照资料。")
    state = ui.state()
    original = next(rows for key, *_, rows in topics() if key == topic)
    require(state["topic"] == IDS[topic] and state["leaf"] == original[-1]["id"], "未选中样本的原始回答。")
    return {"topic": state["topic"], "messageIds": [row["id"] for row in original]}


def _preference(ui, key):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        row = db.execute("SELECT value FROM records WHERE scope='preferences' AND key=?", (key,)).fetchone()
    return json.loads(row[0]) if row else None


def _edit(ui, item, assistant):
    from evidence import require

    _check(ui, "math")
    ui.wait("AXButton=编辑", MORE, absent=(CANCEL_EDIT, CONFIRM))
    try:
        if assistant:
            require(_preference(ui, "menu.presentation_mode") == "cherry", "编辑回答需要使用内置菜单。")
            ui.action("press", "更多操作")
            ui.wait(condition=lambda: ui.has("AXMenuItem=编辑") or
                    (ui.has("=~复制为新对话") and
                     (ui.has("AXStaticText=编辑") or len(list(ui.lines("AXButton=编辑"))) == 2)))
            if ui.has("AXMenuItem=编辑"):
                ui.press("AXMenuItem=编辑")
            elif ui.has("AXStaticText=编辑"):
                ui.press("AXStaticText=编辑")
            else:
                ui.press("编辑", 2)
        else:
            ui.press("编辑")
        ui.wait(CANCEL_EDIT, "AXTextArea", timeout=10)
        markers = ("=~思考过程",) if assistant else ("AXButton=保存",)
        ui.take(item, CANCEL_EDIT, "AXTextArea", *markers, topic="math", verify=lambda: _check(ui, "math"),
                note="经内置菜单进入回答编辑，保留原文。" if assistant else "进入提问编辑，保留原文。")
    finally:
        ui.wait()
        if ui.has(CANCEL_EDIT):
            ui.press(CANCEL_EDIT)
            ui.wait("AXButton=编辑", MORE, absent=(CANCEL_EDIT,))
        elif assistant and (ui.has("AXMenuItem=编辑") or ui.has("=~复制为新对话")):
            ui.ax("escape")
        _check(ui, "math")


def _delete_dialog(ui, item):
    from evidence import require

    _check(ui, "math")
    require(_preference(ui, "chat.message.confirm_delete") is True, "需要启用删除消息前确认。")
    ui.wait("AXButton=删除", MORE, absent=(CANCEL_EDIT, CANCEL, CONFIRM))
    buttons = [line.lstrip() for line in ui.tree.splitlines() if line.lstrip().startswith(("AXButton ", "AXPopUpButton "))]
    indexes = [i for i, line in enumerate(buttons) if line.startswith('AXButton "删除"')]
    require(len(indexes) == 2 and indexes[1] + 1 < len(buttons)
            and buttons[indexes[1] + 1] in ui.lines(MORE), "无法唯一定位回答工具栏的删除入口。")
    ui.press("删除", 2)
    try:
        ui.wait(CONFIRM, CANCEL)
        ui.take(item, CONFIRM, CANCEL, topic="math", visible=(CONFIRM,), verify=lambda: _check(ui, "math"),
                note="停在删除回答的确认框，未执行删除。")
    finally:
        ui.wait()
        if ui.has(CONFIRM) and ui.has(CANCEL):
            ui.press(CANCEL)
            ui.wait(MORE, absent=(CONFIRM, CANCEL))
        _check(ui, "math")


def _execution_switch(tree):
    """只使用代码执行提示和下一条分隔线之间的开关。"""
    from evidence import require

    lines = tree.splitlines()
    hints = [i for i, line in enumerate(lines) if line.lstrip().startswith("AXImage ") and HINT in line]
    require(len(hints) == 1, "未找到唯一的代码执行提示。")
    start = hints[0]
    end = next((i for i in range(start + 1, len(lines)) if lines[i].lstrip().startswith("AXSplitter ")), len(lines))
    switches = [i for i, line in enumerate(lines) if line.lstrip().startswith("AXCheckBox ")]
    hits = [i for i in switches if start < i < end and "[不可用]" not in lines[i]]
    require(len(hits) == 1, "无法定位代码执行开关。")
    return switches.index(hits[0]) + 1, lines[hits[0]]


def _options(ui):
    prefs = ui.state()["preferences"]
    return {k: prefs.get(k, False) for k in (FOLD, EXECUTE)}


def _configure(ui, wanted):
    import flows
    from evidence import require

    if _options(ui) == wanted:
        return
    with flows.settings(ui):
        ui.press("外观")
        ui.wait(FOLD_SWITCH, "AXImage=~" + HINT)
        for key, enabled in wanted.items():
            current = _options(ui)[key]
            if current == enabled:
                continue
            if key == EXECUTE:
                index, line = _execution_switch(ui.tree)
            else:
                line = next(ui.lines(FOLD_SWITCH))
            require(f'"{int(current)}"' in line, "开关与保存的代码偏好不一致。")
            if key == EXECUTE:
                ui.action("press", "AXCheckBox", index)
            else:
                ui.press(FOLD_SWITCH)
            ui.wait(FOLD_SWITCH, "AXImage=~" + HINT, condition=lambda: _options(ui)[key] == enabled)
    require(_options(ui) == wanted, "离开外观设置后代码偏好不符。")


def _code(ui, items):
    import flows
    from evidence import require
    from sample import CODE

    original = _options(ui)
    try:
        if original[FOLD]:
            _configure(ui, {FOLD: False, EXECUTE: original[EXECUTE]})
        flows.topic(ui, "code")
        _check(ui, "code")
        _configure(ui, {FOLD: True, EXECUTE: True})
        ui.wait(COPY, FIRST, RUN, condition=lambda: ui.has(EXPAND) or ui.has(COLLAPSE))
        if ui.has(COLLAPSE):
            ui.press(COLLAPSE)
        ui.wait(EXPAND, absent=(COLLAPSE,))
        if "code-collapsed" in items:
            flows.reveal_message(ui, FIRST)
            ui.take(items["code-collapsed"], EXPAND, COPY, FIRST, RUN, topic="code", visible=(FIRST,),
                    verify=lambda: _check(ui, "code"), note="已开启执行和折叠，代码处于折叠状态。")
        if "code-output" in items:
            ui.press(EXPAND)
            ui.wait(COLLAPSE, RUN, FIRST, LAST, absent=(RESULT, EXPAND))
            _check(ui, "code")
            require(len(list(ui.lines(RUN))) == 1, "需要唯一的公开 Python 代码块。")
            require(all(ui.has("AXStaticText=" + text.strip()) for text in CODE.splitlines() if text.strip()),
                    "未完整识别排列统计脚本，未执行。")
            ui.press(RUN)
            ui.wait(RESULT, RUN, absent=("AXButton=停止",), timeout=125)
            flows.reveal_message(ui, RESULT)
            ui.take(items["code-output"], COLLAPSE, RUN, LAST, RESULT, topic="code", visible=(RESULT,),
                    verify=lambda: _check(ui, "code"), note="展开并运行公开排列统计，输出 120。")
    finally:
        _configure(ui, original)


def collect(ui, items):
    import flows
    from evidence import profile, require

    require(not ui.replay and profile() == ui.db, "消息操作仅支持公开静态样本。")
    if any(key in items for key in KEYS[:3]):
        flows.topic(ui, "math")
        for key in KEYS[:2]:
            if key in items:
                _edit(ui, items[key], key == "edit-assistant")
        if "delete-message" in items:
            _delete_dialog(ui, items["delete-message"])
    if any(key in items for key in KEYS[3:]):
        _code(ui, items)
    profile()
