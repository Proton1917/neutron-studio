"""只通过 RS 设置界面添加、发现、编辑和移除公开算术服务，回读独立配置。"""

import json
import os
from contextlib import contextmanager
from pathlib import Path

from driver import Missing
from sample import CONTEXT, ROOT

KEYS = {"mcp-tools", "mcp-tool-disabled", "mcp-resource", "mcp-timeout", "mcp-disabled"}
SERVICE = "数学工具"
SCRIPT = ROOT / "rs/tests/compare/fixtures/mcp-math.py"
ENDPOINT = dict(type="stdio", command="/usr/bin/python3", args=["-B", str(SCRIPT)])
TOOLS = "AXRadioButton=工具 (1)"
RESOURCES = "AXRadioButton=资源 (1)"
GENERAL = "AXRadioButton=通用"
SAVED = "=设置已保存。"


def config():
    path = Path(os.environ["NEUTRON_RS_DATA_DIR"]) / "mcp.json"
    if path.resolve() != path or not path.is_relative_to(CONTEXT):
        raise Missing("仅接受当前工作树下的隔离资料。")
    if not path.exists():
        return []
    if path.stat().st_nlink != 1:
        raise Missing("MCP 设置与其他文件关联。")
    return json.loads(path.read_text(encoding="utf-8"))


def check(*, tool=True, enabled=True, timeout=60):
    rows = config()
    if len(rows) != 1 or rows[0]["config"] != dict(name=SERVICE, endpoint=ENDPOINT, timeoutSecs=timeout, longRunning=False):
        raise Missing("服务的名称、参数或时限与本次设置不符。")
    if rows[0]["enabled"] != enabled or [(t["name"], t["enabled"]) for t in rows[0]["tools"]] != [("gcd", tool)]:
        raise Missing("工具权限未按预期保存。")


def save(ui):
    ui.wait("AXButton=保存设置", condition=lambda: ui.has("=尚未保存") or ui.has(SAVED))
    if ui.has("=尚未保存"):
        ui.press("保存设置")
    ui.wait(SAVED, absent=("=尚未保存",))


@contextmanager
def menu(ui):
    with ui.dialog("设置", "AXButton=MCP"):
        ui.press("MCP")
        ui.wait("AXButton=添加")
        try:
            yield
        finally:
            if ui.has("AXButton=取消") and ui.has("AXButton=发现工具和资源"):
                ui.press("取消")
                ui.wait("AXButton=添加")


def basic(ui):
    if config():
        raise Missing("当前已配置服务，无空白 MCP 设置。")
    with menu(ui):
        ui.wait("=暂无 MCP 服务器")
        ui.shot("mcp")
        if ui.todo.intersection({"mcp-stdio", "mcp-http"}):
            ui.press("添加")
            ui.wait("AXRadioButton=标准输入输出", "AXButton=发现工具和资源")
            ui.shot("mcp-stdio", "设置 → MCP → 添加。")
            if "mcp-http" in ui.todo:
                ui.press("AXRadioButton=流式 HTTP")
                ui.wait("=~服务地址", absent=("=~启动参数",))
                ui.shot("mcp-http", "仅切换传输方式，未连接地址。")


def reopen(ui):
    ui.press("返回 MCP 服务器")
    ui.wait("AXButton=" + SERVICE)
    ui.press(SERVICE)
    ui.wait(TOOLS, RESOURCES, GENERAL)


def remove(ui):
    rows = config()
    if not rows:
        return
    if len(rows) != 1 or rows[0]["config"]["name"] != SERVICE or rows[0]["config"]["endpoint"] != ENDPOINT:
        raise Missing("设置已变化，未移除任何服务。")
    if ui.has("AXButton=" + SERVICE):
        ui.press(SERVICE)
    ui.wait("AXButton=移除服务")
    ui.press("移除服务")
    ui.wait("=~从本机移除「数学工具」")
    ui.press("确认移除")
    ui.wait("=服务已移除。", absent=("AXButton=移除服务",))
    if config():
        raise Missing("设置中仍然保留测试服务。")


def run(ui):
    if config():
        raise Missing("已有 MCP 服务，不能清理或替换。")
    if SCRIPT.resolve() != SCRIPT or not SCRIPT.is_file():
        raise Missing("找不到公开 stdio 服务。")
    with menu(ui):
        ui.press("添加")
        ui.wait("AXButton=发现工具和资源")
        ui.fill("AXTextField=服务名称", SERVICE)
        ui.fill("AXTextField=可执行文件", ENDPOINT["command"])
        ui.fill("AXTextArea=启动参数（每行一个）", "\n".join(ENDPOINT["args"]))
        ui.press("发现工具和资源")
        ui.wait("AXButton=gcd", RESOURCES)
        try:
            save(ui)
            check()
            ui.wait("AXButton=gcd", "=已启用 1 项")
            ui.press("gcd")
            ui.wait(condition=lambda: ui.has("=~输入模式") or ui.has("=~properties"))
            ui.shot("mcp-tools", "展开实际发现的 gcd 工具，查看参数。")
            ui.press("AXCheckBox=启用 gcd")
            ui.wait("=已启用 0 项", SAVED, absent=("=尚未保存",))
            check(tool=False)
            reopen(ui)
            ui.press(TOOLS)
            ui.wait("=已启用 0 项")
            ui.shot("mcp-tool-disabled", "返回列表并重开详情，核对已保存的工具权限。")
            ui.press(RESOURCES)
            ui.wait("AXButton=读取", "=math://stats")
            ui.press("读取")
            ui.wait("=~completed", "=~application/json", "AXButton=刷新")
            ui.shot("mcp-resource", "手动读取 math://stats，计数属于本次 stdio 会话。")
            ui.press(GENERAL)
            ui.wait("=~请求时限")
            ui.fill("请求时限（秒）", "3")
            save(ui)
            reopen(ui)
            check(tool=False, timeout=3)
            ui.shot("mcp-timeout", "设置并保存 3 秒时限，重开详情。")
            ui.press("AXCheckBox=向模型提供工具")
            ui.wait("=工具已停用", SAVED, absent=("=尚未保存",))
            check(tool=False, timeout=3, enabled=False)
            reopen(ui)
            ui.wait("=工具已停用")
            ui.shot("mcp-disabled", "重开后停止向模型提供工具，手动资源读取独立。")
        finally:
            remove(ui)
