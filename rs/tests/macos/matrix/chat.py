"""切换公开话题，核实同一输入在签名包里的实际状态。"""

import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

from driver import Missing, OUTPUT
from sample import FILES, THINKING

STATIC = {
    "empty": ("AXButton=发送",),
    "markdown": ("=~计算过程", "=~每个矩形内不能有空格"),
    "parallel": ("=~2 是偶素数", "=~它只有两个正因数", "=选用此回答"),
    "stopped": ("=~已停止", "=~此时新增的矩形", "AXButton=继续生成"),
    "error": ("=~生成失败", "=~连接中断，请重试", "AXButton=继续生成"),
    "rejected": ("=~已拒绝", "=~已取消这次计算"),
    "attachments": tuple("=" + name for name in FILES),
}


def show_math(ui):
    ui.topic("math", "AXButton=思考过程", "=~7 个矩形")


def messages(ui):
    show_math(ui)
    if ui.has("AXButton=复制思考过程"):
        ui.press("思考过程")
        ui.wait(absent=("AXButton=复制思考过程",))
    ui.shot("math")
    if "reasoning" in ui.todo:
        ui.press("思考过程")
        try:
            ui.wait("AXButton=复制思考过程", "=~" + THINKING[:8])
            ui.shot("reasoning")
        finally:
            ui.press("思考过程")
            ui.wait(absent=("AXButton=复制思考过程",))
    if "sidebar-hidden" in ui.todo:
        ui.sidebar(True)
        ui.sidebar(False)
        ui.shot("sidebar-hidden")
        ui.sidebar(not ui.narrow)
    if "usage" in ui.todo:
        summary = "AXDisclosureTriangle=Token 用量"
        ui.action("press", summary)
        try:
            ui.wait("AXStaticText=~合计", "AXStaticText=~第 1 轮")
            ui.shot("usage")
        finally:
            ui.action("press", summary)
            ui.wait(absent=("AXStaticText=~合计",))


def frame(line):
    match = re.search(r"\[(-?\d+),(-?\d+) (\d+)×(\d+)\]", line)
    if not match:
        raise Missing("未能定位悬停或滚动的目标区域。")
    return tuple(map(int, match.groups()))


def region(image, area):
    x, y, w, h = area
    dest = image.with_suffix(".bmp")
    result = subprocess.run(["/usr/bin/sips", "--cropOffset", str(y), str(x),
                             "--cropToHeightWidth", str(h), str(w), "-s", "format", "bmp",
                             image, "--out", dest], capture_output=True, timeout=10)
    if result.returncode:
        raise Missing("无法读取悬停前后的指定区域。")
    data = dest.read_bytes()
    return data[int.from_bytes(data[10:14], "little"):]


def hover(ui, role):
    show_math(ui)
    target = "AXGroup=你" if role == "user" else "AXGroup=数学家"
    ui.ax("hover-title")
    ui.wait(target, "AXButton=编辑消息")
    if role == "user":
        probe = next(ui.lines("AXButton=编辑消息"))
    else:
        dates = [line for line in ui.lines("AXStaticText") if re.search(r'"\d+/\d+ \d+:\d+"', line)]
        if len(dates) != 2:
            raise Missing("未定位到回答时间，无法核对悬停效果。")
        probe = dates[1]
    left, top, _, _ = frame(next(ui.lines("AXWindow")))
    x, y, w, h = frame(probe)
    with TemporaryDirectory(dir=OUTPUT) as work:
        before = Path(work) / "before.png"
        initial = json.loads(ui.ax("capture", before))
        area = [i * initial["scale"] for i in (x - left, y - top, w, h)]

        def verify(image, info):
            if any(info[k] != initial[k] for k in ("window", "scale", "viewport")):
                raise Missing("悬停期间窗口或倍率发生变化。")
            a, b = region(before, area), region(image, area)
            if len(a) != len(b) or sum(abs(u - v) > 16 for u, v in zip(a, b)) < 20:
                raise Missing("已发送悬停事件，目标按钮或时间未显现。")
            info["hoverRegionPixels"] = area

        ui.action("hover", target, 1)
        try:
            ui.shot("hover-" + role, "已核对悬停前后的编辑按钮或回答时间区域。", verify)
        finally:
            ui.ax("hover-title")


def message_actions(ui):
    show_math(ui)
    for i, role in enumerate(("user", "assistant"), 1):
        key = "edit-" + role
        if key in ui.todo:
            submit = "发送到新分支" if role == "user" else "保存为新分支"
            with ui.dialog("编辑消息", "AXTextArea=消息正文", "AXButton=" + submit, ordinal=i):
                ui.shot(key)
    if "delete-message" in ui.todo:
        with ui.dialog("删除消息", "AXButton=确认删除", "AXButton=取消", ordinal=2):
            ui.shot("delete-message", "停留在确认窗口，随后关闭窗口，保留原消息。")


def branches(ui):
    ui.topic("branches", "AXButton=上一分支", "AXButton=下一分支")
    if ui.has("=~分支一"):
        ui.press("下一分支")
    ui.wait("=~分支二", absent=("=~分支一",))
    ui.shot("branches")
    if "branch-prev" in ui.todo:
        ui.press("上一分支")
        ui.wait("=~分支一", absent=("=~分支二",))
        try:
            ui.shot("branch-prev")
        finally:
            ui.press("下一分支")
            ui.wait("=~分支二", absent=("=~分支一",))


def code(ui):
    ui.topic("code", "AXButton=运行 Python", "AXButton=复制代码")
    if ui.has("AXButton=展开代码"):
        ui.press("展开代码")
    ui.wait("AXButton=折叠代码", "=~permutations")
    ui.shot("code")
    if "code-collapsed" in ui.todo:
        ui.press("折叠代码")
        ui.wait("AXButton=展开代码", "=~permutations", absent=("AXButton=折叠代码",))
        ui.shot("code-collapsed", "折叠长代码，保留开头的可滚动预览。")
        ui.press("展开代码")
        ui.wait("AXButton=折叠代码", "=~permutations")
    if "code-output" in ui.todo:
        ui.press("运行 Python")
        ui.wait("AXButton=运行 Python", "AXStaticText=120", timeout=35)
        ui.shot("code-output", "点击运行 Python 后，等待执行结束及输出 120。")


def tool(ui):
    ui.topic("tool", "=~python_execute", "=~执行完成")
    if ui.has("AXButton=复制执行结果"):
        ui.press("~python_execute")
        ui.wait(absent=("AXButton=复制执行结果",))
    ui.shot("tool")
    if "tool-open" in ui.todo:
        ui.press("~python_execute")
        ui.wait("AXButton=复制执行结果", "=~call-tool", "=~permutations", "AXStaticText=120")
        ui.shot("tool-open")


def long_chat(ui):
    ui.topic("long", "AXStaticText=~第 48 轮")
    if ui.has("AXButton=回到最新消息"):
        ui.press("回到最新消息")
        ui.wait(absent=("AXButton=回到最新消息",))
    ui.shot("long")
    if "long-scroll" in ui.todo:
        target = "AXStaticText=~第 24 轮"
        anchor = "AXButton=跳转到第 24 轮对话"
        ui.wait(anchor)
        ui.press(anchor)
        def visible():
            _, y, _, h = frame(next(ui.lines("AXGroup=对话消息")))
            return any(y <= frame(line)[1] < y + h for line in ui.lines(target))
        ui.wait("AXButton=回到最新消息", target, "AXGroup=对话消息", condition=visible)
        ui.shot("long-scroll", "点击第 24 轮导航并核对该轮提问进入可见区域。")
        ui.press("回到最新消息")
        ui.wait(absent=("AXButton=回到最新消息",))


def static(ui, key):
    ui.topic(key, *STATIC[key])
    if key == "empty":
        ui.wait(absent=("AXButton=复制消息",))
    elif key == "attachments":
        if ui.narrow:
            ui.action("scroll", "AXStaticText=01.txt")
        ui.wait("AXImage=02.png", absent=("=~无法加载图片",))
    ui.shot(key)


def run(ui, attempt):
    for key in STATIC:
        attempt([key], lambda: static(ui, key))
    attempt(["branches", "branch-prev"], lambda: branches(ui))
    attempt(["code", "code-collapsed", "code-output"], lambda: code(ui))
    attempt(["tool", "tool-open"], lambda: tool(ui))
    attempt(["long", "long-scroll"], lambda: long_chat(ui))
    attempt(["math", "reasoning", "sidebar-hidden", "usage"], lambda: messages(ui))
    for role in ("user", "assistant"):
        attempt(["hover-" + role], lambda: hover(ui, role))
    attempt(["edit-user", "edit-assistant", "delete-message"], lambda: message_actions(ui))
