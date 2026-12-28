"""旧库受管 DOCX 的预览、选中分支迁入、续聊与重开。仅使用公开样本和本机匿名回放。

python3 -B rs/tests/macos/renderer/web_legacy_docx.py --check
python3 -B rs/tests/macos/renderer/web_legacy_docx.py --run
"""

import argparse
from base64 import b64decode, b64encode
from contextlib import closing, contextmanager
import json
import shutil
import sqlite3
import time
from uuid import uuid4

import web_legacy as old
import web_library as chat
from evidence import ENTRY, IDS, require
from live import body, loopback
from sample import FLASH
from scenarios import Session
from webview import CONTEXT, ROOT, RUNNER, WebView
from wire import Reply

DOCX = ROOT / "rs/tests/compare/fixtures/04.docx"
MIME = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
EXTRACT = "方格覆盖\n排列数\t120\n5!=120"
SECOND = "第二分支，逐行核对非空格。"
FOLLOW = "请按照所选分支和文档核对排列数量。"
ANSWER = "【本地合成】第二分支已核对，文档中的排列数是 120。"
CONFIRM = ".rs-legacy-confirm"
PREVIEW = ".legacy-attachment pre"
PURPOSE = "legacy-docx"


@contextmanager
def fixture():
    profile = CONTEXT / ("renderer-probe-" + PURPOSE + "-" + uuid4().hex)
    raw = DOCX.read_bytes()
    require(not profile.exists() and profile.resolve() == profile, "样本目录已占用。")
    try:
        with closing(old.seed(profile)) as db, db:
            entry = str(uuid4())
            path = (profile / old.OLD).parent / "Files" / (entry + ".docx")
            path.parent.mkdir()
            path.write_bytes(raw)
            db.execute("""INSERT INTO file_entry(id,origin,name,ext,size,created_at,updated_at)
                VALUES(?,'internal',?,'docx',?,1,1)""", (entry, DOCX.stem, len(raw)))
            db.execute("""INSERT INTO chat_message_file_ref(id,file_entry_id,source_id,role,created_at,updated_at)
                VALUES(?,?,'question','attachment',1,1)""", (str(uuid4()), entry))
            part = dict(type="file", filename=DOCX.name, mediaType=MIME,
                        providerMetadata={"cherry": {"fileEntryId": entry}})
            db.execute("UPDATE message SET data=json_set(data,'$.parts[1]',json(?)) WHERE id='question'",
                       (json.dumps(part),))
            db.execute("""INSERT INTO message(id,parent_id,topic_id,role,status,siblings_group_id,created_at,updated_at,data)
                VALUES('second','more','topic','assistant','success',0,6,6,?)""",
                       (json.dumps({"parts": [{"type": "text", "text": SECOND}]}),))
            require(not db.execute("PRAGMA foreign_key_check").fetchall(), "旧库样本外键不完整。")
        with closing(sqlite3.connect(profile / "neutron.sqlite3")) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
        yield profile, raw
    finally:
        if profile.resolve() == profile and profile.is_dir():
            shutil.rmtree(profile)


class DocxReplay(Session):
    def __init__(self):
        super().__init__("legacy-docx")

    def choose(self, event, request, turns, names, serial):
        wire = json.dumps(request, ensure_ascii=False)
        history = [t for t in turns if t.get("role") == "user"]
        parts = history[0]["content"]
        text = [p["text"] for p in parts if p["type"] == "text"] if isinstance(parts, list) else [parts]
        event["checks"].update(
            one_call=event["n"] == 1 and not names,
            route=event["protocol"] == "chat" and request["model"] == FLASH["model"],
            original=any("方格的矩形覆盖" in p for p in text),
            docx_text=sum(EXTRACT in p for p in text) == 1,
            text_only=len(text) == (len(parts) if isinstance(parts, list) else 1)
                      and "base64" not in wire and "UEsDB" not in wire,
            selected=any(t.get("role") == "assistant" and t.get("content") == SECOND for t in turns),
            no_sibling="最少需要" not in wire and "call-1" not in wire and "未能导入旧版附件" not in wire,
            followup=turns[-1] == dict(role="user", content=FOLLOW),
        )
        return Reply("answer", ANSWER)


def check():
    with fixture() as (profile, raw):
        path = profile / old.OLD
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
            row, = db.execute("""SELECT e.id,e.size,t.active_node_id FROM message m
                JOIN topic t ON m.topic_id=t.id JOIN chat_message_file_ref r ON r.source_id=m.id
                JOIN file_entry e ON e.id=r.file_entry_id
                WHERE json_extract(m.data,'$.parts[1].providerMetadata.cherry.fileEntryId')=e.id
                  AND r.role='attachment' AND e.origin='internal' AND e.ext='docx'""")
            require(row[1:] == (len(raw), "answer") and
                    (path.parent / "Files" / (row[0] + ".docx")).read_bytes() == raw, "旧库原件不完整。")
        for value, branch, forbidden in ((EXTRACT, SECOND, None), (EXTRACT, "最少需要 7 个。", "no_sibling"),
                                         (EXTRACT + b64encode(raw).decode(), SECOND, "text_only"),
                                         ("只有文件名", SECOND, "docx_text")):
            turns = [dict(role="user", content=[dict(type="text", text="方格的矩形覆盖。"),
                                                dict(type="text", text=DOCX.name + "\n" + value)]),
                     dict(role="assistant", content=branch), dict(role="user", content=FOLLOW)]
            event = dict(n=1, protocol="chat", checks={})
            DocxReplay().choose(event, dict(model=FLASH["model"], messages=turns), turns, [], "1")
            checks = event["checks"]
            require(all(checks.values()) if not forbidden else not checks[forbidden], "请求判定错误。")
        print("公开 DOCX 受管引用与原件一致。正文、旁支、编码和缺失文字的离线判定通过。")


def confirm(view, label):
    old.wait_text(view, "打开分支 2", CONFIRM)
    chat.press(view, chat.mcp.find(label, CONFIRM + " button"))
    view.wait("!" + old.node(CONFIRM))


def imported(view, raw):
    state = chat.state(view)
    rows = {m["id"]: m for m in chat.history(view, state["topic"])}
    require(state["topic"] not in IDS.values() and state["title"] == "矩形覆盖" and len(rows) == 5,
            "没有打开完整的新话题。")
    leaf = rows[state["leaf"]]
    more = rows[leaf["parentId"]]
    alternate = rows[more["parentId"]]
    question = rows[alternate["parentId"]]
    require(body(leaf) == SECOND and body(more) == "请解释。" and alternate["status"] == "stopped"
            and any(m["parentId"] == question["id"] and "最少需要" in body(m) for m in rows.values()),
            "第二分支未选中或原分支缺失。")
    attachment, = question["attachments"]
    require((attachment["name"], attachment["mime"]) == (DOCX.name, MIME)
            and b64decode(attachment["data"], validate=True) == raw, "迁入的 DOCX 与原件不同。")
    return state, rows


def file_preview(view, output):
    result = dict(passed=False, entry="文件库", pid=view.proc.pid, hidden=True)
    try:
        require(view.line(":files") == "files", "文件库未打开。")
        target = """[...document.querySelectorAll('[data-ui~="files.row"]')].filter(e=>e.innerText.includes("04.docx"))"""
        view.wait(target + ".length===1")
        chat.press(view, target + "[0]")
        area = old.node("[data-testid=docx-preview-content]")
        view.wait(f"{area}?.textContent.includes('方格覆盖') && {area}.textContent.includes('120')")
        result.update(text=view.js(area + ".textContent.slice(0,300)"), passed=True)
    except (RuntimeError, ValueError, TimeoutError) as error:
        result["error"] = str(error)
        result["visible"] = view.js("document.body.innerText.slice(-600)")
    shutil.copyfile(view.capture("file-preview"), output / "file-preview.png")
    (output / "file-preview.json").write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print("Word preview", result, flush=True)
    return result["passed"]


def run(server, output, report):
    port = server.server_port
    require(port != 18936 and server.server_address == ("127.0.0.1", port), "仅允许独立的回环服务。")
    with server.lock:
        server.session = DocxReplay()
    build = RUNNER.stat().st_mtime_ns
    report.update(probe=build, port=port, entry=ENTRY, hidden=True, signed=False, states=[])

    def record(view, stage):
        require(view.js("document.hidden && location.origin==='tauri://localhost'"), "只允许隐藏的本机窗口。")
        report["states"].append(dict(stage=stage, pid=view.proc.pid, selection=chat.state(view)))
        shutil.copyfile(view.capture(stage), output / (stage + ".png"))
        print(stage, view.proc.pid, flush=True)

    with fixture() as (profile, raw):
        before = old.image_of_files(profile)
        initial = old.main_topic(profile)
        model = dict(FLASH, endpoint=f"http://127.0.0.1:{port}/v1")
        with (profile / "settings.json").open("x", encoding="utf-8") as f:
            json.dump(dict(defaultModel=model["id"], models=[model], proxy=""), f)

        with WebView(PURPOSE, profile=profile, port=port) as view:
            chat.ready(view, server)
            old.open_panel(view, old.CURRENT)
            old.button(view, "矩形覆盖")
            old.wait_text(view, "旧模型", old.HISTORY)
            old.press(view, "[aria-label=下一分支]")
            old.wait_text(view, SECOND, old.HISTORY)
            old.wait_text(view, DOCX.name, old.HISTORY)
            require(view.js("document.querySelector('[aria-label=历史分支]').value") == "second"
                    and not view.js(old.node(PREVIEW)), "未选中第二分支或附件提前展开。")
            old.press(view, ".legacy-attachment button")
            old.wait_text(view, "方格覆盖", PREVIEW)
            report["preview"] = view.js(old.node(PREVIEW) + ".textContent")
            require(report["preview"].strip() == EXTRACT, "DOCX 段落、表格或公式预览不符。")
            record(view, "preview")
            old.press(view, ".legacy-attachment button")
            view.wait("!" + old.node(PREVIEW))
            old.button(view, "导入并继续")
            confirm(view, "取消")
            require(old.main_topic(profile) == initial, "取消后当前话题或消息数量改变。")
            old.button(view, "导入并继续")
            confirm(view, "确认导入")
            view.wait("!" + old.node(old.DIALOG))
            old.wait_text(view, SECOND, "body")
            state, rows = imported(view, raw)
            report["originalBytes"] = len(raw)
            record(view, "imported")
            require(chat.wire(server)["requests"] == 0, "浏览或导入期间发生模型请求。")
            chat.compose(view, FOLLOW)
            chat.verify_model(view, server)
            require(chat.state(view) == state, "发送前活动分支已变化。")
            chat.button(view, "发送")
            old.wait_text(view, ANSWER, "body")
            chat.mcp.wait_for(lambda: (chat.mcp.saved(view) or {}).get("status") == "complete"
                              and chat.state(view)["leaf"] != state["leaf"])
            final = chat.state(view)
            saved = {m["id"]: m for m in chat.history(view, final["topic"])}
            answer = saved[final["leaf"]]
            follow = saved[answer["parentId"]]
            require(len(saved) == 7 and all(saved[k] == v for k, v in rows.items())
                    and follow["parentId"] == state["leaf"] and body(follow) == FOLLOW and body(answer) == ANSWER,
                    "追问未沿用所选分支或原始消息已变化。")
            record(view, "sent")
        require(view.proc.returncode == 0 and RUNNER.stat().st_mtime_ns == build, "进程未正常退出或构建已变化。")
        with WebView(PURPOSE, profile=profile, port=port) as reopened:
            chat.ready(reopened, server)
            old.wait_text(reopened, ANSWER, "body")
            require(reopened.proc.pid != view.proc.pid and chat.state(reopened) == final and
                    {m["id"]: m for m in chat.history(reopened, final["topic"])} == saved,
                    "重开后的分支、消息或 DOCX 原件发生变化。")
            record(reopened, "reopened")
            preview_ok = file_preview(reopened, output)
        require(reopened.proc.returncode == 0 and RUNNER.stat().st_mtime_ns == build, "重开进程异常或构建已变化。")
        report["oldFiles"] = old.compare_files(profile, before)
        wire = chat.wire(server)
        require(wire["requests"] == 1 and not wire["failures"] and wire["events"][0]["sent"],
                "请求内容不匹配、重复发送或未能完成。")
        report["passed"] = True
        require(preview_ok, "文件库预览未通过，请检查 file-preview.json。")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--run", action="store_true")
    if parser.parse_args().check:
        check()
    else:
        output = CONTEXT / "rs-notes/renderer" / f"web-legacy-docx-{time.time_ns()}"
        require(output.resolve() == output, "证据目录不能经过链接。")
        output.mkdir(parents=True)
        print(output, flush=True)
        report = dict(passed=False)
        with loopback(0) as server:
            try:
                run(server, output, report)
            finally:
                report["wire"] = chat.wire(server)
                (output / "result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2))
