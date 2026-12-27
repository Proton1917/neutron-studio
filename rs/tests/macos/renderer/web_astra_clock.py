"""从原版选择器启用 OpenRouter Astra Pro，逐次核对本机 POST、托管时钟和停止条件。"""

import argparse
import json
import shutil
import sqlite3
import time
from contextlib import closing
from datetime import datetime, timedelta, timezone

import web_mcp as ui
import web_protocols as base
from webview import CONTEXT, RUNNER, WebView

# isort: split
from checks import ROUTER, astra
from sample import FLASH, MODELS
from server import Handler
from wire import Call, Reply, frame, response_items

# isort: split
from evidence import IDS, prepare, require
from live import body, loopback

QUESTION = "现在几点？请先读取时钟，然后只回复 6×7 的结果。"
MODEL = next(m for m in MODELS if m["id"] == "router-astra")
PATH = "/api/v1/responses"
PURPOSE = "astra-clock"
QUIET = 2.0
# 每个场景只有一次人工发送。后续请求一律计入并拒绝。
CASES = {
    "complete": ("complete", "completed", "42"),
    "two-clocks": ("complete", "completed", "42"),
    "clock-only": ("interrupted", "completed", ""),
    "deadline": ("interrupted", "reasoning_deadline_exceeded", ""),
    "length": ("length", "max_output_tokens", ""),
    "drop": ("interrupted", None, ""),
    "unavailable": ("interrupted", None, ""),
    "unsupported": ("error", None, ""),
    "unrequested-function": ("error", "tool_calls", ""),
    "stop": ("stopped", None, ""),
}


def utc(value):
    return value.isoformat(timespec="seconds").replace("+00:00", "Z")


def output(case, serial):
    now = datetime.now(timezone.utc)
    started = now - timedelta(hours=24) if case == "deadline" else now
    answer = CASES[case][2]
    call = Call("local", "python_execute", {}) if case == "unrequested-function" else None
    rows = response_items(Reply("answer", answer, call=call, clock=True), serial)
    rows[0]["deadline"] = utc(started + timedelta(hours=24))
    rows[1]["current_time"] = utc(started)
    rows[3]["output"] = utc(now)
    if case == "two-clocks":
        rows[4:4] = [{**row, "id": row["id"] + "_b", "call_id": row["call_id"] + "_b"} for row in rows[2:4]]
    return rows


class ClockHandler(Handler):
    def attempt(self):
        ok = self.allowed() and not any(name in self.headers for name in ("Cookie", "api-key", "x-goog-api-key"))
        event = {
            "method": self.command,
            "path": PATH if self.path == PATH else "other",
            "anonymous": ok,
            "atNs": time.monotonic_ns(),
        }
        with self.server.lock:
            self.server.events.append(event)
            case = self.server.active
            self.server.active = None
        if not ok or not case or self.command != "POST" or self.path != PATH:
            self.fail(403)
            return None
        event["case"] = case
        return event

    do_GET = attempt

    def do_POST(self):
        event = self.attempt()
        if not event:
            return
        count = int(self.headers.get("Content-Length", "0"))
        if not 0 < count <= 16384:
            return self.fail(413)
        data = json.loads(self.rfile.read(count))
        checks = {}
        astra(checks, "responses", data)
        allowed = {
            "model",
            "input",
            "tools",
            "reasoning",
            "max_output_tokens",
            "store",
            "stream",
            "service_tier",
            "include",
        }
        checks.update(
            model=data.get("model") == MODEL["model"],
            question=data.get("input") == [{"role": "user", "content": [{"type": "input_text", "text": QUESTION}]}],
            anonymousRoute=all(self.headers.get(k) == v for k, v in ROUTER.items()),
            oneClockOnly=data.get("tools") == [{"type": "clock"}],
            stateless=data.get("store") is False and data.get("stream") is True,
            outputCap=data.get("max_output_tokens") == 1024,
            noExtraFields=set(data) <= allowed,
        )
        event["checks"] = checks
        if not all(checks.values()):
            return self.fail(422)
        event["body"] = data
        case = event["case"]
        if case in ("unavailable", "unsupported"):
            event["http"] = 503 if case == "unavailable" else 422
            return self.fail(event["http"])
        event["http"] = 200
        event["output"] = rows = output(case, str(len(self.server.events)))
        self.headers_for(200, "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        self.chunk(frame("response.created", response={"status": "in_progress", "id": "resp_clock"}))
        for index, item in enumerate(rows):
            self.chunk(frame("response.output_item.done", output_index=index, item=item))
        if case == "drop":
            return
        if case == "stop":
            event["waiting"] = True
            try:
                for _ in range(100):
                    time.sleep(0.1)
                    self.chunk(b": waiting\n\n")
            except (ConnectionError, TimeoutError):
                event["disconnected"] = True
            return
        incomplete = case in ("deadline", "length")
        state = "incomplete" if incomplete else "completed"
        usage = {"input_tokens": 24, "output_tokens": 1024 if case == "length" else 12}
        result = {"status": state, "id": "resp_clock", "output": rows, "usage": usage}
        if incomplete:
            result["incomplete_details"] = {"reason": CASES[case][1]}
        self.chunk(frame("response." + state, response=result))
        self.chunk(b"")


class ClockRun(base.Run):
    def __init__(self, server, out, bound):
        super().__init__(server, out, None)
        self.endpoint = f"http://127.0.0.1:{server.server_port}/api/v1"
        self.route, self.persistent = "router-astra", True
        self.model = dict(MODEL, endpoint=self.endpoint, maxTokens=1024, tools=bound, maxToolRounds=0, retries=0)
        self.settings = {
            "defaultModel": FLASH["id"],
            "models": [dict(FLASH, endpoint=self.endpoint), self.model],
            "proxy": "",
        }
        self.results.update(
            build=RUNNER.stat().st_mtime_ns,
            question=QUESTION,
            model=self.model,
            quietSeconds=QUIET,
            requests=server.events,
        )

    def setup(self, folder):
        self.profile = folder
        prepare(folder, "light")
        with (folder / "settings.json").open("x") as stream:
            json.dump(self.settings, stream)
        with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
            db.execute("INSERT INTO records VALUES ('preferences','chat.retry.enabled','false')")
            db.execute("UPDATE topic SET assistant_id='default' WHERE id=?", (IDS["empty"],))
            db.execute("UPDATE selection SET topic_id=?", (IDS["empty"],))
            db.execute(
                "UPDATE records SET value=? WHERE key='ui.chat.last_used_assistant_id'", (json.dumps("default"),)
            )

    def guard(self, selected=False):
        require(self.view.js("document.hidden && location.origin==='tauri://localhost'"), "必须使用隐藏的本机入口")
        require(
            self.server.server_address == ("127.0.0.1", self.server.server_port)
            and self.server.server_port not in (18935, 18936),
            "端口不符合隔离条件",
        )
        require(json.loads((self.profile / "settings.json").read_text()) == self.settings, "代理或模型设置改变")
        require(all(m["endpoint"] == self.endpoint for m in self.settings["models"]), "发现非本机地址")
        require(ui.selected(self.view)[1] == "default", "当前助手不符")
        if selected:
            require(base.current(self.view)["modelId"] == base.plan.unique_id(self.model), "选定模型不符")

    def capture(self, stage, **values):
        view = self.view
        step = dict(pid=view.proc.pid, selection=base.current(view), screen=base.screen(view), **values)
        self.results["cases"][self.name][stage] = step
        if self.name == "complete" or (
            stage == "final"
            and self.name in ("deadline", "drop", "length", "unsupported", "unrequested-function", "stop")
        ):
            image = view.capture(self.name + "-" + stage)
            shutil.copyfile(image, self.out / image.name)
            step["image"] = image.name
        return step

    def exercise(self, case):
        self.name = case
        record = self.results["cases"][case] = {"passed": False}
        start = len(self.server.events)
        self.choose()
        self.guard(True)
        require(len(self.server.events) == start, "选择模型期间出现额外网络请求")
        with self.server.lock:
            self.server.active = case
        self.send(QUESTION)
        if case == "stop":
            ui.wait_for(lambda: len(self.server.events) > start and self.server.events[start].get("waiting"))
            require(self.view.click("暂停"), "暂停按钮不可用")
            ui.wait_for(lambda: self.server.events[start].get("disconnected"))
        status, reason, text = CASES[case]
        answer = self.await_status(status, timeout=15)
        self.view.wait("!!" + base.LAST)
        if status == "complete":
            self.view.wait(base.LAST + "?.innerText.includes('42')")
        else:
            self.view.wait("!!(" + base.CONTINUE + ")")
        self.guard(True)
        settled = time.monotonic()
        time.sleep(QUIET)
        require(ui.saved(self.view) == answer, "结束后出现新的尝试或状态变化")
        requests = self.server.events[start:]
        cfg = answer["model"]
        record.update(count=len(requests), observedSeconds=round(time.monotonic() - settled, 3))
        final = self.capture(
            "final",
            answer=answer["id"],
            attempt=answer["attemptId"],
            status=answer["status"],
            reason=answer.get("finishReason"),
            error=answer.get("error"),
            text=body(answer),
            usage=answer["usage"],
            tools=cfg["tools"],
            toolLimit=cfg["maxToolRounds"],
            retries=cfg["retries"],
            remaining=answer["remainingRounds"],
            maxTokens=cfg["maxTokens"],
            raw=base.raw_state(answer),
            continuable=self.view.js("!!(" + base.CONTINUE + ")"),
        )
        require(len(requests) == 1 and all(requests[0]["checks"].values()), "存在额外请求或请求字段错误")
        require(
            cfg["effort"] == "pro"
            and cfg["maxTokens"] == 1024
            and cfg["endpoint"] == self.endpoint
            and cfg["model"] == MODEL["model"]
            and cfg["protocol"] == "openRouter"
            and not answer["pro"],
            "已保存模型与所选不符",
        )
        require(
            cfg["maxToolRounds"] == cfg["retries"] == answer["remainingRounds"] == 0, "本地工具轮数或重试次数发生变化"
        )
        require(
            not any(s["kind"] == "tool" for s in answer["segments"])
            and not any(t["calls"] or t["results"] for t in answer["rounds"]),
            "托管时钟被解释成本地工具",
        )
        require(
            body(answer) == text
            and answer["finishReason"] == reason
            and final["continuable"] == (status != "complete"),
            "正文、结束原因或继续按钮不符",
        )
        if text:
            require(
                any(
                    b["text"] == text and b["visibility"] == "visible" and b["opacity"] == "1" and min(b["box"][2:]) > 0
                    for b in final["screen"]["blocks"]
                ),
                "正文没有完整显示",
            )
        if case == "unrequested-function":
            require(answer["error"] == "工具调用轮数已用完" and not answer["rounds"], "零轮数没有阻止本地工具调用")
        elif reason:
            received = answer["rounds"][-1]["raw"]["output"]
            require(received == requests[0]["output"], "时钟、截止或回复未按原顺序持久化")
            require(final["raw"]["clocks"] == final["raw"]["clockResults"], "托管时钟不配对")
        record["passed"] = True
        print(case, status, reason, text, "requests", len(requests), "clock", len(final["raw"]["clocks"]), flush=True)

    def verify(self, cases):
        try:
            with WebView(PURPOSE, setup=self.setup, port=self.server.server_port) as self.view:
                view = self.view
                self.results["processes"].append({"pid": view.proc.pid, "build": self.results["build"]})
                view.resize(1160, 780)
                view.wait("!!" + base.COMPOSER + " && !!" + base.PICKER)
                self.guard()
                if self.model["tools"]:
                    self.results["boundPython"] = ui.bind(view)
                require(not self.server.events, "初始化期间出现请求")
                for case in cases:
                    try:
                        self.exercise(case)
                    except Exception:
                        self.capture("failure")
                        raise
                    finally:
                        base.write(self.out / "results.json", self.results)
            require(len(self.server.events) == len(cases), "退出期间出现未预期请求")
        finally:
            if (
                self.profile
                and self.profile.parent == CONTEXT
                and self.profile.resolve() == self.profile
                and self.profile.name.startswith("renderer-probe-astra-clock-")
            ):
                shutil.rmtree(self.profile)


def run(cases, bound=False):
    require(cases and len(set(cases)) == len(cases), "请选择不重复场景")
    out = CONTEXT / "rs-notes/renderer" / ("web-astra-clock-" + str(time.time_ns()))
    require(out.resolve() == out, "证据路径包含链接")
    out.mkdir(parents=True)
    print(out, flush=True)
    with loopback(0) as server:
        server.RequestHandlerClass = ClockHandler
        server.events = []
        server.active = None
        ClockRun(server, out, bound).verify(cases)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", nargs="+", choices=CASES)
    parser.add_argument("--bound-python", action="store_true", help="额外绑定已启用的 Python，仍将工具上限设为零")
    args = parser.parse_args()
    run(args.only or list(CASES), args.bound_python)
