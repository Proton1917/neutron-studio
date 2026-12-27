"""从无窗口 WKWebView 的真实输入框核对流式显示、停止、分支和工具恢复。

python3 -B web_streams.py compare
python3 -B web_streams.py drop
python3 -B web_streams.py drop --theme dark
"""

import argparse
import json
import shutil
import sqlite3
import sys
import time
from contextlib import ExitStack, closing, contextmanager
from copy import deepcopy
from pathlib import Path

TESTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(TESTS / name) for name in ("loopback", "compare", "compare/fixtures", "macos/matrix")]

import scenarios
from compare_flow import PREFIX, QUESTION, TAIL

import web_mcp as mcp
from compare_flows import local_models
from evidence import IDS, prepare, require
from live import body, loopback
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "wire"
BUTTONS = """[...document.querySelectorAll('button,[role=button]')].filter(e=>e.getClientRects().length)"""
DETAIL = (
    """(()=>{
const msg=[...document.querySelectorAll('.message-assistant')].at(-1);
const box=e=>{if(!e)return null;const {x,y,width,height}=e.getBoundingClientRect();return [x,y,width,height]};
const bottom=document.querySelector('[data-ui~="chat.composer"]')?.getBoundingClientRect().top ?? innerHeight;
const opacity=e=>{let o=1;while(e){o*=Number(getComputedStyle(e).opacity);e=e.parentElement}return o};
const visible=e=>{const r=e.getBoundingClientRect();return r.width>0 && r.height>0 && r.top<bottom &&
r.bottom>0 && getComputedStyle(e).visibility==='visible' && opacity(e)>0};
const control=e=>({text:e.textContent.slice(0,120),box:box(e),visible:visible(e),visibility:getComputedStyle(e).visibility,
animations:e.getAnimations().map(a=>[a.constructor.name,a.transitionProperty,a.currentTime,a.startTime])});
const rendered=[];
const range=document.createRange();
for(const block of msg?.querySelectorAll('.block-wrapper .markdown')??[]) {
  const tree=document.createTreeWalker(block,NodeFilter.SHOW_TEXT);
  for(let node=tree.nextNode();node;node=tree.nextNode()) {
    const el=node.parentElement;
    if(el.closest('.katex-mathml,script,style')||!visible(el)) continue;
    range.selectNodeContents(node);
    const r=range.getBoundingClientRect();
    if(r.width&&r.height&&r.top<bottom&&r.bottom>0) rendered.push(node.textContent);
  }
}
return {viewport:[innerWidth,innerHeight],scale:devicePixelRatio,hidden:document.hidden,
answerCount:[...document.querySelectorAll('.message-assistant')].filter(visible).length,
text:msg?.innerText,rendered:rendered.join(''),box:box(msg),bottom,
blocks:[...(msg?.querySelectorAll('.block-wrapper')??[])].map(e=>({id:e.dataset.messagePartId,opacity:opacity(e),
style:e.getAttribute('style'),box:box(e),visible:visible(e),text:e.innerText.slice(0,190)})),
recovery:[...(msg?.querySelectorAll('[data-ui~="chat.message-error-info"],button')??[])].filter(
e=>e.textContent.includes('响应传输中断')||e.textContent.trim()==='继续生成').map(control),
math:[...(msg?.querySelectorAll('.katex')??[])].map(k=>[k.querySelector('annotation')?.textContent,visible(k),box(k)]),
errors:msg?.querySelectorAll('.katex-error').length,controls:%s.map(b=>b.ariaLabel||b.title||b.innerText.trim().slice(0,32)).filter(Boolean)}
})()""".replace("\n", " ")
    % BUTTONS
)


def wire(server):
    with server.lock:
        return deepcopy(server.session.status())


def settings(folder, server):
    cfg = json.loads((folder / "settings.json").read_text())
    require(
        cfg["proxy"] == ""
        and len(cfg["models"]) == 1
        and cfg["defaultModel"] == cfg["models"][0]["id"]
        and cfg["models"][0]["endpoint"] == f"http://127.0.0.1:{server.server_port}/v1",
        "模型未限定在当前回环端口",
    )
    return cfg["models"][0]


def seed(folder, server, theme="light"):
    port = server.server_port
    require(port not in (18935, 18936) and server.server_address == ("127.0.0.1", port), "需要独立的本机回环端口")
    if server.session.scenario == "drop":
        mcp.seed(folder, port)
        with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.execute(
                "UPDATE records SET value=? WHERE scope='preferences' AND key='ui.theme_mode'",
                (json.dumps(theme),),
            )
    else:
        prepare(folder, theme)
        (model,) = local_models(server)
        with (folder / "settings.json").open("x") as stream:
            json.dump({"defaultModel": model["id"], "models": [model], "proxy": ""}, stream)
        with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
            db.execute(
                "UPDATE records SET value=json_set(value,'$.modelId',?) WHERE scope='library' AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')",
                (model["id"],),
            )
            db.execute("UPDATE topic SET assistant_id='default' WHERE id=?", (IDS["empty"],))
            db.execute("UPDATE selection SET topic_id=?", (IDS["empty"],))
            db.execute(
                "UPDATE records SET value=? WHERE key='ui.chat.last_used_assistant_id'", (json.dumps("default"),)
            )
    settings(folder, server)


def rows(view):
    return [
        json.loads(r[0])
        for r in mcp.inspect(view, "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (IDS["empty"],))
    ]


def active(view):
    [(leaf,)] = mcp.inspect(view, "SELECT active_leaf_id FROM topic WHERE id=?", (IDS["empty"],))
    return next((row for row in rows(view) if row["id"] == leaf and row["role"] == "assistant"), None)


def await_row(view, status, text=None, timeout=12):
    def match():
        row = active(view)
        if row and row["status"] == status and (text is None or body(row) == text):
            return row

    return mcp.wait_for(match, timeout)


def press(view, label):
    name = json.dumps(label)
    buttons = BUTTONS + (".filter(e=>e.closest('.message-assistant'))" if label == "重新生成" else "")
    mcp.press(
        view,
        buttons
        + ".find(e=>!e.disabled&&getComputedStyle(e).visibility==='visible'&&(e.ariaLabel==="
        + name
        + "||e.innerText.trim()==="
        + name
        + "||e.title==="
        + name
        + "))",
    )


def send(view, server):
    settings(view.profile, server)
    require(not rows(view) and mcp.selected(view)[0] == IDS["empty"], "发送前需选中空白样本话题")
    require(view.text(QUESTION), "输入公开矩形题失败")
    view.wait("document.querySelector('.composer-tiptap').innerText.trim()===" + json.dumps(QUESTION))
    press(view, "发送")
    mcp.wait_for(lambda: wire(server)["requests"])


def capture(view, server, out, stage):
    current = active(view)
    screenshot = view.capture(stage)
    info = {
        "pid": view.proc.pid,
        "build": view.build,
        "theme": view.js("document.body.className"),
        "input": QUESTION,
        "wire": wire(server),
        "screen": view.js(DETAIL),
    }
    if current:
        info.update(
            {
                key: current.get(key)
                for key in (
                    "topicId",
                    "id",
                    "parentId",
                    "attemptId",
                    "revision",
                    "sequence",
                    "status",
                    "finishReason",
                    "error",
                    "remainingRounds",
                    "usage",
                    "roundUsage",
                    "timings",
                )
            }
        )
        info.update(
            text=body(current),
            thinking=body(current, "thinking"),
            tools=[
                {
                    "id": t["call"]["id"],
                    "name": t["call"]["name"],
                    "approved": t["approved"],
                    "status": t["status"],
                    "result": t["result"],
                }
                for t in current["segments"]
                if t["kind"] == "tool"
            ],
        )
    shutil.copyfile(screenshot, out / screenshot.name)
    (out / f"{stage}.json").write_text(json.dumps(info, ensure_ascii=False, indent=2))
    if stage != "failure":
        require(not info["wire"]["failures"] and not info["screen"]["errors"], "请求校验或公式渲染失败")
        screen = info["screen"]
        rendered = "".join(screen["rendered"].split()).replace("\u200b", "")
        if stage in ("live-partial", "live-stop"):
            require("7个矩形" in rendered and "5!=120" in rendered, "枚举结果未显示")
            if stage == "live-partial":
                require("R(" in rendered, "半截公式文字不可见")
        if stage in ("live-regenerate", "first-branch", "second-branch", "live-reopen"):
            require(
                screen["answerCount"] == 1
                and any(block.get("id", "").startswith(info["id"] + "-part-") for block in screen["blocks"]),
                "同模型有多个活动回答，或当前回答与已选分支不同",
            )
        if stage in (
            "live-resume",
            "live-regenerate",
            "first-branch",
            "second-branch",
            "live-reopen",
            "drop-resume",
            "drop-complete-reopen",
        ):
            expected = 4 if stage.startswith("drop-") else 3
            require(
                "最优排列" in rendered
                and "7个矩形" in rendered
                and "R(π)=7" in rendered
                and len(screen["math"]) == expected
                and all(visible for _, visible, _ in screen["math"]),
                "完整回答的正文或公式未显示",
            )
    print(
        stage,
        info.get("status"),
        info["wire"]["counts"],
        info["screen"]["math"],
        [b["opacity"] for b in info["screen"]["blocks"]],
        flush=True,
    )
    return info


@contextmanager
def session(server, out, stack, folder=None, *, theme="light"):
    def setup(path):
        require(
            path.parent == CONTEXT and path.name.startswith("renderer-probe-wire-") and not path.exists(),
            "需要专用的新测试目录",
        )
        stack.callback(lambda: path.exists() and shutil.rmtree(path))
        seed(path, server, theme)

    build = RUNNER.stat().st_mtime_ns
    with WebView(PURPOSE, setup=setup, port=server.server_port, profile=folder) as view:
        require(view.js("document.hidden && location.origin==='tauri://localhost'"), "非隐藏的本地应用页面")
        view.build = build
        try:
            settings(view.profile, server)
            view.resize(1160, 780)
            view.wait("!!document.querySelector('.composer-tiptap')")
            view.wait("document.body.classList.contains(" + json.dumps(theme) + ")")
            view.wait(
                "document.body.innerText.includes(" + json.dumps(settings(view.profile, server)["name"]) + ")"
            )
            require(mcp.selected(view)[0] == IDS["empty"], "未打开同一话题")
            yield view
        except Exception:
            info = capture(view, server, out, "failure")
            print("controls", info["screen"]["controls"], "wire", info["wire"])
            print("body", view.js("document.body.innerText.slice(-700)"))
            raise


def await_visible_answer(view, message):
    # The selected node can mount before the outgoing branch has left the viewport.
    prefix = json.dumps(message["id"] + "-part-")
    view.wait(
        "((s) => s.answerCount===1 && s.blocks.some(b=>b.visible && b.id?.startsWith(" + prefix +
        ")) && s.rendered.includes('最优排列') && s.math.length===3 && s.math.every(m=>m[1]))(" + DETAIL + ")"
    )


def select_branch(view, message, direction):
    if view.js("!!document.querySelector('.message-assistant button[aria-label=设置为上下文]')"):
        part = json.dumps(f'[data-message-part-id^="{message["id"]}-part-"]')
        control = (
            "document.querySelector(" + part + ")?.closest('.message-assistant')"
            "?.querySelector('button[aria-label=设置为上下文]')"
        )
        mcp.press(view, control)
    else:
        press(view, direction)
    mcp.wait_for(lambda: active(view)["id"] == message["id"])
    await_visible_answer(view, message)


def compare(view, server, out, record=capture):
    send(view, server)
    mcp.wait_for(lambda: wire(server)["events"][0].get("phase") == "thinking")
    view.wait(
        "document.body.innerText.includes('Thinking') || document.body.innerText.includes('将每一行')", timeout=5
    )
    record(view, server, out, "live-thinking")
    mcp.wait_for(lambda: wire(server)["events"][0].get("phase") == "partial", 11)
    await_row(view, "streaming", PREFIX, 4)
    time.sleep(0.6)
    partial = record(view, server, out, "live-partial")
    require(
        "7 个矩形" in partial["screen"]["text"]
        and any(tex and tex.endswith("R(") and visible for tex, visible, _ in partial["screen"]["math"]),
        "半截公式或正文不可见",
    )
    press(view, "暂停")
    before = await_row(view, "stopped", PREFIX)
    mcp.wait_for(lambda: wire(server)["events"][0].get("phase") == "disconnected", 5)
    stopped = record(view, server, out, "live-stop")
    require(stopped["id"] == partial["id"] and stopped["wire"]["requests"] == 1, "手动停止后重试或更换了回答")
    press(view, "继续生成")
    completed = await_row(view, "complete", PREFIX + TAIL)
    require(completed["id"] == before["id"] and completed["attemptId"] != before["attemptId"], "续写身份不符")
    view.wait("document.body.innerText.includes('一组最优排列')")
    record(view, server, out, "live-resume")
    press(view, "重新生成")
    mcp.wait_for(lambda: len(rows(view)) == 3)
    fresh = await_row(view, "complete", PREFIX + TAIL, 33)
    require(fresh["id"] != completed["id"] and fresh["parentId"] == completed["parentId"], "新回答未保留同一问题")
    view.wait("document.body.innerText.includes('76 Tokens')")
    await_visible_answer(view, fresh)
    record(view, server, out, "live-regenerate")
    select_branch(view, completed, "上一页")
    record(view, server, out, "first-branch")
    select_branch(view, fresh, "下一页")
    record(view, server, out, "second-branch")
    require(
        [e["action"] for e in wire(server)["events"]] == ["compare", "answer", "compare"]
        and not wire(server)["failures"],
        "慢流请求顺序或前缀不符",
    )
    return fresh


def tool(view, server, out):
    mcp.bind(view)
    send(view, server)
    approved = await_row(view, "approval")
    [item] = [s for s in approved["segments"] if s["kind"] == "tool"]
    require(
        item["status"] == "pending"
        and not item["approved"]
        and item["call"] == {"id": "call_1_1", "name": "python_execute", "arguments": {"code": scenarios.CODE}},
        "工具不是公开矩形枚举或已执行",
    )
    view.wait("!!document.querySelector('[data-testid=permission-actions]')")
    capture(view, server, out, "drop-approval")
    mcp.decide(view, True)
    paused = await_row(view, "interrupted", scenarios.PREFIX, 30)
    view.wait("document.body.innerText.includes('继续生成')")
    capture(view, server, out, "drop-pause")
    check_tool(paused)
    require(wire(server)["requests"] == 2 and not wire(server)["failures"], "断线前回传异常")
    return paused


def check_tool(answer):
    [item] = [s for s in answer["segments"] if s["kind"] == "tool"]
    require(
        item["approved"]
        and item["status"] == "success"
        and item["result"] == scenarios.RESULT
        and answer["remainingRounds"] == 99,
        "工具结果或剩余轮数不符",
    )
    spans = (answer.get("timings") or {}).get("spans", [])
    [execution] = [s for s in spans if s["kind"] == "tool-execution"]
    require(execution["toolCallId"] == item["call"]["id"] and execution["completedAt"], "工具未完成")
    return item, spans


def recover(view, server, out, paused):
    view.wait("document.body.innerText.includes('继续生成')")
    require(active(view) == paused and wire(server)["requests"] == 2, "重开后进度改变或自动重发")
    reopened = capture(view, server, out, "drop-reopen")
    require(
        len(reopened["screen"]["recovery"]) == 2
        and all(node["visible"] for node in reopened["screen"]["recovery"]),
        "重开后未显示错误和继续生成按钮",
    )
    press(view, "继续生成")
    completed = await_row(view, "complete", scenarios.ANSWER)
    require(
        paused["id"] == completed["id"]
        and paused["attemptId"] != completed["attemptId"]
        and check_tool(paused) == check_tool(completed),
        "续写时重算或更改了工具结果",
    )
    view.wait("document.body.innerText.includes('110 Tokens')")
    time.sleep(0.4)
    capture(view, server, out, "drop-resume")
    require(
        [e["action"] for e in wire(server)["events"]] == ["call", "drop", "answer"]
        and not wire(server)["failures"],
        "恢复顺序或前缀异常",
    )
    return completed


def run(scenario, theme="light"):
    out = CONTEXT / "rs-notes/renderer" / ("web-streams-" + scenario + "-" + str(time.time_ns()))
    out.mkdir(parents=True)
    print(out, flush=True)
    with loopback(0, scenario) as server, ExitStack() as stack:
        with session(server, out, stack, theme=theme) as view:
            folder = view.profile
            build = view.build
            first_pid = view.proc.pid
            completed = compare(view, server, out) if scenario == "compare" else tool(view, server, out)
        if scenario == "drop":
            with session(server, out, stack, folder, theme=theme) as view:
                require(view.build == build and first_pid != view.proc.pid, "断线重开需使用同一版本和新的进程")
                completed = recover(view, server, out, completed)
                first_pid = view.proc.pid
        with session(server, out, stack, folder, theme=theme) as view:
            require(view.build == build and first_pid != view.proc.pid, "完成后重开需使用同一版本和新的进程")
            view.wait("document.body.innerText.includes('最优排列')")
            require(active(view) == completed, "重开未回到同一回答")
            require(wire(server)["requests"] == 3, "重开时意外发出请求")
            capture(view, server, out, "live-reopen" if scenario == "compare" else "drop-complete-reopen")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scenario", choices=("compare", "drop"))
    parser.add_argument("--theme", choices=("light", "dark"), default="light")
    args = parser.parse_args()
    run(args.scenario, args.theme)
