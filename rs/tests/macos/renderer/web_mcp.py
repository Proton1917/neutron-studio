"""验证原版 React MCP 页面、逐次审批与持久化。仅使用隔离 WKWebView 和本机回环服务。"""

from contextlib import closing
from copy import deepcopy
import json
from pathlib import Path
import shutil
import sqlite3
import sys
import time

from webview import WebView, ROOT, CONTEXT

HERE = Path(__file__).resolve().parent
TESTS = HERE.parents[1]
sys.path[:0] = [str(p) for p in (HERE.parent / "matrix", HERE, TESTS / "compare", TESTS / "compare/fixtures", TESTS / "loopback")]
from evidence import prepare, IDS
from live import body, loopback, require
from mcp_flows import GcdCase, check_audit, ARGS, PYTHON, SERVICE
from sample import FLASH

OUT = CONTEXT / "rs-notes/renderer/web-mcp"
SCRIPT = ROOT / "rs/core/src/mcp/math_service.py"
APPROVAL = "[data-testid=permission-actions]"


def seed(folder, port):
    require(port != 18936 and 1024 <= port <= 65535, "需要独立回环端口")
    prepare(folder, "light")
    model = dict(FLASH, endpoint=f"http://127.0.0.1:{port}/v1")
    settings = dict(defaultModel=model["id"], models=[model], proxy="")
    with (folder / "settings.json").open("x", encoding="utf-8") as stream:
        json.dump(settings, stream, ensure_ascii=False)
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
        db.execute("UPDATE selection SET topic_id=?", (IDS["empty"],))


def inspect(view, statement, args=()):
    db = view.profile / "neutron.sqlite3"
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        return conn.execute(statement, args).fetchall()


def selected(view):
    rows = inspect(view, """SELECT t.id,a.id,r.value FROM selection s JOIN topic t ON t.id=s.topic_id
                JOIN assistant a ON a.id=t.assistant_id LEFT JOIN records r
                ON r.scope='library' AND r.key='assistant:'||a.id""")
    require(len(rows) == 1, "未选中唯一助手")
    topic, aid, meta = rows[0]
    return topic, aid, json.loads(meta or "{}")


def wait_for(check, timeout=8):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = check()
        if value:
            return value
        time.sleep(.08)
    raise TimeoutError("未观察到对应的保存状态")


def press(view, selector, timeout=8):
    view.wait("!!(" + selector + ")", timeout)
    require(view.press(selector), "未能操作 " + selector)


def find(label, selector="button"):
    return "[...document.querySelectorAll(%s)].find(n=>n.innerText.trim()===%s)" % (
        json.dumps(selector), json.dumps(label, ensure_ascii=False))


def bind(view, name=PYTHON):
    """从当前助手的 MCP 标签启用并绑定一个服务。"""
    press(view, """document.querySelector('button[aria-label^="编辑助手:"]')""")
    press(view, find("MCP", "[role=tab]"))
    toggle = "document.querySelector(" + json.dumps(f'[role=switch][aria-label="{name}"]') + ")"
    view.wait("!!" + toggle)
    if view.js(toggle + ".getAttribute('aria-checked')") == "false":
        press(view, toggle)
    view.wait(toggle + "?.getAttribute('aria-checked')==='true' && !" + toggle + ".disabled")
    def bound():
        if name == PYTHON:
            matches = inspect(view, """SELECT key FROM records WHERE scope='mcp' AND
                json_extract(value,'$.python.enabled')=1 AND json_extract(value,'$.python.toolEnabled')=1""")
            if len(matches) != 1:
                return
            server_id = matches[0][0]
        else:
            server_id, = [row["id"] for row in servers(view) if row["enabled"] and row["config"]["name"] == name]
        if server_id in selected(view)[2].get("mcpServerIds", []):
            return server_id
    server_id = wait_for(bound)
    press(view, """document.querySelector('[role=dialog] button[aria-label="关闭"], [role=dialog] button[data-slot=dialog-close]')""")
    view.wait("!document.querySelector('[role=dialog]')")
    require(bound() == server_id, "关闭设置后绑定未保留")
    return server_id


def decide(view, allowed, expected_tool="python_execute"):
    require(type(allowed) is bool, "需要明确选择批准或拒绝")
    label = "允许" if allowed else "拒绝"
    view.wait("document.body.innerText.includes(" + json.dumps(expected_tool) + ") && !!document.querySelector('" + APPROVAL + "')")
    matches = """[...document.querySelectorAll('%s button')].filter(b=>!b.disabled && b.innerText.trim().split(/\\s+/)[0]===%s)""" % (APPROVAL, json.dumps(label))
    view.wait(matches + ".length===1")
    press(view, matches + "[0]")


def servers(view):
    path = view.profile / "mcp.json"
    return json.loads(path.read_text()) if path.exists() else []


def capture(view, stage):
    path = view.capture(stage)
    shutil.copyfile(path, OUT / path.name)


def audit(view):
    path = view.profile / "gcd.jsonl"
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def saved(view, message_id=None):
    if message_id:
        rows = inspect(view, "SELECT payload FROM message WHERE id=?", (message_id,))
    else:
        rows = inspect(view, """SELECT m.payload FROM selection s JOIN topic t ON s.topic_id=t.id
            JOIN message m ON m.id=t.active_leaf_id WHERE m.role='assistant'""")
    return json.loads(rows[0][0]) if rows else None


def check_model(view, port):
    expected = dict(FLASH, endpoint=f"http://127.0.0.1:{port}/v1")
    settings = json.loads((view.profile / "settings.json").read_text())
    require(settings == dict(models=[expected], defaultModel=expected["id"], proxy=""), "仅可发送到本轮隔离回环端口")


def setup_stdio(view):
    require(not servers(view), "预期未配置外部服务的独立样本")
    press(view, "document.querySelector('button[aria-label=设置]')")
    press(view, find("MCP"))
    view.wait("document.body.innerText.includes('@neutron/python')")
    press(view, find("添加"))
    press(view, find("快速创建", "[role=menuitem]"))
    view.wait("!!document.querySelector('#mcp-quick-create-form [name=args]')")
    args = ["-B", str(SCRIPT), "--audit", str(view.profile)]
    fields = {"name": SERVICE, "command": "/usr/bin/python3", "args": "\n".join(args)}
    corrected = False
    for field, value in fields.items():
        css = f"#mcp-quick-create-form [name={field}]"
        require(view.text(value, css), f"无法填写 {field}")
        node = "document.querySelector(" + json.dumps(css) + ")"
        observed = view.js(node + ".value")
        if field == "args" and observed == value.replace("--audit", "—audit"):
            # Existing WebKit builds may substitute an em dash when committing a complete line.
            corrected = view.js("""(()=>{const t=%s;const i=t.value.indexOf('—');t.focus();t.setSelectionRange(i,i+1);return document.execCommand('insertText',false,'--')})()""" % node)
        require(view.js(node + ".value") == value, f"{field} 与公开命令不一致")
    capture(view, "create")
    press(view, find("添加", "[role=dialog] button"))
    view.wait("!!document.querySelector('#mcp-settings-form') && document.body.innerText.includes('已禁用')")
    created, = servers(view)
    require(not created["enabled"] and created["config"]["endpoint"] == dict(type="stdio", command=fields["command"], args=args)
            and not audit(view), "启动前配置或进程不符")
    start = """[...document.querySelectorAll('button[role=switch]')].find(b=>!b.closest('form')&&b.getAttribute('aria-checked')==='false')"""
    press(view, start)
    view.wait("['已连接','工具 (1)','资源 (1)'].every(s=>document.body.innerText.includes(s))", timeout=15)
    active, = servers(view)
    require(active["id"] == created["id"] and active["enabled"] and active["version"] == "1.0.0"
            and [t["name"] for t in active["tools"]] == ["gcd"]
            and active["tools"][0]["parameters"]["required"] == ["a", "b"], "实际工具或输入模式不符")
    press(view, find("工具 (1)", "[role=radio]"))
    press(view, "document.querySelector('[aria-label=\"Expand row\"]')")
    view.wait("document.body.innerText.includes('输入模式')")
    capture(view, "tools")
    toggle = "document.querySelector('[aria-label=\"启用工具: gcd\"]')"
    for enabled in (False, True):
        press(view, toggle)
        view.wait(toggle + ".getAttribute('aria-checked')===" + json.dumps(str(enabled).lower()))
        wait_for(lambda: servers(view)[0]["tools"][0]["enabled"] is enabled)
        if not enabled:
            capture(view, "tool-disabled")
    press(view, find("资源 (1)", "[role=radio]"))
    press(view, find("运算次数 (math://stats)"))
    view.wait("""document.querySelector('[data-slot=accordion-content] pre')?.textContent.includes('completed')""")
    resource = view.js("""(()=>{const n=document.querySelector('[data-slot=accordion-content]');return {hidden:document.hidden,state:n.getAttribute('data-state'),height:n.getBoundingClientRect().height,animations:n.getAnimations().map(a=>[a.animationName,a.currentTime]),text:n.textContent,counts:JSON.parse(n.querySelector('pre').textContent)}})()""")
    require(resource["counts"] == dict(calls=0, completed=0, cancelled=0) and "application/json" in resource["text"],
            "资源内容、类型或执行次数不符")
    capture(view, "resource")
    require(view.click("返回", 0), "找不到返回按钮")
    view.wait("!!document.querySelector('.composer-tiptap')")
    require(bind(view, SERVICE) == active["id"], "助手没有绑定刚创建的服务")
    require(any(row["event"] == "discover" and row["ppid"] == view.proc.pid for row in audit(view)),
            "没有匹配此进程的真实工具发现")
    return dict(id=active["id"], alias=active["tools"][0]["alias"], version=active["version"],
                correctedDash=corrected, resource=resource, discoveries=audit(view))


GROUP = """[...document.querySelectorAll('button')].find(b=>b.innerText.includes("次工具调用"))"""
TOOL = """[...document.querySelectorAll('button')].find(b=>b.innerText.includes(" · gcd"))"""


def expand(view):
    if not view.js("!!(" + TOOL + ")"):
        press(view, GROUP, timeout=3)
    view.wait("!!(" + TOOL + ")", timeout=3)
    if view.js("(" + TOOL + ").getAttribute('aria-expanded')==='false'"):
        press(view, TOOL)


def show_result(view, name):
    view.wait("document.body.innerText.includes('最大公约数为 36')", timeout=12)
    expand(view)
    view.wait("""[...document.querySelectorAll('pre')].some(n=>n.textContent.trim()==='36')""")
    values = view.js("""[...document.querySelectorAll('pre')].map(n=>n.textContent.trim())""")
    require(json.loads(values[0]) == ARGS and values[-1] == "36", "展开后的原参数或输出不符")
    capture(view, name)
    return values


def exercise(view, server, alias, approved, *, automatic=False, stage=None):
    case = GcdCase(alias, approved)
    key = case.scenario
    offset = len(audit(view))
    check_model(view, server.server_port)
    with server.lock:
        server.session = case
    require(view.js("document.querySelector('.composer-tiptap')?.innerText.trim()===''"), "输入框已有草稿")
    require(view.text(case.question), "未能输入测试题")
    view.wait("""document.querySelector('[aria-label=发送]')?.getAttribute('aria-disabled')==='false'""")
    check_model(view, server.server_port)
    require(view.click("发送"), "未找到发送按钮")
    if automatic:
        wait_for(lambda: (saved(view) or {}).get("status") in ("running", "approval"))
    else:
        view.wait("!!document.querySelector('[data-testid=permission-actions]')", timeout=15)
    buttons = view.js("""[...document.querySelectorAll('[data-testid=permission-actions] button')].map(b=>b.innerText)""")
    request = saved(view)
    tool, = [p for p in request["segments"] if p["kind"] == "tool"]
    call = dict(id=key, name=alias, arguments=ARGS)
    require(tool["call"] == call, "未匹配本轮公开请求")
    if automatic:
        require(request["status"] == "running" and tool["approved"] is True and not buttons, "已授权的工具仍在等待审批")
    else:
        require(request["status"] == "approval" and tool["status"] == "pending" and tool["approved"] is None
                and not audit(view)[offset:], "审批前已执行")
        require(view.js("document.body.innerText.includes('计算两个整数的最大公约数。')"), "未显示实际用途")
        capture(view, (stage or key) + "-pending")
        decide(view, approved, "gcd")
    running = None
    if approved:
        wait_for(lambda: any(r["event"] == "progress" for r in audit(view)[offset:]))
        require(saved(view)["status"] == "running", "进度到达时未处于运行状态")
        expand(view)
        time.sleep(.4)
        running = view.js("document.body.innerText.slice(-560)")
        capture(view, (stage or "gcd") + "-running")
    view.wait("document.body.innerText.includes(" + json.dumps(case.final) + ")", timeout=16)
    result = saved(view)
    part, = [p for p in result["segments"] if p["kind"] == "tool"]
    require(result["id"] == request["id"] and result["status"] == "complete" and body(result) == case.final
            and part["call"] == call and part["approved"] is approved and part["result"] == case.result
            and part["status"] == ("success" if approved else "rejected"), "持久化的审批、执行结果或最终回答不符")
    recorded = [r for t in result["rounds"] for r in t["results"]]
    require(recorded == [dict(id=key, name=alias, content=case.result, failed=not approved)], "工具结果未唯一保存")
    with server.lock:
        wire = deepcopy(case.status())
    require(not wire["failures"] and [e["action"] for e in wire["events"]] ==
            ["call", "answer" if approved else "refused"] and all(e["sent"] for e in wire["events"]), "工具回传校验失败")
    events = audit(view)[offset:]
    check_audit([r for r in events if r["event"] != "progress"], view.proc.pid, ["call", "completed"] if approved else [])
    if approved:
        progress, = [r for r in events if r["event"] == "progress"]
        require((progress["value"], progress["total"]) == (1, 2), "服务进度不符")
        show_result(view, stage or key)
    else:
        capture(view, stage or key)
    return dict(approvalButtons=buttons, topic=result["topicId"], answer=result["id"], tool=part,
                running=running, events=events, text=case.final, wire=wire,
                spans=[s["kind"] for s in result.get("timings", {}).get("spans", [])])


def run():
    OUT.mkdir(parents=True, exist_ok=True)
    require(OUT.resolve() == OUT, "证据目录不能经过链接")
    profile = None

    def setup(folder):
        nonlocal profile
        profile = folder
        seed(folder, server.server_port)

    with loopback() as server:
        try:
            with WebView("mcp", setup=setup, port=server.server_port) as view:
                view.wait("!!document.querySelector('.composer-tiptap')")
                view.resize(1160, 780)
                check_model(view, server.server_port)
                python_id = bind(view)
                service = setup_stdio(view)
                bindings = selected(view)[2]["mcpServerIds"]
                require(set(bindings) == {python_id, service["id"]}, "服务绑定不符")
                print("服务已绑定", bindings, flush=True)
                denial = exercise(view, server, service["alias"], False)
                print("已拒绝", denial["events"], flush=True)
                press(view, """[...document.querySelectorAll('button[aria-label=新对话]')].at(-1)""")
                wait_for(lambda: selected(view)[0] != denial["topic"])
                view.wait("!!document.querySelector('.composer-tiptap') && !document.body.innerText.includes('收到拒绝信息')")
                success = exercise(view, server, service["alias"], True)
                print("已执行", success["events"], flush=True)
                initial = dict(pid=view.proc.pid, hidden=view.js("document.hidden"), python=python_id, service=service,
                               denied=denial, approved=success)
                messages = [saved(view, item["answer"]) for item in (denial, success)]
                ledger = audit(view)
            with WebView("mcp", profile=profile, port=server.server_port) as reopened:
                reopened.resize(1160, 780)
                check_model(reopened, server.server_port)
                values = show_result(reopened, "reopened")
                require(initial["pid"] != reopened.proc.pid and selected(reopened)[0] == success["topic"]
                        and selected(reopened)[2]["mcpServerIds"] == bindings, "新进程或助手绑定未恢复")
                require(all(saved(reopened, msg["id"]) == msg for msg in messages), "重开后回答记录已改变")
                with server.lock:
                    require(server.session.status() == success["wire"], "重开意外发送了模型请求")
                require(audit(reopened) == ledger, "重开意外触发了服务")
                initial["reopened"] = dict(pid=reopened.proc.pid, values=values, extraCalls=0, extraModelRequests=0)
                print("重开后回读原结果，新增调用 0。", flush=True)
            (OUT / "results.json").write_text(json.dumps(initial, ensure_ascii=False, indent=2))
        finally:
            if profile and profile.parent == CONTEXT and profile.resolve() == profile and profile.name.startswith("renderer-probe-mcp-"):
                shutil.rmtree(profile)


def controls(view):
    return view.js("""[...document.querySelectorAll('button[role=switch][aria-label]')].map(b=>[b.ariaLabel,b.getAttribute('aria-checked'),b.disabled])""")


def open_tools(view, name):
    press(view, """[...document.querySelectorAll('[data-slot=mcp-server-row]')].find(n=>n.innerText.includes(%s))""" % json.dumps(name))
    press(view, find("工具 (1)", "[role=radio]"))
    view.wait("!!document.querySelector('[aria-label^=\"启用工具:\"]')")


def approval_state(view, enabled, automatic):
    expected = [["启用工具: gcd", str(enabled).lower(), False], ["自动批准: gcd", str(automatic).lower(), not enabled]]
    def confirmed():
        t = servers(view)[0]["tools"][0]
        if t["enabled"] is enabled and t["autoApprove"] is automatic and controls(view) == expected:
            return dict(controls=controls(view), alias=t["alias"], enabled=enabled, autoApprove=automatic)
    return wait_for(confirmed)


def new_topic(view):
    topic = selected(view)[0]
    press(view, """[...document.querySelectorAll('button[aria-label=新对话]')].at(-1)""")
    wait_for(lambda: selected(view)[0] != topic)
    view.wait("document.querySelector('.composer-tiptap')?.innerText.trim()===''")


def permissions():
    OUT.mkdir(parents=True, exist_ok=True)
    require(OUT.resolve() == OUT, "证据目录不能经过链接")
    profile = None
    record = {}
    renamed = "公开算术"

    def setup(folder):
        nonlocal profile
        profile = folder
        seed(folder, server.server_port)

    with loopback() as server:
        try:
            with WebView("mcp", setup=setup, port=server.server_port) as view:
                view.wait("!!document.querySelector('.composer-tiptap') && !!document.querySelector('button[aria-label=\"编辑助手: 数学家\"]')")
                view.resize(1160, 780)
                record["pid"] = view.proc.pid
                python = bind(view)
                service = setup_stdio(view)
                alias = service["alias"]
                bindings = selected(view)[2]["mcpServerIds"]
                require(set(bindings) == {python, service["id"]}, "服务未绑定")
                press(view, """document.querySelector('button[aria-label^="编辑助手:"]')""")
                press(view, find("MCP", "[role=tab]"))
                press(view, find("自动", "[role=dialog] [role=radio]"))
                wait_for(lambda: selected(view)[2]["settings"]["mcpMode"] == "auto")
                press(view, """document.querySelector('[role=dialog] button[data-slot=dialog-close]')""")
                view.wait("!document.querySelector('[role=dialog]')")
                record["automaticSelectionOnly"] = exercise(view, server, alias, False)
                press(view, "document.querySelector('button[aria-label=设置]')")
                press(view, find("MCP"))
                open_tools(view, PYTHON)
                record["python"] = controls(view)
                require(["自动批准: python_execute", "false", True] in record["python"], "Python 自动批准不应可用")
                require(view.click("返回", 1), "未返回 MCP 列表")
                open_tools(view, SERVICE)
                record["initial"] = approval_state(view, True, False)
                require(view.click("自动批准: gcd"), "找不到自动批准开关")
                record["authorized"] = approval_state(view, True, True)
                press(view, find("通用", "[role=radio]"))
                require(view.text(renamed, "#mcp-settings-form [name=name]") and view.click("保存"), "无法保存名称")
                wait_for(lambda: servers(view)[0]["config"]["name"] == renamed)
                press(view, find("工具 (1)", "[role=radio]"))
                record["renamed"] = approval_state(view, True, True)
                require(record["renamed"]["alias"] == alias, "单纯改名更换了工具身份")
                capture(view, "renamed")
                require(view.click("返回", 0), "无法返回聊天")
                ledger = audit(view)
                print("明确授权后改名，身份与权限保持", flush=True)
            with WebView("mcp", profile=profile, port=server.server_port) as view:
                view.resize(1160, 780)
                view.wait("!!document.querySelector('.composer-tiptap')")
                require(view.proc.pid != record["pid"] and selected(view)[2]["mcpServerIds"] == bindings
                        and audit(view) == ledger and servers(view)[0]["id"] == service["id"], "重开后绑定或调用数变化")
                record["reopened"] = dict(pid=view.proc.pid, bindings=bindings)
                new_topic(view)
                record["automatic"] = exercise(view, server, alias, True, automatic=True)
                require(record["automatic"]["spans"] == ["tool-execution"], "重复等待审批")
                print("重启后自动批准仅执行一次", flush=True)
                press(view, "document.querySelector('button[aria-label=设置]')")
                press(view, find("MCP"))
                open_tools(view, renamed)
                approval_state(view, True, True)
                require(view.click("启用工具: gcd"), "无法关闭工具")
                wait_for(lambda: not servers(view)[0]["tools"][0]["enabled"])
                require(view.click("返回", 1), "无法返回列表")
                open_tools(view, renamed)
                record["immediateReopen"] = approval_state(view, False, False)
                require(view.click("启用工具: gcd"), "无法启用工具")
                record["reenabled"] = approval_state(view, True, False)
                require(view.click("自动批准: gcd"), "无法开启自动批准")
                approval_state(view, True, True)
                press(view, find("通用", "[role=radio]"))
                args = ["-B", "-u", str(SCRIPT), "--audit", str(view.profile)]
                require(view.text("\n".join(args), "#mcp-settings-form [name=args]") and view.click("保存"), "参数保存失败")
                wait_for(lambda: servers(view)[0]["config"]["endpoint"]["args"] == args and servers(view)[0]["tools"])
                press(view, find("工具 (1)", "[role=radio]"))
                record["replaced"] = approval_state(view, True, False)
                replacement = record["replaced"]["alias"]
                require(replacement != alias, "启动参数改变后仍在使用原标识")
                capture(view, "changed-arguments")
                require(view.click("返回", 0), "无法返回聊天")
                new_topic(view)
                record["afterReplacement"] = exercise(view, server, replacement, False, stage="replaced-deny")
                print("修改启动参数后重新要求审批，拒绝零执行", flush=True)
            (OUT / "results.json").write_text(json.dumps(record, ensure_ascii=False, indent=2))
        finally:
            if profile and profile.parent == CONTEXT and profile.resolve() == profile and profile.name.startswith("renderer-probe-mcp-"):
                shutil.rmtree(profile)


if __name__ == "__main__":
    if sys.argv[1:] == ["--permissions"]:
        OUT = OUT.parent / "web-mcp-tool-policy"
        permissions()
    elif not sys.argv[1:]:
        run()
    else:
        raise SystemExit("Usage: web_mcp.py [--permissions]")
