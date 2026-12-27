"""原版 MCP 操作，供 renderer/live.py --run --suite mcp --only gcd 调用。

只连接已安排的签名 PID 与本机回环资料。--stdio 为该资料的公开算术服务，
计数单独写在本次目录中，不改 compare/ 下已有的两版实测记录。
"""

from contextlib import closing
from copy import deepcopy
import json
import os
from pathlib import Path
import re
import runpy
import sqlite3
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve()
ROOT = HERE.parents[4]
CONTEXT = ROOT / ".context"
PYTHON = "@neutron/python"
SERVICE = "数学工具"
CASES = ("gcd",)
ARGS = {"a": 108, "b": 72, "delay": 5}
ASSISTANT = "AXButton=编辑助手: 数学家"
MCP = "AXButton=ModelContextProtocol MCP"
ALLOW = "AXButton=~允许"
DENY = "AXButton=~拒绝"


def audit_path(folder):
    path = folder / "renderer-gcd.jsonl"
    if (not folder.is_absolute() or not folder.is_relative_to(CONTEXT) or folder == CONTEXT
            or not folder.is_dir() or path.resolve() != path or path.is_symlink()
            or path.exists() and (not path.is_file() or path.stat().st_nlink != 1)):
        raise ValueError("请使用当前工作树内的隔离 MCP 计数目录。")
    return path


def stdio(folder):
    path = audit_path(folder)
    fixture = runpy.run_path(str(ROOT / "rs/tests/compare/fixtures/mcp-math.py"))

    def record(event, **details):
        data = dict(pid=os.getpid(), ppid=os.getppid(), event=event, **details)
        with os.fdopen(os.open(path, os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW | os.O_WRONLY, 0o600), "a") as output:
            if os.fstat(output.fileno()).st_nlink != 1:
                raise ValueError("计数文件不能经过硬链接。")
            print(json.dumps(data), file=output)

    def send(message):
        if method == "tools/call" and "result" in message:
            record("completed", result=int(message["result"]["content"][0]["text"]))
        fixture["send"](message)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "tools/list":
            record("discover")
        if method == "tools/call":
            params = request["params"]
            if params.get("name") != "gcd" or params.get("arguments") != ARGS:
                record("invalid")
                raise SystemExit("仅接受本轮公开算术样本。")
            record("call", **ARGS)
        fixture["dispatch"](request, send)


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] != "--stdio":
        sys.exit("请从 renderer/live.py --run --suite mcp --only gcd 执行应用验收。")
    stdio(Path(sys.argv[2]))
    sys.exit(0)


import flows
from checks import check_tool
from live import body, require
from sample import FLASH, PROMPT
from scenarios import REFUSED, Session
from wire import Call, Reply


def endpoint(ui):
    return {"type": "stdio", "command": "/usr/bin/python3",
            "args": ["-B", str(HERE), "--stdio", str(ui.profile)]}


def server(ui):
    path = ui.profile / "mcp.json"
    require(not path.is_symlink(), "MCP 配置不能经过链接。")
    if not path.exists():
        return None
    require(path.resolve() == path and path.stat().st_nlink == 1, "MCP 配置与其他文件关联。")
    rows = json.loads(path.read_text())
    if not rows:
        return None
    require(len(rows) == 1 and rows[0]["config"]["name"] == SERVICE
            and rows[0]["config"]["endpoint"] == endpoint(ui), "检测到非本轮公开样例的 MCP 配置。")
    return rows[0]


def guard(ui):
    ui.preflight()
    audit_path(ui.profile)
    require(ui.db == ui.profile / "neutron.sqlite3" and ui.db.resolve() == ui.db and ui.db.stat().st_nlink == 1,
            "MCP 仅允许检查当前隔离资料。")
    require(ui.server.server_port == 18936 and all(m["endpoint"] == "http://127.0.0.1:18936/v1" for m in ui.models),
            "仅接受本机 18936 上的公开回环模型。")
    server(ui)


def binding(ui, name, topic=None):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        row = db.execute("""SELECT a.id,a.name,a.prompt,r.value FROM topic t
                         JOIN assistant a ON a.id=t.assistant_id LEFT JOIN records r
                         ON r.scope='library' AND r.key='assistant:'||a.id
                         WHERE t.id=coalesce(?,(SELECT topic_id FROM selection))""", (topic,)).fetchone()
        require(row and row[1:3] == ("数学家", PROMPT), "当前话题未使用公开数学家助手。")
        assistant = json.loads(row[3] or "{}")
        require(assistant.get("settings", {}).get("mcpMode", "manual") == "manual", "需要助手手动选择 MCP 服务。")
        if name == PYTHON:
            installed = [(key, json.loads(value)["python"]) for key, value in db.execute(
                "SELECT key,value FROM records WHERE scope='mcp' AND json_type(value,'$.python')='object'")]
            require(len(installed) <= 1, "发现多条内置 Python 服务记录。")
            if not installed:
                return None
            key, flags = installed[0]
            require(flags["enabled"] and flags["toolEnabled"], "已有 Python 服务或工具处于停用状态。")
        else:
            current = server(ui)
            if not current or not current["enabled"]:
                return None
            key = current["id"]
        return key if key in assistant.get("mcpServerIds", []) else None


def _capture(ui, key, **details):
    path = ui.out / key
    require(path.resolve() == path and path.is_relative_to(CONTEXT), "截图必须保存在隔离证据目录。")
    require(not path.with_suffix(".json").exists() and not path.with_suffix(".png").exists(), "禁止覆盖已有采集。")
    info = ui.capture_window(path.with_suffix(".png"))
    info.update(pid=int(ui.pid), executableMtimeNs=ui.build, **details)
    with path.with_suffix(".json").open("x", encoding="utf-8") as out:
        json.dump(info, out, ensure_ascii=False, indent=2)
    print("MCP", key, flush=True)


def bind(ui, name):
    guard(ui)
    ui.wait(ASSISTANT, "AXButton=发送")
    ui.press(ASSISTANT)
    ui.wait("=~编辑助手", "=MCP")
    ui.press(flows.control(ui, "MCP", ("AXRadioButton", "AXCheckBox", "AXButton", "AXTab")))
    toggle = "AXCheckBox=" + name
    ui.wait("=MCP 模式", toggle)
    line = next(ui.lines(toggle))
    require("[不可用]" not in line, "此服务未启用。")
    if '"0"' in line:
        ui.press(toggle)
    ui.wait(toggle, condition=lambda: '"1"' in next(ui.lines(toggle))
            and "[不可用]" not in next(ui.lines(toggle)) and bool(binding(ui, name)), timeout=12)
    key = binding(ui, name)
    stage = "mcp-bind-python" if name == PYTHON else "mcp-bind-stdio"
    if not (ui.out / (stage + ".json")).exists():
        _capture(ui, stage, server=name, serverId=key)
    ui.press("AXButton=Close")
    ui.wait(ASSISTANT, "AXButton=发送", absent=("=MCP 模式",), condition=lambda: binding(ui, name) == key)
    return key


def setup_python(ui):
    """助手编辑页的推荐服务开关同时完成安装、启用和绑定。"""
    guard(ui)
    if current := binding(ui, PYTHON):
        return current
    return bind(ui, PYTHON)


def active_switch(tree):
    # 服务详情标题内的无名开关位于“已禁用”之后、通用标签之前。
    lines = tree.splitlines()
    start = next((i for i, line in enumerate(lines) if '"已禁用"' in line), None)
    require(start is not None, "未见已禁用的服务状态。")
    end = next((i for i, line in enumerate(lines) if i > start and '"通用"' in line), None)
    require(end is not None, "未见服务详情的通用标签。")
    switches = [i for i, line in enumerate(lines) if line.lstrip().startswith("AXCheckBox ")]
    candidates = [i for i in switches if start < i < end and '"0"' in lines[i] and "[不可用]" not in lines[i]]
    require(len(candidates) == 1, "无法唯一定位服务启用开关。")
    return switches.index(candidates[0]) + 1


def _fill(ui, role, label, value, ordinal):
    labels = [line for line in ui.lines(role) if label in line]
    if len(labels) == 1:
        ui.action("set", role + "=~" + label, value=value)
    else:
        require(len(list(ui.lines(role))) == 2, "快速创建输入框的位置不明确。")
        ui.action("set", role, ordinal, value=value)
    ui.wait(role, condition=lambda: any("[焦点]" in line for line in ui.lines(role)))


def setup_stdio(ui):
    guard(ui)
    if not server(ui):
        ui.press("设置")
        ui.wait("AXButton=返回", MCP)
        ui.press(MCP)
        ui.wait("AXPopUpButton=添加")
        ui.press("AXPopUpButton=添加")
        flows.click(ui, "快速创建")
        ui.wait("=~快速创建", "AXTextField", "AXTextArea", "AXButton=添加", "=~命令")
        _fill(ui, "AXTextField", "名称", SERVICE, 1)
        _fill(ui, "AXTextField", "uvx or npx", endpoint(ui)["command"], 2)
        _fill(ui, "AXTextArea", "参数", "\n".join(endpoint(ui)["args"]), 2)
        ui.press("添加")
        ui.wait("=" + SERVICE, "=已禁用", "=通用", condition=lambda: bool(server(ui)))
        require(not server(ui)["enabled"], "快速创建阶段不应启动服务。")
        ui.action("press", "AXCheckBox", active_switch(ui.tree))
        ui.wait("=已连接", "=~工具 (1)", "=~资源 (1)", timeout=12,
                condition=lambda: server(ui)["enabled"] and len(server(ui)["tools"]) == 1)
        flows.click(ui, "工具 (1)")
        ui.wait("=~启用工具: gcd", "=~gcd")
        _capture(ui, "mcp-gcd-tools", server=SERVICE)
        flows.click(ui, "资源 (1)")
        ui.wait("=~math://stats")
        ui.press("AXButton=~math://stats")
        ui.wait("=~application/json", "=~completed")
        _capture(ui, "mcp-gcd-resource", uri="math://stats")
        ui.press("返回", 1)
        ui.wait(ASSISTANT, "AXButton=发送")
    row = server(ui)
    require(row and row["enabled"] and [(t["name"], t["enabled"]) for t in row["tools"]] == [("gcd", True)],
            "本轮数学服务或 gcd 未启用。")
    require(any(r["uri"] == "math://stats" and r["mimeType"] == "application/json" for r in row["resources"]),
            "缺少计数资源或 MIME 类型不一致。")
    require(bind(ui, SERVICE) == row["id"], "数学家未绑定目标服务。")
    return row["tools"][0]["alias"]


def pending(ui, tool):
    answer, _ = ui.saved()
    parts = [p for p in answer["segments"] if p["kind"] == "tool" and p["status"] == "pending" and p["approved"] is None]
    require(answer["status"] == "approval" and len(parts) == 1, "未找到唯一等待审批的调用。")
    call = parts[0]["call"]
    require(tool in ("python_execute", "gcd"), "只能决定本轮公开工具。")
    if tool == "gcd":
        row = server(ui)
        require(row and row["enabled"] and binding(ui, SERVICE) == row["id"] and call["arguments"] == ARGS
                and any(t["name"] == "gcd" and t["alias"] == call["name"] and t["enabled"] for t in row["tools"]),
                "gcd 调用、服务或参数不符。")
    else:
        require(binding(ui, PYTHON) and call["name"] == "python_execute", "本机 Python 服务或调用名不符。")
    with ui.server.lock:
        case = ui.server.session
        matches = [reply.call for _, reply in case.rounds if reply.call and reply.call.id == call["id"]]
        require(not case.failures and len(matches) == 1 and matches[0].name == call["name"]
                and matches[0].args == call["arguments"], "待审批内容与当前回环服务发出的请求不符。")
    return answer, call


def decision_button(ui, approved):
    label, hint = ("允许", "Enter") if approved else ("拒绝", "Esc")
    matches = []
    for line in ui.lines(ALLOW if approved else DENY):
        for raw in re.findall(r'"(?:[^"\\]|\\.)*"', line):
            value = json.loads(raw)
            if value.split() in ([label], [label, hint]):
                matches.append((line, value))
                break
    require(len(matches) == 1 and "[不可用]" not in matches[0][0], "审批按钮不可用或不唯一。")
    return "AXButton=" + matches[0][1]


def approve(ui, approved, tool):
    """根据当前公开请求及持久记录，按一次明确的允许或拒绝按钮。"""
    require(type(approved) is bool, "未给出明确审批选择。")
    guard(ui)
    ui.wait("=~需要你的批准", ALLOW, DENY, "=~" + tool, timeout=15)
    pending(ui, tool)
    button = decision_button(ui, approved)
    started = time.monotonic_ns()
    ui.press(button)
    return started


class GcdCase(Session):
    question = "请用工具计算 108 和 72 的最大公约数。"

    def __init__(self, alias, approved):
        super().__init__("gcd-approve" if approved else "gcd-deny")
        self.alias = alias
        self.approved = approved
        self.result = "36" if approved else REFUSED
        self.final = "【本地合成】" + ("最大公约数为 36。" if approved else "收到拒绝信息，本轮没有计算结果。")

    def choose(self, event, request, turns, names, serial):
        checks = event["checks"]
        checks["route"] = event["router"] and event["protocol"] == "chat" and event["model"] == FLASH["model"]
        if event["n"] == 1:
            checks["question"] = turns[-1] == {"role": "user", "content": self.question}
            checks["gcd"] = names.count(self.alias) == 1 and set(names) <= {self.alias, "python_execute"}
            reply = Reply("call", call=Call(self.scenario, self.alias, ARGS.copy()))
            self.rounds.append((serial, reply))
            return reply
        checks["one_result"] = event["n"] == 2
        check_tool(event, turns, self.rounds, self.result, not self.approved)
        return Reply("answer" if self.approved else "refused", self.final)


def audit(ui):
    path = audit_path(ui.profile)
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def check_audit(rows, pid, expected):
    require(all(row["ppid"] == int(pid) for row in rows), "工具子进程不属于本次签名应用。")
    actions = [row for row in rows if row["event"] != "discover"]
    require([row["event"] for row in actions] == expected, "gcd 调用或完成次数不符。")
    if not expected:
        return
    call = actions[0]
    require(all(call.get(k) == v for k, v in ARGS.items()) and
            any(row["event"] == "discover" and row["pid"] == call["pid"] for row in rows),
            "gcd 调用参数或实际发现进程不符。")
    if len(expected) == 2:
        require(actions[1]["pid"] == call["pid"] and actions[1]["result"] == 36, "gcd 返回值或进程不符。")


def run(ui, cases=None):
    """使用 PythonWindow 已持有的本机服务。拒绝和批准分别在新的话题中进行。"""
    require(not cases or set(cases) == set(CASES), "未知的 MCP 场景。")
    alias = setup_stdio(ui)
    topics = set()
    for approved in (False, True):
        case = GcdCase(alias, approved)
        offset = len(audit(ui))
        ui.send_case(case, model=ui.models[0])
        ui.wait("=~需要你的批准", ALLOW, DENY, "=~gcd", "=~108", "=~72", timeout=15)
        answer, call = pending(ui, "gcd")
        require(answer["topicId"] not in topics, "拒绝后未切换至新话题。")
        topics.add(answer["topicId"])
        check_audit(audit(ui)[offset:], ui.pid, [])
        _capture(ui, case.scenario + "-approval", topic=answer["topicId"], call=call, executed=0)
        started = approve(ui, approved, "gcd")
        if approved:
            ui.wait("AXButton=暂停", condition=lambda: any(r["event"] == "call" for r in audit(ui)[offset:]), timeout=10)
            rows = audit(ui)[offset:]
            check_audit(rows, ui.pid, ["call"])
            require(ui.saved()[0]["status"] == "running", "已批准但未见工具运行状态。")
            _capture(ui, "gcd-running", topic=answer["topicId"], call=call, audit=rows)
        ui.wait("AXButton=发送", "=~" + ("最大公约数为 36" if approved else "收到拒绝信息"),
                absent=(ALLOW, DENY, "AXButton=暂停"), timeout=18)
        elapsed = (time.monotonic_ns() - started) // 1_000_000
        current, history = ui.saved()
        require(current["id"] == answer["id"] and current["status"] == "complete"
                and body(history[current["parentId"]]) == case.question and body(current) == case.final,
                "回答、问题或话题不符。")
        tools = [p for p in current["segments"] if p["kind"] == "tool"]
        require(len(tools) == 1 and tools[0]["status"] == ("success" if approved else "rejected")
                and tools[0]["call"] == call and tools[0]["result"] == case.result and tools[0]["approved"] is approved,
                "保存的调用、审批或工具输出错误。")
        results = [r for turn in current["rounds"] for r in turn["results"]]
        require(results == [dict(id=call["id"], name=alias, content=case.result, failed=not approved)],
                "工具回传缺失或重复。")
        with ui.server.lock:
            wire = deepcopy(case.status())
        require(not wire["failures"] and [e["action"] for e in wire["events"]] ==
                ["call", "answer" if approved else "refused"] and all(e["sent"] for e in wire["events"]),
                "模型回环服务未收到唯一正确的工具结果。")
        rows = audit(ui)[offset:]
        check_audit(rows, ui.pid, ["call", "completed"] if approved else [])
        _capture(ui, case.scenario, topic=current["topicId"], answer=current["id"], tool=tools[0],
                 elapsedMs=elapsed, text=case.final, wire=wire, audit=rows, auditOffset=offset,
                 model=current["model"]["model"], binding=binding(ui, SERVICE))


def verify_reopen(ui, before):
    """核对两个话题的原始调用和审计日志。保留重启时已选话题，不发送或重新执行。"""
    guard(ui)
    recorded = server(ui)
    require(recorded and recorded["enabled"], "重开后未找到已启用的数学工具。")
    ledger = audit(ui)
    checked = []
    for approved, key in ((False, "gcd-deny"), (True, "gcd-approve")):
        path = before / (key + ".json")
        require(path.resolve() == path and path.is_relative_to(CONTEXT) and path.stat().st_nlink == 1,
                "重开对照必须来自隔离资料下的本轮证据。")
        old = json.loads(path.read_text())
        require(old["pid"] != int(ui.pid) and old["executableMtimeNs"] == ui.build, "没有确认同一版应用退出重开。")
        require(binding(ui, SERVICE, old["topic"]) == recorded["id"] == old["binding"], "助手的数学服务绑定已变化。")
        with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
            row = db.execute("SELECT payload FROM message WHERE topic_id=? AND id=?",
                             (old["topic"], old["answer"])).fetchone()
        require(row, "原话题或回答已丢失。")
        message = json.loads(row[0])
        parts = [p for p in message["segments"] if p["kind"] == "tool"]
        require(message["status"] == "complete" and body(message) == old["text"] and parts == [old["tool"]]
                and message["model"]["model"] == old["model"] == FLASH["model"]
                and message["model"]["endpoint"] == ui.models[0]["endpoint"], "重开后模型、批准记录或结果变化。")
        call = old["tool"]["call"]
        require(call["arguments"] == ARGS and call["name"] == recorded["tools"][0]["alias"]
                and old["tool"]["approved"] is approved, "重开后的调用参数、权限或工具名不符。")
        offset = old["auditOffset"]
        require(ledger[offset:offset + len(old["audit"])] == old["audit"], "此前的工具进程记录已变化。")
        check_audit(old["audit"], old["pid"], ["call", "completed"] if approved else [])
        checked.append(dict(sourcePid=old["pid"], topic=old["topic"], answer=old["answer"], call=call, approved=approved))
    repeated = [r for r in audit(ui) if r["ppid"] == int(ui.pid) and r["event"] != "discover"]
    require(not repeated, "重开后发现额外的 gcd 调用。")
    result = dict(pid=int(ui.pid), executableMtimeNs=ui.build, checked=checked, repeated=repeated)
    with (ui.out / "gcd-reopen.json").open("x", encoding="utf-8") as out:
        json.dump(result, out, ensure_ascii=False, indent=2)
    print("已核实两个 gcd 话题重开后的调用、审批、输出与零重跑。", flush=True)
