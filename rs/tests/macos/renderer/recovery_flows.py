"""原版入口普通话题压缩及工具断流后重开续写。由 live.py 统一管理应用和本地回放。

python3 -B rs/tests/macos/renderer/live.py --run --suite recovery --reopen
交互模式依次输入 recovery compact、recovery checkpoint、reopen。
"""

from copy import deepcopy
import json

import evidence
import mcp_flows as mcp
from checks import check_tool
from live import PORT, body, require
from revisit import select_topic
from sample import FLASH, PROMPT
from scenarios import Session, continued
from wire import Reply

CASES = ("compact", "checkpoint")
OLD = ("首段。已知加法满足交换律。" + "讨论整数的加法和乘法。" * 180 +
       "只在中间出现。" + "请保留代数运算的条件。" * 180 + "末段。据此举例。")
FOLLOW = "请将刚才的结论用于两个整数。"
EXAMPLE = "交换两个加数不改变和。"
FINAL = "例如三加二等于二加三。"
PREFIX = "【本地合成】根据已完成的计算，最大公约数为 $3"
TAIL = "6$。核对完毕。"
CONTINUE = "AXButton=继续生成"
PAUSED = (CONTINUE, "=~响应传输中断", "=~根据已完成的计算")
SYSTEM = {"role": "system", "content": PROMPT}


def local_models(server):
    require(server.server_port == PORT, "仅使用同一签名实例的本机回放服务")
    return [dict(id="rs-compact::rs-compare", name="短上下文回放", protocol="chat", model="rs-compare",
                 endpoint=f"http://127.0.0.1:{PORT}/v1", tools=False, contextWindow=2048, maxTokens=256,
                 maxToolRounds=100, retries=0)]


class Compact(Session):
    question = OLD

    def __init__(self):
        super().__init__("compact")

    def choose(self, event, request, turns, names, serial):
        checks = event["checks"]
        checks["prompt"] = turns[0] == SYSTEM
        checks["chat"] = event["protocol"] == "chat"
        if event["n"] == 1:
            checks["original"] = turns[1:] == [{"role": "user", "content": OLD}]
            checks["flash"] = event["router"] and event["model"] == FLASH["model"]
            return Reply("original", EXAMPLE)
        checks["short_window"] = event["model"] == "rs-compare" and event["limit"] == 256 and not names
        checks["followup"] = event["n"] == 2 and turns[2:] == [{"role": "user", "content": FOLLOW}]
        note = turns[1]["content"]
        checks["summary"] = (turns[1]["role"] == "user" and "2 条历史记录摘录，仅作背景" in note
                             and len(note) < len(OLD) // 3 and "只在中间出现" not in note
                             and all(s in note for s in ("首段", "末段", EXAMPLE)))
        event["excerptChars"] = len(note)
        return Reply("compact", FINAL)


class Recovery(mcp.GcdCase):
    def __init__(self, alias):
        super().__init__(alias, True)
        self.scenario = "recovery-gcd"
        self.resuming = False

    def choose(self, event, request, turns, names, serial):
        checks = event["checks"]
        checks["prompt_question"] = turns[:2] == [SYSTEM, {"role": "user", "content": self.question}]
        if event["n"] <= 2:
            reply = super().choose(event, request, turns, names, serial)
            return reply if event["n"] == 1 else Reply("drop", PREFIX, end="drop")
        checks["user_resume"] = self.resuming and event["n"] == 3
        checks["route"] = event["router"] and event["protocol"] == "chat" and event["model"] == FLASH["model"]
        check_tool(event, turns, self.rounds, self.result, False, suffix=2)
        checks["prefix"] = len(turns) == 6 and continued(turns, PREFIX)
        checks["continue"] = "Use the existing tool results." in turns[-1]["content"]
        return Reply("resume", TAIL)


def receipt(server, case, actions):
    with server.lock:
        wire = deepcopy(case.status())
    require(not wire["failures"] and [e["action"] for e in wire["events"]] == actions
            and all(e["sent"] for e in wire["events"]), f"请求顺序或内容不符 {wire}")
    return wire


def check():
    from checks import ROUTER, tool_round

    case = Recovery("mcp_gcd_fixture")
    turns = [SYSTEM, {"role": "user", "content": case.question}]
    request = dict(model=FLASH["model"], stream=True, messages=turns, stream_options={"include_usage": True},
                   tools=[{"type": "function", "function": {"name": case.alias}}])
    _, reply, options = case.prepare("chat", ROUTER, request)
    require(reply.action == "call" and reply.call.args == mcp.ARGS, "缺少公开计算请求")
    turns.extend(tool_round("chat", True, reply, options["serial"], "36", False, False))
    _, drop, _ = case.prepare("chat", ROUTER, request)
    require(drop.action == drop.end == "drop", "工具结果返回后没有制造传输中断")
    turns.extend([dict(role="assistant", content=drop.text), dict(role="user", content="Use the existing tool results.")])
    require(deepcopy(case).prepare("chat", ROUTER, request)[1].http == 422, "未获操作指令就允许自动续写")
    case.resuming = True
    repeated = dict(request, messages=turns[:4] + turns[2:])
    require(deepcopy(case).prepare("chat", ROUTER, repeated)[1].http == 422, "重复的工具调用未被拒绝")
    _, resumed, _ = case.prepare("chat", ROUTER, request)
    require(not case.failures and resumed.action == "resume" and drop.text + resumed.text == PREFIX + TAIL,
            "未能接回原公式")
    print("已检查断流位置、手动续写及重复工具记录的拒绝条件。")


def capture(ui, stage, **fields):
    mcp.guard(ui)
    info = ui.capture_window(ui.out / (stage + ".png"))
    info.update(pid=int(ui.pid), executableMtimeNs=ui.build, entry=evidence.ENTRY, selection=ui.state(), **fields)
    with (ui.out / (stage + ".json")).open("x", encoding="utf-8") as output:
        json.dump(info, output, ensure_ascii=False, indent=2)
    print("压缩与恢复", stage, flush=True)


def compact(ui):
    case = Compact()
    model, = local_models(ui.server)
    require(model in ui.models, "未装入压缩专项的短上下文模型")
    ui.send_case(case, model=ui.models[0])
    ui.wait("AXButton=发送", "=~" + EXAMPLE, condition=lambda: ui.selected_status("complete"), timeout=18)
    first, original = ui.saved()
    require(len(original) == 2 and body(first) == EXAMPLE and body(original[first["parentId"]]) == OLD,
            "首轮长问题或回答不完整")
    case.question = FOLLOW
    ui.send_case(case, followup=True, model=model)
    ui.wait("AXButton=发送", "=~" + FINAL, condition=lambda: ui.selected_status("complete"), timeout=18)
    last, history = ui.saved()
    question = history[last["parentId"]]
    require(len(history) == 4 and all(history[k] == v for k, v in original.items())
            and question["parentId"] == first["id"] and body(question) == FOLLOW
            and last["model"]["contextWindow"] == 2048 and body(last) == FINAL,
            "压缩后原文、追问或分支发生变化")
    capture(ui, "compact", originalChars=len(OLD), first=first["id"], answer=last["id"],
            wire=receipt(ui.server, case, ["original", "compact"]))


def verify_answer(answer, call, wire, complete):
    text = PREFIX + TAIL if complete else PREFIX
    status = "complete" if complete else "interrupted"
    require(answer["status"] == status and body(answer) == text
            and [s["text"] for s in answer["segments"] if s["kind"] == "text"] == [text],
            "断流或续写时正文发生重复、分段或丢失")
    tools = [s for s in answer["segments"] if s["kind"] == "tool"]
    results = [r for turn in answer["rounds"] for r in turn["results"]]
    require(len(tools) == 1 and tools[0]["call"] == call and tools[0]["result"] == "36"
            and tools[0]["approved"] is True and tools[0]["status"] == "success"
            and results == [dict(id=call["id"], name=call["name"], content="36", failed=False)]
            and answer["remainingRounds"] == answer["model"]["maxToolRounds"] - 1,
            "工具调用、批准、回传结果或剩余轮数不符")
    rounds = [dict(e["usage"], cost=None) for e in wire["events"] if "usage" in e]
    require(answer["roundUsage"] == rounds and answer["usage"] == dict(wire["usage"], cost=None),
            "续写覆盖或重复累计了已收到的用量")


def checkpoint(ui):
    case = Recovery(mcp.setup_stdio(ui))
    offset = len(mcp.audit(ui))
    ui.send_case(case, model=ui.models[0])
    ui.wait(mcp.ALLOW, mcp.DENY, "=~gcd", timeout=12)
    pending, call = mcp.pending(ui, "gcd")
    mcp.check_audit(mcp.audit(ui)[offset:], ui.pid, [])
    mcp.approve(ui, True, "gcd")
    ui.wait(*PAUSED, "AXButton=发送", condition=lambda: ui.selected_status("interrupted"), timeout=20)
    answer, history = ui.saved()
    require(len(history) == 2 and pending["id"] == answer["id"] and body(history[answer["parentId"]]) == case.question
            and "响应传输中断" in answer["error"], "没有在原回答触发真实传输中断")
    wire = receipt(ui.server, case, ["call", "drop"])
    verify_answer(answer, call, wire, False)
    audit = mcp.audit(ui)[offset:]
    mcp.check_audit(audit, ui.pid, ["call", "completed"])
    capture(ui, "checkpoint", answer=answer, call=call, wire=wire, audit=audit, offset=offset)
    ui.server.recovery = case


def run(ui, cases=None):
    mcp.guard(ui)
    for key in cases or CASES:
        {"compact": compact, "checkpoint": checkpoint}[key](ui)


def verify_reopen(ui, previous):
    path = previous / "checkpoint.json"
    if not path.exists():
        return
    mcp.guard(ui)
    saved = json.loads(path.read_text())
    require(saved["pid"] != int(ui.pid) and saved["executableMtimeNs"] == ui.build, "需重开同一签名版本")
    answer = select_topic(ui, saved["selection"]["topic"])
    ui.wait(*PAUSED, "AXButton=发送", timeout=10)
    case = ui.server.recovery
    require(answer == saved["answer"] and receipt(ui.server, case, ["call", "drop"]) == saved["wire"],
            "重开后检查点改变或自动发起续写")
    start = saved["offset"]
    require(mcp.audit(ui)[start:start+len(saved["audit"])] == saved["audit"], "工具审计记录已改变")
    capture(ui, "reopened", sourcePid=saved["pid"], answer=answer["id"], wire=saved["wire"])


def resume_after_reopen(ui, previous):
    """主驱动完成无额外请求、无额外工具调用和历史不变检查后，才允许续写。"""
    path = previous / "checkpoint.json"
    if not path.exists():
        return
    mcp.guard(ui)
    saved = json.loads(path.read_text())
    old = saved["answer"]
    require((ui.out / "reopened.json").is_file() and saved["pid"] != int(ui.pid)
            and select_topic(ui, old["topicId"]) == old, "尚未核验重开的原始检查点")
    ui.wait(*PAUSED)
    case = ui.server.recovery
    before = [e for e in mcp.audit(ui) if e["event"] != "discover"]
    with ui.server.lock:
        require(not case.resuming and case.status() == saved["wire"], "检查点已用过或发生额外请求")
        case.resuming = True
        ui.server.session, ui.server.whole = case, False
    ui.click("继续生成")
    ui.wait("AXButton=发送", "AXButton=重新生成", "=~核对完毕", absent=(CONTINUE, mcp.ALLOW, mcp.DENY),
            condition=lambda: ui.selected_status("complete"), timeout=18)
    answer, history = ui.saved()
    require(len(history) == 2 and all(answer[k] == old[k] for k in ("id", "parentId", "topicId", "model"))
            and answer["attemptId"] != old["attemptId"], "续写未在原回答建立独立尝试")
    wire = receipt(ui.server, case, ["call", "drop", "resume"])
    verify_answer(answer, saved["call"], wire, True)
    after = [e for e in mcp.audit(ui) if e["event"] != "discover"]
    require(after == before, "续写时重复调用了已完成的工具")
    capture(ui, "resumed", answer=answer, wire=wire, priorToolEvents=before, toolEvents=after)
