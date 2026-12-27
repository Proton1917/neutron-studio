"""独立隐藏 WKWebView 的文件测试。仅原版 UI、公开夹具、随机回环端口和一次重开。"""

from contextlib import closing, contextmanager
from copy import deepcopy
import json
import shutil
import sqlite3
import time
from types import SimpleNamespace

from webview import WebView, CONTEXT, RUNNER
import attachments as fixture
from evidence import prepare, require, IDS, snapshot
from live import body, loopback
from sample import files, TOPICS

PURPOSE = "files"
TEXT = fixture.QUESTION
NAMES = list(fixture.FILES)
STATUS = fixture.probe("status")
PICKER = "document.querySelector('[data-model-picker-trigger]')"
SEND = "document.querySelector('[data-ui~=\"chat.composer.action.send\"]')"


def configuration(server):
    port = server.server_port
    require(server.server_address == ("127.0.0.1", port) and port != 18936, "必须使用独立的本机回环端口")
    models = [dict(id="rs-files::" + slug, name=name, protocol="chat", endpoint=f"http://127.0.0.1:{port}/v1",
                   model=slug, temperature=None, maxTokens=None, contextWindow=128000, effort=None, provider=None,
                   tools=False, vision=vision, pdf=pdf, retries=0, maxToolRounds=8)
              for name, slug, vision, pdf in [(fixture.MODEL, "rs-attachments", True, True),
                                             (fixture.LIMITED, "rs-attachments-text", False, True),
                                             ("RS 附件仅文字 PDF", "rs-attachments-extract", True, False)]]
    return dict(defaultModel=models[0]["id"], models=models, proxy="")


def seed(folder, server):
    settings = configuration(server)
    prepare(folder, "light")
    fixture.configure(folder)
    with (folder / "settings.json").open("x") as out:
        json.dump(settings, out)
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
        db.execute("UPDATE records SET value=json_set(value,'$.modelId',?) WHERE scope='library' "
                   "AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')", (settings["defaultModel"],))
        db.execute("UPDATE selection SET topic_id=?", (IDS["empty"],))


def settings(view, server):
    require(json.loads((view.profile / "settings.json").read_text()) == configuration(server),
            "模型或代理已离开独立回环配置")
    require(view.js("document.hidden && location.protocol==='tauri:' && location.hostname==='localhost'"),
            "只在隔离的隐藏 Tauri 窗口运行")


def query(view, sql, args=()):
    path = view.profile / "neutron.sqlite3"
    require(path.resolve() == path and path.stat().st_nlink == 1, "资料库不能通过链接")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute(sql, args).fetchall()


def history(view):
    return [json.loads(raw) for raw, in query(view, "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid",
                                              (IDS["empty"],))]


def selected(view):
    return snapshot(view.profile / "neutron.sqlite3", replay=True)


def wire(server):
    with server.lock:
        return deepcopy(server.session.status())


def capture(view, server, out, name, **details):
    settings(view, server)
    info = dict(stage=name, pid=view.proc.pid, runnerMtimeNs=RUNNER.stat().st_mtime_ns,
                hidden=True, synthetic=True, viewport=view.js("[innerWidth,innerHeight]"),
                current=selected(view), screen=view.js(STATUS), wire=wire(server), **details)
    if info["screen"]["draft"]:
        info["editorRuns"] = view.js("""[...document.querySelectorAll('.composer-tiptap p')].flatMap(p=>[...p.childNodes].map(n=>n.nodeType===3?n.textContent:n.querySelector?.('[data-composer-token-kind]')?.dataset.composerTokenKind||n.nodeName))""")
        require(info["editorRuns"] == [TEXT, "file", " ", "file", " ", "file", " "],
                "附件标记或编辑器分隔符异常")
    info["toolLabels"] = view.js("""[...document.querySelectorAll('[data-ui~="chat.composer"] button')].map(e=>e.ariaLabel||e.title).filter(Boolean)""")
    if history(view):
        info["question"] = body(history(view)[0])
    source = view.capture(name)
    shutil.copyfile(source, out / source.name)
    with (out / (name + ".json")).open("x") as stream:
        json.dump(info, stream, ensure_ascii=False, indent=2)
    print(name, info["screen"], info["current"]["modelId"], info["wire"]["counts"], flush=True)


def click(view, expression):
    view.wait("!!(" + expression + ")")
    require(view.press(expression), "无法操作目标控件")


def wait_ui(view, test, timeout=8):
    view.wait("((s)=>" + test + ")(" + STATUS + ")", timeout=timeout)
    return view.js(STATUS)


def drop(view, target):
    event = view.js(fixture.probe(target))
    require(event["items"] == [[name, mime, len(raw)] for name, mime, raw in fixture.public_files()]
            and event["received"][-1], "拖放未由目标控件处理")
    return event


def topic(view, key):
    if not view.js("!!document.querySelector('[data-ui~=\"chat.topic-list\"]')"):
        require(view.click("话题"), "侧栏中没有话题入口")
    selector = "[...document.querySelectorAll('[data-ui~=\"chat.topic-list\"] [role=option]')].find(e=>e.innerText.trim()===" + json.dumps(TOPICS[key]) + ")"
    click(view, selector)
    wait_for(lambda: selected(view)["topic"] == IDS[key])


def wait_for(predicate, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(.08)
    raise TimeoutError("未观察到对应的保存状态")


def choose(view, model):
    click(view, PICKER)
    selector = "[...document.querySelectorAll('[data-model-selector-option]')].find(e=>e.innerText.includes(" + json.dumps(model["name"]) + "))"
    click(view, selector)
    view.wait(PICKER + "?.innerText.includes(" + json.dumps(model["name"]) + ")")
    wait_for(lambda: selected(view)["modelId"] == model["id"])


def submit(view, server, model):
    settings(view, server)
    require(selected(view)["topic"] == IDS["empty"] and selected(view)["modelId"] == model["id"]
            and not history(view), "话题不为空或使用了意外模型")
    require(wait_ui(view, "s.question && s.enabled")["draft"] == NAMES, "提交前的附件顺序不符")
    with server.lock:
        server.session = fixture.Upload(model["vision"] and model["pdf"])
    click(view, SEND)


def verify_chat(view):
    rows = history(view)
    require(len(rows) == 2, "隔离话题应只含一组问答")
    question, answer = rows
    require(body(question) == fixture.COMPOSED and question["role"] == "user" and question["attachments"] == list(files())
            and body(answer) == fixture.FINAL and answer["status"] == "complete"
            and answer["parentId"] == question["id"] and selected(view)["leaf"] == answer["id"],
            "消息内容、附件原件或回答关联错误")
    wait_ui(view, "s.answered && !s.draft.length && !s.question && !s.enabled && "
                  "s.images.some(i=>i[0] && i[1]===128 && i[2]===128)")
    return rows


def preview(view, server, out, entry, name):
    row = "document.querySelector('[data-ui~=\"files.row\"][data-file-entry-id=\"" + entry + "\"]')"
    panel = "document.querySelector('section[aria-label=\"" + name + "\"]')"
    click(view, row)
    view.wait("!!" + panel)
    text = ("((n)=>[n.innerText,...[...n.querySelectorAll('*')].map(e=>"
            "e.shadowRoot?.querySelector('[data-content]')?.textContent)].filter(Boolean).join(' '))(" + panel + ")")
    result = {}
    if name.endswith(".txt"):
        view.wait("['甲行','乙行'].every(line=>" + text + ".includes(line))")
    else:
        view.wait("!!" + panel + ".querySelector('.page[data-loaded=true] .canvasWrapper')")
        clock = "({elapsed:performance.now(),timeline:document.timeline.currentTime,hidden:document.hidden})"
        result["start"] = view.js(clock)
        frame = view.js("requestAnimationFrame(()=>performance.mark('pdf-preview-frame'))")
        try:
            view.wait("[..." + panel + ".querySelectorAll('.page:not(.loading) canvas')].some(c=>c.width>200 && c.height>100)")
            result["canvasReady"] = True
        except TimeoutError:
            result["canvasReady"] = False
            print("PDF 预览待验，已读取页面，隐藏窗口内未完成绘制。", flush=True)
        finally:
            result["end"] = view.js(clock)
            result["frameCallback"] = view.js("performance.getEntriesByName('pdf-preview-frame').length>0")
            view.js(f"(()=>{{cancelAnimationFrame({frame});performance.clearMarks('pdf-preview-frame')}})()")
        result["pages"] = view.js("[..." + panel + ".querySelectorAll('.page')].map(e=>[e.dataset.pageNumber,e.className,e.clientWidth,e.clientHeight])")
        result["canvases"] = view.js("[..." + panel + ".querySelectorAll('canvas')].map(c=>[c.width,c.height])")
    result["text"] = view.js(text + ".slice(0,300)")
    result["observationUnavailable"] = "自动更新暂不可用" in result["text"]
    capture(view, server, out, "preview-" + name[-3:], file=entry, **result)
    require(not result["observationUnavailable"], "预览没有成功订阅受管文件变动")
    click(view, panel + ".querySelector('button[aria-label=返回]')")
    view.wait("!" + panel)


def gallery(view, server, out, entry):
    button = "[...document.querySelectorAll('[data-ui~=\"files.navigation\"] button')].find(e=>e.innerText.includes('图片'))"
    click(view, button)
    expected = json.dumps("rsfile://localhost/" + entry + "/item")
    view.wait("[...document.images].some(e=>e.src===" + expected + " && e.complete && e.naturalWidth===128 && e.naturalHeight===128)")
    capture(view, server, out, "preview-png", file=entry)


def library(view, server, out, prior=None):
    navigation = "侧栏"
    if not view.click("文件"):
        require(view.line(":files") == "files", "未能触发文件库菜单事件")
        navigation = "原生菜单事件"
    wait_ui(view, "s.library===1")
    ids = lambda: {row[0] for row in query(view, "SELECT id FROM file_item")}
    if prior is None:
        require(not ids(), "文件库中存在额外文件")
        event = drop(view, "library")
        wait_for(lambda: len(ids()) == 3)
    require(len(ids()) == 3, "文件库中应有三份独立文件")
    found = fixture.verify_items(SimpleNamespace(db=view.profile / "neutron.sqlite3"), ids())
    if prior is not None:
        require(found == prior[0], "文件库重开后条目标识已改变")
    # Three entries come from the sample chat, three from the new question and three from the manual import.
    order = wait_ui(view, "['01.txt','02.png','03.pdf'].every(n=>s.rows.filter(x=>x===n).length===3)")["rows"]
    capture(view, server, out, "library" if prior is None else "library-reopen", ids=found, navigation=navigation,
            **({"drag": event} if prior is None else {}))
    if prior is None:
        for name in ("01.txt", "03.pdf"):
            preview(view, server, out, found[name], name)
        gallery(view, server, out, found["02.png"])
    require(view.click("对话"), "未返回对话")
    wait_ui(view, "s.composer===1")
    if prior is not None:
        require(order == prior[1], "相同时间的文件条目重开后顺序改变")
    return found, order


def exercise(view, server, out):
    models = configuration(server)["models"]
    require(not history(view), "需要空白的公开话题")
    require(view.text(TEXT), "无法录入题面")
    wait_ui(view, "s.question && s.enabled")
    event = drop(view, "draft")
    require(wait_ui(view, "s.draft.length===3")["draft"] == NAMES, "草稿顺序错误")
    capture(view, server, out, "draft", drag=event)
    topic(view, "math")
    wait_ui(view, "!s.question && !s.draft.length")
    topic(view, "empty")
    require(wait_ui(view, "s.question && s.enabled && s.draft.length===3")["draft"] == NAMES, "返回话题后草稿丢失")
    capture(view, server, out, "draft-restored")
    choose(view, models[1])
    submit(view, server, models[1])
    require(wait_ui(view, "s.blocked && s.question && s.enabled")["draft"] == NAMES, "失败后未保留草稿")
    capture(view, server, out, "blocked")
    require(not history(view) and not wire(server)["requests"], "无视觉模型的附件请求未被阻止")
    if view.js(STATUS)["blocked"] and view.click("关闭"):
        wait_ui(view, "!s.blocked")
    choose(view, models[2])
    submit(view, server, models[2])
    dialog = "[...document.querySelectorAll('[role=dialog],[role=alertdialog]')].find(el=>el.innerText.includes('不支持 PDF 原件'))"
    view.wait("(" + dialog + ")?.innerText.includes('数学家：方格覆盖 120 个排列')")
    capture(view, server, out, "pdf-extracted", preview=view.js("(" + dialog + ").innerText"))
    click(view, "[...(" + dialog + ").querySelectorAll('button')].find(e=>e.innerText.trim()==='取消')")
    view.wait("document.body.innerText.includes('已取消发送')")
    remaining = wait_ui(view, "s.composer===1 && s.enabled && s.question && s.draft.length===3")
    require(not history(view) and not wire(server)["requests"] and remaining["draft"] == NAMES,
            "取消 PDF 文字转换后应继续保留三份原件")
    capture(view, server, out, "pdf-cancelled")
    if view.click("关闭"):
        view.wait("!document.body.innerText.includes('已取消发送')")
    choose(view, models[0])
    submit(view, server, models[0])
    wait_for(lambda: len(history(view)) == 2 and history(view)[1]["status"] in ("complete", "error"), timeout=18)
    rows = verify_chat(view)
    status = wire(server)
    require(not status["failures"] and status["requests"] == 1 and status["events"][0]["sent"]
            and status["events"][0]["checks"]["order"], "实际请求中的顺序、内容或请求次数有误")
    capture(view, server, out, "sent", ids=[row["id"] for row in rows])
    items = library(view, server, out)
    require(verify_chat(view) == rows, "从文件库回到聊天后消息改变")
    return rows, items, status


def run():
    out = CONTEXT / "rs-notes/renderer" / ("web-files-" + str(time.time_ns()))
    require(out.resolve() == out, "证据目录不能经过链接")
    out.mkdir(parents=True)
    print(out, flush=True)
    folder = None

    def setup(path):
        nonlocal folder
        folder = path
        seed(path, server)

    @contextmanager
    def open_view(profile=None):
        with WebView(PURPOSE, setup=setup, profile=profile, port=server.server_port) as view:
            try:
                settings(view, server)
                view.resize(1160, 780)
                view.wait("!!document.querySelector('.composer-tiptap')")
                view.wait(PICKER + "?.innerText.includes(" + json.dumps(fixture.MODEL) + ")")
                require(selected(view)["topic"] == IDS["empty"], "未回到公开测试话题")
                yield view
            except Exception:
                if view.js("document.hidden && location.protocol==='tauri:' && location.hostname==='localhost'"):
                    print("screen", view.js("document.body.innerText.slice(-500)"), flush=True)
                    print("dialogs", view.js("[...document.querySelectorAll('[role=dialog],[role=alertdialog]')].map(e=>[e.dataset.state,e.getAnimations({subtree:true}).map(a=>[a.playState,a.currentTime,a.animationName])])"), flush=True)
                    print("controls", view.js("[...document.querySelectorAll('button,[role=button],[role=option]')].filter(e=>e.getClientRects().length).map(e=>e.ariaLabel||e.innerText.trim()).filter(Boolean).slice(-35)"), flush=True)
                    print("rows", [(r["status"], r["role"], len(r["attachments"]), r["error"]) for r in history(view)], flush=True)
                    print("question", repr(body(history(view)[0])) if history(view) else None, flush=True)
                    capture(view, server, out, "failure")
                raise

    with loopback(0, "attachments") as server:
        try:
            with open_view() as view:
                pid = view.proc.pid
                rows, items, status = exercise(view, server, out)
            with open_view(folder) as view:
                require(view.proc.pid != pid and verify_chat(view) == rows, "消息重开后不一致")
                capture(view, server, out, "reopened", previousPid=pid, ids=[row["id"] for row in rows])
                library(view, server, out, items)
                require(verify_chat(view) == rows and wire(server) == status, "重开时消息或实际请求次数改变")
        finally:
            if folder and folder.parent == CONTEXT and folder.name.startswith("renderer-probe-files-"):
                shutil.rmtree(folder)


if __name__ == "__main__":
    run()
