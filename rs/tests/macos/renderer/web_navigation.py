"""分支、消息悬停和 560 × 480 隐藏侧栏的离屏验收。仅展示公开样本，禁用网络。"""

import argparse
import json
import shutil
import sqlite3
import struct
import time
from contextlib import closing, contextmanager

from webview import CONTEXT, RUNNER, WebView
from web_appearance import METRICS, click, element, ready, sidebar, topics
from web_messages import end, open_topic
from web_panels import assert_hidden
from web_library import button, search
from web_mcp import inspect, wait_for
from evidence import ENTRY, IDS, REFERENCE, RESULTS, prepare, require, snapshot
from sample import TOPICS, uid

PURPOSE = "proresume-nav"
PLAN = {row["slug"]: row for row in json.loads((REFERENCE / "states.json").read_text())
        if row["slug"].rsplit("-", 2)[0] in {"branches", "branch-prev", "hover-user", "hover-assistant"}
        or row["slug"].startswith("sidebar-hidden-") and row["viewport"][0] == 560}


@contextmanager
def session(theme, *, grouped=False):
    folder = None

    def setup(path):
        nonlocal folder
        folder = path
        prepare(path, theme)
        if grouped:
            # A separate same-model sibling fixture exercises the paginator. The comparison tree has no group ID.
            with closing(sqlite3.connect(path / "neutron.sqlite3")) as db, db:
                db.execute("PRAGMA temp_store=MEMORY")
                changed = db.execute("""UPDATE message SET payload=json_set(payload,'$.groupId',?)
                                        WHERE topic_id=? AND role='assistant'""", (uid(64), IDS["branches"]))
                require(changed.rowcount == 2, "同组翻页样本需要两条回答")

    try:
        with WebView(PURPOSE, setup=setup, port=None) as view:
            assert_hidden(view)
            view.resize(1160, 780)
            ready(view)
            topics(view)
            require(snapshot(view.profile / "neutron.sqlite3")["topic"] == IDS["math"], "初始话题不符")
            yield view
            require(inspect(view, "SELECT count(*) FROM message") == [(120,)], "样本消息数发生变化")
    finally:
        if (folder and folder.parent == CONTEXT and folder.name.startswith("renderer-probe-" + PURPOSE + "-")
                and folder.resolve() == folder and folder.is_dir()):
            shutil.rmtree(folder)


def branch_check(view, index):
    messages = inspect(view, "SELECT id,parent_id,payload FROM message WHERE topic_id=? ORDER BY rowid", (IDS["branches"],))
    require(len(messages) == 3 and messages[1][1] == messages[2][1] == messages[0][0], "回答分支的父消息不符")
    target = messages[index][0]
    wait_for(lambda: snapshot(view.profile / "neutron.sqlite3")["leaf"] == target)
    text = "分支一" if index == 1 else "分支二"
    view.wait("document.querySelector('.message-assistant')?.innerText.includes(" + json.dumps(text) + ")")
    view.wait("document.querySelectorAll('.message-assistant').length===1 && document.querySelectorAll('.katex').length===1")
    require(text in json.loads(messages[index][2])["segments"][0]["text"], "可见回答与持久化分支不一致")
    return dict(parent=messages[0][0], answers=[m[0] for m in messages[1:]], selected=target,
                visible=view.js("document.querySelector('.message-assistant').innerText"),
                groups=[json.loads(r[2])["groupId"] for r in messages[1:]],
                navigation=view.js("""[...document.querySelectorAll('button[aria-label="切换分支"]')].map(e=>e.textContent)"""))


def select_branch(view, index):
    label = "上一页" if index == 1 else "下一页"
    if view.js("!!" + element('button[aria-label="' + label + '"]')):
        click(view, label)
        return dict(action=label)
    query = "逐行选择空格位置" if index == 1 else "每个排列对应一个置换矩阵"
    hit = search(view, query)
    require(query in hit["dialog"] and "回答分支" in hit["dialog"] and
            view.js("""document.querySelectorAll('[role=dialog] [aria-label=跳转到消息]').length===1"""),
            "不能唯一定位回答分支")
    button(view, "跳转到消息")
    view.wait("!document.querySelector('input[role=combobox]')")
    return dict(action="打开全局搜索 → 跳转到消息", query=query)


def verify_pager(theme, out, build):
    location = out / "pager"
    location.mkdir(exist_ok=True)
    with session(theme, grouped=True) as view:
        open_topic(view, "branches", "分支二")
        history = inspect(view, "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (IDS["branches"],))
        records = []
        for action, index in ((None, 2), ("上一页", 1), ("下一页", 2)):
            if action:
                node = element('button[aria-label="' + action + '"]')
                view.wait("(()=>{const n=" + node + ";if(!n)return false;const r=n.getBoundingClientRect();"
                          "return n.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))})()")
                click(view, action)
            item = branch_check(view, index)
            require(item["navigation"] == [f"{index}/2"] and item["groups"] == [uid(64)] * 2, "分组页码错误")
            require(inspect(view, "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid",
                            (IDS["branches"],)) == history, "翻页改写了回答")
            image = view.capture(f"{theme}-{len(records)}")
            shutil.copyfile(image, location / image.name)
            records.append(dict(action=action, image=image.name, **item))
        require(records[0]["selected"] == records[-1]["selected"] != records[1]["selected"], "分支回读不符")
        button(view, "分支管理")
        view.wait("document.querySelector('[data-ui=\"app.topic-branch-panel\"]')?.innerText.includes('节点')")
        time.sleep(.5)
        panel = view.js("""(()=>{const p=document.querySelector('[data-ui="app.topic-branch-panel"]');
            const layer=p.closest('[data-ui="chat.right-panel-entry"]'); return {label:p.innerText,
            nodes:p.querySelectorAll('.react-flow__node').length, opacity:getComputedStyle(layer).opacity,
            timeline:document.timeline.currentTime, animations:layer.getAnimations().map(a=>[a.startTime,a.currentTime])}})()"""
                        .replace("\n", " "))
        require(RUNNER.stat().st_mtime_ns == build, "翻页期间测试程序版本变化")
        row = dict(build=build, pid=view.proc.pid, signed=False, hidden=True, fixture="同组回答", steps=records, panel=panel)
        (location / f"{theme}.json").write_text(json.dumps(row, ensure_ascii=False, indent=2) + "\n")
        print(theme, "同组回答页码", [r["navigation"] for r in records], flush=True)


HOVER_TARGETS = {
    "user": ('[data-ui~="chat.user-bubble-message.message-content"]', '.message-user .MessageFooter button[aria-label="编辑"]'),
    "assistant": ('.message-assistant-pill', '.message-assistant .message-header-info-wrap')
}


def hover_state(view, role):
    source, target = HOVER_TARGETS[role]
    view.wait("!!" + element(source) + " && !!" + element(target))
    return view.js("""(()=>{const origin=%s, target=%s, box=origin.getBoundingClientRect(),
        info=target.getBoundingClientRect(), x=box.x+box.width/2, y=box.y+box.height/2;
        const hit=document.elementFromPoint(x,y); let opacity=1;
        for(let p=target;p;p=p.parentElement) opacity*=Number(getComputedStyle(p).opacity);
        return {hit:!!hit&&origin.contains(hit),hovered:origin.matches(':hover'),point:[x,y],
        target:[info.x,info.y,info.width,info.height],opacity,visibility:getComputedStyle(target).visibility,
        hoverChain:[...document.querySelectorAll(':hover')].map(n=>n.tagName)};})()"""
                   .replace("\n", " ") % (element(source), element(target)))


def hover(view, role, slug):
    initial = hover_state(view, role)
    require(initial["hit"], "悬停位置被遮挡")
    source = view.capture(slug + "-before")
    sent = view.js("""(()=>{const [x,y]=%s, n=document.elementFromPoint(x,y);
        const trace=[];
        for(const type of ['pointerover','mouseover','pointerenter','mouseenter','pointermove','mousemove']){
          const ctor=type.startsWith('pointer')?PointerEvent:MouseEvent;
          const ev=new ctor(type,{view:window,clientX:x,clientY:y,pointerType:'mouse',buttons:0,
            bubbles:!type.endsWith('enter'),cancelable:true,composed:true});
          trace.push({type,trusted:ev.isTrusted,accepted:n.dispatchEvent(ev)});
        } return trace})()""".replace("\n", " ") % json.dumps(initial["point"]))
    time.sleep(.35)
    final = hover_state(view, role)
    return source, dict(role=role, before=initial, events=sent, after=final)


def shot(view, out, build, slug, key, details, baseline=None):
    item = PLAN[slug]
    path = view.profile / "neutron.sqlite3"
    assert_hidden(view)
    view.wait("document.fonts.status==='loaded'")
    time.sleep(.25)
    state = snapshot(path)
    observed = view.js(METRICS)
    require(RUNNER.stat().st_mtime_ns == build and state["topic"] == IDS[key] and TOPICS[key] == item["input"],
            "测试程序或话题条件发生变化")
    require(observed["viewport"] == item["viewport"] and state["preferences"]["ui.theme_mode"] == item["theme"]
            and observed["theme"] == item["theme"] and observed["scale"] == 2 and observed["zoom"] == 1,
            "尺寸、主题或倍率与清单不符")
    old = REFERENCE / "old" / (slug + ".json")
    if old.is_file():
        reference = json.loads(old.read_text())
        require(all(reference[k] == item[k] for k in ("input", "theme", "viewport")), "旧版参考与清单不匹配")
        require([f[0] for f in observed["formulas"]] == [f[0] for f in reference["observed"]["formulas"]], "公式与参考不符")
        details["offsetFromOld"] = {
            k: [round(x-y, 3) for x,y in zip(observed[k][:4],reference["observed"][k][:4])]
            for k in ("user","assistant","identity","thought") if observed.get(k) and reference["observed"].get(k)
        }
    png = view.capture(slug + "-after-end" if details.get("key") == "End" else slug)
    with png.open("rb") as stream:
        pixels = list(struct.unpack(">II", stream.read(24)[16:24]))
    require(pixels == [2*d for d in item["viewport"]] and state == snapshot(path), "截图期间尺寸或选择变化")
    note = item.get("note", "离屏控件与保存状态已核对。")
    if key == "branches" and not details["navigation"]:
        note = ("未分组的回答没有页码。通过全局搜索定位指定分支，已核对公式和活动节点。"
                if details.get("query") else "未分组的两条回答共享同一父消息，当前选中分支二。")
    if slug.startswith("sidebar-hidden-"):
        note += " 输入区覆盖下方部分回答，按 End 后正文与公式可读。" if details.get("key") else (
            " 隐藏动画未自然完成，打开设置再返回后侧栏已收起。"
            if any(a.get("remounted") for a in details["actions"]) else "")
    diagnostic = False
    if baseline:
        details["identicalPng"] = baseline.read_bytes() == png.read_bytes()
        result = details["after"]
        diagnostic = not (result["hovered"] and result["opacity"] > details["before"]["opacity"]
                          and result["visibility"] == "visible" and not details["identicalPng"])
        note = ("页内指针事件未产生可核实的原生悬停效果，需可见签名窗口复测。" if diagnostic
                else "页内指针事件已改变悬停样式，原生指针仍需在可见窗口复测。")
    data = dict(slug=slug, title=item["title"], entry=ENTRY, build=build, pid=view.proc.pid,
                signed=False, hidden=True, comparable=False, surface="WKWebView.takeSnapshot",
                theme=item["theme"], viewport=item["viewport"], input=item["input"], pixels=pixels, scale=2,
                reference=old.with_suffix(".png").name if old.is_file() else None, selection=state,
                controls=details, observed=observed, paintDiagnostic=diagnostic, note=note)
    shutil.copyfile(png, out / (slug + ".png"))
    (out / (slug + ".json")).write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
    print(slug, state["leaf"], note, flush=True)


def run(theme, out, build):
    with session(theme) as view:
        for role in HOVER_TARGETS:
            slug = f"hover-{role}-{theme}-1160"
            initial, details = hover(view, role, slug)
            shot(view, out, build, slug, "math", details, initial)
        open_topic(view, "branches", "分支二")
        second = branch_check(view, 2)
        shot(view, out, build, f"branches-{theme}-1160", "branches", second)
        path = select_branch(view, 1)
        first = branch_check(view, 1)
        first.update(path)
        shot(view, out, build, f"branch-prev-{theme}-1160", "branches", first)
        select_branch(view, 2)
        require(branch_check(view, 2)["selected"] == second["selected"], "未切回原分支")
        open_topic(view, "math", "最少需要 7 个矩形")
        ready(view)
        narrow(view, theme, out, build)


def narrow(view, theme, out, build):
    actions = []
    sidebar(view, False, actions)
    view.resize(560, 480)
    ready(view)
    slug = f"sidebar-hidden-{theme}-560"
    hidden = view.js(METRICS)
    require(hidden["sidebarHidden"] and (not hidden["sidebar"] or hidden["sidebar"][2] <= 1),
            "窄窗仍有可见的侧边栏")
    shot(view, out, build, slug, "math", dict(actions=actions))
    end(view)
    final = view.js(METRICS)
    require(final["assistant"][1] + final["assistant"][3] <= final["composer"][1], "滚到底部后仍有回答被遮挡")
    require(all(box[1] + box[3] <= final["composer"][1] for _, box in final["formulas"]), "公式仍在输入框下方")
    location = out / "after-end"
    location.mkdir(exist_ok=True)
    shot(view, location, build, slug, "math", dict(actions=actions, key="End", initial=hidden["assistant"]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--theme", choices=["light", "dark"])
    args = parser.parse_args()
    version = RUNNER.stat().st_mtime_ns
    output = RESULTS / ("web-nav-" + str(version))
    require(output.resolve() == output, "记录目录不能经过符号链接")
    output.mkdir(parents=True, exist_ok=True)
    print(output, flush=True)
    for mode in ([args.theme] if args.theme else ["light", "dark"]):
        run(mode, output, version)
    for mode in ([args.theme] if args.theme else ["light", "dark"]):
        verify_pager(mode, output, version)
