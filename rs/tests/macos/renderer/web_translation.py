"""离线核对翻译、翻译历史、消息译文和助手开场问题。"""

from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import shutil
import sqlite3
import sys
import threading
import time

from webview import WebView, CONTEXT, ROOT, RUNNER

sys.path[:0] = [
    str(ROOT / "rs/tests" / path)
    for path in ("compare", "compare/fixtures", "macos/matrix")
]
from evidence import IDS, RESULTS, prepare, require
from web_mcp import inspect, wait_for
from sample import files

PURPOSE = "translation"
ID = "rs-translation::public-translation"
SOURCE = "The Earth revolves around the Sun."
ZH = "地球绕太阳公转。"
FR = "La Terre tourne autour du Soleil."
CANCEL = "Stop this sentence before it finishes."
CHAT = "Seven rectangles are sufficient."
PDF_FR = "Mathématicien : couverture de la grille, 120 permutations."
STARTERS = ["怎样求最小值？", "怎样检查边界？", "如何验证排列？", "能给出反例吗？"]
INPUT = '[data-ui~="translate.input"] textarea'


def quoted(value):
    return json.dumps(value, ensure_ascii=False)


class Replies(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            require(
                self.client_address[0] == "127.0.0.1"
                and self.path == "/v1/chat/completions",
                "只接受本机聊天请求",
            )
            require(
                self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}",
                "请求目标不同",
            )
            require(
                not any(
                    k in self.headers
                    for k in (
                        "authorization",
                        "x-api-key",
                        "cookie",
                        "proxy-authorization",
                    )
                ),
                "请求包含身份信息",
            )
            size = int(self.headers["content-length"])
            require(0 < size < 100000, "请求长度不符合公开样本")
            body = json.loads(self.rfile.read(size))
            require(
                body["model"] == ID.split("::")[1]
                and body.get("stream")
                and not body.get("tools"),
                "模型或工具路由不符",
            )
            text = "\n".join(m["content"] for m in body["messages"])
            stage = self.server.expected
            self.server.expected = None
            if stage == "starter":
                require(
                    "opening questions" in text and "数学家" in text,
                    "开场问题未使用相应助手",
                )
                answer = quoted(
                    {
                        "items": [
                            {"title": s, "hint": "举例说明", "prompt": s}
                            for s in STARTERS
                        ]
                    }
                )
            elif stage == "chat":
                require(
                    "English" in text and "7 个矩形" in text,
                    "消息翻译未传入原回答和语言",
                )
                answer = CHAT
            elif stage == "pdf":
                require(
                    "数学家：方格覆盖120个排列" in "".join(text.split())
                    and "French" in text
                    and "%PDF-" not in text,
                    "PDF 翻译请求未包含提取的正文和所选语言",
                )
                answer = PDF_FR
            elif stage == "stop":
                require(CANCEL in text, "取消用例文本不符")
                answer = "Interrompre"
            else:
                require(stage in ("zh", "fr"), "没有提交操作却收到了请求")
                require(
                    SOURCE in text
                    and ("Chinese (Simplified)" if stage == "zh" else "French") in text,
                    "工作区翻译语言或原文不符",
                )
                answer = ZH if stage == "zh" else FR
            self.server.calls.append(stage)
        except (ValueError, TypeError, KeyError) as exc:
            self.server.errors.append(str(exc))
            self.send_error(400)
            return

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()

        def delta(chunk, finish=None):
            body = {
                "id": "translation",
                "object": "chat.completion.chunk",
                "model": "public-translation",
                "choices": [
                    {"index": 0, "delta": {"content": chunk}, "finish_reason": finish}
                ],
            }
            self.wfile.write(("data: " + quoted(body) + "\n\n").encode())
            self.wfile.flush()

        try:
            delta(answer[:3])
            if stage == "stop":
                self.connection.settimeout(8)
                if not self.connection.recv(1):
                    self.server.disconnected.set()
                return
            time.sleep(0.18)
            delta(answer[3:])
            delta("", "stop")
            self.wfile.write(b"data: [DONE]\n\n")
        except (ConnectionResetError, BrokenPipeError):
            self.server.disconnected.set()
        except TimeoutError:
            self.server.errors.append("未收到取消信号")


@contextmanager
def provider():
    with ThreadingHTTPServer(("127.0.0.1", 0), Replies) as server:
        require(server.server_port not in (18935, 18936), "端口冲突")
        server.calls, server.errors, server.expected = [], [], None
        server.disconnected = threading.Event()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def settings(server):
    model = dict(
        id=ID,
        name="本机翻译",
        protocol="chat",
        model=ID.split("::")[1],
        endpoint=f"http://127.0.0.1:{server.server_port}/v1",
        retries=0,
        tools=False,
        maxToolRounds=1,
    )
    return dict(defaultModel=ID, models=[model], proxy="")


def seed(folder, server):
    prepare(folder, "light")
    config = settings(server)
    (folder / "settings.json").write_text(quoted(config))
    provider_id = ID.split("::")[0]
    kind = "openai-chat-completions"
    service = dict(
        id=provider_id,
        name="本机译句",
        isEnabled=True,
        apiKeys=[],
        defaultChatEndpoint=kind,
        endpointConfigs={kind: {"baseUrl": config["models"][0]["endpoint"]}},
    )
    metadata = dict(providers={provider_id: service}, order=[provider_id], models={})
    prefs = {
        "feature.translate.model_id": ID,
        "feature.translate.page.auto_copy": False,
        "feature.translate.page.bidirectional_enabled": False,
        "topic.naming.enabled": False,
        "menu.presentation_mode": "cherry",
    }
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute(
            "UPDATE records SET value=json_set(value,'$.modelId',?) WHERE scope='library' AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')",
            (ID,),
        )
        db.executemany(
            "INSERT OR REPLACE INTO records VALUES('preferences',?,?)",
            [(k, quoted(v)) for k, v in prefs.items()],
        )
        db.execute(
            "INSERT OR REPLACE INTO records VALUES('providers','metadata',?)",
            (quoted(metadata),),
        )


def check(view, server):
    require(
        view.js("location.origin==='tauri://localhost' && document.hidden"),
        "非本机隐藏窗口",
    )
    require(
        json.loads((view.profile / "settings.json").read_text()) == settings(server),
        "测试模型或端口发生变化",
    )
    require(not server.errors, str(server.errors))


def hit(view, target):
    view.wait("!!(" + target + ")", 5)
    require(view.press(target), "未找到控件 " + target)


def button(label, scope="main button"):
    return (
        "[...document.querySelectorAll("
        + quoted(scope)
        + ")].find(b=>!b.disabled&&[b.ariaLabel,b.title,b.innerText?.trim()].includes("
        + quoted(label)
        + "))"
    )


def workspace(view):
    hit(view, "document.querySelector('button[aria-label=翻译]')")
    view.wait("!!document.querySelector(" + quoted(INPUT) + ")", 6)


def history(view):
    return [
        json.loads(t[0])
        for t in inspect(
            view,
            "SELECT value FROM records WHERE scope='translate' AND key!='languages' ORDER BY key",
        )
    ]


ROW = '[data-ui~="translate.history-row.button"]'
OUTPUT = '[data-ui~="translate.output-content"]'
LANGUAGE = '[data-ui~="translate.language-bar"] button'
STAR = ROW + " button[aria-label=收藏]"
PROMPT = "使用默认模型生成开场问题"


def node(css):
    return "document.querySelector(" + quoted(css) + ")"


def capture(view, server, out, title):
    check(view, server)
    time.sleep(0.2)
    file = view.capture(title)
    shutil.copyfile(file, out / file.name)


def begin(view, server, stage, target):
    check(view, server)
    count = len(server.calls)
    server.expected = stage
    hit(view, target)
    wait_for(lambda: len(server.calls) > count or server.errors)
    check(view, server)
    require(server.calls[count:] == [stage], "操作触发了额外请求")


def text(view, value):
    require(view.text(value, INPUT), "翻译输入框未接受文字")
    view.wait(node(INPUT) + ".value===" + quoted(value))


def rows(view):
    return view.js(
        "[...document.querySelectorAll(" + quoted(ROW) + ")].map(e=>e.innerText)"
    )


def open_history(view, count):
    hit(view, button("翻译历史"))
    wait_for(lambda: len(rows(view)) == count)


def generate(view, server, out):
    hit(view, button("查看 数学家 的资料"))
    view.wait("document.body.innerText.includes(" + quoted(PROMPT) + ")")
    require(not server.calls, "助手面板自动发出了请求")
    capture(view, server, out, "profile-before")
    begin(view, server, "starter", button(PROMPT))
    for label in STARTERS:
        view.wait("document.body.innerText.includes(" + quoted(label) + ")")
    require(server.calls == ["starter"], "生成问题的请求次数不符")
    capture(view, server, out, "profile-questions")
    hit(
        view,
        "[...document.querySelectorAll('main button')].find(e=>e.innerText.includes("
        + quoted(STARTERS[0])
        + "))",
    )
    view.wait(
        "document.querySelector('.composer-tiptap')?.innerText.includes("
        + quoted(STARTERS[0])
        + ")"
    )
    require(server.calls == ["starter"], "预填开场问题不应生成新回答")


def translate_workspace(view, server, out):
    workspace(view)
    view.wait("document.body.innerText.includes('简体中文')")
    text(view, SOURCE)
    begin(view, server, "zh", button("翻译"))
    view.wait(node(OUTPUT) + "?.innerText.trim()===" + quoted(ZH))
    wait_for(
        lambda: any(
            row["sourceLanguage"] == "en-us" and row["targetText"] == ZH
            for row in history(view)
        )
    )
    capture(view, server, out, "workspace-chinese")
    hit(view, node(LANGUAGE))
    hit(view, node("[role=option][data-value=fr-fr]"))
    view.wait(node(LANGUAGE) + ".innerText.includes('法文')")
    text(view, CANCEL)
    begin(view, server, "stop", button("翻译"))
    hit(view, button("停止"))
    require(server.disconnected.wait(4), "停止后连接仍在运行")
    view.wait("!!(" + button("翻译") + ")")
    require(len(history(view)) == 1, "已取消的翻译不应保存")
    capture(view, server, out, "workspace-cancelled")
    text(view, SOURCE)
    begin(view, server, "fr", button("翻译"))
    view.wait(node(OUTPUT) + "?.innerText.trim()===" + quoted(FR))
    wait_for(
        lambda: (
            len(history(view)) == 2 and history(view)[1]["sourceLanguage"] == "en-us"
        )
    )
    capture(view, server, out, "workspace-french")
    open_history(view, 2)
    require(FR in rows(view)[0] and ZH in rows(view)[1], "历史显示顺序不符")
    hit(view, node(STAR))
    wait_for(lambda: history(view)[1]["star"])
    hit(view, button("仅显示收藏", "[role=dialog] button"))
    wait_for(lambda: len(rows(view)) == 1 and FR in rows(view)[0])
    capture(view, server, out, "history-star")
    hit(view, node(ROW))
    hit(view, button("使用此翻译", "[role=dialog] button"))
    view.wait(node(OUTPUT) + "?.innerText.trim()===" + quoted(FR))
    check(view, server)
    require(server.calls == ["starter", "zh", "stop", "fr"], "历史操作不应再请求模型")
    items = history(view)
    require(
        [
            (r["sourceText"], r["targetText"], r["targetLanguage"], r["star"])
            for r in items
        ]
        == [(SOURCE, ZH, "zh-cn", False), (SOURCE, FR, "fr-fr", True)],
        "译文或收藏状态不符",
    )
    return items


def reopened(view, server, out, items):
    before = list(server.calls)
    if STARTERS[0] not in view.js("document.body.innerText"):
        hit(view, button("查看 数学家 的资料"))
    view.wait("document.body.innerText.includes(" + quoted(STARTERS[0]) + ")", 5)
    require(PROMPT not in view.js("document.body.innerText"), "未读取开场问题缓存")
    capture(view, server, out, "profile-restored")
    workspace(view)
    view.wait(node(LANGUAGE) + ".innerText.includes('法文')")
    require(history(view) == items, "重启后翻译历史变化")
    open_history(view, 2)
    require(FR in rows(view)[0] and ZH in rows(view)[1], "历史未恢复")
    capture(view, server, out, "history-restored")
    hit(view, node(ROW))
    hit(view, button("使用此翻译", "[role=dialog] button"))
    view.wait(node(OUTPUT) + "?.innerText.trim()===" + quoted(FR))
    view.wait(node(INPUT) + ".value===" + quoted(SOURCE))
    capture(view, server, out, "history-reused")
    require(server.calls == before, "重启读取不应调用模型")


def translate_pdf(view, server, out):
    pdf = next(file for file in files() if file["name"] == "03.pdf")
    drop = """
    ((target,file)=>{
      const data=new DataTransfer();
      const bytes=Uint8Array.from(atob(file.data), c=>c.charCodeAt(0));
      data.items.add(new File([bytes], file.name, {type:file.mime}));
      for (const type of ['dragenter','dragover','drop']) {
        const e=new DragEvent(type,{bubbles:true,cancelable:true,dataTransfer:data});
        if (!e.dataTransfer?.files?.length) Object.defineProperty(e,'dataTransfer',{value:data});
        target.dispatchEvent(e);
      }
    })
    """
    view.js(" ".join(drop.splitlines()) + "(" + node(INPUT) + "," + quoted(pdf) + ")")
    view.wait("document.body.innerText.includes('03.pdf') && !!(" + button("翻译") + ")")
    require("安装 BabelDOC" not in view.js("document.body.innerText"), "提示安装不可用的插件")
    capture(view, server, out, "pdf-ready")
    begin(view, server, "pdf", button("翻译"))
    view.wait(node(OUTPUT) + "?.innerText.trim()===" + quoted(PDF_FR))
    wait_for(lambda: any(row["targetText"] == PDF_FR for row in history(view)))
    capture(view, server, out, "pdf-translated")


def answer(view):
    result = inspect(
        view,
        "SELECT payload FROM message WHERE topic_id=? AND json_extract(payload,'$.role')='assistant'",
        (IDS["math"],),
    )
    require(len(result) == 1, "翻译不应增加回答分支")
    return json.loads(result[0][0])


def menu(view):
    # Only the in-page Radix trigger carries both attributes. Never click a native popup.
    more = node(
        ".message-assistant button[aria-label=更多操作][aria-haspopup=menu][data-slot=dropdown-menu-trigger]"
    )
    view.wait("document.documentElement.dataset.rsMenuMode==='cherry' && !!" + more, 4)
    hit(view, more)
    hit(view, button("翻译", "[role=menu][data-state=open] [role=menuitem]"))


def translate_reply(view, server, out):
    hit(view, node("button[aria-label=对话]"))
    view.wait(
        "document.querySelector('.message-assistant .markdown')?.innerText.includes('7 个矩形')"
    )
    original = answer(view)
    require(not original.get("translations"), "预置回答应不含译文")
    menu(view)
    english = button("🇺🇸 英文", "[role=menu][data-state=open] [role=menuitem]")
    view.wait("!!" + english)
    capture(view, server, out, "message-languages")
    begin(view, server, "chat", english)
    view.wait(
        "document.querySelector('.message-assistant').innerText.includes("
        + quoted(CHAT)
        + ")"
    )
    wait_for(
        lambda: (
            answer(view).get("translations")
            == [
                {
                    "type": "data-translation",
                    "data": {"targetLanguage": "en-us", "content": CHAT},
                }
            ]
        )
    )
    saved = answer(view)
    for field in ["id", "parentId", "segments", "usage", "model", "status"]:
        require(original[field] == saved[field], "翻译改变了原回答 " + field)
    capture(view, server, out, "message-translated")
    return saved


def restored_reply(view, server, out, saved):
    view.wait(
        "document.querySelector('.message-assistant')?.innerText.includes("
        + quoted(CHAT)
        + ")"
    )
    require(answer(view)["translations"] == saved["translations"], "消息译文重开不一致")
    capture(view, server, out, "message-restored")
    menu(view)
    hit(view, button("✖ 关闭", "[role=menu][data-state=open] [role=menuitem]"))
    wait_for(lambda: not answer(view).get("translations"))
    view.wait(
        "!document.querySelector('.message-assistant').innerText.includes("
        + quoted(CHAT)
        + ")"
    )
    require(answer(view)["segments"] == saved["segments"], "移除译文改变了原回答")
    capture(view, server, out, "message-closed")


def run(s):
    build = RUNNER.stat().st_mtime_ns
    out = RESULTS / f"web-translation-{build}"
    require(out.resolve() == out, "结果目录不能使用链接")
    out.mkdir(exist_ok=True, parents=True)
    folder = None

    def setup(path):
        nonlocal folder
        folder = path
        seed(path, s)

    try:
        with WebView(PURPOSE, setup=setup, port=s.server_port) as view:
            view.resize(1160, 780)
            check(view, s)
            view.wait(
                "document.querySelector('.message-assistant .markdown')?.innerText.includes('7 个矩形')"
            )
            generate(view, s, out)
            print("推荐完成", s.calls, flush=True)
            items = translate_workspace(view, s, out)
            print("翻译完成", s.calls, flush=True)
            translated = translate_reply(view, s, out)
            print("消息译文保存", s.calls, flush=True)
            first = view.proc.pid
        require(RUNNER.stat().st_mtime_ns == build, "测试程序版本已变化")
        with WebView(PURPOSE, profile=folder, port=s.server_port) as view:
            view.resize(1160, 780)
            check(view, s)
            view.wait(
                "document.querySelector('.message-assistant .markdown')?.innerText.includes('7 个矩形')"
            )
            require(first != view.proc.pid, "未能独立重启")
            second = view.proc.pid
            restored_reply(view, s, out, translated)
            print("消息译文重开和移除", s.calls, flush=True)
            reopened(view, s, out, items)
            require(
                s.calls == ["starter", "zh", "stop", "fr", "chat"], "重开触发额外请求"
            )
            print("重启读回", s.calls, flush=True)
            translate_pdf(view, s, out)
            print("PDF 文字翻译", s.calls, flush=True)
        result = {
            "build": build,
            "calls": s.calls,
            "disconnected": s.disconnected.is_set(),
            "pids": [first, second],
            "history": items,
            "message": translated["translations"],
            "messageClosed": True,
            "starterCount": len(STARTERS),
        }
        (out / "results.json").write_text(
            json.dumps(result, ensure_ascii=False, indent=2) + "\n"
        )
        print(out)
    finally:
        if (
            folder
            and folder.parent == CONTEXT
            and folder.name.startswith("renderer-probe-translation-")
        ):
            shutil.rmtree(folder)


if __name__ == "__main__":
    with provider() as server:
        run(server)
