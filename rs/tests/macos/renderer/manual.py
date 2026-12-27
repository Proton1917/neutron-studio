"""需要原生菜单、文件或人工确认的状态。只接受清单中的状态，不解释输入为命令。"""

import sys

from driver import Missing
from evidence import profile, require
from sample import FILES
from stdio import ENDPOINT, SERVICE, config

MANUAL = {
    "code-collapsed": ("AXButton=展开", "=~permutations", "AXButton=复制源代码"),
    "code-output": ("AXStaticText=~120", "AXButton=运行代码"),
    "edit-user": ("=~取消编辑", "=~编辑"),
    "edit-assistant": ("=~取消编辑", "=~保存"),
    "delete-message": ("=~确定要删除此消息", "=取消"),
    "draft-files": tuple("=~" + name for name in FILES),
    "models-pro": ("=~推理", "=~high", "=~max"),
    "models-astra": ("=~推理", "=~Pro", "=~Astra"),
    "topic-edit": ("AXTextField=编辑对话名",),
    "mcp-http": ("=~streamableHttp", "=~URL"),
    "mcp-tools": ("=~gcd", "=~启用工具: gcd", "=~必填"),
    "mcp-tool-disabled": ("=~启用工具: gcd",),
    "mcp-resource": ("=~math://stats", "=~completed"),
    "mcp-timeout": ("=~超时", "=~数学工具"),
    "mcp-disabled": ("=~数学工具", "=~通用"),
}


def inspect(ui, key):
    if key.startswith("mcp-") and key != "mcp-http":
        servers = [row for row in config() if row["config"]["name"] == SERVICE]
        require(len(servers) == 1 and servers[0]["config"]["endpoint"] == ENDPOINT,
                "当前服务与公开算术样本不符。")
        server = servers[0]
        tools = {tool["name"]: tool["enabled"] for tool in server["tools"]}
        if key == "mcp-timeout":
            require(server["config"]["timeoutSecs"] == 3, "时限不是 3 秒。")
        if key == "mcp-disabled":
            require(not server["enabled"], "服务尚未停用。")
        if key == "mcp-tool-disabled":
            require(tools.get("gcd") is False, "gcd 尚未停用。")
        return dict(enabled=server["enabled"], gcd=tools.get("gcd"), timeout=server["config"]["timeoutSecs"])
    if key == "draft-files":
        names = [name for line in ui.tree.splitlines() for name in FILES if name in line]
        require(list(dict.fromkeys(names)) == list(FILES), "草稿的三份附件顺序不符。")
    if key.startswith("code-"):
        preferences = ui.state()["preferences"]
        option = "chat.code.collapsible" if key.endswith("collapsed") else "chat.code.execution.enabled"
        require(preferences.get(option) is True, "对应代码设置尚未开启。")
    return dict(controls=[next(ui.lines(marker)) for marker in MANUAL[key]])


def hold(ui, cases):
    items = {case["slug"]: case for case in cases if case["slug"].rsplit("-", 2)[0] in MANUAL}
    print("仅观察此 PID。输入完整专项名、tree 或 quit。", flush=True)
    for raw in sys.stdin:
        command = raw.strip()
        if command == "quit":
            return
        profile()
        if command == "tree":
            print(ui.ax("tree"), flush=True)
        elif command in items:
            key = command.rsplit("-", 2)[0]
            topic = "code" if key.startswith("code-") else "math"
            try:
                ui.take(items[command], *MANUAL[key], topic=topic, verify=lambda: inspect(ui, key),
                        note="人工操作后的窗口和控件状态。操作顺序及视觉结果需结合原图复核。")
            except (Missing, ValueError) as error:
                print("未采集", command, error, flush=True)
        else:
            print("未知专项名。请按 --list 查看完整名称。", flush=True)
