"""原版 React 选模、审批、协议和恢复。仅运行隔离的隐藏 WKWebView。

从 rs/tests/macos/renderer 执行 python3 -B web_protocols.py --only responses astra-http astra-sse
可用 --reopen astra-http 在指定的暂停点退出并重开一次。不指定 --only 时运行整个协议组。
"""

import argparse
import json
import shutil
import time
from contextlib import ExitStack
from copy import deepcopy

import protocol_flows as plan

# protocol_flows adds the sibling fixture and loopback packages to the import path.
# isort: split
from sample import HELPER, PROMPT, QUESTION
from scenarios import ANSWER, CODE, PREFIX, RESULT, TAIL, TEXT
from wire import THOUGHT

import web_mcp as mcp
from evidence import ENTRY, snapshot
from live import body, loopback, require
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "astra"
PICKER = "document.querySelector('[aria-label=已选模型]')"
SPEED = "document.querySelector('[aria-label=响应设置]')"
SLIDER = "document.querySelector('.model-speed-popover[data-state=open] [role=slider][aria-label=强度]')"
COMPOSER = "document.querySelector('.composer-tiptap')"
LAST = "[...document.querySelectorAll('.message-assistant')].at(-1)"
NEW = """document.querySelector('[data-ui~="chat.composer"] button[aria-label=新对话]')"""
CONTINUE = (
    "[...("
    + LAST
    + "?.querySelectorAll('button')||[])].find(b=>b.ariaLabel==='继续生成'||b.innerText.trim()==='继续生成')"
)
REOPEN = [key for key, (_, case) in plan.CASES.items() if case in ("drop", "deadline-http", "deadline-sse", "deadline")]
SHOTS = {
    "responses": {"picker", "answer"},
    "astra-http": {"pro", "approval", "pause", "answer"},
    "astra-sse": {"pro", "pause", "answer"},
    "unsupported": {"pause"},
    "missing": {"pause", "answer"},
    "router-drop": {"pause", "answer"},
    "claude-drop": {"pause", "answer"},
    "claude": {"answer"},
    "deepseek": {"answer"},
    "grok": {"answer"},
}


def write(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")


def model_settings(server):
    require(
        server.server_address == ("127.0.0.1", server.server_port) and server.server_port != 18936,
        "仅允许本次新建的随机本机端口",
    )
    models = plan.legacy.local_models(server)
    for key, item in models.items():
        item["id"] = "rs-" + key + "::rs-compare" if key in ("chat", "retry") else key
    flash = models["router-flash"]
    flash["provider"] = None
    models["router-pin"] = dict(
        flash, id="rs-pin::" + flash["model"], name="DeepSeek 1214 · 指定上游", provider=deepcopy(plan.PINS)
    )
    require(
        all(m["endpoint"] == f"http://127.0.0.1:{server.server_port}/v1" for m in models.values()),
        "模型列表包含非回环端点",
    )
    return models


def current(view):
    return snapshot(view.profile / "neutron.sqlite3", replay=True)


def key(view, selector, code):
    result = view.js(
        "(()=>{const el=" + selector + "; el.focus();return ['keydown','keyup'].map(type=>"
        "el.dispatchEvent(new KeyboardEvent(type,{key:'"
        + code
        + "',code:'"
        + code
        + "',bubbles:true,cancelable:true})))})()"
    )
    require(result[0] is False, code + " 没有被界面处理")


def screen(view):
    script = f"""(()=>{{
      const msg={LAST};
      const visible=n=>{{
        const r=n.getBoundingClientRect(),s=getComputedStyle(n);
        return {{text:n.innerText.slice(0,80),visibility:s.visibility,opacity:s.opacity,
                box:[r.x,r.y,r.width,r.height].map(Math.round),
                animations:n.getAnimations().map(a=>[a.constructor.name,a.currentTime,a.startTime])}}
      }};
      const blocks=[...(msg?.querySelectorAll('.block-wrapper')||[])];
      const emphasis=[...(msg?.querySelectorAll('strong,[data-streamdown=strong],[data-sd-animate]')||[])];
      const actions=[...document.querySelectorAll('[data-testid=permission-actions] button')];
      const resume={CONTINUE};
      if(resume)actions.push(resume);
      return {{model:{PICKER}?.innerText,effort:{SPEED}?.innerText,hidden:document.hidden,viewport:[innerWidth,innerHeight],
              body:msg?.innerText.slice(-480),blocks:blocks.map(visible),buttons:actions.map(visible),
              emphasis:emphasis.map(visible),
              math:[...(msg?.querySelectorAll('.katex annotation')||[])].map(n=>n.textContent)}}
    }})()"""
    return view.js(script.replace("\n", " "))


def raw_state(answer):
    raw = [turn.get("raw") for turn in answer["rounds"]]
    items = [
        item
        for row in raw
        for item in (row.get("output", []) if isinstance(row, dict) else row or [])
        if isinstance(item, dict)
    ]
    return {
        "deadlines": [x["deadline"] for x in items if x["type"] == "reasoning_deadline"],
        "clocks": [x["call_id"] for x in items if x["type"] == "clock_call"],
        "clockResults": [x["call_id"] for x in items if x["type"] == "clock_call_output"],
        "encrypted": sum(bool(x.get("encrypted_content")) for x in items),
        "signatures": sum(bool(x.get("signature")) for x in items),
        "renewals": sum(
            isinstance(row, dict) and row.get("continuation", {}).get("type") == "configuration_update" for row in raw
        ),
    }


class Run:
    def __init__(self, server, out, reopen):
        self.server, self.out, self.reopen = server, out, reopen
        self.models = model_settings(server)
        self.settings = {"defaultModel": "router-flash", "models": list(self.models.values()), "proxy": ""}
        self.profile = None
        self.results = {
            "entry": ENTRY,
            "synthetic": True,
            "hidden": True,
            "port": server.server_port,
            "processes": [],
            "cases": {},
        }

    def setup(self, folder):
        self.profile = folder
        mcp.seed(folder, self.server.server_port)
        write(folder / "settings.json", self.settings)

    def guard(self, selected=False):
        require(
            json.loads((self.profile / "settings.json").read_text()) == self.settings,
            "测试期间端点、代理或可用模型变更",
        )
        require(mcp.selected(self.view)[1] == HELPER, "当前话题不属于数学家助手")
        if selected:
            require(current(self.view)["modelId"] == plan.unique_id(self.model), "界面模型与保存的选择不同")

    def open(self):
        fresh = self.profile is None
        build = RUNNER.stat().st_mtime_ns
        if not fresh:
            require(build == self.results["processes"][-1]["build"], "重开前测试程序已经更换")
        self.view = view = self.stack.enter_context(
            WebView(PURPOSE, setup=self.setup, port=self.server.server_port, profile=self.profile)
        )
        self.results["processes"].append({"pid": view.proc.pid, "build": build})
        view.resize(1160, 780)
        view.wait("!!" + COMPOSER + " && !!" + PICKER)
        self.guard()
        if fresh:
            self.python_id = mcp.bind(view)
        require(self.python_id in mcp.selected(view)[2]["mcpServerIds"], "助手没有绑定 Python")

    def wire(self):
        with self.server.lock:
            return deepcopy(self.server.session.status())

    def capture(self, stage, **fields):
        view = self.view
        record = dict(pid=view.proc.pid, stage=stage, selection=current(view), screen=screen(view), **fields)
        if stage in SHOTS.get(self.name, ()) or stage in ("reopened", "failure"):
            image = view.capture(self.name + "-" + stage)
            shutil.copyfile(image, self.out / image.name)
            record["image"] = image.name
        self.results["cases"][self.name]["steps"].append(record)
        return record

    def choose(self):
        view = self.view
        if current(view)["leaf"]:
            previous = current(view)["topic"]
            mcp.press(view, NEW)
            mcp.wait_for(lambda: current(view)["topic"] != previous and not current(view)["leaf"])
            view.wait("!!" + COMPOSER + " && !!" + PICKER + " && !" + LAST)
        self.guard()
        name = self.model["name"]
        pressed = json.dumps(name)
        item = (
            "[...document.querySelectorAll('[role=dialog][data-state=open] [role=option]')]"
            ".find(e=>e.querySelector('.model-display-name')?.textContent===" + pressed + ")"
        )
        mcp.press(view, PICKER)
        view.wait(PICKER + ".getAttribute('aria-expanded')==='true' && !!(" + item + ")")
        self.capture("picker", option=view.js(item + ".innerText"))
        if current(view)["modelId"] == plan.unique_id(self.model):
            mcp.press(view, PICKER)
        else:
            mcp.press(view, item)
        view.wait(
            PICKER + ".getAttribute('aria-expanded')==='false' && " + PICKER + ".innerText.includes(" + pressed + ")"
        )
        mcp.wait_for(lambda: current(view)["modelId"] == plan.unique_id(self.model))
        if self.route in ("astra", "router-astra"):
            mcp.press(view, SPEED)
            view.wait("!!" + SLIDER)
            if self.persistent:
                key(view, SLIDER, "End")
            else:
                reset = mcp.find("默认", ".model-speed-popover[data-state=open] button")
                if view.js("!!(" + reset + ")"):
                    mcp.press(view, reset)
            choice = json.dumps("Pro" if self.persistent else "默认")
            view.wait(
                SLIDER
                + ".getAttribute('aria-valuetext')==="
                + choice
                + " && "
                + SPEED
                + ".innerText.trim()==="
                + choice
            )
            self.capture(
                "pro" if self.persistent else "standard", slider=view.js(SLIDER + ".getAttribute('aria-valuenow')")
            )
            key(view, SLIDER, "Escape")
            view.wait(SPEED + ".getAttribute('aria-expanded')==='false'")

    def send(self, question):
        view = self.view
        self.guard(True)
        view.wait(COMPOSER + "?.innerText.trim()===''")
        require(view.text(question), "原版输入框未接受公开提问")
        view.wait(
            COMPOSER
            + ".innerText.trim()==="
            + json.dumps(question)
            + " && document.querySelector('[aria-label=发送]')?.getAttribute('aria-disabled')==='false'"
        )
        self.guard(True)
        mcp.press(view, "document.querySelector('[aria-label=发送]')")

    def await_status(self, status, *, prior=None, timeout=20):
        def finished():
            answer = mcp.saved(self.view)
            if not answer or answer["id"] == prior:
                return
            if answer["status"] == status:
                return answer
            if answer["status"] in ("error", "interrupted", "length", "complete", "stopped"):
                raise RuntimeError(f"预期 {status}，实际 {answer['status']}，{answer.get('error')}")

        return mcp.wait_for(finished, timeout)

    def record(self, stage, answer, actions, text, reason):
        self.guard(True)
        data = self.wire()
        events = data["events"]
        require(
            not data["failures"] and [e["action"] for e in events] == actions,
            f"请求序列或协议字段不符 {data['counts']} {data['failures']}",
        )
        require(
            all(
                e["model"] == self.model["model"]
                and e["protocol"] == self.protocol
                and e["router"] == (self.model["protocol"] == "openRouter")
                for e in events
            ),
            "回环收到的模型 ID 或协议不符",
        )
        require(all(e["sent"] is (e["action"] != "slow") for e in events), "回环响应未完整发送")
        match = answer["model"]
        require(
            all(match[k] == self.model[k] for k in ("endpoint", "id", "model", "protocol"))
            and (match.get("effort") == "pro") == self.persistent
            and answer["pro"] is None,
            "模型或 Pro 类型不符",
        )
        require(
            answer["system"] == PROMPT and body(answer) == text and answer["finishReason"] == reason,
            "助手提示、保存正文或结束原因不符",
        )
        receipts = [
            dict(e["usage"], cost=None) for e in (events[-1:] if stage == "followup" else events) if "usage" in e
        ]
        totals = {k: sum(u[k] for u in receipts) for k in ("input", "output", "cached", "reasoning")}
        if any("cacheWritten" in u for u in receipts):
            totals["cacheWritten"] = sum(u.get("cacheWritten", 0) for u in receipts)
        require(answer["roundUsage"] == receipts and answer["usage"] == dict(totals, cost=None), "用量与回环记录不符")
        if receipts:
            require(THOUGHT in body(answer, "thinking") and THOUGHT not in text, "思考与正文未分开")
        raw = raw_state(answer)
        if self.persistent and receipts:
            require(raw["deadlines"] and raw["clocks"] and raw["clocks"] == raw["clockResults"], "时钟或截止项缺失")
            if events[-1]["checks"].get("renewal"):
                require(raw["deadlines"][-1] == "2099-01-02T00:00:00Z" and raw["renewals"] == 1, "续期项不符")
        tools = [s for s in answer["segments"] if s["kind"] == "tool"]
        spans = [s for s in (answer.get("timings") or {}).get("spans", []) if s["kind"] == "tool-execution"]
        if "call" in actions and stage != "followup":
            (part,) = tools
            call = {
                "id": f"call_{self.server.session.generation}_1",
                "name": "python_execute",
                "arguments": {"code": CODE},
            }
            require(part["call"] == call and answer["remainingRounds"] == 99, "调用 ID、脚本或剩余轮次不符")
            if stage == "approval":
                require(
                    not spans and part["approved"] is None and part["status"] == "pending" and part["result"] is None,
                    "批准前出现执行结果",
                )
            else:
                require(
                    part["approved"] and part["status"] == "success" and part["result"] == RESULT,
                    "未保存唯一的正确 Python 输出",
                )
                require(
                    len(spans) == 1 and spans[0]["toolCallId"] == call["id"] and spans[0]["completedAt"],
                    "执行计时缺失或重复",
                )
        else:
            require(not tools and not spans, "出现额外本地工具")
        self.capture(
            stage,
            wire=data,
            raw=raw,
            answer=answer["id"],
            parent=answer["parentId"],
            attempt=answer["attemptId"],
            status=answer["status"],
            finish=reason,
            error=answer.get("error"),
            output=text,
            thinking=body(answer, "thinking"),
            usage=answer["usage"],
            remaining=answer["remainingRounds"],
            executions=spans,
            tools=[
                {"id": t["call"]["id"], "approved": t["approved"], "status": t["status"], "result": t["result"]}
                for t in tools
            ],
        )
        return spans

    def play(self, name, generation):
        self.name = name
        self.route, case, self.persistent, self.protocol = plan.route_for(name)
        self.model = self.models[self.route]
        info = self.results["cases"][name] = {
            "route": self.route,
            "protocol": self.protocol,
            "persistent": self.persistent,
            "steps": [],
            "passed": False,
        }
        with self.server.lock:
            self.server.session = plan.RouteSession(name, generation)
            self.server.whole = name == "compat-whole"
        self.choose()
        self.send(QUESTION)
        actions, paused = [], None
        tool = case in plan.TOOL_CASES
        if tool:
            pending = self.await_status("approval")
            self.view.wait("!!document.querySelector('[data-testid=permission-actions]')")
            actions.append("call")
            self.record("approval", pending, actions, "", "tool_use" if self.protocol == "messages" else "tool_calls")
            require(mcp.saved(self.view) == pending, "待审批调用在决定前已改变")
            mcp.decide(self.view, True)
        if case == "slow":
            mcp.wait_for(
                lambda: (
                    (self.wire()["events"] or [{}])[-1].get("phase") == "partial"
                    and body(mcp.saved(self.view) or {"segments": []}) == PREFIX
                )
            )
            require(self.view.click("暂停"), "未找到暂停按钮")
            mcp.wait_for(lambda: self.wire()["events"][-1]["sent"] is False)
            time.sleep(1.3)
        pause = "expired" if case.startswith("deadline") else name if name == "claude-error" else case
        if pause in plan.legacy.PAUSES:
            actions.append("expired" if case.startswith("deadline-") else case)
            status, hint, partial, reason = plan.legacy.PAUSES[pause]
            paused = self.await_status(status, timeout=35)
            self.view.wait("!!(" + CONTINUE + ")")
            if case == "length":
                hint = "供应商提前结束"
            if case != "slow":
                require(hint in paused["error"], "暂停或失败原因不符")
                self.view.wait(LAST + "?.textContent.includes(" + json.dumps(hint) + ")")
            spans = self.record("pause", paused, actions, partial, reason)
            if status == "error":
                info["passed"] = True
                return
            if name == self.reopen:
                old_pid = self.view.proc.pid
                previous = self.wire()
                self.stack.close()
                self.open()
                self.view.wait("!!(" + CONTINUE + ")")
                require(
                    self.view.proc.pid != old_pid and mcp.saved(self.view) == paused and self.wire() == previous,
                    "重开后丢失进度或自动重发",
                )
                self.record("reopened", paused, actions, partial, reason)
            self.guard(True)
            mcp.press(self.view, CONTINUE)
            mcp.wait_for(lambda: mcp.saved(self.view)["attemptId"] != paused["attemptId"])
        elif case == "retry":
            actions.append("retry")
        actions.append("answer")
        final = self.await_status("complete", timeout=35)
        if tool:
            require(final["id"] == pending["id"], "审批后替换了原回答")
        reason = {"responses": "completed", "chat": "stop", "messages": "end_turn"}[self.protocol]
        if tool:
            text, marker = ANSWER, "一组最优排列"
        elif case == "deadline":
            text, marker = "【本地合成】已核对原始输出和 24 小时续期请求。", "24 小时续期"
        elif case in ("thinking", "retry"):
            text, marker = TEXT, "流式正文"
        else:
            text, marker = PREFIX + TAIL + "已从断点续写。", "已从断点续写"
        self.view.wait(LAST + "?.innerText.includes(" + json.dumps(marker) + ")")
        if tool:
            self.view.wait(LAST + "?.querySelectorAll('.katex').length>=4")
            self.view.wait(LAST + "?.textContent.includes('print(7)')")
            rendered = screen(self.view)
            require(
                rendered["math"] == [r"5\times 5", "5!=120", "(1,3,5,2,4)", r"\min_{\pi\in S_5} R(\pi) = 7"]
                and any(node["text"] == "7 个矩形" for node in rendered["emphasis"]),
                "四个公式或加粗结论不完整",
            )
            require(
                all(
                    node["visibility"] == "visible" and float(node["opacity"]) > 0
                    for node in rendered["emphasis"] + rendered["blocks"]
                ),
                "渲染后的正文或内联内容仍不可见",
            )
        after = self.record("answer", final, actions, text, reason)
        if paused:
            require(final["id"] == paused["id"] and spans == after, "续写重建了分支或执行记录")
        if case == "tool":
            self.send(plan.legacy.FOLLOW)
            actions.append("followup")
            more = self.await_status("complete", prior=final["id"])
            self.view.wait(LAST + "?.innerText.includes('已核对上一轮工具结果和正文')")
            require(mcp.saved(self.view, final["id"]) == final, "追问改写了前一回答")
            self.record("followup", more, actions, "【本地合成】已核对上一轮工具结果和正文。", reason)
        info["passed"] = True

    def run(self, keys):
        with ExitStack() as self.stack:
            self.open()
            for n, name in enumerate(keys, 1):
                try:
                    self.play(name, n)
                    print(name, self.wire()["counts"], flush=True)
                except Exception as error:
                    print("失败", name, str(error), self.wire()["counts"], flush=True)
                    if self.view.proc.poll() is None:
                        saved = mcp.saved(self.view)
                        self.capture(
                            "failure",
                            wire=self.wire(),
                            error=str(error),
                            storedText=body(saved) if saved else None,
                            storedStatus=saved["status"] if saved else None,
                        )
                        print(screen(self.view), flush=True)
                    raise
                finally:
                    write(self.out / "results.json", self.results)


def run(keys, reopen=None):
    require(keys and len(keys) == len(set(keys)) and set(keys) <= set(plan.CASES), "请指定不重复的协议用例")
    require(reopen is None or reopen in keys and reopen in REOPEN, "重开必须选择一个中断或到期用例")
    out = CONTEXT / "rs-notes/renderer" / ("web-astra-" + str(time.time_ns()))
    require(out.resolve() == out, "证据路径含链接")
    out.mkdir(parents=True)
    print(out, flush=True)
    with loopback(0) as server:
        test = Run(server, out, reopen)
        try:
            test.run(keys)
        finally:
            profile = test.profile
            if (
                profile
                and profile.resolve() == profile
                and profile.parent == CONTEXT
                and profile.name.startswith("renderer-probe-astra-")
            ):
                shutil.rmtree(profile)
    return out


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--only", nargs="+", choices=plan.CASES)
    parser.add_argument("--reopen", choices=REOPEN)
    args = parser.parse_args()
    run(args.only or list(plan.CASES), args.reopen)
