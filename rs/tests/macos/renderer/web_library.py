"""在独立 WKWebView 中通过聊天控件核对消息树、全局搜索和归档恢复。"""

import json
import shutil
import time
from contextlib import contextmanager
from copy import deepcopy

import web_mcp as mcp
from evidence import IDS
from library_flows import INSTRUCTION, NAME, LibraryTurn
from live import body, loopback, require
from sample import FLASH, HELPER, PROMPT
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "topic-tree"
RESULTS = CONTEXT / "rs-notes" / "renderer"


@contextmanager
def isolated():
    private = None
    with loopback(0) as server:
        port = server.server_port
        require(port != 18936 and server.server_address == ("127.0.0.1", port), "需要独立的本机回环端口")

        def setup(path):
            nonlocal private
            private = path
            mcp.seed(path, port)

        try:
            yield server, setup
        finally:
            if (
                private
                and private.is_dir()
                and private.parent == CONTEXT
                and private.resolve() == private
                and private.name.startswith("renderer-probe-" + PURPOSE + "-")
            ):
                shutil.rmtree(private)


def verify_model(view, server):
    port = server.server_port
    require(port != 18936 and server.server_address == ("127.0.0.1", port), "回环端口已变更")
    model = dict(FLASH, endpoint=f"http://127.0.0.1:{port}/v1")
    settings = json.loads((view.profile / "settings.json").read_text())
    require(settings == dict(defaultModel=model["id"], models=[model], proxy=""), "回环配置不匹配")


def state(view):
    (row,) = mcp.inspect(
        view, "SELECT t.id,t.title,t.archived,t.active_leaf_id FROM selection s JOIN topic t ON t.id=s.topic_id"
    )
    return dict(topic=row[0], title=row[1], archived=bool(row[2]), leaf=row[3])


def history(view, topic):
    return [
        json.loads(text)
        for (text,) in mcp.inspect(view, "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (topic,))
    ]


def wire(server):
    with server.lock:
        return deepcopy(server.session.status())


def press(view, selector):
    mcp.press(view, selector, timeout=4)


def button(view, label, index=0):
    name = json.dumps(label)
    selector = (
        """[...document.querySelectorAll('button,[role=button],[role=menuitem],[role=tab]')].filter(n=>n.getClientRects().length&&!n.disabled&&(n.ariaLabel===%s||n.title===%s||n.innerText.trim()===%s))[%d]"""
        % (name, name, name, index)
    )
    press(view, selector)


def ready(view, server):
    verify_model(view, server)
    view.resize(1160, 780)
    view.wait("!!document.querySelector('.composer-tiptap') && !!document.querySelector('[aria-label=发送]')")
    require(view.js("document.hidden && innerWidth===1160 && innerHeight===780"), "未确认隐藏文档尺寸")


QUESTION = "最小的偶素数是多少？"
ANSWER = "偶素数只有二，这是初答。"
EDIT = "最小的奇素数是多少？"
SECOND = "奇素数从三开始，这是编辑后的回答。"
THIRD = "最小的奇素数是三，这是重新生成的回答。"
TITLE = "素数与分支"
NEEDLE = "偶素数只有二"
SEARCH = "input[role=combobox]"
PANEL = "[data-ui='app.topic-branch-panel']"
ACTIVE = "[data-ui~='chat.topic-list'] [role=option][aria-selected=true]"
CHAT = ".composer-tiptap"


def q(value):
    return json.dumps(value, ensure_ascii=False)


def find(selector):
    return "document.querySelector(" + q(selector) + ")"


def row(title):
    return (
        """[...document.querySelectorAll('[data-ui~="chat.topic-list"] [role=option]')].find(n=>n.innerText.trim()==="""
        + q(title)
        + ")"
    )


def key(view, selector, name):
    result = view.js(
        """(()=>{const n=%s;return ['keydown','keyup'].map(type=>n.dispatchEvent(new KeyboardEvent(type,{key:%s,code:%s,bubbles:true,cancelable:true})))})()"""
        % (find(selector), q(name), q(name))
    )
    require(not result[0], "按键未被控件处理 " + name)


def compose(view, value, selector=CHAT):
    view.wait("!!" + find(selector))
    require(view.text(value, selector), "未能写入编辑器")
    view.wait("(" + find(selector) + ".value??" + find(selector) + ".innerText).trim()===" + q(value))


def branch(view, request, response):
    return view.js(
        "document.querySelector('.message-user')?.innerText.includes("
        + q(request)
        + ") && [...document.querySelectorAll('.message-assistant')].some(e=>e.innerText.includes("
        + q(response)
        + "))"
    )


def observe(test, timeout=3):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if test():
            return True
        time.sleep(0.08)
    return False


def archived(view, topic):
    return mcp.inspect(view, "SELECT archived FROM topic WHERE id=?", (topic,)) == [(1,)]


def open_topics(view):
    if not view.js("!!document.querySelector('[data-ui~=\\\"chat.topic-list\\\"]')"):
        button(view, "话题")
    view.wait("!!" + row("矩形覆盖"))


def start(view):
    open_topics(view)
    press(view, find('[data-ui~="chat.composer"] button[aria-label="新对话"]'))
    topic = mcp.wait_for(lambda: state(view)["topic"] if state(view)["topic"] not in IDS.values() else None)
    view.wait("!!" + find(CHAT))
    require(mcp.selected(view)[:2] == (topic, HELPER) and not history(view, topic), "未新建独立空话题")
    return topic


def ask(view, server, topic, step, question, text, n, *, regenerate=False):
    verify_model(view, server)
    require(state(view)["topic"] == topic, "话题已变更，取消发送")
    with server.lock:
        session = LibraryTurn(step, question, {FLASH["model"]: text})
        server.session = session
    if regenerate:
        press(view, find(".message-assistant button[aria-label=重新生成]"))
    else:
        compose(view, question)
        button(view, "发送")

    def saved():
        items = history(view, topic)
        return items if len(items) == n and items[-1]["status"] == "complete" else None

    items = mcp.wait_for(saved, timeout=12)
    response = items[-1]
    parent = next(m for m in items if m["id"] == response["parentId"])
    require(
        body(parent) == question
        and body(response) == text
        and response["system"] == PROMPT
        and response["model"]["endpoint"] == f"http://127.0.0.1:{server.server_port}/v1",
        "问题、回答或助手设置与本次请求不符",
    )
    receipt = wire(server)
    require(
        receipt["requests"] == 1 and not receipt["failures"] and receipt["events"][0]["sent"],
        "没有收到唯一且符合原问题的请求",
    )
    usage = dict(cost=None, **receipt["events"][0]["usage"])
    require(response["usage"] == usage and response["roundUsage"] == [usage], "单次回答的用量不符")
    require(
        observe(lambda: branch(view, question, text) and state(view)["leaf"] == response["id"]), "活动分支未显示新回答"
    )
    return items


def search(view, term):
    button(view, "打开全局搜索")
    view.wait("!!" + find(SEARCH))
    focused = view.js("document.activeElement===" + find(SEARCH))
    compose(view, term, SEARCH)
    view.wait(
        """!!document.querySelector('[role=dialog] [aria-label=跳转到消息]') || document.querySelector('[role=dialog]')?.innerText.includes('无结果')"""
    )
    time.sleep(0.3)
    return dict(query=term, autoFocus=focused, dialog=view.js("document.querySelector('[role=dialog]')?.innerText"))


def close_search(view):
    key(view, SEARCH, "Escape")
    view.wait("!" + find(SEARCH))


def rename(view, topic):
    require(view.js(find(ACTIVE) + ".id") == "resource-list-option-" + topic, "侧栏选中项与当前话题不一致")
    title = find(ACTIVE + " [data-resource-list-item-title]")
    view.js(
        title
        + ".dispatchEvent(new MouseEvent('dblclick',{bubbles:true,cancelable:true,view:window,detail:2,button:0}))"
    )
    compose(view, TITLE, ACTIVE + " input")
    key(view, ACTIVE + " input", "Enter")
    view.wait("!!" + row(TITLE))
    mcp.wait_for(lambda: state(view)["title"] == TITLE)


def capture(view, out, stage, **properties):
    time.sleep(0.18)
    data = view.js(
        """(()=>{const d=document.querySelector('[role=dialog]'),m=[...document.querySelectorAll('[data-message-id]')];return {messages:m.map(e=>({id:e.dataset.messageId, text:e.innerText.slice(0,260)})),dialog:d?.innerText.slice(0,260),dialogOpacity:d&&getComputedStyle(d).opacity,hidden:document.hidden,timeline:document.timeline.currentTime,viewport:[innerWidth,innerHeight]}})()"""
    )
    data.update(pid=view.proc.pid, selection=state(view), **properties)
    image = view.capture(stage)
    shutil.copyfile(image, out / image.name)
    (out / (stage + ".json")).write_text(json.dumps(data, ensure_ascii=False, indent=2))
    print(stage, data["selection"]["title"], [m["id"][:8] for m in data["messages"]], flush=True)


def inspect_tree(view, out):
    button(view, "分支管理")
    view.wait(find(PANEL) + "?.innerText.includes('5 节点')")
    time.sleep(0.35)
    details = view.js(
        """(()=>{const p=document.querySelector('[data-ui="app.topic-branch-panel"]');const canvas=p.querySelector('[data-ui="chat.topic-message-flow-canvas"]');return {summary:p.innerText.slice(0,180),nodes:p.querySelectorAll('.react-flow__node').length,canvas:[canvas?.clientWidth,canvas?.clientHeight],opacity:getComputedStyle(p.closest('[data-ui="chat.right-panel-entry"]')).opacity}})()"""
    )
    capture(view, out, "tree", tree=details)
    button(view, "关闭侧边栏")
    return details


def switches(view, topic, items, out, issues):
    for marker, idx, action, index in (
        ("old-answer", 3, "上一页", 1),
        ("new-answer", 4, "下一页", 1),
        ("old-question", 1, "上一页", 0),
        ("new-question", 4, "下一页", 0),
    ):
        hit = items[idx]
        selected = find('[data-message-id="' + hit["id"] + '"] button[aria-label=设置为上下文]')
        if view.js("!!" + selected):
            issues.append("同一模型重生成首次展示为并排卡片 " + marker)
            press(view, selected)
        else:
            button(view, action, index)
        user = next(m for m in items if m["id"] == hit["parentId"])
        require(
            observe(lambda: state(view)["leaf"] == hit["id"] and branch(view, body(user), body(hit))),
            "页面内容与选中分支不一致 " + marker,
        )
        require(history(view, topic) == items, "切换分支改写了消息")
        capture(view, out, marker)


def jump(view, out, original, issues):
    press(view, row("矩形覆盖"))
    view.wait("document.body.innerText.includes('一组最优排列')")
    prior = state(view)
    result = search(view, NEEDLE)
    require(ANSWER in result["dialog"], "全局搜索未命中原分支")
    key(view, SEARCH, "Enter")
    view.wait("document.querySelector('[role=dialog]')?.innerText.includes(" + q(QUESTION) + ")")
    require(state(view) == prior, "预览意外切换了话题")
    capture(view, out, "search-preview", query=result)
    button(view, "打开")
    if not observe(lambda: not view.js("!!" + find(SEARCH))):
        capture(view, out, "preview-open-blocked")
        issues.append("预览打开后未能退出搜索")
        button(view, "关闭")
        button(view, "跳转到消息")
    hit = original["id"]
    require(observe(lambda: state(view)["leaf"] == hit), "搜索定位未写入目标分支")
    if not observe(lambda: branch(view, QUESTION, ANSWER)):
        issues.append("搜索跳转后显示的回答与选中分支不符")
    capture(view, out, "search-jump", expectedLeaf=hit)


def archive(view, topic, out, issues):
    started = time.monotonic()
    require(view.js(find(ACTIVE) + ".id") == "resource-list-option-" + topic, "请只归档新建的测试话题")
    press(view, find(ACTIVE + " button[aria-label=归档]"))
    mcp.wait_for(lambda: archived(view, topic))
    view.wait("!(" + row(TITLE) + ")")
    for name, phrase in (("same", NEEDLE), ("fresh", NEEDLE[:-1])):
        results = search(view, phrase)
        if "无结果" not in results["dialog"]:
            issues.append("已归档话题仍出现在搜索结果 " + name)
        capture(view, out, "archived-" + name, query=results)
        close_search(view)
    before = mcp.inspect(view, "SELECT id FROM topic WHERE archived=1 ORDER BY id")
    button(view, "设置")
    view.wait("document.body.innerText.includes('默认模型') && document.body.innerText.includes('外观')")
    press(view, mcp.find("归档"))
    require(
        mcp.inspect(view, "SELECT id FROM topic WHERE archived=1 ORDER BY id") == before, "进入归档页时归档列表发生变化"
    )
    restore = (
        """[...document.querySelectorAll('[data-slot=item]')].find(n=>n.innerText.startsWith(%s))?.querySelector('button[aria-label=恢复]')"""
        % q(TITLE)
    )
    view.wait("!!(" + restore + ")")
    capture(view, out, "archive-list")
    press(view, restore)
    mcp.wait_for(lambda: not archived(view, topic))
    view.wait("!(" + restore + ")")
    button(view, "返回")
    view.wait("!!" + find(CHAT))
    open_topics(view)
    elapsed = round(1000 * (time.monotonic() - started))
    if not observe(lambda: view.js("!!(" + row(TITLE) + ")")):
        issues.append("从设置返回时，恢复的话题没有重新出现在侧栏")
    capture(view, out, "restore-sidebar", archiveToReturnMs=elapsed, inSidebar=view.js("!!(" + row(TITLE) + ")"))
    results = search(view, NEEDLE[:-1])
    if ANSWER not in results["dialog"] or TITLE not in results["dialog"]:
        issues.append("恢复后相同搜索没有重新命中")
    capture(view, out, "restore-search", query=results)
    close_search(view)
    return elapsed


def delete_retry(view, topic, items, out):
    button(view, "下一页", 0)
    require(
        observe(lambda: state(view)["leaf"] == items[-1]["id"] and branch(view, EDIT, THIRD)),
        "未定位到新生成的待删除回答",
    )
    press(view, find('[data-message-id="' + items[-1]["id"] + '"] button[aria-label=删除]'))
    require(
        observe(
            lambda: (
                len(history(view, topic)) == 4 or view.js("document.body.innerText.includes('确定要删除此消息吗？')")
            )
        ),
        "删除操作未完成或未出现确认窗口",
    )
    if len(history(view, topic)) == 5:
        confirm = """[...document.querySelectorAll('[role=alertdialog] button,[role=dialog] button')].find(n=>n.innerText.trim()==='删除')"""
        capture(view, out, "confirm-delete")
        press(view, confirm)
    require(
        observe(lambda: state(view)["leaf"] == items[-2]["id"] and branch(view, EDIT, SECOND)),
        "删除后未回到同问题的原回答",
    )
    require(history(view, topic) == items[:-1], "删除误改了其他分支")
    capture(view, out, "deleted")


def manual_assistant(view, out):
    button(view, "助手")
    button(view, "添加助手")
    press(view, mcp.find("新建助手", "[role=dialog] [role=option]"))
    button(view, "手动创建")
    compose(view, NAME, "input[placeholder=输入名称]")
    button(view, "下一步")
    compose(view, INSTRUCTION, "[role=dialog] .cm-content")
    button(view, "下一步")
    button(view, "新建")
    view.wait("document.body.innerText.includes('助手已创建')")
    (row,) = mcp.inspect(view, "SELECT id, prompt FROM assistant WHERE name=?", (NAME,))
    require(row[1] == INSTRUCTION, "助手提示词未完整保存")
    button(view, "开始对话")
    topic = mcp.wait_for(lambda: state(view)["topic"] if mcp.selected(view)[1] == row[0] else None)
    view.wait("!!" + find('button[aria-label="编辑助手: ' + NAME + '"]'))
    capture(view, out, "assistant-created", assistant=row[0], name=NAME)
    return dict(id=row[0], topic=topic)


def main():
    build = RUNNER.stat().st_mtime_ns
    out = RESULTS / ("web-library-" + str(time.time_ns()))
    out.mkdir()
    issues = []
    report = dict(build=build, issues=issues)
    print(out, flush=True)
    try:
        with isolated() as (server, setup):
            with WebView(PURPOSE, setup=setup, port=server.server_port) as view:
                ready(view, server)
                profile = view.profile
                report.update(pid=view.proc.pid, port=server.server_port)
                topic = start(view)
                report["topic"] = topic
                first = ask(view, server, topic, "initial", QUESTION, ANSWER, 2)
                capture(view, out, "first", wire=wire(server))
                require(state(view)["title"] == QUESTION, "首问没有生成本地话题名")
                view.wait(find(ACTIVE) + "?.innerText.trim()===" + q(QUESTION))
                button(view, "编辑")
                view.wait(find(CHAT) + ".innerText.trim()===" + q(QUESTION))
                compose(view, "取消本次编辑")
                button(view, "取消编辑")
                view.wait("!document.querySelector('button[aria-label=取消编辑]')")
                require(
                    history(view, topic) == first and wire(server)["requests"] == 1, "取消编辑产生持久化写入或额外请求"
                )
                button(view, "编辑")
                view.wait(find(CHAT) + ".innerText.trim()===" + q(QUESTION))
                second = ask(view, server, topic, "edit", EDIT, SECOND, 4)
                require(
                    second[0]["groupId"]
                    and second[0]["groupId"] == second[2]["groupId"]
                    and second[1] == first[1]
                    and second[0]["parentId"] == second[2]["parentId"],
                    "编辑覆盖了原问答",
                )
                capture(view, out, "edit", wire=wire(server))
                items = ask(view, server, topic, "regenerate", EDIT, THIRD, 5, regenerate=True)
                require(
                    items[3]["groupId"]
                    and items[3]["groupId"] == items[4]["groupId"]
                    and items[3]["parentId"] == items[4]["parentId"]
                    and body(items[3]) == SECOND,
                    "重生成未保留原回答",
                )
                receipt = wire(server)
                require(state(view)["title"] == QUESTION, "编辑或重新生成覆盖了首问标题")
                capture(view, out, "regenerate", wire=receipt)
                switches(view, topic, items, out, issues)
                report["tree"] = inspect_tree(view, out)
                rename(view, topic)
                capture(view, out, "renamed")
                jump(view, out, first[1], issues)
                report["archiveToReturnMs"] = archive(view, topic, out, issues)
                require(history(view, topic) == items and wire(server) == receipt, "浏览或归档改写了消息或发出请求")
                report["leaf"] = mcp.inspect(view, "SELECT active_leaf_id FROM topic WHERE id=?", (topic,))[0][0]
            require(build == RUNNER.stat().st_mtime_ns, "探针版本已变更")
            with WebView(PURPOSE, profile=profile, port=server.server_port) as reopened:
                ready(reopened, server)
                require(reopened.proc.pid != report["pid"], "未开启新进程")
                report["reopenedPid"] = reopened.proc.pid
                open_topics(reopened)
                press(reopened, row(TITLE))
                require(
                    observe(lambda: branch(reopened, QUESTION, ANSWER) and state(reopened)["leaf"] == first[1]["id"]),
                    "重开后没有显示搜索选中的初答",
                )
                require(
                    history(reopened, topic) == items and wire(server) == receipt, "重开后原分支已变化或发生额外请求"
                )
                capture(reopened, out, "reopened", wire=receipt)
                report["reopened"] = True
                delete_retry(reopened, topic, items, out)
                require(wire(server) == receipt, "删除触发额外请求")
                report["deleted"] = True
                assistant = manual_assistant(reopened, out)
                report["assistant"] = assistant
                require(wire(server) == receipt, "手动创建助手产生额外请求")
            require(build == RUNNER.stat().st_mtime_ns, "验收期间探针版本发生变化")
            with WebView(PURPOSE, profile=profile, port=server.server_port) as restored:
                ready(restored, server)
                require(restored.proc.pid not in (report["pid"], report["reopenedPid"]), "助手回读须使用新进程")
                restored.wait("!!" + find('button[aria-label="编辑助手: ' + NAME + '"]'))
                require(mcp.selected(restored)[:2] == (assistant["topic"], assistant["id"]), "助手与话题选择丢失")
                require(
                    mcp.inspect(restored, "SELECT name,prompt FROM assistant WHERE id=?", (assistant["id"],))
                    == [(NAME, INSTRUCTION)],
                    "助手名称或提示词在重开后变化",
                )
                require(history(restored, topic) == items[:-1], "已删除的回答重开后再次出现，或其他消息丢失")
                require(wire(server) == receipt, "重开助手触发了模型调用")
                report["assistantReopenedPid"] = restored.proc.pid
                capture(restored, out, "assistant-reopened", assistant=assistant)
    except Exception as exc:
        report["failure"] = str(exc)
        raise
    finally:
        (out / "result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2))
    require(not issues, str(issues))


if __name__ == "__main__":
    main()
