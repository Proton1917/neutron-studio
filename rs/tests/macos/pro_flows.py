"""签名 RS 实测。两模型单独停止，协作 Pro 汇总断流并继续。
--check 不打开窗口或监听端口。--run 仅在独占时段后台启动一次。
单独获准重开时，用 --run --group pro --reopen 或 --run --group parallel --reopen。
所有回执都是合成数据。证据见 .context/rs-notes/signed-pro/run-*/。
"""

import argparse
from copy import deepcopy
import json
from pathlib import Path
import signal
import sys
from tempfile import mkdtemp
import threading
from types import SimpleNamespace
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent / "matrix"))
from live import Live, body, isolated, loopback, now, preflight_app, require
from sample import CONTEXT, FLASH
from server import Handler, Session
from wire import frame

QUESTION = "每个素数都是奇数吗？"
PREFIX = "【本地合成】并非所有素数都是奇数，"
FINAL = PREFIX + "因为 2 是偶素数。"
SLOW = "【本地合成】2 是偶素数，"
FAST = "【本地合成】反例是 2，它只有两个正因数。"
EVIDENCE = ("2 是素数", "2 是偶数", "2 构成反例")
OUTPUT = CONTEXT / "rs-notes/signed-pro"
PRO_NAME = "DeepSeek Flash 1214 · 协同"
CASES = ("parallel", "pro")


def local_models(server):
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"
    models = [dict(id=str(uuid4()), name=name, model=name, protocol="chat", endpoint=endpoint,
                   maxTokens=512, maxToolRounds=1, retries=2) for name in ("rs-slow", "rs-fast")]
    models.append(dict(FLASH, id=str(uuid4()), name=PRO_NAME, endpoint=endpoint, maxTokens=512))
    return models


class Flow(Session):
    def __init__(self, scenario):
        super().__init__(scenario, limit=512)
        self.stopped = threading.Event()
        self.fourth = threading.Event()

    def choose(self, event, request, turns, names, serial):
        reply = super().choose(event, request, turns, names, serial)
        ok = event["checks"]
        if self.scenario == "parallel":
            ok["question"] = turns == [dict(role="user", content=QUESTION)]
            ok["parallel_model"] = event["model"] in ("rs-slow", "rs-fast")
            reply.text = SLOW if reply.slow else FAST
        else:
            ok["flash"] = event["model"] == FLASH["model"] and event["router"]
            if reply.action == "summary":
                ok["summary_limit"] = event["limit"] == 480 and not names
            else:
                ok["question"] = any(t.get("content") == QUESTION for t in turns)
            if reply.call:
                event["candidate"] = reply.call.args["evidence"]
            if reply.action.startswith("path"):
                ok["internal_tools"] = {"submit_candidate", "check_peers", "send_peer_message"} <= set(names)
        event["receivedNs"] = now()
        if reply.action == "path_failed":
            self.fourth.set()
        return reply

    def finish(self, event, sent):
        receipt = event.get("usage")
        super().finish(event, sent)
        event["endedNs"] = now()
        if event["action"] == "slow" and not sent and event.get("earlyReceipt"):
            # The receipt went out before cancellation. The SQLite check verifies its delivery.
            event["usage"] = receipt
            self.usage.update(receipt)
            self.stopped.set()


class Receipts(Handler):
    """Keep the second HTTP request pending until the first connection is closed."""

    def stream(self, protocol, reply, options, event):
        self.event = event
        if event["action"] == "path":
            event["overlap"] = self.server.session.fourth.wait(4)
        if event["model"] == "rs-fast":
            event["afterStop"] = self.server.session.stopped.wait(25)
        if "usage" in event:
            event["usage"]["cost"] = event["n"] / 64
        event["respondedNs"] = now()
        super().stream(protocol, reply, options, event)

    def chunk(self, data):
        event = self.event
        if data.startswith(b"data: {") and b'"usage":' in data:
            chunk = json.loads(data[6:])
            chunk["usage"]["cost"] = event["usage"]["cost"]
            data = frame(**chunk)
        if data.startswith(b": waiting") and not event.get("earlyReceipt"):
            usage = event["usage"]
            super().chunk(frame(choices=[], usage=dict(
                prompt_tokens=usage["input"], completion_tokens=usage["output"], cost=usage["cost"],
                completion_tokens_details={"reasoning_tokens": usage["reasoning"]},
                prompt_tokens_details={"cached_tokens": usage["cached"]})))
            event["earlyReceipt"] = True
        super().chunk(data)


def check_pro(answer, wire, complete):
    events = wire["events"]
    actions = ["path"] * 3 + ["path_failed", "summary", "drop"]
    if complete:
        actions.append("synthesis")
    require([e["action"] for e in events] == actions and all(e["sent"] for e in events)
            and events[3]["http"] == 503, "协作请求数量、失败路径或汇总顺序不符")
    require(all(e["overlap"] for e in events[:3]), "首批四路没有并发执行")
    pro = answer["pro"]
    require(answer["status"] == ("complete" if complete else "interrupted")
            and body(answer) == (FINAL if complete else PREFIX)
            and "核实 2 是否为反例" in body(answer, "thinking")
            and ("state" in pro) != complete, "汇总断点、阶段总结或最终正文不符")
    require(len(pro["routes"]) == 4, "协同路径数目有误")
    done = {r["evidence"]: r for r in pro["routes"] if r["status"] == "done"}
    failed, = [r for r in pro["routes"] if r["status"] == "failed"]
    require("503" in failed["error"] and not failed["usage"]["input"] and set(done) == set(EVIDENCE),
            "已完成路径或失败原因未保存")
    for event in events[:3]:
        route = done[event["candidate"]]
        require(route["answer"] == "不成立" and route["usage"] == event["usage"], "路径证据与用量错配")
    receipts = [e["usage"] for e in events if "usage" in e]
    require(answer["usage"] == wire["usage"] and pro["summaryUsage"] == events[4]["usage"]
            and sorted(answer["roundUsage"], key=lambda r: r["input"]) == receipts,
            "合成回执与分轮或累计用量不符")
    if complete:
        require(pro["synthesisUsage"] == receipts[-1], "最终汇总费用错配")
    else:
        require(not pro["synthesisUsage"]["input"] and answer["error"], "断流原因或未完成费用不符")


def observed(messages):
    return [
        dict(id=m["id"], parent=m["parentId"], topic=m["topicId"], group=m["groupId"], attempt=m["attemptId"],
             model=m["model"]["model"], status=m["status"], text=body(m), thinking=body(m, "thinking"),
             usage=m["usage"], roundUsage=m["roundUsage"], error=m["error"],
             pro={k: v for k, v in (m["pro"] or {}).items() if k != "state"})
        for m in messages if m["role"] == "assistant"]


class ProFlows(Live):
    def choose(self, name):
        self.stage = f"新话题选择 {name}"
        self.wait("AXTextArea=消息", "AXButton=发送", absent=("AXButton=停止生成",))
        if self.has("AXButton=编辑消息"):
            self.press("新对话")
        self.wait("AXPopUpButton=选择模型", "AXTextArea=消息", absent=("AXButton=编辑消息",))
        self.choose_model(name)

    def send_question(self, scenario):
        self.stage = f"发送 {scenario}"
        self.fill("AXTextArea=消息", QUESTION)
        self.wait("AXButton=发送", condition=lambda: "[不可用]" not in next(self.lines("AXButton=发送")))
        self.preflight()
        with self.server.lock:
            self.server.session = Flow(scenario)
        self.click("发送")

    def status(self):
        with self.server.lock:
            return deepcopy(self.server.session.status())

    def wire(self):
        flow = self.status()
        require(not flow["failures"], f'回放校验失败 {flow["failures"]}')
        return flow

    def failure(self, error):
        info = dict(error=f"{type(error).__name__} {error}", stage=self.stage, pid=self.pid,
                    executableMtimeNs=self.build, wire=self.status(), lastTree=self.tree)
        if self.process and self.process.poll() is None:
            for field, read in (
                ("tree", lambda: self.ax("tree")),
                ("window", lambda: self.capture_window(self.output / "failure.png")),
                ("messages", lambda: observed(self.saved()[1].values())),
            ):
                try:
                    info[field] = read()
                except Exception as capture_error:
                    info[field + "Error"] = str(capture_error)
        (self.output / "failure.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
        print("失败证据", self.output / "failure.json", file=sys.stderr)

    def evidence(self, key, *messages):
        self.preflight()
        seen = now()
        image = self.output / (key + ".png")
        info = self.capture_window(image)
        require(info["viewport"] == [1160, 780], "窗口尺寸异常")
        info.update(theme=self.theme, pid=int(self.pid), input=QUESTION, executableMtimeNs=self.build,
                    action=self.action_name, startedNs=self.started, seenNs=seen, reopened=self.pid != self.start_pid,
                    seenMs=(seen-self.started)/1e6, wire=self.wire())
        info["messages"] = observed(messages)
        note = image.with_suffix(".json")
        require(note.resolve() == note and (not note.exists() or note.stat().st_nlink == 1), "证据不能通过链接")
        note.write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
        print(key, *(m["status"] for m in messages), info["wire"]["counts"], flush=True)

    def parallel(self, reopen):
        self.choose("rs-slow")
        self.stage = "选择两路并排"
        with self.popup("选择模型", "AXTextField=搜索模型"):
            self.wait("=多选", "=rs-fast")
            if not self.has("=~并排回答将分别计费"):
                self.action("press", "多选")
            self.wait("=~并排回答将分别计费")
            self.action("press", "rs-fast")
            self.wait(condition=lambda: all(any("[已选]" in line for line in self.lines("=" + name))
                                            for name in ("rs-fast", "rs-slow")))
        self.wait("AXPopUpButton=rs-slow、rs-fast")
        self.send_question("parallel")
        self.wait("=~" + SLOW, "AXDisclosureTriangle=Token 用量",
                  condition=lambda: len(list(self.lines("AXButton=停止生成"))) == 3)
        before = self.wire()["events"]
        require(len(before) == 2 and all(e["sent"] is None for e in before), "两路未同时在途")
        active = [m for m in self.saved()[1].values() if m["role"] == "assistant"]
        require(len(active) == 2 and all(m["status"] == "streaming" for m in active), "并排回答未同时生成")
        self.evidence("parallel-streaming", *active)
        self.stage = "停止慢路，等待另一路完成"
        self.click("停止生成", 1)
        self.wait("=~已停止", "AXButton=继续生成", "=~" + FAST, absent=("AXButton=停止生成",))
        flow = self.wire()
        fast, slow = sorted(flow["events"], key=lambda e: e["model"])
        require(fast["afterStop"] and fast["sent"] and slow["sent"] is False and slow["earlyReceipt"]
                and fast["receivedNs"] < slow["endedNs"] < fast["respondedNs"],
                "必须先观察到慢路连接断开，再由另一路独立完成")
        selected, messages = self.saved()
        pair = {m["model"]["model"]: m for m in messages.values() if m["role"] == "assistant"}
        left, right = pair["rs-slow"], pair["rs-fast"]
        require(len(messages) == 3 and left["groupId"] and left["groupId"] == right["groupId"]
                and left["parentId"] == right["parentId"] and left["id"] != right["id"]
                and body(messages[left["parentId"]]) == QUESTION, "问题或并排分组丢失")
        for msg, event, status, text in ((left, slow, "stopped", SLOW), (right, fast, "complete", FAST)):
            require(msg["status"] == status and body(msg) == text and not msg["pro"]
                    and msg["usage"] == event["usage"] and msg["roundUsage"] == [event["usage"]],
                    "并排正文、状态或用量串路")
        self.evidence("parallel-stopped", left, right)
        if reopen:
            self.stage = "重开并排回答"
            reopen()
        self.wait("=~已停止", "AXButton=继续生成", "=~" + FAST, "=~" + SLOW)
        require(self.saved() == (selected, messages) and self.wire() == flow, "并排分支有变化或出现自动重试")
        self.stage = "展开并排用量"
        self.action("press", "AXDisclosureTriangle=Token 用量", 1)
        self.action("press", "AXDisclosureTriangle=Token 用量", 2)
        self.wait(*("=~$" + str(m["usage"]["cost"]) for m in (left, right)))
        require(self.wire() == flow, "停止后出现额外请求")
        self.evidence("parallel-reopened" if reopen else "parallel-usage", left, right)

    def pro(self, reopen):
        self.choose(PRO_NAME)
        self.stage = "启用多路径协同"
        with self.popup("响应设置", "AXSlider=" + PRO_NAME + " 推理档位"):
            self.wait("=多路径协同", "=~可能增加用量")
            if not any('"1"' in line for line in self.lines("=多路径协同")):
                self.action("press", "多路径协同")
            self.wait(condition=lambda: any('"1"' in line for line in self.lines("=多路径协同")))
        self.wait("AXTextArea=消息")
        self.send_question("pro-drop")
        routes = "AXButton=~协同推理"
        interrupted = (routes, "=~生成中断", "=~" + PREFIX, "AXButton=继续生成")
        self.wait(*interrupted, timeout=18)
        saved, conversation = self.saved()
        flow = self.wire()
        check_pro(saved, flow, False)
        require(len(conversation) == 2 and body(conversation[saved["parentId"]]) == QUESTION,
                "协作题目或回答条数不符")
        self.evidence("pro-interrupted", saved)

        if reopen:
            self.stage = "从汇总断点重开"
            reopen()
            self.wait(*interrupted)
            require(self.saved() == (saved, conversation) and self.wire() == flow, "重开未保留原断点或提前重发")
            self.evidence("pro-reopened", saved)
        self.stage = "只续写汇总"
        self.click("继续生成")
        self.wait(routes, "=~" + FINAL, "AXButton=重新生成", absent=("AXButton=继续生成",))
        final, messages = self.saved()
        check_pro(final, self.wire(), True)
        require(messages.keys() == conversation.keys() and final["id"] == saved["id"]
                and final["parentId"] == saved["parentId"] and final["model"] == saved["model"]
                and final["attemptId"] != saved["attemptId"] and final["pro"]["routes"] == saved["pro"]["routes"]
                and final["roundUsage"][:-1] == saved["roundUsage"], "续写更改了原分支或已完成的路径")
        self.evidence("pro-continued", final)
        self.stage = "同进程切回已完成的协作话题"
        self.press("新对话")
        self.wait("AXButton=发送", absent=("AXButton=编辑消息",))
        self.select_saved(final)
        self.wait(routes, "=~" + FINAL)
        require(self.saved() == (final, messages), "切回话题未恢复已完成的汇总")
        self.evidence("pro-reselected", final)
        self.stage = "展开阶段总结与各路证据"
        self.press("思考过程")
        self.wait("=~核实 2 是否为反例")
        self.evidence("pro-summary", final)
        self.press("思考过程")
        self.action("press", routes)
        labels = [f'=~{r["id"]} · 第 {r["step"]} 步 · ' + ("完成" if r["status"] == "done" else "失败")
                  for r in final["pro"]["routes"]]
        self.wait("=~阶段总结", "=~最终汇总", *labels)
        self.evidence("pro-routes", final)
        for i in range(1, 5):
            self.action("press", "AXDisclosureTriangle", i)
        self.wait(*("=~" + item for item in EVIDENCE), "=~不成立", "=~503")
        self.evidence("pro-evidence", final)
        self.action("press", routes)
        self.wait(absent=("=~阶段总结",))
        self.stage = "核对分轮和汇总用量"
        self.action("press", "AXDisclosureTriangle=Token 用量")
        self.wait("=~第 5 轮", "=~合计", "=~$" + str(final["usage"]["cost"]))
        check_pro(final, self.wire(), True)
        self.evidence("pro-usage", final)


def execute(ui, cases, reopen=None):
    require(cases and set(cases) <= set(CASES) and len(set(cases)) == len(cases), "请指定不同的并排或协作场景")
    require(not reopen or len(cases) == 1, "重开仅限一个场景")
    require(OUTPUT.resolve() == OUTPUT, "证据目录不能经过链接")
    OUTPUT.mkdir(exist_ok=True)
    ui.output = ui.evidence_dir = Path(mkdtemp(prefix="run-", dir=OUTPUT))
    ui.start_pid = ui.pid
    ui.stage = "核对隔离模式"
    print("本轮证据", ui.output, flush=True)
    with ui.server.lock:
        handler, session, whole = ui.server.RequestHandlerClass, ui.server.session, ui.server.whole
        ui.server.RequestHandlerClass = Receipts
        ui.server.whole = False
    try:
        ui.preflight()
        for case in cases:
            if case == "parallel":
                ui.parallel(reopen)
            else:
                ui.pro(reopen)
        require((ui.pid != ui.start_pid) == bool(reopen), "实际启动次数与验收方案不符")
    except Exception as exc:
        ui.failure(exc)
        raise
    finally:
        with ui.server.lock:
            ui.server.RequestHandlerClass, ui.server.session, ui.server.whole = handler, session, whole
    return ui.output


def run(ui, cases=None):
    """在已经运行的 ProFlows 实例内执行。窗口与回放服务归调用者管理。"""
    return execute(ui, CASES if cases is None else cases)


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="核对签名及隔离配置，不开窗口或端口")
    mode.add_argument("--run", action="store_true", help="在一次后台启动中实测并排与协作")
    parser.add_argument("--group", choices=CASES)
    parser.add_argument("--reopen", action="store_true", help="仅限单组额外获准重开一次")
    args = parser.parse_args(argv)
    if args.reopen and (not args.run or not args.group):
        parser.error("--reopen 需同时指定 --run 和 --group 的一个场景")
    return args


def main():
    args = arguments()
    cases = (args.group,) if args.group else CASES
    preflight_app()
    if args.check:
        config = SimpleNamespace(server_port=18934)
        with isolated(config, local_models(config), cls=ProFlows) as ui:
            require(ui.env["NEUTRON_RS_BACKGROUND"] == "1" and ui.process is None, "隔离后台配置不符")
            print("后台配置已检查，未监听端口或打开窗口。")
        return
    with loopback() as server:
        with isolated(server, local_models(server), cls=ProFlows) as ui:
            def reopen_once():
                ui.close()
                ui.launch()
            ui.launch()
            execute(ui, cases, reopen_once if args.reopen else None)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("本轮终止"))
    main()
