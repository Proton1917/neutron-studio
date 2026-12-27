"""2.3.5 React 入口的签名应用协议验收。只使用统一驱动已分配的 PID 和本地模型。

source .context/env.sh
python3 -B rs/tests/macos/renderer/protocol_flows.py --list
python3 -B rs/tests/macos/renderer/protocol_flows.py --check
python3 -B rs/tests/macos/renderer/live.py --check --suite routes
python3 -B rs/tests/macos/renderer/live.py --run --suite routes --only responses astra-http astra-sse claude grok deepseek router-drop --reopen
--run 使用已隔离的签名应用。独立 --check 只校验场景定义和已有菜单样本，不访问 GUI、网络或钥匙串。
"""

import argparse
from copy import deepcopy
import importlib.util
import json
from pathlib import Path
import sys
import time
from types import SimpleNamespace

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TESTS = HERE.parents[1]
sys.path[:0] = [str(TESTS / rel) for rel in ("macos/matrix", "macos/renderer", "compare/fixtures", "compare")]

spec = importlib.util.spec_from_file_location("signed_protocols", HERE.parent / "protocol_flows.py")
legacy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(legacy)

import evidence
import flows
import mcp_flows as mcp
from driver import Missing
from electron import model_id
from live import PORT, body, require
from sample import MODELS, PROMPT, QUESTION
from scenarios import ANSWER, CODE, PREFIX, SCENARIOS, TAIL, TEXT

# 普通 Responses 使用同一 Astra 模型，明确关闭 Pro，分别核对两种请求。
CASES = {
    **legacy.CASES,
    "responses": ("astra", "tool"),
    "responses-drop": ("astra", "drop"),
    "responses-error": ("astra", "error"),
    "router": ("router-flash", "tool"),
    "router-error": ("router-flash", "error"),
    "deepseek-error": ("deepseek", "error"),
    "deepseek-drop": ("deepseek", "drop"),
    "claude-drop": ("claude", "drop"),
    "grok-drop": ("grok", "drop"),
    "router-drop": ("router-pin", "drop"),
}
TOOL_CASES = {"tool", "astra", "drop", "deadline-http", "deadline-sse"}
SEND, PAUSE, CONTINUE = "AXButton=发送", "AXButton=暂停", "AXButton=继续生成"
SLIDER, MULTI = "AXSlider", "AXCheckBox=多选"
DEFAULTS = ("AXCheckBox=默认", "AXButton=默认")
PINS = dict(only=["DeepSeek"], order=["DeepSeek"], allow_fallbacks=False)


def local_models(server):
    require(server.server_port == PORT, "原版入口仅接受 18936 公开回环")
    models = legacy.local_models(server)
    for source in MODELS:
        models[source["id"]]["id"] = source["id"]
    flash = models["router-flash"]
    flash["provider"] = None
    models["router-pin"] = dict(flash, id="rs-pin::" + flash["model"], name="DeepSeek 1214 · 指定上游",
                                provider=deepcopy(PINS))
    for name in ("chat", "retry"):
        models[name]["id"] = "rs-" + name + "::rs-compare"
    return models


def unique_id(model):
    return model["id"] if "::" in model["id"] else model_id(model)


def route_for(key):
    route, case = CASES[key]
    persistent = route in ("astra", "router-astra") and not key.startswith("responses")
    wire = ("responses" if persistent or route in ("astra", "grok") else
            "messages" if route == "claude" else "chat")
    return route, case, persistent, wire


def set_pro(ui, enabled=True, shot=None):
    """只在原版的响应设置内操作唯一的强度滑杆。高亮标签为 aria-live，刻度文字为 aria-hidden。"""
    ui.wait(flows.SPEED)
    ui.press(flows.SPEED)
    ui.wait(SLIDER, "=~强度")
    require(len(list(ui.lines(SLIDER))) == 1, "推理强度滑杆不唯一")
    if enabled:
        for _ in range(9):
            if ui.has("AXStaticText=Pro") or ui.has("AXSlider=Pro"):
                break
            before = next(ui.lines(SLIDER))
            ui.action("increment", SLIDER)
            ui.wait(SLIDER, condition=lambda: next(ui.lines(SLIDER)) != before or ui.has("AXStaticText=Pro"))
        require(ui.has("AXStaticText=Pro") or ui.has("AXSlider=Pro"), "未确认滑杆到达 Pro")
    else:
        reset = next((name for name in DEFAULTS if ui.has(name)), None)
        if reset:
            ui.press(reset)
        ui.wait(SLIDER, absent=DEFAULTS)
    if shot:
        shot()
    flows.dismiss(ui, SLIDER)
    ui.ax("focus", "AXTextArea")
    ui.wait(flows.SPEED, "AXTextArea", absent=(SLIDER,),
            condition=lambda: any("[焦点]" in n for n in ui.lines("AXTextArea")))


class RouteSession(legacy.RouteSession):
    def __init__(self, key, generation):
        self.route, case, self.persistent, self.protocol = route_for(key)
        self.question = QUESTION
        limit = legacy.LIMITS.get("router-flash" if self.route == "router-pin" else self.route, 0)
        super().__init__(case, generation, limit)

    def choose(self, event, request, turns, names, serial):
        checks = event["checks"]
        checks["selected_protocol"] = event["protocol"] == self.protocol
        if self.protocol == "chat":
            checks["assistant_prompt"] = turns[0] == {"role": "system", "content": PROMPT}
            turns = turns[1:]
        else:
            field = "instructions" if self.protocol == "responses" else "system"
            checks["assistant_prompt"] = request.get(field) == PROMPT
        if self.route == "router-pin":
            checks["pinned_upstream"] = request.get("provider") == PINS
        if self.route in ("astra", "router-astra") and not self.persistent:
            checks["ordinary_responses"] = (
                "persistent" not in request.get("reasoning", {}).get("experimental", {})
                and not any(t.get("type") == "clock" for t in request.get("tools", []))
                and "reasoning.encrypted_content" in request.get("include", [])
            )
        reply = super().choose(event, request, turns, names, serial)
        if self.persistent:
            checks["requested_pro"] = checks.get("persistent") is True
        return reply


class Route:
    """复用旧版调用、原始输出、SQLite 和用量检查，窗口操作交给本轮 PythonWindow。"""

    def __init__(self, ui, key, model):
        self.ui, self.key, self.selected = ui, key, model
        self.route, self.scenario, self.astra, self.wire = route_for(key)
        self.out = ui.out / key
        self.out.mkdir()
        self.first = self.completed = None
        self.start_pid = ui.pid
        self.actions = []
        self.screenshot = self.onscreen = True
        self.model = deepcopy(model)
        if model["protocol"] == "openRouter":
            self.model["options"] = {"serviceTier": "default"}
        if model["protocol"] == "anthropic":
            self.model["maxTokens"] = legacy.LIMITS["claude"]
        self.entry = []
        self.markers = ()

    def __getattr__(self, name):
        return getattr(self.ui, name)

    def snapshot(self, stage):
        info = legacy.Protocols.snapshot(self, stage)
        info.update(entry=evidence.ENTRY, entryControls=self.entry, route=self.route,
                    modelId=unique_id(self.selected), pro=self.astra, topic=self.state()["topic"],
                    markers=self.markers, synthetic=True)
        return info

    def selection_shot(self):
        info = self.snapshot("pro" if self.astra else "standard")
        info.update(slider=next(self.lines(SLIDER)), model=self.selected["name"])
        name = "pro.json" if self.astra else "standard.json"
        (self.out / name).write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")

    def choose(self, expected):
        name = self.selected["name"]
        self.press(flows.PICKER)
        self.wait(flows.MODEL, MULTI, "AXList")
        if '"1"' in next(self.lines(MULTI)):
            self.press(MULTI)
            self.wait(MULTI, condition=lambda: '"0"' in next(self.lines(MULTI)))
        try:
            flows.model_target(self.tree, name)
        except Missing:
            flows.enter_text(self.ui, flows.MODEL, name)
            self.wait("AXList", "AXStaticText=~" + name)
        target, ordinal = flows.model_target(self.tree, name)
        info = self.snapshot("picker")
        info.update(target=target, ordinal=ordinal, previous=self.state()["modelId"])
        (self.out / "picker.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
        if self.state()["modelId"] == expected:
            flows.dismiss(self.ui, flows.MODEL)
        else:
            flows.choose_model(self.ui, name)

    def submit(self, text, *, followup=False):
        self.idle()
        self.preflight()
        if not followup and self.state()["leaf"]:
            topic = self.state()["topic"]
            self.press("新对话")
            self.wait(SEND, mcp.ASSISTANT, "AXTextArea", absent=("AXButton=编辑",),
                      condition=lambda: self.state()["topic"] != topic and not self.state()["leaf"])
        self.wait(*evidence.HOME, flows.PICKER, mcp.ASSISTANT)
        self.entry = [next(self.lines(name)) for name in evidence.HOME]
        self.entry.extend(next(self.lines(s)) for s in evidence.SIDEBAR if self.has(s))
        require(len(self.entry) == 4, "未确认原版窗口侧边栏控件")
        expected = unique_id(self.selected)
        if not followup:
            self.choose(expected)
        self.wait(flows.PICKER, condition=lambda: self.state()["modelId"] == expected)
        if not followup and self.route in ("astra", "router-astra"):
            set_pro(self.ui, self.astra, self.selection_shot)
        require(len(list(self.lines("AXTextArea"))) == 1 and "[不可用]" in next(self.lines(SEND)),
                "需要唯一且空白的聊天输入框")
        flows.enter_text(self.ui,"AXTextArea",text)
        self.wait(SEND, condition=lambda: "[不可用]" not in next(self.lines(SEND)))
        mcp.guard(self.ui)
        require(self.state()["modelId"] == expected, "发送前模型已更换")
        self.click("发送")

    def record(self, stage, status, text, reason, *markers):
        self.wait(*markers, absent=() if status == "approval" else (PAUSE,), timeout=40,
                  condition=lambda: self.ui.selected_status(status))
        self.markers = markers
        return legacy.Protocols.record(self, stage, status, text, reason, *markers)

    def play(self):
        case = self.scenario
        tool = case in TOOL_CASES
        with self.server.lock:
            self.server.session = RouteSession(self.key, self.server.session.generation + 1)
            self.server.whole = self.key == "compat-whole"
        self.submit(QUESTION)
        if tool:
            self.actions.append("call")
            pending = self.record("approval", "approval", "", "tool_use" if self.wire == "messages" else "tool_calls",
                                  mcp.ALLOW, mcp.DENY, "=~python_execute")
            current, call = mcp.pending(self.ui, "python_execute")
            require(current == pending and call["arguments"] == {"code": CODE},
                    "审批前待执行内容变化或不是本仓库公开的矩形脚本")
            mcp.approve(self.ui, True, "python_execute")
        if case == "slow":
            self.wait(PAUSE, "=~方格大小为")
            self.click("暂停")
            self.wait(CONTINUE)
            time.sleep(1.4)
        pause = "expired" if case.startswith("deadline") else case
        if self.key == "claude-error":
            pause = self.key
        if pause in legacy.PAUSES:
            self.actions.append("expired" if case.startswith("deadline-") else case)
            status, hint, text, reason = legacy.PAUSES[pause]
            if case == "length":
                hint = "供应商提前结束"
            if case == "slow":
                hint = "方格大小为"
            interrupted = self.record("pause", status, text, reason, CONTINUE, "=~" + hint)
            if status == "error":
                return
            self.preflight()
            require(self.saved()[0] == interrupted and len(list(self.lines(CONTINUE))) == 1, "续写前回答状态已变化")
            self.click("继续生成")
        elif case == "retry":
            self.actions.append("retry")
        self.actions.append("answer")
        finish = {"responses": "completed", "messages": "end_turn", "chat": "stop"}[self.wire]
        if tool:
            text, marker = ANSWER, "=~一组最优排列"
        elif case == "deadline":
            text, marker = "【本地合成】已核对原始输出和 24 小时续期请求。", "=~24 小时续期"
        elif case in ("thinking", "retry"):
            text, marker = TEXT, "=~流式正文"
        else:
            text, marker = PREFIX + TAIL + "已从断点续写。", "=~已从断点续写"
        self.completed = self.record("answer", "complete", text, finish, "AXButton=重新生成", marker)
        if pause in legacy.PAUSES:
            require(self.completed["attemptId"] != interrupted["attemptId"], "续写没有创建独立尝试")
        if case == "tool":
            self.submit(legacy.FOLLOW, followup=True)
            self.actions.append("followup")
            self.record("followup", "complete", "【本地合成】已核对上一轮工具结果和正文。", finish,
                        "=~已核对上一轮工具结果和正文")


def run(ui, cases=None):
    keys = list(dict.fromkeys(cases or CASES))
    require(keys and set(keys) <= set(CASES), "协议场景无效")
    mcp.guard(ui)
    models = local_models(ui.server)
    for key in keys:
        target = models[CASES[key][0]]
        require([m for m in ui.models if m["name"] == target["name"]] == [target], "配置不符：" + key)
    if any(CASES[key][1] in TOOL_CASES for key in keys) and not mcp.binding(ui, mcp.PYTHON):
        mcp.setup_python(ui)
    results = {}
    whole = ui.server.whole
    try:
        for key in keys:
            route = Route(ui, key, models[CASES[key][0]])
            print("协议验收", key, flush=True)
            result = results[key] = dict(status="待验", scenario=route.scenario)
            try:
                route.play()
                if route.astra:
                    set_pro(ui, False)
                result.update(status="AX 和回执通过，画面待验", model=route.model["model"], pro=route.astra,
                              protocol=route.wire, actions=route.actions, screenshot=route.screenshot, onscreen=route.onscreen)
            except Exception as error:
                result.update(status="未通过" if isinstance(error, Missing) else "受阻", reason=str(error))
                with ui.server.lock:
                    result["wire"] = deepcopy(ui.server.session.status())
                (route.out / "failure.ax").write_text(ui.tree)
                raise
            finally:
                summary = dict(entry=evidence.ENTRY, synthetic=True, pid=int(ui.pid),
                               executableMtimeNs=ui.build, cases=results)
                (ui.out / "routes.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n")
    finally:
        ui.server.whole = whole
    return results


def verify_reopen(ui, before):
    """共用驱动已经逐条比对整库。在原话题仍被选中时，另核对画面，不重发。"""
    ui.preflight()
    previous = json.loads((before / "routes.json").read_text())
    require(previous["pid"] != int(ui.pid) and previous["executableMtimeNs"] == ui.build,
            "未确认使用同一版签名应用重开")
    state = ui.state()
    for key in previous["cases"]:
        folder = before / key
        path = next(folder / name for name in ("followup.json", "answer.json", "pause.json")
                    if (folder / name).is_file())
        old = json.loads(path.read_text())
        if old["topic"] != state["topic"]:
            continue
        ui.wait(*old["markers"], timeout=12)
        saved, _ = ui.saved()
        require(state["leaf"] == old["answer"] and saved["id"] == old["answer"]
                and state["modelId"] == old["modelId"] and saved["attemptId"] == old["attempt"]
                and saved["status"] == old["status"] and body(saved) == old["text"]
                and saved["usage"] == old["usage"] and saved["remainingRounds"] == old["remainingRounds"],
                "重开后回答、选定模型、用量或剩余轮数发生变化")
        info = ui.capture_window(ui.out / "routes-reopened.png")
        info.update(entry=evidence.ENTRY, previousPid=previous["pid"], executableMtimeNs=ui.build,
                    case=key, answer=saved["id"], observed=[next(ui.lines(item)) for item in old["markers"]])
        (ui.out / "routes-reopened.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
        return
    print("重开时选中了其他专项的话题，协议组只有整库比对，无重开画面。", flush=True)


def check():
    models = local_models(SimpleNamespace(server_port=PORT))
    require(len({unique_id(m) for m in models.values()}) == len(models), "模型 ID 重复")
    require(all(m["endpoint"] == "http://127.0.0.1:18936/v1" for m in models.values()), "含非回环端点")
    for key in CASES:
        route, scenario, _, _ = route_for(key)
        require(route in models and scenario in SCENARIOS, key + " 未对接回环")
    sample = evidence.AX_FIXTURES / "model.ax"
    if sample.is_file():
        tree = sample.read_text()
        for item in MODELS:
            flows.model_target(tree, item["name"])
        print("已核对 2.3.5 React 实拍控件树的六个选模入口")
    print(len(models), "个本机模型配置，", len(CASES), "个协议场景，未启动应用或服务")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--list", action="store_true")
    mode.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.list:
        for name in CASES:
            print(name, *route_for(name))
    else:
        check()
