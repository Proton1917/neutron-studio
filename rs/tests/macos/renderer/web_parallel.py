"""离屏 WKWebView 中的多模型停止和协作 Pro 恢复验收。

在本目录运行 python3 -B web_parallel.py parallel 或 python3 -B web_parallel.py pro。
仅使用同工作树的隐藏测试进程、隔离的公开样本和独占的本机随机端口。
"""

import argparse
from contextlib import closing, contextmanager
import json
import shutil
import sqlite3
import time

from webview import WebView, CONTEXT, RUNNER
from web_mcp import selected, wait_for, press
from web_streams import wire, rows, active, await_row
from evidence import prepare, require, IDS, ENTRY
from live import loopback
from pro_flows import Replay, PRO, PRO_NAME, SLOW, FAST, legacy
from pro_stages import ANSWER, Stage, StageHandler, check_stages
from sample import FLASH, HELPER

PURPOSE = "proresume"
PICKER = """document.querySelector('button[aria-label="已选模型"]')"""
OPTIONS = """[...document.querySelectorAll('[data-model-selector-option]')]"""
MULTI = """document.querySelector('[aria-label="多选"]')"""
SPEED = """document.querySelector('button[aria-label="响应设置"]')"""
SLIDER = """document.querySelector('[role=slider][aria-label="强度"]')"""
BUTTONS = """[...document.querySelectorAll('button,[role=button]')].filter(b=>!b.disabled&&b.getAttribute('aria-disabled')!=='true'&&b.getClientRects().length)"""
COMPOSER = "document.querySelector('.composer-tiptap')"
SWITCH = "document.querySelector('[role=switch][aria-label=\"Pro 分支视图\"]')"
PANEL = BUTTONS + ".find(b=>b.textContent.includes('协作 Pro') && b.textContent.includes('分支'))"
SCREEN = """(()=>{
 const summary=b=>{const r=b.getBoundingClientRect();return {name:b.ariaLabel||b.textContent?.trim().slice(0,65),
 hittable:b.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)),
 rect:[r.x,r.y,r.width,r.height],visibility:getComputedStyle(b).visibility,opacity:getComputedStyle(b).opacity,
 selected:b.getAttribute('aria-selected'),pressed:b.getAttribute('aria-pressed'),expanded:b.getAttribute('aria-expanded')}};
 return {viewport:[innerWidth,innerHeight], hidden:document.hidden, text:document.body.innerText.slice(-1700),
 controls:[...document.querySelectorAll('button,[role=button],[role=switch],[role=option],[role=slider]')].filter(b=>b.getClientRects().length).map(summary),
 messages:[...document.querySelectorAll('.message-assistant')].map(m=>m.innerText),
 routePanels:[...document.querySelectorAll('.message-assistant [data-slot=accordion-content]')].map(e=>({
    ...summary(e),hidden:e.hidden,animation:getComputedStyle(e).animationName,style:e.getAttribute('style'),
    visibleText:e.innerText,content:e.textContent,scrollHeight:e.scrollHeight,
    effects:e.getAnimations().map(a=>[a.playState,a.currentTime,a.effect?.getComputedTiming().progress])})),
 animations:document.getAnimations().filter(a=>a.playState==='running').slice(-12).map(a=>[a.transitionProperty,a.startTime,a.currentTime])}
})()""".replace("\n", " ")


def settings(server, case):
    port = server.server_port
    require(port != 18936 and server.server_address == ("127.0.0.1", port), "只允许本机独立的随机回环端口")
    endpoint = f"http://127.0.0.1:{port}/v1"
    pair = [dict(id="rs-parallel::" + name, name=name, model=name, protocol="chat", endpoint=endpoint,
                 tools=False, maxTokens=512, maxToolRounds=1, retries=0) for name in (SLOW, FAST)]
    pro = dict(FLASH, id=PRO, endpoint=endpoint, name=PRO_NAME, maxTokens=512)
    models = pair if case == "parallel" else [pro]
    return dict(defaultModel=models[0]["id"], models=models, proxy="")


def seed(folder, config):
    prepare(folder, "light")
    with (folder / "settings.json").open("x") as stream:
        json.dump(config, stream, ensure_ascii=False)
    providers = {m["id"].split("::")[0] for m in config["models"]}
    meta = dict(providers={name: dict(id=name, apiKeys=[]) for name in providers}, order=[],
                models={PRO: {"proModeHarness": True}} if config["defaultModel"] == PRO else {})
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("INSERT INTO records VALUES ('providers','metadata',?)", (json.dumps(meta),))
        db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
        db.execute("UPDATE records SET value=json_set(value,'$.modelId',?) WHERE scope='library' AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')",
                   (config["defaultModel"],))
        db.execute("UPDATE selection SET topic_id=?", (IDS["empty"],))


def guard(view, config):
    require(view.js("document.hidden && location.origin==='tauri://localhost'"), "需要处于隐藏状态的本地 WKWebView")
    require(json.loads((view.profile / "settings.json").read_text()) == config, "回环端点或代理发生变化")
    require(selected(view)[:2] == (IDS["empty"], HELPER), "不是公开题目的专用空话题")


def named(label):
    value = json.dumps(label)
    return BUTTONS + f".find(b=>b.ariaLabel==={value}||b.innerText.trim()==={value})"


def key(view, node, name):
    event = json.dumps(dict(key=name, code=name, bubbles=True, cancelable=True, composed=True))
    view.js("(()=>{const e=" + node + ";e.focus();for(const t of ['keydown','keyup'])e.dispatchEvent(new KeyboardEvent(t,"
            + event + "))})()")


def capture(view, server, out, key):
    data = dict(entry=ENTRY, pid=view.proc.pid, build=RUNNER.stat().st_mtime_ns, signed=False,
                wire=wire(server), screen=view.js(SCREEN), messages=legacy.observed(rows(view)))
    require(data["screen"]["viewport"] == [1160, 780], "窗口尺寸不符")
    shot = view.capture(key)
    shutil.copyfile(shot, out / shot.name)
    (out / (key + ".json")).write_text(json.dumps(data, ensure_ascii=False, indent=2))
    print(key, view.proc.pid, data["wire"]["counts"], [m["status"] for m in data["messages"]], flush=True)
    return data


def send(view, server, config):
    guard(view, config)
    require(not rows(view) and wire(server)["requests"] == 0, "发送前话题非空或已有请求")
    press(view, COMPOSER)
    require(view.js(COMPOSER + ".innerText.trim()===''") and view.text(legacy.QUESTION), "未能输入公开问题")
    view.wait(COMPOSER + ".innerText.trim()===" + json.dumps(legacy.QUESTION))
    guard(view, config)
    press(view, named("发送"))
    wait_for(lambda: wire(server)["requests"])


def parallel(view, server, config, out):
    press(view, PICKER)
    press(view, MULTI)
    view.wait(MULTI + ".getAttribute('aria-pressed')==='true'")
    option = OPTIONS + ".find(o=>o.textContent.includes('rs-fast'))"
    press(view, option)
    view.wait(OPTIONS + ".filter(o=>o.getAttribute('aria-selected')==='true').length===2")
    capture(view, server, out, "parallel-selection")
    key(view, "document.activeElement", "Escape")
    view.wait(PICKER + ".getAttribute('aria-expanded')==='false'")
    send(view, server, config)
    view.wait("!!" + named("停止 rs-slow") + "&&!!" + named("停止 rs-fast"))
    wait_for(lambda: any(e.get("earlyReceipt") for e in wire(server)["events"]))
    wait_for(lambda: len(rows(view)) == 3 and any(m["usage"]["input"] for m in rows(view)))
    before = capture(view, server, out, "parallel-streaming")
    require(before["wire"]["requests"] == 2 and all(e["sent"] is None for e in before["wire"]["events"])
            and all(m["status"] == "streaming" for m in before["messages"]), "没有同时观察到两路活动请求")
    buttons = [b for b in before["screen"]["controls"] if b["name"] in ("停止 rs-slow", "停止 rs-fast")]
    require(len(buttons) == 2 and all(b["hittable"] for b in buttons), "两条回答的停止按钮没有同时位于可点击区域")
    press(view, named("停止 rs-slow"))
    wait_for(lambda: len(rows(view)) == 3 and {r["status"] for r in rows(view)} == {"complete", "stopped"})
    wait_for(lambda: all(e["sent"] is not None for e in wire(server)["events"]))
    view.wait("document.body.innerText.includes('两个正因数') && !!" + named("继续生成"))
    after = capture(view, server, out, "parallel-stopped")
    events = after["wire"]["events"]
    fast, slow = sorted(events, key=lambda e:e["model"])
    require(not after["wire"]["failures"] and fast["afterStop"] and fast["sent"] and slow["sent"] is False and
            fast["receivedNs"] < slow["endedNs"] < fast["respondedNs"], "先停慢路再完成快路的回环顺序不符")
    pair = {m["model"]:m for m in after["messages"]}
    require(pair[SLOW]["group"] and pair[SLOW]["group"] == pair[FAST]["group"] and
            pair[SLOW]["parent"] == pair[FAST]["parent"] and pair[SLOW]["id"] != pair[FAST]["id"], "并排消息串路")
    for event, status, text in ((slow, "stopped", legacy.SLOW), (fast, "complete", legacy.FAST)):
        m = pair[event["model"]]
        require(m["status"] == status and m["text"] == text and m["usage"] == event["usage"]
                and m["roundUsage"] == [m["usage"]], "单路停止后正文或计费回执异常")
    return pair


def send_pro(view, server, config, out):
    press(view, SPEED)
    view.wait("!!" + SLIDER)
    key(view, SLIDER, "End")
    view.wait(SLIDER + ".getAttribute('aria-valuetext')==='Pro'")
    capture(view, server, out, "pro-enabled")
    key(view, SLIDER, "Escape")
    view.wait(SPEED + ".getAttribute('aria-expanded')==='false'")
    key(view, "document.activeElement", "ArrowLeft")
    require(view.js("document.activeElement===" + SPEED + "&&" + SPEED + ".innerText.trim()==='Pro'"),
            "Esc 后方向键仍能更改档位或焦点没有返回响应设置")
    # 响应设置与输入区右侧重叠。退场时点击这里应落在编辑器，不能被定位外层截获。
    require(view.js("(()=>{const e=" + COMPOSER + ",r=e.getBoundingClientRect();"
                    "return e.contains(document.elementFromPoint(r.x+r.width*0.75,r.y+r.height/2))})()"),
            "响应设置关闭后仍遮挡输入区")
    send(view, server, config)


def stages(view, server, config, out):
    send_pro(view, server, config, out)
    wait_for(lambda: wire(server)["requests"] == 4)
    time.sleep(1)
    before = capture(view, server, out, "stage-before")
    require("Reasoning" not in before["screen"]["text"] and not view.js("!!(" + PANEL + ")"),
            "第一段摘要前出现多余面板")
    branch_view(view, server, out, True)
    branch_view(view, server, out, False)
    view.wait("document.body.innerText.includes('核对素数定义') && document.body.innerText.includes('Reasoning')")
    capture(view, server, out, "stage-progress")
    final = await_row(view, "complete", ANSWER)
    view.wait("document.body.innerText.includes('Reasoned') && document.body.innerText.includes('25 tokens')")
    check_stages(final, wire(server))
    capture(view, server, out, "stage-done")
    return final


def open_stages(view, server, out, key):
    summary = BUTTONS + ".filter(b=>b.textContent.includes('Reasoned'))"
    view.wait(summary + ".length===1")
    press(view, summary + "[0]")
    view.wait("document.body.innerText.includes('核对素数定义') && document.body.innerText.includes('核实偶数反例')")
    view.wait("document.querySelectorAll('.message-assistant .katex').length===5")
    capture(view, server, out, key)


def pro(view, server, config, out):
    send_pro(view, server, config, out)
    interrupted = await_row(view, "interrupted", legacy.PREFIX, 15)
    view.wait("!!" + named("继续生成"))
    capture(view, server, out, "pro-interrupted")
    legacy.check_pro(interrupted, wire(server), False)
    return interrupted


def branch_view(view, server, out, enable):
    receipt, before = wire(server), active(view)
    press(view, named("设置"))
    press(view, named("通用"))
    view.wait("!!" + SWITCH)
    view.js(SWITCH + ".scrollIntoView({block:'center',behavior:'instant'})")
    expected = json.dumps(str(enable).lower())
    require(view.js(SWITCH + ".getAttribute('aria-checked')!==" + expected), "分支视图选择不符合预期")
    press(view, SWITCH)
    view.wait(SWITCH + ".getAttribute('aria-checked')===" + expected)
    capture(view, server, out, "pro-setting-" + ("on" if enable else "off"))
    press(view, named("返回"))
    view.wait("!!" + COMPOSER + "&&!!document.querySelector('.message-assistant')")
    view.wait("!!(" + PANEL + ")===" + json.dumps(enable))
    after = active(view)
    if before["status"] == "streaming":
        require(all(after[k] == before[k] for k in ("id", "topicId", "parentId", "attemptId", "status")),
                "切换视图中断或重建了进行中的回答")
    else:
        require(after == before, "切换视图更改了已完成的消息")
    require(wire(server) == receipt, "切换视图触发了额外请求")


def resume(view, server, config, out, interrupted):
    guard(view, config)
    view.wait("!!" + named("继续生成"))
    require(active(view) == interrupted and wire(server)["requests"] == 6, "重开改变进度或触发了请求")
    capture(view, server, out, "pro-reopened")
    press(view, named("继续生成"))
    answer = await_row(view, "complete", legacy.FINAL)
    view.wait("document.body.innerText.includes('因为 2 是偶素数')")
    done = wire(server)
    legacy.check_pro(answer, done, True)
    require(not done["failures"] and len(rows(view)) == 2 and
            all(interrupted[k] == answer[k] for k in ("id", "topicId", "parentId", "model")) and
            interrupted["attemptId"] != answer["attemptId"] and interrupted["pro"]["routes"] == answer["pro"]["routes"]
            and interrupted["roundUsage"] == answer["roundUsage"][:-1], "续写时更换了原分支、模型或完成的路径")
    capture(view, server, out, "pro-resumed")
    require(not view.js("!!(" + PANEL + ")"), "默认不应显示分支视图")
    summary = BUTTONS + ".find(b=>b.textContent.includes('Reasoned'))"
    press(view, summary)
    view.wait("document.body.innerText.includes('核实 2 是否为反例')")
    capture(view, server, out, "pro-summary")
    press(view, summary)
    branch_view(view, server, out, True)
    press(view, PANEL)
    view.wait("document.body.innerText.includes('0.109375')")
    capture(view, server, out, "pro-routes")
    for route in answer["pro"]["routes"]:
        press(view, BUTTONS + ".find(b=>b.textContent.startsWith(" + json.dumps(route["id"] + " · ") + "))")
    view.wait("document.querySelectorAll('.message-assistant [data-slot=accordion-content][data-state=open]').length===4")
    time.sleep(.5)
    snapshot = capture(view, server, out, "pro-evidence")
    require(wire(server) == done, "展开证据时发生额外请求")
    return answer, snapshot["screen"]["routePanels"]


def run(case):
    out = CONTEXT / "rs-notes/renderer" / ("web-" + case + "-" + str(time.time_ns()))
    out.mkdir(parents=True)
    print(out, flush=True)
    folders = []
    build = RUNNER.stat().st_mtime_ns
    try:
        with loopback(0) as server:
            config = settings(server, case)
            server.RequestHandlerClass = StageHandler if case == "stages" else legacy.Receipts
            server.session = Stage() if case == "stages" else Replay("pro-drop" if case == "pro" else "parallel")
            if case == "stages":
                config["models"][0]["name"] = "DeepSeek: DeepSeek V4.1 Flash 1214"

            def setup(folder):
                folders.append(folder)
                seed(folder, config)

            @contextmanager
            def session():
                require(RUNNER.stat().st_mtime_ns == build, "测试程序版本已更换")
                with WebView(PURPOSE, port=server.server_port, setup=setup, profile=folders[0] if folders else None) as view:
                    try:
                        view.resize(1160, 780)
                        view.wait("!!" + COMPOSER + "&&!!" + PICKER)
                        view.wait(PICKER + ".innerText.includes(" + json.dumps(config["models"][0]["name"]) + ")")
                        guard(view, config)
                        yield view
                    except Exception:
                        data = capture(view, server, out, "failure")
                        print(data["screen"]["text"][-700:], data["wire"]["failures"])
                        print([b["name"] for b in data["screen"]["controls"] if b["name"]][-26:])
                        raise

            with session() as view:
                if case == "parallel":
                    parallel(view, server, config, out)
                    return
                if case == "stages":
                    completed = stages(view, server, config, out)
                    open_stages(view, server, out, "stage-open")
                else:
                    interrupted = pro(view, server, config, out)
                old_pid = view.proc.pid
            with session() as view:
                require(view.proc.pid != old_pid, "未重启进程")
                if case == "stages":
                    open_stages(view, server, out, "stage-reopened")
                    require(active(view) == completed and wire(server)["requests"] == 7, "重开触发了额外请求或覆盖摘要")
                    return
                completed, panels = resume(view, server, config, out, interrupted)
            with session() as view:
                require(active(view) == completed and wire(server)["requests"] == 7, "完成后重开时状态改变")
                view.wait("document.body.innerText.includes('因为 2 是偶素数')")
                view.wait("!!(" + PANEL + ")")
                capture(view, server, out, "pro-reopened-complete")
                branch_view(view, server, out, False)
                capture(view, server, out, "pro-classic")
            require(all(p["rect"][3] > 0 and p["visibility"] == "visible" and p["opacity"] != "0" for p in panels)
                    and all(any(text in p["visibleText"] for p in panels) for text in ("HTTP 503", *legacy.EVIDENCE)),
                    "已打开的协作路线未显示依据或失败原因")
    finally:
        for folder in folders:
            if folder.parent == CONTEXT and folder.name.startswith("renderer-probe-" + PURPOSE + "-") and folder.exists():
                shutil.rmtree(folder)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=["parallel", "pro", "stages"])
    run(parser.parse_args().case)
