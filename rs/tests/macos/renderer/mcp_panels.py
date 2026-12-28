"""在签名窗口中检查 MCP 传输方式、工具、资源与服务设置。"""

import json
import re

import stdio
from driver import Missing
from evidence import profile, require
from stdio import ENDPOINT, SCRIPT, SERVICE, config

KEYS = ("mcp-http", "mcp-tools", "mcp-tool-disabled", "mcp-resource", "mcp-timeout", "mcp-disabled")
ADD = "AXPopUpButton=添加"
NAME = "=" + SERVICE
STDIO = "标准输入 / 输出 (stdio)"
HTTP = "可流式传输的 HTTP (streamableHttp)"
TOOL = "AXCheckBox=启用工具: gcd"
SAVE = "AXButton=保存"
DELETE = "AXButton=删除"
CONFIRM = "=确定要删除此服务器吗？"
QUICK = ("AXComboBox", "AXTextField=名称", "AXTextField=命令", "AXTextArea=参数", "AXButton=添加")


def _server(server_id=None):
    rows = config()
    require(len(rows) == 1 and rows[0]["config"]["name"] == SERVICE
            and rows[0]["config"]["endpoint"] == ENDPOINT and rows[0].get("id")
            and (server_id is None or rows[0]["id"] == server_id), "当前服务与本次公开 stdio 样本不符。")
    return rows[0]


def _switch(tree, enabled):
    # 详情标题内的开关没有名称，位于运行状态和页签之间。
    lines = tree.splitlines()
    status = '"已连接"' if enabled else '"已禁用"'
    start = next((i for i, line in enumerate(lines) if status in line), None)
    require(start is not None, "未见服务的运行状态。")
    end = next((i for i, line in enumerate(lines) if i > start and '"通用"' in line), None)
    require(end is not None, "未见服务详情的通用标签。")
    switches = [i for i, line in enumerate(lines) if line.lstrip().startswith("AXCheckBox ")]
    found = [i for i in switches if start < i < end and f'"{int(enabled)}"' in lines[i]
             and "[不可用]" not in lines[i]]
    require(len(found) == 1, "未找到唯一可用的服务开关。")
    return switches.index(found[0]) + 1


def _general(ui):
    import flows

    # 左侧全局设置也有名为“通用”的按钮。
    ui.press(flows.control(ui, "通用", ("AXRadioButton", "AXCheckBox", "AXTab")))
    ui.wait(NAME, SAVE, DELETE)


def _open_row(ui, server_id):
    import flows

    ui.wait(ADD, "AXButton=" + SERVICE, absent=(SAVE,))
    _server(server_id)
    ui.press("AXButton=" + SERVICE)
    ui.wait(NAME, SAVE, DELETE, absent=(ADD,))


def _reopen(ui, server_id):
    _server(server_id)
    ui.wait(NAME, "AXButton=返回")
    require(len(list(ui.lines("AXButton=返回"))) == 2, "无法区分详情返回和窗口返回。")
    ui.press("返回", 2)
    _open_row(ui, server_id)


def _remove(ui, server_id):
    ui.wait()
    _server(server_id)
    if ui.has(ADD):
        _open_row(ui, server_id)
    if not ui.has(SAVE):
        _general(ui)
    ui.wait(NAME, SAVE, DELETE)
    _server(server_id)
    ui.press(DELETE)
    ui.wait(CONFIRM, "AXButton=取消", DELETE)
    _server(server_id)
    ui.press(DELETE)
    ui.wait(ADD, absent=(NAME, CONFIRM, SAVE), condition=lambda: not config(), timeout=10)


def _timeout(ui):
    ui.wait("=~超时")
    for target in ("AXIncrementor", "AXTextField=超时", "AXTextField=60"):
        if len(list(ui.lines(target))) == 1:
            return target
    raise Missing("未定位到唯一的请求超时输入框。")


def _counts(tree):
    # AXStaticText 可以把格式化 JSON 分成多行。
    text = " ".join(json.loads(s) for line in tree.splitlines() if line.lstrip().startswith("AXStaticText ")
                    for s in re.findall(r'"(?:[^"\\]|\\.)*"', line))
    counts = {k: int(n) for k, n in re.findall(r'"(calls|completed|cancelled)"\s*:\s*(\d+)', text)}
    require(counts == dict(calls=0, completed=0, cancelled=0), "资源读数与未调用的算术会话不符。")
    return counts


def _details(ui, items, server_id):
    import flows

    def shot(key, *markers, tool=False, enabled=True, timeout=60, note):
        def verify():
            row = _server(server_id)
            stdio.check(tool=tool, enabled=enabled, timeout=timeout)
            result = dict(id=server_id, enabled=row["enabled"], gcd=row["tools"][0]["enabled"],
                          timeout=row["config"]["timeoutSecs"])
            if key == "mcp-resource":
                result["counts"] = _counts(ui.tree)
            if key in ("mcp-disabled", "mcp-timeout"):
                _switch(ui.tree, enabled)
            return result

        if key in items:
            ui.take(items[key], NAME, *markers, topic="math", note=note, verify=verify,
                    visible=("AXStaticText=~completed",) if key == "mcp-resource" else ())

    ui.wait(NAME, "=已禁用", SAVE)
    require(not _server(server_id)["enabled"], "快速创建后服务已启用。")
    ui.action("press", "AXCheckBox", _switch(ui.tree, False))
    ui.wait("=已连接", "=工具 (1)", "=资源 (1)", timeout=12,
            condition=lambda: len(_server(server_id)["tools"]) == 1)
    stdio.check()
    flows.click(ui, "工具 (1)")
    ui.wait(TOOL, "AXButton=Expand row", condition=lambda: '"1"' in next(ui.lines(TOOL)))
    # WebKit may expose one checkbox in both AXRow and AXColumn. Require identical geometry and state.
    ui.wait(TOOL, condition=lambda: len(set(ui.lines(TOOL))) == 1, timeout=2)
    ui.press("Expand row", 1)
    ui.wait("AXButton=Collapse row", "=~integer", "=~delay")
    shot("mcp-tools", TOOL, "AXButton=Collapse row", "=~integer", "=~delay", tool=True,
         note="首次启用后展开 gcd 的参数。")
    if not set(KEYS[2:]).intersection(items):
        return

    ui.press(TOOL, 1)
    ui.wait(TOOL, condition=lambda: '"0"' in next(ui.lines(TOOL))
            and _server(server_id)["tools"][0]["enabled"] is False)
    _reopen(ui, server_id)
    flows.click(ui, "工具 (1)")
    ui.wait(TOOL, condition=lambda: '"0"' in next(ui.lines(TOOL)))
    shot("mcp-tool-disabled", TOOL, note="停用 gcd 后返回列表，重开详情核对。")
    if not set(KEYS[3:]).intersection(items):
        return

    flows.click(ui, "资源 (1)")
    ui.wait("AXButton=~math://stats")
    ui.press("AXButton=~math://stats")
    ui.wait("=~application/json", "=~completed", "=~cancelled", "=~calls")
    _counts(ui.tree)
    shot("mcp-resource", "=~math://stats", "=~application/json", "=~completed",
         note="展开 math://stats，核对本次会话的调用、完成和取消计数。")
    if not set(KEYS[4:]).intersection(items):
        return

    _general(ui)
    field = _timeout(ui)
    ui.action("scroll", field)
    ui.fill(field, "3")
    # 数值在离开输入框时才提交到表单。
    ui.action("focus", "AXTextField=名称")
    ui.wait(SAVE, condition=lambda: "[不可用]" not in next(ui.lines(SAVE)))
    ui.press(SAVE)
    ui.wait(SAVE, "=已连接", "=~服务器更新成功", timeout=12,
            condition=lambda: "[不可用]" in next(ui.lines(SAVE))
            and _server(server_id)["config"]["timeoutSecs"] == 3)
    _reopen(ui, server_id)
    field = _timeout(ui)
    ui.action("scroll", field)
    ui.action("focus", field)
    ui.wait(field, "=已连接", condition=lambda: "[焦点]" in next(ui.lines(field))
            and (field != "AXIncrementor" or '"3"' in next(ui.lines(field))))
    shot("mcp-timeout", field, "=~超时", SAVE, timeout=3, note="保存 3 秒超时，返回列表并重开详情。")
    if "mcp-disabled" in items:
        _server(server_id)
        ui.action("press", "AXCheckBox", _switch(ui.tree, True))
        ui.wait("=已禁用", condition=lambda: _server(server_id)["enabled"] is False)
        _reopen(ui, server_id)
        shot("mcp-disabled", "=已禁用", SAVE, enabled=False, timeout=3, note="停用服务后重开详情。")


def _quick(ui, items):
    import flows

    ui.press(ADD)
    flows.click(ui, "快速创建")
    ui.wait(*QUICK, "=" + STDIO)
    if "mcp-http" in items:
        ui.action("press", "AXComboBox")
        flows.click(ui, HTTP)
        ui.take(items["mcp-http"], "=" + HTTP, "AXTextField=http://localhost:3000/mcp", topic="math",
                absent=("AXTextField=命令",), note="仅切换到流式 HTTP，未填写地址或发起连接。")
        if not stdio.KEYS.intersection(items):
            return
        ui.action("press", "AXComboBox")
        flows.click(ui, STDIO)
        ui.wait(*QUICK, "=" + STDIO)
    ui.fill("AXTextField=名称", SERVICE)
    ui.fill("AXTextField=命令", ENDPOINT["command"])
    ui.fill("AXTextArea=参数", "\n".join(ENDPOINT["args"]))
    require(not config(), "已出现其他 MCP 配置，停止添加服务。")
    ui.press("AXButton=添加")
    ui.wait(condition=lambda: bool(config()))
    server_id = _server()["id"]
    try:
        _details(ui, items, server_id)
    except Exception:
        (ui.folder / ("mcp-" + server_id + ".ax")).write_text(ui.tree)
        raise
    finally:
        _remove(ui, server_id)


def collect(ui, items):
    """从主窗口进入 MCP 设置，只采集当前主题清单内的状态。"""
    import flows

    if not set(KEYS).intersection(items):
        return
    require(not ui.replay and ui.db == profile() and not config(), "仅在没有外部 MCP 配置的静态样本中采集。")
    require(SCRIPT.resolve() == SCRIPT and SCRIPT.is_file(), "找不到公开的 stdio 算术服务。")
    flows.topic(ui, "math")
    with flows.settings(ui):
        ui.press("ModelContextProtocol MCP")
        ui.wait(ADD, "AXButton=搜索 MCP 服务器", absent=(NAME,))
        try:
            _quick(ui, items)
        finally:
            ui.wait()
            if ui.has("AXButton=添加") and ui.has("=快速创建"):
                ui.press("取消")
                ui.wait(ADD, absent=("AXButton=添加",))
    require(not config(), "未清除本轮测试服务。")
