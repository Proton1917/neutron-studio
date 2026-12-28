"""签名的 2.3.5 React 窗口，共用当前回放进程，重开时仅回读已保存的四个状态。"""

from copy import deepcopy
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

from compare_flow import GCD_QUESTION
import evidence
import flows
import frame_check
from live import require
import mcp_flows as mcp
from observe import COMPLETE, PREFIX, STAGES, observed
from sample import QUESTION, model
from scenarios import Session
from states import live_states
from wire import Pause, chat

CASES = ("chat", "tools", "light", "dark")
PLAN = {s["slug"]: s for s in live_states(None)}
ACTIONS = {
    "thinking": (["compare"], "thinking"),
    "partial": (["compare"], "partial"),
    "stop": (["compare"], "disconnected"),
    "resume": (["compare", "answer"], None),
    "regenerate": (["compare", "answer", "compare"], "complete"),
    "approval": (["call"], None),
    "deny": (["call", "refused"], None),
    "running": (["call"], None),
    "result": (["call", "answer"], None),
}


def local_models(server):
    return [model("rs-compare::rs-compare", "rs-compare", "chat", f"http://127.0.0.1:{server.server_port}/v1",
                  "rs-compare", 1048576)]


def check():
    keys = [*ACTIONS, "reopen", "tool-reopen"]
    require({f"live-{k}-{theme}-1160" for k in keys for theme in ("light", "dark")} == PLAN.keys()
            and {"live-" + k for k in keys} == STAGES.keys(), "回放时点和同版截图清单不一致")
    case = Session("compare")
    question = dict(role="user", content=QUESTION)
    request = dict(model="rs-compare", stream=True, messages=[question], stream_options={"include_usage": True})
    event, reply, params = case.prepare("chat", {}, request)
    phases = [part.phase for part in chat(reply, **params) if isinstance(part, Pause)]
    require(not case.failures and phases == ["thinking", "partial"] and reply.text == PREFIX,
            "回放的思考阶段或公式截断位置不符")
    request["messages"].extend([dict(role="assistant", content=PREFIX), dict(role="user", content="继续生成")])
    _, resumed, _ = case.prepare("chat", {}, request)
    require(not case.failures and resumed.action == "answer" and reply.text + resumed.text == COMPLETE,
            "回放无法接回完整公式")
    print("已核对 22 个对照时点、SSE 分段和续写内容。")


def publish(ui, image, info):
    path = image.with_suffix(".json")
    with path.open("x") as out:
        json.dump(info, out, ensure_ascii=False, indent=2)
    if info["screenshot"]:
        output = ui.folder / "rs"
        require(output.resolve() == output, "对照目录不能经过符号链接")
        output.mkdir(exist_ok=True)
        with TemporaryDirectory(dir=ui.folder) as work:
            for source in (image, path):
                temp = Path(work) / source.name
                shutil.copyfile(source, temp)
                temp.replace(output / source.name)


class Comparison:
    def __init__(self, ui, theme):
        self.ui, self.theme = ui, theme
        self.model = local_models(ui.server)[0]
        require(self.model in ui.models, "缺少本机 rs-compare 模型")
        flows.prepare(ui, self.item("thinking"))
        self.entry = [next(ui.lines(k)) for k in evidence.HOME]
        self.entry.extend(next(ui.lines(s)) for s in evidence.SIDEBAR if ui.has(s))
        require(len(self.entry) == 4, "未确认原版 React 的入口控件。")
        self.audit_start = len(mcp.audit(ui))

    def item(self, step):
        return PLAN[f"live-{step}-{self.theme}-1160"]

    def send(self, tool=False):
        with self.ui.server.lock:
            generation = self.ui.server.session.generation + 1
        case = Session("compare-mcp" if tool else "compare", generation)
        case.question = GCD_QUESTION if tool else QUESTION
        self.audit_start = len(mcp.audit(self.ui))
        self.ui.send_case(case, model=self.model)
        self.case = case

    def check(self, step, previous):
        ui = self.ui
        item = self.item(step)
        detail = observed(ui.db, "live-" + step, item["input"])
        if not detail:
            return None
        if previous is not None:
            require(detail == previous, "重开后未选中相同回答、分支或工具结果。")
            return dict(detail=detail)
        with ui.server.lock:
            require(ui.server.session is self.case and not self.case.failures, "回放会话变化或协议检查失败")
            wire = deepcopy(self.case.status())
        events = wire["events"]
        expected, phase = ACTIONS[step]
        if [e["action"] for e in events] != expected or events[-1].get("phase") != phase:
            return None
        if phase not in ("thinking", "partial", "disconnected") and not events[-1]["sent"]:
            return None
        result = dict(detail=detail, wire=wire)
        if item["input"] == GCD_QUESTION:
            rows = mcp.audit(ui)[self.audit_start:]
            actual = [row["event"] for row in rows if row["event"] != "discover"]
            calls = ["call", "completed"] if step == "result" else ["call"] if step == "running" else []
            if step == "running" and not actual:
                return None
            mcp.check_audit(rows, ui.pid, calls)
            result.update(audit=rows)
        return result

    def capture(self, step, *, previous=None, linked=None):
        ui, item = self.ui, self.item(step)
        markers = STAGES["live-" + step][3]
        if step == "running":
            markers = ("AXButton=暂停",)
        ui.wait(*markers, timeout=35 if step == "regenerate" else 15,
                condition=lambda: self.check(step, previous))
        before = self.check(step, previous)
        require(before, "当前回放状态已变化")
        detail = before["detail"]
        if linked:
            require(detail["topic"] == linked["topic"] and detail["question"] == linked["question"]
                    and (detail.get("original") if step == "regenerate" else detail["answer"]) == linked["answer"]
                    and detail.get("call") == linked.get("call"), "未沿用预期话题、回答分支或调用")
        ui.preflight()
        image = ui.out / (item["slug"] + ".png")
        visible = ("AXStaticText=36",) if step == "tool-reopen" else ()
        info = frame_check.capture(ui, item, image, ui.capture_window, visible)
        require(info["viewport"] == item["viewport"], "窗口尺寸不匹配")
        ui.wait(*markers, timeout=0)
        require(before == self.check(step, previous), "截图期间状态变化")
        selected = ui.state()
        require(selected["topic"] == detail["topic"] and selected["leaf"] == detail["answer"]
                and selected["modelId"] == self.model["id"] and selected["preferences"]["ui.theme_mode"] == self.theme,
                "采集后话题、模型、主题或回答已变化")
        selected["detail"] = detail
        note = "2.3.5 React · WKWebView。联合回放使用数学家助手，旧版回放使用默认助手。"
        if previous:
            note += "已在新进程核对相同回答。"
        info.update(entry=evidence.ENTRY, entryControls=self.entry, pid=int(ui.pid), executableMtimeNs=ui.build,
                    observed=selected, input=item["input"], theme=self.theme, controls=[next(ui.lines(t)) for t in markers],
                    wire=before.get("wire"), audit=before.get("audit", []), note=note + info.get("note", ""))
        publish(ui, image, info)
        print(item["slug"], "已采集" if info["screenshot"] else "仅 AX", flush=True)
        return detail

    def chat(self):
        self.send()
        first = self.capture("thinking")
        self.capture("partial", linked=first)
        self.ui.click("暂停")
        self.capture("stop", linked=first)
        self.ui.click("继续生成")
        self.capture("resume", linked=first)
        buttons = list(self.ui.lines("AXButton=重新生成"))
        require(len(buttons) == 2, "未匹配一问一答的重新生成按钮。")
        self.ui.click("重新生成", 2)
        return self.capture("regenerate", linked=first)

    def tools(self):
        mcp.setup_stdio(self.ui)
        self.send(tool=True)
        refused = self.capture("approval")
        mcp.approve(self.ui, False, "gcd")
        self.capture("deny", linked=refused)
        self.send(tool=True)
        self.ui.wait(mcp.ALLOW, mcp.DENY, "=~gcd")
        require(self.ui.state()["topic"] != refused["topic"], "拒绝后未创建新话题")
        mcp.approve(self.ui, True, "gcd")
        running = self.capture("running")
        return self.capture("result", linked=running)


def run(ui, cases=None):
    filters = set(cases or [])
    themes = [v for v in ("light", "dark") if not filters.intersection({"light", "dark"}) or v in filters]
    saved = {}
    for theme in themes:
        flow = Comparison(ui, theme)
        if "tools" not in filters:
            saved[theme, "reopen"] = flow.chat()
        if "chat" not in filters:
            saved[theme, "tool-reopen"] = flow.tools()
    if "dark" in themes:
        flows.prepare(ui, PLAN["live-thinking-light-1160"])
    return saved


def select_answer(ui, detail):
    from revisit import select_topic
    select_topic(ui, detail["topic"])


def verify_reopen(ui, pending):
    for (theme, step), detail in pending.items():
        flow = Comparison(ui, theme)
        select_answer(ui, detail)
        if step == "tool-reopen":
            headers = ("AXButton=~次工具调用", "AXButton=~Tools")
            ui.wait(condition=lambda: ui.has("AXButton=~gcd") or any(map(ui.has, headers)))
            if not ui.has("AXButton=~gcd"):
                ui.press(next(header for header in headers if ui.has(header)))
            ui.wait("AXButton=~gcd")
            if not ui.has("AXStaticText=36"):
                ui.press("AXButton=~gcd")
            ui.wait("AXStaticText=36")
            if not ui.ax_only:
                flows.reveal_message(ui, "AXStaticText=36")
        flow.capture(step, previous=detail)
    if pending:
        flows.prepare(ui, PLAN["live-thinking-light-1160"])
