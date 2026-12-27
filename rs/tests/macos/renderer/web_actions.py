"""在隐藏的 Tauri WKWebView 中检查消息状态、用量、编辑、代码执行和删除确认。"""

import argparse
from contextlib import closing, contextmanager
import json
import shutil
import sqlite3
import struct
import time

import webview
import web_messages as messages
from evidence import ENTRY, IDS, REFERENCE, RESULTS, prepare, require, snapshot
from sample import ANSWER, CODE, QUESTION, TOPICS
from web_panels import OBSERVE, assert_hidden, node, push, q
from webview import CONTEXT, WebView

PURPOSE = "actions"
TARGETS = {"usage": "math", "stopped": "stopped", "error": "error", "rejected": "rejected",
           "code-output": "code", "edit-user": "math", "edit-assistant": "math", "delete-message": "math"}
PLAN = {s["slug"]: s for s in json.loads((REFERENCE / "states.json").read_text())}
CHAT = ".composer-tiptap"
USAGE = '[data-slot="hover-card-content"][data-state=open]'
CONFIRM = '[role=alertdialog][data-state=open], [role=dialog][data-state=open]'
ASSISTANT = ".message-assistant .message-content-container"
CANCEL = 'button[aria-label="取消编辑"]'


def messages_at(path):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute("SELECT id,payload FROM message ORDER BY id").fetchall()


@contextmanager
def session(theme, actions):
    profile = None

    def setup(folder):
        nonlocal profile
        profile = folder
        prepare(folder, theme)
        values = {"chat.message.confirm_delete": True}
        if "edit-assistant" in actions:
            values["menu.presentation_mode"] = "cherry"
        if "code-output" in actions:
            values["chat.code.execution.enabled"] = True
        with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
            db.executemany("INSERT INTO records VALUES ('preferences',?,?)",
                           [(k, json.dumps(v)) for k, v in values.items()])

    try:
        with WebView(PURPOSE, setup=setup, port=None) as view:
            assert_hidden(view)
            view.resize(1160, 780)
            view.wait("document.querySelectorAll('.katex').length===3 && document.fonts.status==='loaded'")
            db = profile / "neutron.sqlite3"
            original = messages_at(db)
            require(len(original) == 120 and not (profile / "settings.json").exists(), "需要原始公开样本")
            if not view.js("!!document.querySelector('[data-ui*=topic-list]')"):
                messages.press(view, "话题")
            view.wait("!!document.querySelector('[data-ui*=topic-list]')")
            yield view
            require(messages_at(db) == original, "消息内容或数量发生变化")
        require(messages_at(db) == original, "退出后消息内容或数量发生变化")
    finally:
        if (profile and profile.parent == CONTEXT and profile.name.startswith("renderer-probe-actions-")
                and profile.resolve() == profile and profile.is_dir()):
            shutil.rmtree(profile)


def usage(view):
    token = ".message-assistant button.message-tokens"
    view.wait(node(token) + "?.innerText.trim()==='34 Tokens'")
    view.js("""(()=>{const el=%s,r=el.getBoundingClientRect();for(const type of ['pointerover','pointerenter','mouseover','mouseenter']){const C=type.startsWith('pointer')?PointerEvent:MouseEvent;el.dispatchEvent(new C(type,{bubbles:type.endsWith('over'),pointerType:'mouse',view:window,clientX:r.x+4,clientY:r.y+4}))}})()""" % node(token))
    time.sleep(.55)
    trigger = "hover"
    if not view.js("!!" + node(USAGE)):
        view.js(node(token) + ".focus()")
        trigger = "focus"
    view.wait("!!" + node(USAGE))
    text = view.js(node(USAGE) + ".innerText")
    numbers = [label for label in ("23 Tokens", "11 Tokens", "3 Tokens", "2 Tokens") if label in text.splitlines()]
    return USAGE, dict(trigger=trigger, card=text, values=numbers), len(numbers) == 4


def edit(view, role):
    if role == "user":
        push(view, ".message-user button[aria-label=编辑]")
    else:
        require(view.js("document.documentElement.dataset.rsMenuMode==='cherry'"), "编辑回答需要内置菜单")
        push(view, ".message-assistant button[aria-label=更多操作]")
        item = """[...document.querySelectorAll('[role=menuitem]')].find(e=>e.innerText.trim()==='编辑')"""
        view.wait("!!(" + item + ")")
        require(view.press(item), "无法选择编辑回答")
    view.wait("!!" + node(CANCEL) + " && !!" + node(CHAT))
    text = view.js("[..." + node(CHAT) + ".children].map(p=>p.textContent).join('\\n')")
    expected = QUESTION if role == "user" else ANSWER
    return CHAT, dict(role=role, source=expected, editor=text, unchanged=text == expected,
                      menu="内置" if role == "assistant" else None), text == expected


def delete_dialog(view):
    with closing(sqlite3.connect((view.profile / "neutron.sqlite3").as_uri() + "?mode=ro", uri=True)) as db:
        confirm = db.execute("SELECT value FROM records WHERE scope='preferences' AND key='chat.message.confirm_delete'").fetchone()
    require(confirm == ("true",), "未确认删除前提示设置")
    target = ".message-assistant button[aria-label=删除]"
    require(view.js("document.querySelectorAll(" + q(target) + ").length===1"), "回答删除入口不唯一")
    push(view, target)
    view.wait("!!" + node(CONFIRM))
    text = view.js(node(CONFIRM) + ".innerText")
    return CONFIRM, dict(dialog=text, confirmed=False), all(t in text for t in ("确定要删除此消息吗？", "取消", "删除"))


def show(view, name):
    assert_hidden(view)
    key = TARGETS[name]
    if name == "usage":
        return usage(view)
    if name.startswith("edit-"):
        return edit(view, name[5:])
    if name == "delete-message":
        return delete_dialog(view)
    markers = {"stopped": "此时新增的矩形", "error": "如何构造一个最优排列", "rejected": "已取消这次计算",
               "code": "可以逐一计数"}
    messages.open_topic(view, key, markers[key])
    if key == "code":
        view.wait("!!document.querySelector('.code-viewer [data-source-line]')")
        messages.end(view)
        lines = view.js("[...document.querySelectorAll('.code-viewer [data-source-line] .line-content')].map(n=>n.textContent)")
        require(lines == CODE.splitlines(), "代码内容与公开排列样本不符")
        button = ".code-block [aria-label=运行代码]"
        start = time.monotonic()
        push(view, button)
        view.wait("!!document.querySelector('.code-block [aria-label=停止]')")
        view.wait("!!" + node(button), timeout=65)
        elapsed = (time.monotonic() - start) * 1000
        messages.end(view)
        status = ".code-block > :last-child"
        output = view.js(node(status) + ".innerText.trim()")
        return status, dict(output=output, codeLines=len(lines), elapsedMs=round(elapsed)), output == "120"
    time.sleep(.35)
    text = view.js("document.querySelector('.message-assistant')?.innerText")
    details = dict(text=text)
    if key == "error":
        details["diagnostic"] = "连接中断" in text
        valid = details["diagnostic"]
    elif key == "stopped":
        details["resume"] = "继续生成" in text
        valid = details["resume"] and "此时新增的矩形" in text
    else:
        valid = "已取消这次计算" in text and "工具调用" in text
    return ASSISTANT, details, valid


def capture(view, out, build, theme, name):
    key = TARGETS[name]
    slug = f"{name}-{theme}-1160"
    item = PLAN[slug]
    css, controls, valid = show(view, name)
    db = view.profile / "neutron.sqlite3"
    before = snapshot(db)
    view.wait("document.fonts.status==='loaded'")
    time.sleep(.3)
    assert_hidden(view)
    observed = view.js(OBSERVE % q(css))
    metrics = view.js(messages.METRICS)
    require(before["topic"] == IDS[key] and item["input"] == TOPICS[key]
            and before["preferences"]["ui.theme_mode"] == observed["theme"] == item["theme"]
            and observed["viewport"] == item["viewport"] and observed["scale"] == 2,
            "话题、主题或窗口与基准不符")
    require(webview.RUNNER.stat().st_mtime_ns == build, "采集期间程序已变化")
    shot = view.capture(slug)
    with shot.open("rb") as f:
        pixels = list(struct.unpack(">II", f.read(24)[16:24]))
    require(pixels == [2320, 1560] and snapshot(db) == before, "截图尺寸或资料状态不符")
    reference = json.loads((REFERENCE / "old" / (slug + ".json")).read_text())
    require(all(reference[k] == item[k] for k in ("theme", "viewport", "input")) and reference["scale"] == 2,
            "对照样本条件不符")
    target = observed["target"]
    diagnostic = (not valid or not target or target["opacity"] < .99 or target["visibility"] != "visible"
                  or min(target["xywh"][2:]) <= 0 or any(c["opacity"] > 0 for c in observed["closed"]))
    record = dict(**item, build=build, pid=view.proc.pid, entry=ENTRY, signed=False, hidden=True, comparable=False,
                  surface="WKWebView.takeSnapshot", reference=slug+".png", referenceNote=reference.get("note"),
                  pixels=pixels, scale=2, selection=before, controls=controls, observed=observed, layout=metrics,
                  stateVerified=valid, paintDiagnostic=bool(diagnostic),
                  note="隐藏窗口记录。需核对实际画面。" if not diagnostic else "目标未确认或动画停滞，仅供诊断。")
    if name.startswith("edit-"):
        push(view, CANCEL)
        view.wait("!" + node(CANCEL) + " && " + node(CHAT) + ".innerText.trim()===''")
        record["controls"]["cancelled"] = True
    require(messages_at(db) == view.initial, "采集期间消息发生变化")
    record["unchangedMessages"] = len(view.initial)
    shutil.copyfile(shot, out / shot.name)
    (out / (slug+".json")).write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n")
    print(slug, "状态", valid, "目标", target and (target["opacity"], target["xywh"]), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--theme", nargs="+", choices=["light", "dark"], default=["light", "dark"])
    parser.add_argument("--only", nargs="+", choices=TARGETS, default=list(TARGETS))
    args = parser.parse_args()
    build = webview.RUNNER.stat().st_mtime_ns
    out = RESULTS / f"web-actions-{build}"
    require(out.resolve() == out, "证据目录不能是链接")
    out.mkdir(exist_ok=True, parents=True)
    print(out, flush=True)
    for theme in args.theme:
        for group in (("stopped","error","rejected","code-output"), ("usage",),
                      ("edit-user","edit-assistant"), ("delete-message",)):
            keys = [k for k in group if k in args.only]
            if keys:
                with session(theme, keys) as view:
                    view.initial = messages_at(view.profile / "neutron.sqlite3")
                    for name in keys:
                        capture(view, out, build, theme, name)


if __name__ == "__main__":
    main()
