"""隔离 WKWebView 中的 Streamable HTTP MCP。模型回放与算术服务共用随机回环端口。"""

from copy import deepcopy
import json
import runpy
import shutil
import time

import web_mcp as mcp
from server import Handler
from web_panels import FORM, QUICK, enter, hit, key, node, push
from webview import CONTEXT, RUNNER, WebView

NAME = "数学工具 HTTP"
ACTIVE = "[...document.querySelectorAll('button[role=switch]')].find(b=>!b.closest('form,table'))"
RESOURCE = "[data-slot=accordion-content] pre"
TIMEOUT = FORM + " input[role=spinbutton]"
OUT = CONTEXT / "rs-notes/renderer" / f"web-mcp-http-{RUNNER.stat().st_mtime_ns}" / f"run-{time.time_ns()}"
require = mcp.require


class Loopback(Handler):
    """模型使用原有 Chat Completions 回放，/mcp 使用公开算术服务的 JSON-RPC 分派。"""

    def do_POST(self):
        if self.path == "/v1/chat/completions":
            return super().do_POST()
        if self.path != "/mcp" or not self.allowed():
            return self.fail(403)
        if self.headers.get_content_type() != "application/json":
            return self.fail(415)
        size = int(self.headers.get("Content-Length", 0))
        if not 0 < size <= 65536:
            return self.fail(413)
        request = json.loads(self.rfile.read(size))
        method = request["method"]
        params = request.get("params", {})
        if method == "tools/call" and (params.get("name") != "gcd" or params.get("arguments") != mcp.ARGS):
            return self.fail(422)
        service = self.server.math
        info = dict(method=method, id=request.get("id"), ms=time.monotonic_ns() // 1000000)
        for key in ("cursor", "uri", "requestId", "name", "arguments"):
            if key in params:
                info[key] = params[key]
        if method == "tools/call":
            info["token"] = params.get("_meta", {}).get("progressToken")
        with self.server.lock:
            self.server.rpc.append(info)

        if "id" not in request:
            service["dispatch"](request, None)
            self.headers_for(202, "application/json")
            self.end_headers()
            return
        if method != "tools/call":
            return service["dispatch"](request, lambda data: self.json_reply(200, data))

        def emit(message):
            self.wfile.write(b"event: message\ndata: " + service["encode"](message) + b"\n\n")
            with self.server.lock:
                if message.get("method") == "notifications/progress":
                    info["progress"] = message["params"]
                elif "result" in message:
                    info["result"] = message["result"]["content"][0]["text"]

        self.headers_for(200, "text/event-stream")
        self.end_headers()
        service["dispatch"](request, emit)


def totals(server):
    with server.math["lock"]:
        return dict(server.math["counts"])


def ledger(server):
    with server.lock:
        return deepcopy(server.rpc)


def capture(view, stage):
    require(view.js("document.hidden && location.origin==='tauri://localhost'"), "窗口离开了本机隐藏页面")
    path = view.capture(stage)
    shutil.copyfile(path, OUT / path.name)


def server_row(view, server):
    row, = mcp.servers(view)
    require(row["config"]["name"] == NAME and row["config"]["endpoint"] ==
            dict(type="http", url=f"http://127.0.0.1:{server.server_port}/mcp"), "HTTP 服务端点变化")
    return row


def settings(view):
    push(view, "button[aria-label=设置]")
    hit(view, "MCP")
    view.wait("!!" + mcp.find("添加"))


def home(view):
    require(view.click("返回", 0), "未找到设置页返回按钮")
    view.wait("!!document.querySelector('.composer-tiptap')")


def read_stats(view, server, stage):
    hit(view, "资源 (1)", "[role=radio]")
    hit(view, "运算次数 (math://stats)")
    view.wait(node(RESOURCE) + "?.textContent.includes('completed')")
    values = json.loads(view.js(node(RESOURCE) + ".textContent"))
    require(values == totals(server) and view.js("document.querySelector('[data-slot=accordion-content]').textContent.includes('application/json')"),
            "资源与 HTTP 服务器实际计数或 MIME 类型不一致")
    capture(view, stage)
    return values


def install(view, server):
    require(not mcp.servers(view), "本次样本应无外部 MCP 服务")
    settings(view)
    hit(view, "添加")
    hit(view, "快速创建", "[role=menuitem]")
    push(view, QUICK + " [data-slot=select-trigger]")
    option = mcp.find("可流式传输的 HTTP (streamableHttp)", "[role=option]")
    view.wait("!!(" + option + ")")
    key(view, option, "Enter")
    enter(view, QUICK + " [name=name]", NAME)
    enter(view, QUICK + " [name=baseUrl]", f"http://127.0.0.1:{server.server_port}/mcp")
    capture(view, "create")
    hit(view, "添加", "[role=dialog] button")
    view.wait("!!" + node(FORM) + " && document.body.innerText.includes('已禁用')")
    created = server_row(view, server)
    require(not created["enabled"] and not ledger(server), "未启用时意外访问了 HTTP 服务")
    mcp.press(view, ACTIVE)
    view.wait("['已连接','工具 (1)','资源 (1)'].every(s=>document.body.innerText.includes(s))", timeout=15)
    row = server_row(view, server)
    tool, = row["tools"]
    resource, = row["resources"]
    require(created["id"] == row["id"] and row["enabled"] and row["version"] == "1.0.0"
            and tool["name"] == "gcd" and tool["parameters"] == server.math["GCD"]["inputSchema"]
            and resource["uri"] == "math://stats" and resource["mimeType"] == "application/json",
            "远端工具、参数、资源或服务身份不符")
    pages = [r.get("cursor") for r in ledger(server) if r["method"] == "tools/list"]
    require(pages[:2] == [None, "page2"], "未取到第二页公开工具")
    hit(view, "工具 (1)", "[role=radio]")
    push(view, "button[aria-label='Expand row']")
    view.wait("!!document.querySelector('[data-schema-property=a]')")
    capture(view, "tools")
    policy = [mcp.approval_state(view, True, False)]
    for enabled in (False, True):
        push(view, '[aria-label="启用工具: gcd"]')
        policy.append(mcp.approval_state(view, enabled, False))
        require(policy[-1]["alias"] == tool["alias"], "工具开关改变了服务身份")
    initial = read_stats(view, server, "resource-before")
    require(initial == dict(calls=0, completed=0, cancelled=0), "初始资源计数不为零")
    home(view)
    require(mcp.bind(view, NAME) == row["id"] and mcp.selected(view)[2]["mcpServerIds"] == [row["id"]],
            "助手绑定与本次 HTTP 服务不符")
    return dict(id=row["id"], alias=tool["alias"], endpoint=row["config"]["endpoint"],
                pages=pages, policy=policy, initial=initial)


def change_timeout(view, server, seconds):
    settings(view)
    mcp.open_tools(view, NAME)
    hit(view, "通用", "[role=radio]")
    enter(view, TIMEOUT, str(seconds))
    key(view, node(TIMEOUT), "Enter")
    hit(view, "保存")
    mcp.wait_for(lambda: server_row(view, server)["config"]["timeoutSecs"] == seconds)
    view.wait("document.body.innerText.includes('服务器更新成功') && document.body.innerText.includes('已连接')")
    capture(view, "timeout-" + str(seconds))
    home(view)


def submit(view, server, alias, stage):
    approved = stage != "deny"
    case = mcp.GcdCase(alias, approved)
    mcp.check_model(view, server.server_port)
    row = server_row(view, server)
    require(row["enabled"] and row["tools"][0]["alias"] == alias and not row["tools"][0]["autoApprove"],
            "需保留同一服务与逐次审批")
    with server.lock:
        server.session = case
        offset = len(server.rpc)
    before = totals(server)
    require(view.text(case.question), "未能输入公开算术题")
    view.wait("document.querySelector('[aria-label=发送]')?.getAttribute('aria-disabled')==='false'")
    mcp.check_model(view, server.server_port)
    require(view.click("发送"), "没有可用的发送按钮")
    view.wait("!!document.querySelector('[data-testid=permission-actions]')", timeout=15)
    pending = mcp.saved(view)
    part, = [p for p in pending["segments"] if p["kind"] == "tool"]
    call = dict(id=case.scenario, name=alias, arguments=mcp.ARGS)
    require(pending["status"] == "approval" and part["call"] == call and part["approved"] is None
            and part["status"] == "pending" and totals(server) == before
            and not any(e["method"] == "tools/call" for e in ledger(server)[offset:]), "审批前发生执行或调用内容不符")
    capture(view, stage + "-pending")
    start = time.monotonic()
    mcp.decide(view, approved, "gcd")
    progress = None
    if approved:
        mcp.wait_for(lambda: any("progress" in e for e in ledger(server)[offset:]))
        require(mcp.saved(view)["status"] == "running", "收到进度时未运行")
        mcp.expand(view)
        view.wait("document.body.innerText.includes('1/2 求公约数')", timeout=1.5)
        progress = view.js("document.body.innerText.slice(-430)")
        capture(view, stage + "-running")
        if stage == "stop":
            require(view.click("暂停"), "未找到暂停按钮")
    state, tool_state = dict(deny=("complete", "rejected"), stop=("stopped", "uncertain"),
                             timeout=("error", "uncertain"), recover=("complete", "success"))[stage]
    mcp.wait_for(lambda: (mcp.saved(view) or {}).get("status") == state, timeout=14)
    elapsed = round((time.monotonic() - start) * 1000)
    result = mcp.saved(view)
    part, = [p for p in result["segments"] if p["kind"] == "tool"]
    require(result["id"] == pending["id"] and part["approved"] is approved and part["call"] == call
            and part["status"] == tool_state, "回答、工具身份或批准记录变化")
    records = [r for t in result["rounds"] for r in t["results"]]
    require(records == [dict(id=call["id"], name=alias, content=part["result"], failed=tool_state != "success")],
            "工具结果未唯一保存")
    expected = dict(before)
    if approved:
        expected["calls"] += 1
        expected["completed" if state == "complete" else "cancelled"] += 1
    mcp.wait_for(lambda: totals(server) == expected)
    actions = ["call"]
    if state == "complete":
        actions.append("answer" if approved else "refused")
        require(part["result"] == case.result and mcp.body(result) == case.final, "回传给模型的结果不符")
        view.wait("document.body.innerText.includes(" + json.dumps(case.final) + ")")
        if approved:
            mcp.expand(view)
            view.wait("[...document.querySelectorAll('pre')].some(e=>e.textContent.trim()==='36')")
    else:
        reason = "超时" if stage == "timeout" else "取消"
        view.wait("!document.querySelector('[aria-label=暂停]')")
        mcp.expand(view)
        view.wait("document.body.innerText.includes(" + json.dumps(part["result"]) + ")")
        require(reason in part["result"] and not view.js("!!document.querySelector('[aria-label=继续生成]')"),
                "未保留中断原因或可重复运行不确定的工具")
        if stage == "timeout":
            require(2000 <= elapsed < 5000, "2 秒请求时限未在实际算术完成前生效")
    with server.lock:
        wire = deepcopy(case.status())
    require(not wire["failures"] and [e["action"] for e in wire["events"]] == actions
            and all(e["sent"] for e in wire["events"]), "模型轮次、输入参数或工具回传不符")
    rpc = ledger(server)[offset:]
    calls = [r for r in rpc if r["method"] == "tools/call"]
    cancelled = [r["requestId"] for r in rpc if r["method"] == "notifications/cancelled"]
    require(len(calls) == int(approved) and cancelled == ([calls[0]["id"]] if state != "complete" else []),
            "实际调用或取消通知未对应原始请求")
    if approved:
        sent, = calls
        require(sent["token"] is not None and sent["progress"] == dict(progressToken=sent["token"], progress=1,
                total=2, message="求公约数") and sent.get("result") == ("36" if state == "complete" else None),
                "HTTP 流式进度或结果不符")
    capture(view, stage)
    detail = view.js("document.body.innerText.slice(-500)")
    print(stage, state, elapsed, expected, flush=True)
    return dict(answer=result["id"], topic=result["topicId"], status=state, tool=part, elapsedMs=elapsed,
                progress=progress, detail=detail, counts=expected, wire=wire, rpc=rpc)


def main():
    require(OUT.resolve() == OUT, "结果目录不能经过链接")
    OUT.mkdir(parents=True, exist_ok=True)
    profile = None
    data = dict(hidden=True, signed=False, build=RUNNER.stat().st_mtime_ns)

    def setup(folder):
        nonlocal profile
        profile = folder
        mcp.seed(folder, server.server_port)

    with mcp.loopback() as server:
        server.math = runpy.run_path(str(mcp.SCRIPT))
        server.rpc = []
        server.RequestHandlerClass = Loopback
        print(OUT, server.server_port, flush=True)
        try:
            with WebView("mcp-http", setup=setup, port=server.server_port) as view:
                view.resize(1160, 780)
                view.wait("!!document.querySelector('.composer-tiptap') && document.hidden")
                mcp.check_model(view, server.server_port)
                data["pid"] = view.proc.pid
                data["server"] = install(view, server)
                print("已发现、检查工具权限、读取资源并绑定", data["server"]["alias"], flush=True)
                for stage in ("deny", "stop", "timeout", "recover"):
                    if stage != "deny":
                        mcp.new_topic(view)
                    if stage in ("timeout", "recover"):
                        change_timeout(view, server, 2 if stage == "timeout" else 10)
                    data[stage] = submit(view, server, data["server"]["alias"], stage)
                settings(view)
                mcp.open_tools(view, NAME)
                data["final"] = read_stats(view, server, "resource-after")
                require(data["final"] == dict(calls=3, completed=1, cancelled=2), "最终资源计数不符")
                require(len([r for r in ledger(server) if r["method"] == "resources/read"]) == 2, "资源读取次数不符")
                require(RUNNER.stat().st_mtime_ns == data["build"], "测试期间已更换探针")
                data["complete"] = True
        finally:
            data.update(ledger=ledger(server), counts=totals(server))
            (OUT / "results.json").write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
            if profile and profile.parent == CONTEXT and profile.resolve() == profile and profile.name.startswith("renderer-probe-mcp-http-"):
                shutil.rmtree(profile)


if __name__ == "__main__":
    main()
