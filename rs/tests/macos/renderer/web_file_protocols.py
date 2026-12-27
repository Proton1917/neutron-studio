"""在隐藏 WKWebView 中核对历史附件、跨协议追问及并排模型的实际本机请求。

python3 -B web_file_protocols.py
python3 -B web_file_protocols.py --only history unavailable
"""

import argparse
from contextlib import contextmanager
import json
import shutil
import time

import web_files as chat
import web_parallel as parallel
from checks import attachment_checks
from evidence import ENTRY, IDS, require
from live import body, loopback
from sample import files, PROMPT
from scenarios import Session
from webview import CONTEXT, RUNNER, WebView
from wire import Reply

CASES = ("history", "history-blocked", "draft-blocked", "conversion", "unavailable")
FOLLOWS = ("只说第二个文件名。", "核对之前 PDF 文件的名称。")
REPLIES = (chat.fixture.FINAL, "【本地合成】02.png", "【本地合成】03.pdf")
EXTRACT = "数学家：方格覆盖 120 个排列"
MODELS = {
    "Open": ("rs-openai", "responses", True, True),
    "Claude": ("claude-sonnet-5-5", "anthropic", True, True),
    "Router": ("rs-router", "openRouter", True, True),
    "Grok": ("grok-4.7", "xai", True, False),
    "Deep": ("deepseek-flash", "deepSeek", True, False),
    "Text": ("rs-text", "chat", False, False),
}


def model_list(server):
    base = chat.configuration(server)["models"][0]
    return {key: dict(base, id=f"rs-{key}::{model}", name="RS " + key, model=model,
                      protocol=protocol, vision=vision, pdf=pdf)
            for key, (model, protocol, vision, pdf) in MODELS.items()}


class Replay(Session):
    def __init__(self, case):
        super().__init__("attachments")
        self.case = case

    def choose(self, event, request, turns, names, serial):
        checks, protocol = event["checks"], event["protocol"]
        target = next((key for key, item in MODELS.items() if request["model"] == item[0]), None)
        event["target"] = target
        if protocol == "chat":
            checks["system"] = turns[0] == {"role": "system", "content": PROMPT}
            turns = turns[1:]
        else:
            checks["system"] = request.get("instructions" if protocol == "responses" else "system") == PROMPT
        if self.case == "history":
            n = event["n"] - 1
            checks["route"] = (target, protocol) == (
                ("Open", "responses"), ("Claude", "messages"), ("Router", "chat"))[n]
            attachment_checks(checks, turns[:1], protocol)
            checks["branch"] = [t.get("role") for t in turns] == ["user", "assistant"] * n + ["user"]
            def text(content):
                return content if isinstance(content, str) else "".join(p.get("text", "") for p in content)
            checks["followup"] = [text(t["content"]) for t in turns[1:]] == [
                s for i in range(n) for s in (REPLIES[i], FOLLOWS[i])]
            return Reply("answer", REPLIES[n])

        second = "Grok" if self.case == "conversion" else "Deep"
        checks["route"] = self.case in ("conversion", "unavailable") and target in ("Open", second) and (
            protocol == ("chat" if target == "Deep" else "responses"))
        checks["once"] = event["n"] <= 2 and not any(e["target"] == target for e in self.events[:-1])
        source, image, pdf = files()
        url = "data:image/png;base64," + image["data"]
        kind = "text" if protocol == "chat" else "input_text"
        expected = [
            dict(type=kind, text=chat.fixture.COMPOSED),
            dict(type=kind, text=source["name"] + "\n" + source["data"]),
            dict(type="image_url", image_url=dict(url=url)) if protocol == "chat" else dict(type="input_image", image_url=url),
            dict(type=kind, text=pdf["name"] + "\n" + EXTRACT),
        ]
        checks["order"] = len(turns) == 1 and turns[0]["role"] == "user" and turns[0]["content"] == expected
        if target == "Deep":
            return Reply("unavailable", http=503)
        return Reply("answer", "【本地合成】" + target + " 收到 PDF 提取文字和 PNG。")


def pair(view, other):
    chat.click(view, parallel.PICKER)
    chat.click(view, parallel.MULTI)
    view.wait(parallel.MULTI + ".getAttribute('aria-pressed')==='true'")
    chat.click(view, parallel.OPTIONS + ".find(e=>e.innerText.includes(" + json.dumps(other["name"]) + "))")
    selected = parallel.OPTIONS + ".filter(e=>e.getAttribute('aria-selected')==='true')"
    view.wait(selected + ".length===2")
    options = view.js(selected + ".map(e=>e.innerText)")
    require(all(any(name in label for label in options) for name in ("RS Open", other["name"])), "并排模型不符")
    parallel.key(view, "document.activeElement", "Escape")
    view.wait(parallel.PICKER + ".getAttribute('aria-expanded')==='false'")


def run(case, server, out):
    models = model_list(server)
    config = dict(defaultModel=models["Open"]["id"], models=list(models.values()), proxy="")
    build, folder = RUNNER.stat().st_mtime_ns, None
    topic = "attachments" if case.startswith("history") else "empty"
    out.mkdir()
    with server.lock:
        server.session = Replay(case)

    def setup(path):
        nonlocal folder
        folder = path
        parallel.seed(path, config)

    def guard(v):
        require(v.js("document.hidden && location.origin==='tauri://localhost'") and
                json.loads((v.profile / "settings.json").read_text()) == config and
                RUNNER.stat().st_mtime_ns == build, "入口、程序或回环配置改变")

    @contextmanager
    def opened():
        with WebView("files", setup=setup, profile=folder, port=server.server_port) as v:
            v.resize(1160, 780)
            v.wait("!!" + parallel.COMPOSER + " && !!" + parallel.PICKER)
            guard(v)
            yield v

    def rows(v):
        return [json.loads(row[0]) for row in chat.query(
            v, "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (IDS[topic],))]

    def record(v, stage, count):
        guard(v)
        state = chat.selected(v)
        require(state["topic"] == IDS[topic], "话题不符")
        wire = chat.wire(server)
        saved = rows(v)
        info = dict(entry=ENTRY, stage=stage, hidden=True, signed=False, build=build, pid=v.proc.pid,
                    port=server.server_port, selection=state, wire=wire, screen=v.js(chat.STATUS),
                    messages=[dict(id=m["id"], parent=m["parentId"], status=m["status"], group=m["groupId"],
                                   error=m["error"], files=[[a["name"], a["mime"]] for a in m["attachments"]])
                              for m in saved])
        shot = v.capture(stage)
        shutil.copyfile(shot, out / shot.name)
        (out / (stage + ".json")).write_text(json.dumps(info, ensure_ascii=False, indent=2))
        require(wire["requests"] == count and not wire["failures"] and all(e["sent"] for e in wire["events"]),
                "请求数量、协议、正文、附件或顺序不符")
        print(case, stage, v.proc.pid, count, [m["status"] for m in saved], flush=True)
        return saved

    def send(v, name):
        guard(v)
        require(chat.selected(v)["topic"] == IDS[topic] and chat.selected(v)["modelId"] == models[name]["id"],
                "提交前选中的话题或模型有误")
        chat.click(v, chat.SEND)

    try:
        with opened() as v:
            pid = v.proc.pid
            if topic == "attachments":
                chat.topic(v, topic)
                v.wait("document.body.innerText.includes('依次是文本')")
                require(rows(v) == chat.fixture.sample_pair(), "公开消息或附件不符")
            if case == "history":
                guard(v)
                require(chat.selected(v)["modelId"] == config["defaultModel"], "原件模型未选中")
                require(v.click("重新生成", 0), "缺少用户消息的重新生成入口")
                chat.wait_ui(v, "s.answered")
                saved = record(v, "responses", 1)
                chat.fixture.verify_history((saved[-1], {m["id"]: m for m in saved}),
                                            {"answer": saved[-1]["id"]}, models["Open"])
            else:
                question = chat.TEXT if topic == "empty" else "请核对上一轮附件。"
                require(v.text(question), "题面录入失败")
                if topic == "empty":
                    chat.drop(v, "draft")
                    require(chat.wait_ui(v, "s.draft.length===3")["draft"] == chat.NAMES, "草稿顺序错误")
                blocked = case.endswith("-blocked")
                pair(v, models["Text" if blocked else "Grok" if case == "conversion" else "Deep"])
                send(v, "Open")
                if blocked:
                    observed = chat.wait_ui(v, "s.enabled && s.blocked")
                    require(not v.js("document.body.innerText.includes('不支持 PDF 原件')") and
                            v.js(parallel.COMPOSER + ".innerText").startswith(question) and
                            observed["draft"] == (chat.NAMES if topic == "empty" else []), "报错后草稿有误")
                    require(record(v, "blocked", 0) == (chat.fixture.sample_pair() if topic == "attachments" else []),
                            "已知模型不支持附件时不应提交问题或回答")
                    return
                v.wait("document.body.innerText.includes('并排回答的所有模型') && document.body.innerText.includes("
                       + json.dumps(EXTRACT) + ")")
                require(not record(v, "conversion", 0), "转换前已提交问题")
                guard(v)
                require(v.click("确认"), "缺少 PDF 转换确认")
                chat.wait_for(lambda: len(rows(v)) == 3 and all(
                    m["status"] in ("complete", "error", "interrupted") for m in rows(v)))
                saved = record(v, "sent", 2)
                q, a, b = saved
                originals = list(files())
                originals[-1].update(mime="text/plain", data=EXTRACT)
                require(body(q) == chat.fixture.COMPOSED and q["attachments"] == originals
                        and a["parentId"] == b["parentId"] == q["id"] and a["groupId"] == b["groupId"]
                        and a["groupId"], "问题、附件或分组有误")
                statuses = {m["model"]["model"]: m["status"] for m in (a, b)}
                expected = {"grok-4.7": "complete"} if case == "conversion" else {"deepseek-flash": "interrupted"}
                require(statuses == {"rs-openai": "complete", **expected}, "并排回答没有保留各自的状态")

        with opened() as v:
            v.wait("document.body.innerText.includes('【本地合成】')")
            require(v.proc.pid != pid and record(v, "reopened", 1 if case == "history" else 2) == saved,
                    "重开后进程、分支、附件或回答有误")
            if case == "history":
                for n, key in enumerate(("Claude", "Router"), 1):
                    chat.choose(v, models[key])
                    require(v.text(FOLLOWS[n-1]), "追问录入失败")
                    chat.wait_ui(v, "s.enabled")
                    send(v, key)
                    v.wait("document.body.innerText.includes(" + json.dumps(REPLIES[n]) + ")")
                    current = record(v, key.lower(), n+1)
                    require(current[:-2] == saved and body(current[-1]) == REPLIES[n] and
                            current[-2]["parentId"] == saved[-1]["id"], "追问未沿当前分支继续")
                    saved = current
    finally:
        if folder and folder.parent == CONTEXT and folder.name.startswith("renderer-probe-files-") and folder.resolve() == folder:
            shutil.rmtree(folder)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", nargs="+", choices=CASES, default=CASES)
    options = parser.parse_args()
    output = CONTEXT / "rs-notes/renderer" / ("web-files-protocols-" + str(time.time_ns()))
    require(output.resolve() == output, "证据目录不能经过链接")
    output.mkdir(parents=True)
    print(output, flush=True)
    with loopback(0, "attachments") as server:
        for name in options.only:
            run(name, server, output / name)
