"""签名 RS 主窗口验收，模型响应和用量由本机 SSE 服务合成。

从工作树根目录执行 python3 -B rs/tests/macos/protocol_flows.py --list
检查签名和临时资料用 --check，独占窗口时用 --run，可加 --only astra-http grok。
默认只启动一次。单独核对某个断点或工具回答重开时加 --reopen --only 单个场景。
仅批准仓库内公开的 rectangle.py。证据写到 .context/rs-notes/signed_routes。
"""

import argparse
from contextlib import nullcontext
from copy import deepcopy
import json
from pathlib import Path
import signal
import sys
from tempfile import mkdtemp
import time
from types import SimpleNamespace
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent / "matrix"))

from live import CONTEXT, PORT, Live, Missing, Session, body, isolated, loopback, preflight_app, require
from sample import MODELS, QUESTION
from scenarios import ANSWER, CODE, PREFIX, RESULT, SCENARIOS, TAIL, TEXT
from wire import THOUGHT

FOLLOW = "请核对上一轮工具结果和最终正文。"
CASES = {
    "astra-http": ("astra", "deadline-http"),
    "astra-sse": ("router-astra", "deadline-sse"),
    "astra": ("astra", "astra"),
    "router-astra": ("router-astra", "astra"),
    "astra-drop": ("astra", "drop"),
    "router-astra-drop": ("router-astra", "drop"),
    "deadline": ("astra", "deadline"),
    "unsupported": ("router-astra", "unsupported"),
    "claude": ("claude", "tool"),
    "claude-error": ("claude", "error"),
    "grok": ("grok", "tool"),
    "grok-error": ("grok", "error"),
    "deepseek": ("deepseek", "tool"),
    "router-drop": ("router-flash", "drop"),
    "compat": ("chat", "tool"),
    "compat-whole": ("chat", "tool"),
    "missing": ("chat", "missing"),
    "thinking": ("chat", "thinking"),
    "length": ("chat", "length"),
    "error": ("chat", "error"),
    "retry": ("retry", "retry"),
    "stop": ("retry", "slow"),
}
LIMITS = {"astra": 72000, "router-astra": 72000, "claude": 128000,
          "deepseek": 393216, "router-flash": 393216, "retry": 4096}
REOPEN = {"drop", "deadline-http", "deadline-sse", "tool"}
# 状态、提示、已保存的可见正文、原始结束原因。
PAUSES = {
    "expired": ("interrupted", "持续推理已到期", "", "reasoning_deadline_exceeded"),
    "drop": ("interrupted", "响应传输中断", PREFIX, None),
    "missing": ("interrupted", "缺少 [DONE]", PREFIX, None),
    "length": ("length", "已达输出上限", PREFIX, "length"),
    "thinking": ("interrupted", "未返回最终正文", "", "stop"),
    "slow": ("stopped", "已停止", PREFIX, None),
    "error": ("error", "429", "", None),
    "claude-error": ("error", "Anthropic 请求过于频繁", "", None),
    "unsupported": ("error", "拒绝了 Astra 持续推理", "", None),
}


def local_models(server):
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"
    models = {m["id"]: dict(m, endpoint=endpoint) for m in MODELS}
    models["router-flash"]["provider"] = dict(only=["DeepSeek"], allow_fallbacks=False)
    for route in ("astra", "router-astra"):
        models[route]["maxTokens"] = LIMITS[route]
    models["chat"] = dict(models["deepseek"], name="兼容接口", model="rs-compare", protocol="chat")
    models["retry"] = dict(models["chat"], name="兼容接口重试", maxTokens=LIMITS["retry"], retries=1)
    for model in models.values():
        model["id"] = str(uuid4())
    return models


class RouteSession(Session):
    def choose(self, event, body, turns, names, serial):
        def question(text):
            kind = "text" if event["protocol"] == "messages" else "input_text"
            content = text if event["protocol"] == "chat" else [dict(type=kind, text=text)]
            return dict(role="user", content=content)

        reply = super().choose(event, body, turns, names, serial)
        checks = event["checks"]
        checks["question"] = turns[0] == question(QUESTION)
        if reply.action == "followup":
            checks["followup_question"] = turns[-1] == question(FOLLOW)
        if "astra" in checks:
            checks["foreground"] = not {"background", "background_options", "truncation"}.intersection(body)
            if event["n"] == 1:
                self.tools_sent = body["tools"]
            checks["same_tools"] = self.tools_sent == body["tools"]
        return reply


class Protocols(Live):
    def snapshot(self, stage):
        self.preflight()
        time.sleep(.2)
        info = self.capture_window(self.out / (stage + ".png"))
        self.screenshot &= info["screenshot"]
        self.onscreen &= bool(info.get("onscreen"))
        require(info["viewport"] == [1160, 780], "签名主窗口尺寸发生变化")
        return dict(info, pid=int(self.pid), executableMtimeNs=self.build, theme=self.theme)

    def select_route(self):
        name = self.model["name"]
        self.choose_model(name)
        if self.astra:
            with self.popup("响应设置", "AXSlider=" + name + " 推理档位"):
                self.action("press", "Pro")
                self.wait("=~模型自身的 Pro 与协同不能同时启用")
                info = self.snapshot("pro")
                info.update(route=self.route, model=name, observed=list(self.lines("=Pro")))
                (self.out / "pro.json").write_text(json.dumps(info, indent=2, ensure_ascii=False) + "\n")

    def submit(self, text):
        self.select_route()
        self.fill("AXTextArea=消息", text)
        self.wait("AXButton=发送", condition=lambda: "[不可用]" not in next(self.lines("AXButton=发送")))
        self.preflight()
        self.click("发送")

    def record(self, stage, status, text, reason, *markers):
        self.wait(*markers, absent=() if status == "approval" else ("AXButton=停止生成",),
                  timeout=35 if "call" in self.actions else 8)
        with self.server.lock:
            flow = deepcopy(self.server.session.status())
        events = flow["events"]
        require(not flow["failures"] and [e["action"] for e in events] == self.actions,
                f"协议请求顺序或参数不符 {flow['counts']} {flow['failures']}")
        for event in events:
            require(event["sent"] is (event["action"] != "slow"), "请求未结束或异常断开")
            require(event["model"] == self.model["model"] and event["protocol"] == self.wire
                    and event["router"] == (self.model["protocol"] == "openRouter"), "实际模型或协议错误")
            if self.route in ("router-flash", "router-pin"):
                policy = self.model.get("provider")
                if policy is None:
                    require("pinned_deepseek" not in event and "fallback_disabled" not in event, "默认上游被意外覆盖")
                else:
                    require(policy.get("only")==["DeepSeek"] and policy.get("allow_fallbacks") is False
                            and event.get("pinned_deepseek") is True and event.get("fallback_disabled") is True,
                            "上游路由丢失")
        answer, messages = self.saved()
        parent = messages[answer["parentId"]]
        more = stage == "followup"
        require(parent["role"] == "user" and body(parent) == (FOLLOW if more else QUESTION)
                and len(messages) == (4 if more else 2), "隔离话题或输入不符")
        if more:
            require(parent["parentId"] == self.first and messages[self.first] == self.completed,
                    "追问丢失或改写了上一轮")
        elif self.first is None:
            self.first = answer["id"]
        else:
            require(answer["id"] == self.first, "续接生成了新的回答分支")
        expected = dict(self.model, effort="pro") if self.astra else self.model
        require(answer["model"] == expected and answer["pro"] is None, "保存的模型、档位或模式不符")
        require((answer["status"], body(answer), answer["finishReason"]) == (status, text, reason),
                f"状态、正文或原因不符 {answer['status']} {len(body(answer))} {answer['finishReason']}")
        if status in ("error", "interrupted"):
            require(markers[-1].removeprefix("=~") in (answer["error"] or ""), "界面与保存的异常原因不符")
        receipts = [dict(e["usage"], cost=None) for e in (events[-1:] if more else events) if "usage" in e]
        total = {k: sum(u[k] for u in receipts) for k in ("input", "output", "cached", "reasoning")}
        if any("cacheWritten" in u for u in receipts):
            total["cacheWritten"] = sum(u.get("cacheWritten", 0) for u in receipts)
        require(answer["roundUsage"] == receipts and answer["usage"] == dict(total, cost=None),
                f"分轮或合计用量不符 {answer['roundUsage']}")
        if receipts:
            require(THOUGHT in body(answer, "thinking") and THOUGHT not in text, "思考与正文未分开")
        tools = [s for s in answer["segments"] if s["kind"] == "tool"]
        if "call" in self.actions and not more:
            part, = tools
            call = dict(id=f"call_{self.server.session.generation}_1", name="python_execute", arguments={"code": CODE})
            require(part["call"] == call, "工具 ID、名称或公开的矩形枚举代码不符")
            expected = ("pending", None, None) if status == "approval" else ("success", True, RESULT)
            require((part["status"], part["approved"], part["result"]) == expected, "审批或计算结果不符")
            require(answer["remainingRounds"] == self.model["maxToolRounds"] - 1, "已完成的工具重复扣减或未计入")
        else:
            require(not tools, "出现额外本地工具调用")
        deadlines = []
        if self.astra and receipts:
            for turn in answer["rounds"]:
                raw = turn["raw"]
                items = raw["output"] if isinstance(raw, dict) else raw or []
                deadlines.extend(x["deadline"] for x in items if x["type"] == "reasoning_deadline")
            require(deadlines and ("renewal" not in events[-1]["checks"] or deadlines[-1] == "2099-01-02T00:00:00Z"),
                    "未保存原截止时间或续期后的截止时间")
        info = self.snapshot(stage)
        self.wait(*markers, timeout=0)
        require(self.saved()[0] == answer, "截图期间已保存的状态发生变化")
        info.update(wire=flow, whole=self.server.whole, reopened=self.pid != self.start_pid,
                    deadlines=deadlines, input=body(parent), endpoint=self.model["endpoint"],
                    observed=[next(self.lines(target)) for target in markers],
                    question=parent["id"], answer=answer["id"], attempt=answer["attemptId"],
                    remainingRounds=answer["remainingRounds"],
                    status=status, finishReason=reason, error=answer["error"], text=body(answer),
                    thinking=body(answer, "thinking"), usage=answer["usage"], roundUsage=answer["roundUsage"],
                    tools=[dict(id=t["call"]["id"], name=t["call"]["name"], status=t["status"],
                                approved=t["approved"], result=t["result"]) for t in tools])
        (self.out / (stage + ".json")).write_text(json.dumps(info, indent=2, ensure_ascii=False) + "\n")
        print(self.out.name, stage, self.actions, status, reason, total, flush=True)
        return answer

    def reopen(self, before, *markers):
        self.close()
        self.launch()
        self.wait(*markers)
        require(self.saved()[0] == before, "退出重开后未恢复原回答或保存进度已改变")

    def run_case(self, key, models, reopen):
        self.start_pid = self.pid
        self.screenshot = self.onscreen = True
        self.route, case = CASES[key]
        self.model = models[self.route]
        self.astra = self.route in ("astra", "router-astra")
        self.wire = ("responses" if self.astra or self.route == "grok" else
                     "messages" if self.route == "claude" else "chat")
        self.first, self.actions = None, []
        if self.has("AXButton=编辑消息"):
            self.press("新对话")
        self.wait("AXTextArea=消息", "AXButton=发送", absent=("AXButton=编辑消息",))
        with self.server.lock:
            self.server.whole = key == "compat-whole"
            self.server.session = RouteSession(case, self.server.session.generation + 1, LIMITS.get(self.route, 0))
        self.submit(QUESTION)
        tool = case in ("tool", "astra", "drop", "deadline-http", "deadline-sse")
        if tool:
            self.actions.append("call")
            self.record("approval", "approval", "", "tool_use" if self.wire == "messages" else "tool_calls",
                        "AXButton=批准执行", "AXButton=拒绝", "=~调用 ID", "=~python_execute")
            self.click("批准执行")
        if case == "slow":
            self.wait("AXButton=停止生成", "=~方格大小为")
            self.click("停止生成", len(list(self.lines("AXButton=停止生成"))))
            self.wait("AXButton=继续生成")
            time.sleep(1.4)  # 配置允许一次重试，越过首个退避间隔。
        pause = "expired" if case.startswith("deadline") else case
        if key == "claude-error":
            pause = key
        if pause in PAUSES:
            self.actions.append("expired" if case.startswith("deadline-") else case)
            status, hint, text, reason = PAUSES[pause]
            markers = ("AXButton=继续生成", "=~" + hint)
            interrupted = self.record("pause", status, text, reason, *markers)
            if status == "error":
                return
            if reopen:
                self.reopen(interrupted, *markers, "=~执行完成")
                self.record("reopened", status, text, reason, *markers)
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
        end = ("AXButton=重新生成", "AXButton=思考过程", marker)
        self.wait(*end, timeout=35, absent=("AXButton=继续生成", "AXButton=停止生成"))
        if case == "tool":
            self.action("press", "AXDisclosureTriangle=Token 用量")
            self.wait("=~输入 60", "=~输出 29", "=~第 1 轮", "=~第 2 轮")
        self.completed = self.record("answer", "complete", text, finish, *end)
        if pause in PAUSES:
            require(self.completed["attemptId"] != interrupted["attemptId"], "继续生成未创建独立尝试")
        if case == "tool":
            if reopen:
                self.reopen(self.completed, *end, "=~执行完成")
            else:
                self.action("press", "AXDisclosureTriangle=Token 用量")
            self.submit(FOLLOW)
            self.actions.append("followup")
            self.record("followup", "complete", "【本地合成】已核对上一轮工具结果和正文。", finish,
                        "=~已核对上一轮工具结果和正文")


def check_routes(ui, cases, models):
    ui.preflight()
    expected = local_models(ui.server)
    selected = {}
    for key in cases:
        route, scenario = CASES[key]
        require(scenario in SCENARIOS, f"回环服务缺少 {scenario}")
        spec = expected[route]
        matches = [m for m in ui.models if m["name"] == spec["name"]]
        require(len(matches) == 1, f"需要唯一的模型 {spec['name']}")
        model = matches[0]
        require(model == dict(spec, id=model["id"]) and (models is None or models[route] == model),
                f"{route} 的端点、模型或推理参数不符")
        selected[route] = model
    return selected


def run(ui, cases=None, models=None, *, reopen=False):
    """共用现有签名窗口，正常流程不启动、关闭或重开。"""
    keys = list(dict.fromkeys(cases or CASES))
    require(not reopen or len(keys) == 1 and CASES[keys[0]][1] in REOPEN, "仅支持重开单个工具或断点场景")
    routes = check_routes(ui, keys, models)
    output = CONTEXT / "rs-notes/signed_routes"
    require(output.resolve() == output, "结果目录不能经过符号链接")
    output.mkdir(exist_ok=True)
    root = ui.evidence_dir = Path(mkdtemp(prefix="run-", dir=output))
    print(root, flush=True)
    results = {key: dict(route=CASES[key][0], scenario=CASES[key][1], status="待验") for key in keys}
    summary = dict(synthetic=True, pid=int(ui.pid), executableMtimeNs=ui.build, cases=results)
    original_whole = ui.server.whole
    try:
        for key, result in results.items():
            print("开始", key, flush=True)
            ui.out = root / key
            ui.out.mkdir()
            try:
                ui.wait("AXTextArea=消息", "AXButton=发送", "AXWindow=~1160×780]")
                ui.run_case(key, routes, reopen)
                result.update(status="AX 和数据通过，画面待验", onscreen=ui.onscreen,
                              screenshot=ui.screenshot, reopened=ui.pid != ui.start_pid,
                              model=ui.model["model"], protocol=ui.wire, actions=ui.actions)
            except Exception as error:
                result.update(status="未通过" if isinstance(error, Missing) else "受阻", reason=str(error))
                with ui.server.lock:
                    result["wire"] = deepcopy(ui.server.session.status())
                (ui.out / "failure.txt").write_text(ui.tree)
                raise
            finally:
                (root / "summary.json").write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n")
    finally:
        ui.server.whole = original_whole
    return root


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--list", action="store_true")
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--run", action="store_true")
    parser.add_argument("--only", choices=CASES, nargs="+", metavar="CASE")
    parser.add_argument("--reopen", action="store_true", help="仅限一个工具或断点场景，正常退出后重开一次")
    args = parser.parse_args()
    keys = args.only or CASES
    if args.reopen and (not args.run or len(keys) != 1 or CASES[keys[0]][1] not in REOPEN):
        parser.error("--reopen 需与 --run --only 单个工具或断点场景搭配")
    if args.list:
        for key in keys:
            print(key, *CASES[key])
        return
    preflight_app()
    service = nullcontext(SimpleNamespace(server_port=PORT)) if args.check else loopback()
    with service as server:
        models = local_models(server)
        with isolated(server, list(models.values()), cls=Protocols) as ui:
            if args.check:
                checked = check_routes(ui, keys, models)
                print("隔离设置通过", len(checked), "个配置", len(keys), "个场景，未启动应用或监听端口")
                return
            ui.launch()
            run(ui, keys, models, reopen=args.reopen)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("本轮终止"))
    main()
