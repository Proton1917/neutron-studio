"""观察正在运行的本机公开回放。不发请求，不启动服务，不发送窗口事件。"""

from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3

from evidence import require
from sample import ANSWER, CONTEXT, THINKING
from states import live_states

COMPLETE = "【本地合成】" + ANSWER
PREFIX = COMPLETE.split("R(\\pi)", 1)[0] + "R("
DENIED = "【本地合成】收到拒绝信息，本轮没有计算结果。"
RESULT = "【本地合成】最大公约数为 36。"
QUESTIONS = {row["input"] for row in live_states(None)}
STAGES = {
    "live-thinking": ("streaming", "", None, ("=~Thinking", "AXButton=暂停")),
    "live-partial": ("streaming", PREFIX, None, ("=~7 个矩形", "AXButton=暂停")),
    "live-stop": ("stopped", PREFIX, None, ("=~7 个矩形", "=~继续生成")),
    "live-resume": ("complete", COMPLETE, None, ("=~一组最优排列", "AXButton=重新生成")),
    "live-regenerate": ("complete", COMPLETE, None, ("=~一组最优排列", "=~切换分支")),
    "live-reopen": ("complete", COMPLETE, None, ("=~一组最优排列", "=~切换分支")),
    "live-approval": ("approval", "", "pending", ("=~允许", "=~拒绝", "=~gcd")),
    "live-deny": ("complete", DENIED, "rejected", ("=~收到拒绝信息",)),
    "live-running": ("running", "", "running", ("=~gcd",)),
    "live-result": ("complete", RESULT, "success", ("=~最大公约数为 36",)),
    "live-tool-reopen": ("complete", RESULT, "success", ("=~最大公约数为 36", "=~gcd", "=~36")),
}
PREVIOUS = {
    "live-partial": "live-thinking", "live-stop": "live-partial", "live-resume": "live-stop",
    "live-regenerate": "live-resume", "live-reopen": "live-regenerate", "live-deny": "live-approval",
    "live-running": "live-deny", "live-result": "live-running", "live-tool-reopen": "live-result",
}


def replay_profile():
    folder = Path(os.environ.get("NEUTRON_RS_DATA_DIR", ""))
    db = folder / "neutron.sqlite3"
    settings = folder / "settings.json"
    for path in (settings, db):
        require(path.is_absolute() and path.is_relative_to(CONTEXT) and path.resolve() == path
                and path.is_file() and path.stat().st_nlink == 1, "回放需要独立的工作树内资料。")
    config = json.loads(settings.read_text())
    models = config.get("models", [])
    require(len(models) == 1 and models[0].get("model") == "rs-compare"
            and models[0].get("protocol") == "chat" and config.get("proxy") == ""
            and models[0].get("endpoint") == "http://127.0.0.1:18936/v1"
            and models[0].get("id") == config.get("defaultModel"), "不是独立的 18936 公开回放资料。")
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        for payload, in conn.execute("SELECT payload FROM message"):
            row = json.loads(payload)
            allowed = text(row) in QUESTIONS if row["role"] == "user" else (
                row["model"]["model"] == "rs-compare" and any(
                    answer.startswith(text(row)) for answer in (COMPLETE, DENIED, RESULT)))
            require(allowed and not row.get("attachments"), "回放库含非对照消息。")
    return db


def text(message, kind="text"):
    return "".join(part["text"] for part in message["segments"] if part["kind"] == kind)


def observed(db, key, question):
    status, answer, tool, _ = STAGES[key]
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        rows = conn.execute("""SELECT t.active_leaf_id,m.payload FROM selection s JOIN topic t ON t.id=s.topic_id
                             JOIN message m ON m.topic_id=t.id""").fetchall()
    branch = key in ("live-regenerate", "live-reopen")
    if len(rows) != (3 if branch else 2):
        return
    history = {m["id"]: m for m in (json.loads(row[1]) for row in rows)}
    selected = history.get(rows[0][0])
    if not selected or selected["role"] != "assistant" or selected["status"] != status or text(selected) != answer:
        return
    parent = history.get(selected["parentId"])
    if not parent or parent["role"] != "user" or text(parent) != question:
        return
    record = dict(topic=selected["topicId"], answer=selected["id"], question=parent["id"], status=status,
                  text=answer, branches=len(rows)-1)
    if tool:
        calls = [p for p in selected["segments"] if p["kind"] == "tool"]
        if len(calls) != 1 or calls[0]["status"] != tool:
            return
        part = calls[0]
        call = part["call"]
        if (not re.search(r"(^|[-_])gcd($|[-_])", call["name"]) or call["arguments"] != {"a": 108, "b": 72, "delay": 5}
                or part["approved"] is not {"pending": None, "rejected": False}.get(tool, True)
                or tool == "success" and part["result"] != "36"):
            return
        record.update(call=call["id"], tool=tool, approved=part["approved"])
    else:
        if not text(selected, "thinking").startswith("【本地合成】" + THINKING):
            return
        if branch:
            other = next(m for mid, m in history.items() if mid not in (selected["id"], parent["id"]))
            if other["parentId"] != parent["id"] or text(other) != COMPLETE or other["status"] != "complete":
                return
            record["original"] = other["id"]
    return record


def watch(ui, cases):
    for key, item in cases.items():
        markers = STAGES[key][3]
        print("等待本机回放", item["slug"], flush=True)

        def verify():
            return observed(ui.db, key, item["input"])

        ui.wait(*markers, condition=verify, timeout=45)
        note = "已观察回放的界面、回答和 SQLite 记录。调用次数另核。"
        prior = PREVIOUS.get(key)
        if prior:
            previous = ui.folder / "rs" / (item["slug"].replace(key, prior) + ".json")
            require(previous.is_file(), f"请先采集同一轮回放的 {prior}。")
            meta = json.loads(previous.read_text())
            before = meta["observed"]["detail"]
            now = verify()
            require(now, "采集前回放状态已变化。")
            if key in ("live-reopen", "live-tool-reopen"):
                require(meta["pid"] != int(ui.pid) and before == now, "未确认更换进程后回读同一回答。")
                note += "已在新进程中回读同一回答。"
            elif key == "live-regenerate":
                require(before["answer"] == now["original"] and before["question"] == now["question"],
                        "重新生成未保留原问题和原回答。")
            elif key == "live-running":
                require(before["topic"] != now["topic"], "拒绝后应在新话题中重新提问。")
            else:
                require(all(before.get(field) == now.get(field) for field in ("topic", "question", "answer", "call")),
                        "话题、回答分支或调用 ID 已变化。")
        ui.take(item, *markers, verify=verify, note=note)
