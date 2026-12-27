"""从隐藏的 Tauri 窗口验证原版代码块、离线执行、工具调度与重开读取。"""

import argparse
from contextlib import closing, contextmanager
from copy import deepcopy
import json
from pathlib import Path
import shutil
import sqlite3
from tempfile import mkdtemp
import time

import web_mcp as mcp
from evidence import IDS, prepare
from live import body, loopback, require
from python_flows import base
from sample import CODE, HELPER, PROMPT
from web_messages import end
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "python"
ROOT = CONTEXT / "rs-notes/renderer/web-python"
RUN = """document.querySelector('.code-block [aria-label="运行代码"]')"""
STOP = """document.querySelector('.code-block [aria-label="停止"]')"""
STATUS = """document.querySelector('.code-block')?.lastElementChild?.innerText.trim()"""
TOOL = """[...document.querySelectorAll('button')].find(b=>b.innerText.includes('python_execute'))"""
SENDING = """document.querySelector('[aria-label=暂停]')"""
READY = """!!document.querySelector('.composer-tiptap') && !!document.querySelector('[aria-label=发送]')"""


def ms(start):
    return round((time.monotonic() - start) * 1000)


def guard(view):
    require(view.js("document.hidden && location.origin==='tauri://localhost'"), "未确认隐藏且隔离的本机窗口")


def seed(folder, port):
    if port is None:
        prepare(folder, "light")
    else:
        mcp.seed(folder, port)
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.executemany("INSERT INTO records VALUES ('preferences', ?, ?)", [
            ("chat.code.execution.enabled", "true"), ("chat.code.execution.timeout_minutes", "2"),
            ("chat.code.wrappable", "false")])
        if port is None:
            db.execute("UPDATE selection SET topic_id=?", (IDS["code"],))


@contextmanager
def profile(port=None):
    path = None
    def setup(folder):
        nonlocal path
        path = folder
        seed(folder, port)
    try:
        yield setup
    finally:
        if path and path.parent == CONTEXT and path.resolve() == path and path.name.startswith("renderer-probe-python-"):
            shutil.rmtree(path)


def ready(view):
    guard(view)
    view.resize(1160, 780)
    view.wait(READY)
    require(mcp.selected(view)[1] == HELPER, "未选中公开的数学家助手")


def record(out, view, name, **details):
    guard(view)
    details.update(pid=view.proc.pid, hidden=True, topic=mcp.selected(view)[0],
                   viewport=view.js("[innerWidth, innerHeight]"), scale=view.js("devicePixelRatio"))
    time.sleep(.25)
    image = view.capture(name)
    shutil.copyfile(image, out / image.name)
    with (out / (name + ".json")).open("x", encoding="utf-8") as log:
        json.dump(details, log, ensure_ascii=False, indent=2)
    print(name, details.get("ms"), details.get("result"), flush=True)


def block(view):
    guard(view)
    view.wait("!!(" + RUN + ")")
    require(view.js("""document.querySelectorAll('.code-block [aria-label="运行代码"]').length === 1"""),
            "可运行代码块不唯一")
    start = time.monotonic()
    mcp.press(view, RUN)
    view.wait("!!(" + STOP + ") && !(" + RUN + ")")
    return start


def output(view, expected, timeout=65):
    view.wait("!!(" + RUN + ") && !(" + STOP + ")", timeout=timeout)
    actual = view.js(STATUS)
    require(actual == expected, f"代码块输出不符 {str(actual)[:240]}")
    return actual


def cold(out):
    with profile() as setup, WebView(PURPOSE, setup=setup, port=None) as view:
        ready(view)
        answer = mcp.saved(view)
        require(answer["topicId"] == IDS["code"] and body(answer) == "可以逐一计数。\n\n\x60\x60\x60python\n" + CODE + "\n\x60\x60\x60",
                "待执行的脚本与公开标准库样本不符")
        view.wait("document.body.innerText.includes('print(count)')")
        require(view.js(STATUS) != "120", "运行前已有输出")
        start = block(view)
        result = output(view, "120")
        elapsed = ms(start)
        require(mcp.saved(view) == answer, "手动运行改变原消息")
        record(out, view, "cold", result=result, ms=elapsed, source=CODE, outbound="deny-all-ip",
               visible=focus_result(view, "document.querySelector('.code-block')?.lastElementChild"))


def directory():
    require(ROOT.resolve() == ROOT, "证据目录不能经过链接")
    ROOT.mkdir(parents=True, exist_ok=True)
    out = Path(mkdtemp(prefix=str(RUNNER.stat().st_mtime_ns) + "-", dir=ROOT))
    print(out, flush=True)
    return out


def receipt(server):
    with server.lock:
        data = deepcopy(server.session.status())
    require(not data["failures"] and all(e["sent"] for e in data["events"]), "请求内容或回传信息未通过校验")
    return data


def new_topic(view):
    guard(view)
    old = mcp.selected(view)[0]
    mcp.press(view, """document.querySelector('[data-ui~="chat.composer"] button[aria-label=新对话]')""")
    mcp.wait_for(lambda: mcp.selected(view)[0] != old and mcp.selected(view)[1] == HELPER)
    view.wait(READY + " && !document.querySelector('.message-assistant')")


def ask(view, server, key, code, result=None, *, followup=False, **options):
    guard(view)
    if not followup and mcp.saved(view):
        new_topic(view)
    mcp.check_model(view, server.server_port)
    question = {
        "long": "请用 120 秒时限等待 61 秒后计算 6 乘以 7。",
        "leader": "请给出一个等待六秒再打印结果的脚本。",
        "manual": "请给出一个手动执行的脚本。",
        "queued": "请用三秒时限运行下一段代码。",
        "concurrent": "请检查能否读到上一段脚本的变量和文件。",
        "manual-stop": "请给出用于验证停止的循环。",
        "tool-stop": "请运行一个循环，等我手动停止。",
        "timeout": "请用三秒时限运行循环。",
        "plot": "请给出 NumPy 求和、SymPy 求导和 Matplotlib 绘图的代码。",
        "switch": "请给出切换话题时用于观察中断的循环。"
    }.get(key, "请给出计算 6 乘以 7 的代码。")
    case = base.PythonCase(key, question, code, result, **options)
    with server.lock:
        server.session = case
    require(view.js("document.querySelector('.composer-tiptap')?.innerText.trim()===''"), "当前草稿非空")
    require(view.text(case.question), "输入失败")
    view.wait("""document.querySelector('[aria-label=发送]')?.getAttribute('aria-disabled')==='false'""")
    mcp.check_model(view, server.server_port)
    require(view.click("发送"), "未能提交问题")
    if result is None:
        view.wait(READY + " && !!(" + RUN + ")", timeout=18)
    else:
        view.wait("!!document.querySelector('[data-testid=permission-actions]')", timeout=18)
    answer = mcp.saved(view)
    parent = mcp.inspect(view, "SELECT payload FROM message WHERE id=?", (answer["parentId"],))
    require(body(json.loads(parent[0][0])) == case.question and answer["system"] == PROMPT
            and answer["model"]["endpoint"] == f"http://127.0.0.1:{server.server_port}/v1",
            "问题、助手或目标地址不符")
    parts = [part for part in answer["segments"] if part["kind"] == "tool"]
    if result is None:
        require(not parts and body(answer) == case.final and answer["status"] == "complete"
                and receipt(server)["counts"] == {"block": 1}, "回复代码块不符")
    else:
        call = dict(id="python_" + key, name="python_execute", arguments=case.arguments)
        require(answer["status"] == "approval" and len(parts) == 1 and parts[0]["call"] == call
                and parts[0]["approved"] is None and parts[0]["status"] == "pending"
                and receipt(server)["counts"] == {"call": 1}, "待审批的调用、参数或状态不符")
    return answer


def running(view):
    start = time.monotonic()
    mcp.decide(view, True)
    view.wait("!!" + SENDING + " && !document.querySelector('[data-testid=permission-actions]')")
    require(mcp.saved(view)["status"] == "running", "批准后未进入执行状态")
    return start


def finished(view, server, request, status, timeout=24):
    stopped = status == "cancelled"
    target = "stopped" if stopped else "complete"
    view.wait(READY, timeout=timeout)
    mcp.wait_for(lambda: (mcp.saved(view) or {}).get("status") == target, timeout=5)
    answer = mcp.saved(view)
    case = server.session
    part, = [s for s in answer["segments"] if s["kind"] == "tool"]
    pending, = [s for s in request["segments"] if s["kind"] == "tool"]
    require(answer["id"] == request["id"] and part["call"] == pending["call"] and
            part["approved"] is (status != "rejected") and part["status"] == status
            and part["result"] == case.result, "审批、执行和保存的结果不符")
    results = [r for turn in answer["rounds"] for r in turn["results"]]
    expected = dict(id=part["call"]["id"], name="python_execute", content=case.result, failed=status != "success")
    wire = receipt(server)
    require(results == [expected] and body(answer) == ("" if stopped else case.final)
            and wire["counts"] == ({"call": 1} if stopped else {"call": 1, "answer": 1}), "工具结果或后续请求不符")
    return answer, wire


def show(view, result):
    if not view.js("!!(" + TOOL + ")"):
        mcp.press(view, mcp.GROUP)
    view.wait("!!(" + TOOL + ")")
    if view.js("(" + TOOL + ").getAttribute('aria-expanded')==='false'"):
        mcp.press(view, TOOL)
    view.wait("[...document.querySelectorAll('pre')].some(el=>el.innerText.trim()===" + json.dumps(result) + ")")


def long_task(out, view, server):
    request = ask(view, server, "long", base.LONG, "完成 42", timeout=120000)
    start = running(view)
    record(out, view, "long-running", ms=ms(start), answer=request["id"], timeout=120000)
    time.sleep(max(0, 58 - (time.monotonic() - start)))
    require(mcp.saved(view)["status"] == "running" and view.js("!!" + SENDING), "58 秒时任务已不在运行")
    answer, wire = finished(view, server, request, "success", timeout=64)
    elapsed = ms(start)
    require(61_000 <= elapsed < 120_000, "61 秒脚本未在 120 秒时限内结束")
    show(view, "完成 42")
    record(out, view, "long", ms=elapsed, answer=answer["id"], result="完成 42", wire=wire,
           visible=focus_result(view, "[...document.querySelectorAll('pre')].at(-1)"),
           code=base.LONG, timeout=120000, statusAt58s="running")
    return answer


def execute(out, activity):
    with loopback() as server:
        port = server.server_port
        require(port != 18936 and server.server_address == ("127.0.0.1", port), "需要独立随机回环端口")
        with profile(port) as setup:
            with WebView(PURPOSE, setup=setup, port=port) as view:
                ready(view)
                mcp.check_model(view, port)
                server_id = mcp.bind(view)
                print("已绑定本地 Python", view.proc.pid, flush=True)
                answer = activity(out, view, server)
                path, pid = view.profile, view.proc.pid
                wire = receipt(server)
            if answer:
                with WebView(PURPOSE, profile=path, port=None) as reopened:
                    ready(reopened)
                    require(reopened.proc.pid != pid and server_id in mcp.selected(reopened)[2]["mcpServerIds"],
                            "未切换进程或绑定丢失")
                    require(mcp.saved(reopened) == answer, "重开后当前话题或回答改变")
                    part, = [s for s in answer["segments"] if s["kind"] == "tool"]
                    show(reopened, part["result"])
                    require(receipt(server) == wire, "重开后模型请求记录发生变化")
                    record(out, reopened, "reopen", previousPid=pid, result=part["result"],
                           answer=answer["id"], call=part["call"], approved=part["approved"], outbound="deny-all-ip",
                           visible=focus_result(reopened, "[...document.querySelectorAll('pre')].at(-1)"))


def visibility(view, target):
    return view.js("""(()=>{const n=%s;if(!n)return null;const rows=[];let opacity=1;for(let e=n;e;e=e.parentElement){const s=getComputedStyle(e),r=e.getBoundingClientRect();opacity*=Number(s.opacity);if(e===n||s.opacity!=='1'||s.visibility!=='visible'||s.animationName!=='none'||!r.height||!r.width)rows.push({tag:e.tagName,classes:e.getAttribute('class')?.slice(0,110),opacity:s.opacity,visibility:s.visibility,h:r.height,w:r.width,y:r.y,animation:s.animationName,animations:e.getAnimations().map(a=>[a.playState,a.currentTime,a.effect?.getComputedTiming().progress])})};return {opacity,rows,scroll:document.scrollingElement.scrollTop,hidden:document.hidden,clock:document.timeline.currentTime}})()""" % target)


def focus_result(view, target):
    view.js("""(%s)?.scrollIntoView({block:'center',behavior:'instant'})""" % target)
    time.sleep(.3)
    return visibility(view, target)


def recover(out, view, server, stage):
    answer = ask(view, server, stage, "6 * 7")
    start = block(view)
    result = output(view, "42", timeout=35)
    record(out, view, stage, ms=ms(start), result=result, answer=answer["id"],
           visible=focus_result(view, "document.querySelector('.code-block')?.lastElementChild"))


def queue(out, view, server):
    leader = ask(view, server, "leader", base.MANUAL)
    request = ask(view, server, "queued", "print('不应执行')", base.TIMEOUT, followup=True, timeout=3000)
    begin = block(view)
    start = running(view)
    require(view.js("!!(" + STOP + ")"), "审批期间手动脚本已停止")
    record(out, view, "overlap", ms=ms(start), manual=leader["id"], tool=request["id"], status="running")
    answer, wire = finished(view, server, request, "failed", timeout=10)
    elapsed = ms(start)
    require(3000 <= elapsed < 6000 and view.js("!!(" + STOP + ")"), "排队超时误停当前脚本或未按时返回")
    show(view, base.TIMEOUT)
    region = focus_result(view, "[...document.querySelectorAll('pre')].at(-1)")
    record(out, view, "queue-timeout", ms=elapsed, answer=answer["id"], wire=wire, result=base.TIMEOUT,
           visible=region, leaderRunning=True)
    result = output(view, "手动 13")
    record(out, view, "leader", ms=ms(begin), answer=leader["id"], result=result,
           visible=focus_result(view, "document.querySelector('.code-block')?.lastElementChild"))
    recover(out, view, server, "after-queue")


def parallel(out, view, server):
    leader = ask(view, server, "manual", base.MANUAL)
    request = ask(view, server, "concurrent", base.QUEUED, "工具 37 False False", followup=True, context={"item": 37})
    begin = block(view)
    running(view)
    require(view.js("!!(" + STOP + ")"), "两次调用未同时在途")
    manual = output(view, "手动 13")
    elapsed = ms(begin)
    answer, wire = finished(view, server, request, "success")
    show(view, "工具 37 False False")
    record(out, view, "concurrent", ms=ms(begin), manualMs=elapsed, manualId=leader["id"], manual=manual,
           answer=answer["id"], wire=wire, result="工具 37 False False",
           visible=focus_result(view, "[...document.querySelectorAll('pre')].at(-1)"))


def stop(out, view, server):
    answer = ask(view, server, "manual-stop", base.INFINITE)
    begin = block(view)
    time.sleep(2)
    start = time.monotonic()
    mcp.press(view, STOP)
    result = output(view, "Python 执行已取消", timeout=8)
    record(out, view, "manual-stop", ms=ms(start), elapsedMs=ms(begin), answer=answer["id"], result=result,
           visible=visibility(view, "document.querySelector('.code-block')?.lastElementChild"))
    recover(out, view, server, "after-manual-stop")
    request = ask(view, server, "tool-stop", base.INFINITE, "Python 执行已取消")
    running(view)
    time.sleep(2)
    start = time.monotonic()
    mcp.press(view, SENDING)
    result, wire = finished(view, server, request, "cancelled", timeout=10)
    elapsed = ms(start)
    time.sleep(.4)
    require(receipt(server) == wire, "主动停止后出现额外回环请求")
    record(out, view, "tool-stop", ms=elapsed, answer=result["id"], result="Python 执行已取消", wire=wire,
           controls=view.js("[...document.querySelectorAll('button[aria-label]')].map(n=>n.ariaLabel)"))
    recover(out, view, server, "after-tool-stop")


def deadline(out, view, server):
    request = ask(view, server, "timeout", base.INFINITE, base.TIMEOUT, timeout=3000)
    start = running(view)
    answer, wire = finished(view, server, request, "failed", timeout=12)
    elapsed = ms(start)
    require(3000 <= elapsed < 10000, "运行时限不符")
    show(view, base.TIMEOUT)
    record(out, view, "timeout", ms=elapsed, answer=answer["id"], result=base.TIMEOUT, wire=wire,
           visible=focus_result(view, "[...document.querySelectorAll('pre')].at(-1)"))
    recover(out, view, server, "after-timeout")


def plot(out, view, server):
    answer = ask(view, server, "plot", base.PLOT)
    start = block(view)
    result = output(view, "求和 21 导数 cos(x)", timeout=120)
    elapsed = ms(start)
    node = """document.querySelector('.code-block img[alt="Matplotlib plot"]')"""
    view.wait("!!" + node + "?.naturalWidth")
    end(view)
    region = visibility(view, node)
    info = view.js("""(()=>{const n=%s,r=n.getBoundingClientRect(),b=n.closest('.code-block').getBoundingClientRect();return {natural:[n.naturalWidth,n.naturalHeight],displayed:[r.width,r.height],decoded:n.complete&&n.src.startsWith('data:image/png;base64,'),inside:r.top>=document.querySelector('[data-message-virtual-list-scroller]').getBoundingClientRect().top-1&&r.bottom<=document.querySelector('[data-ui~="chat.composer"]').getBoundingClientRect().top+1&&r.left>=b.left&&r.right<=b.right}})()""" % node)
    record(out, view, "plot", ms=elapsed, result=result, answer=answer["id"], image=info, visible=region)
    require(info["decoded"] and info["natural"] == [400,200], "PNG 数据和尺寸不符")
    width, height = info["displayed"]
    require(info["inside"] and region["opacity"] > 0 and width >= 400 and abs(height - width / 2) <= 1,
            "绘图未完整显示或宽高比例失真")


def switch(out, view, server):
    question = ask(view, server, "switch", base.INFINITE)
    begin = block(view)
    time.sleep(2)
    recover(out, view, server, "after-switch")
    require(ms(begin) < 120000, "切换话题后仍等候手动任务达到时限")
    require(view.click("话题"), "无法进入话题列表")
    title, = mcp.inspect(view, "SELECT title FROM topic WHERE id=?", (question["topicId"],))[0]
    ids = [t for t, in mcp.inspect(view, """SELECT id FROM topic WHERE assistant_id=? AND title=? AND archived=0
               ORDER BY updated_at DESC,rowid DESC""", (HELPER, title))]
    row = """[...document.querySelectorAll('[data-ui~="chat.topic-list"] [role=option]')].filter(e=>e.innerText.trim()===%s)[%d]""" % (
        json.dumps(title or "新对话"), ids.index(question["topicId"]))
    mcp.press(view, row)
    mcp.wait_for(lambda: mcp.selected(view)[0] == question["topicId"])
    view.wait("!!(" + RUN + ") && !(" + STOP + ") && document.body.innerText.includes('while True:')")
    require(mcp.saved(view) == question and view.js(STATUS) != "42", "原话题丢失或错误显示另一脚本结果")
    block(view)
    mcp.press(view, STOP)
    result = output(view, "Python 执行已取消")
    record(out, view, "switch-back", answer=question["id"], result=result)


ACTIVITIES = {"queue":queue, "parallel":parallel, "stop":stop, "timeout":deadline,
              "plot":plot, "switch":switch, "long":long_task}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scenes", nargs="*", help="cold queue parallel stop timeout plot switch long")
    args = parser.parse_args()
    cases = args.scenes or ["cold", *ACTIVITIES]
    if len(cases) != len(set(cases)) or set(cases) - {"cold", *ACTIVITIES}:
        parser.error("场景不存在或重复")
    out = directory()
    if "cold" in cases:
        cold(out)
    keys = [key for key in cases if key != "cold"]
    if keys:
        def exercise(folder, view, server):
            answer = None
            for name in keys:
                print("开始", name, flush=True)
                try:
                    answer = ACTIVITIES[name](folder, view, server)
                except Exception as error:
                    guard(view)
                    record(folder, view, name + "-failure", error=str(error),
                           text=view.js("document.body.innerText.slice(-1600)"),
                           blocks=view.js("[...document.querySelectorAll('.code-block')].map(x=>x.innerText.slice(-600))"))
                    raise
            return answer
        execute(out, exercise)


if __name__ == "__main__":
    main()
