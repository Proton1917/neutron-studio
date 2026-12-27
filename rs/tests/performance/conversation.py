"""Warm-up and long-thread inputs for the original 2.3.5 renderer running on RS."""

from contextlib import closing, contextmanager
from http.server import HTTPServer
import json
from pathlib import Path
import re
import sqlite3
import sys
from threading import Lock, Thread
import time

from replay import HOST, PORT, OneShot, Reply

TESTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TESTS / "compare/fixtures"))
from sample import thread

SETTINGS = {"app.language": "zh-CN", "ui.theme_mode": "light", "app.zoom_factor": 1, "topic.naming.enabled": False}
TURNS = [(row["role"], row["segments"][0]["text"]) for row in thread("long", "benchmark", 0)]
LAST = len(TURNS) // 2


def prepare_database(profile, model):
    # Match renderer/evidence.py --seed-replay, with the tool-free rs-perf endpoint instead.
    db_path = profile / "neutron.sqlite3"
    db_path.touch(exist_ok=False)
    with closing(sqlite3.connect(db_path)) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA foreign_keys=ON")
        for version, script in enumerate(sorted((TESTS.parent / "core/src/store").glob("[0-9][0-9][0-9].sql")), 1):
            if int(script.stem) != version:
                raise ValueError("RS 数据库迁移序号不连续")
            db.executescript(f"BEGIN;\n{script.read_text()}\nPRAGMA user_version={version};\nCOMMIT;")
        db.execute("PRAGMA application_id=0x4e535253")
        db.executemany("INSERT INTO records(scope,key,value) VALUES ('preferences',?,?)",
                       [(key, json.dumps(value)) for key, value in SETTINGS.items()])
        db.execute("INSERT INTO records VALUES ('cache','ui.chat.last_used_assistant_id','\"default\"')")
        value = json.dumps({"modelId": "rs-" + model["id"] + "::rs-perf"})
        db.executemany("INSERT INTO records VALUES ('library',?,?)",
                       [(key + ":default", value) for key in ("topic", "assistant")])


@contextmanager
def database(profile):
    path = profile / "neutron.sqlite3"
    if not path.is_file() or path.resolve() != path or path.stat().st_nlink != 1:
        raise ValueError("资料目录不符")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1)) as db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("BEGIN")
        yield db


def selected(profile):
    with database(profile) as db:
        row = db.execute("""SELECT t.id, t.title, t.active_leaf_id, count(m.id)
            FROM selection s JOIN topic t ON s.topic_id=t.id LEFT JOIN message m ON m.topic_id=t.id
            WHERE t.assistant_id='default' AND t.archived=0 GROUP BY t.id""").fetchone()
        if not row:
            raise RuntimeError("没有选中默认助手的公开测试话题")
        return row


def check_settings(profile):
    path = profile / "settings.json"
    if path.resolve() != path or path.stat().st_nlink != 1:
        raise ValueError("隔离设置不可通过链接")
    settings = json.loads(path.read_text())
    model, = settings["models"]
    expected = dict(id=model["id"], name="rs-perf", model="rs-perf", protocol="chat",
                    endpoint=f"http://{HOST}:{PORT}/v1", tools=False, maxToolRounds=100)
    if settings != dict(defaultModel=model["id"], models=[expected], proxy=""):
        raise ValueError("仅接受不带工具、直连本机回放的 rs-perf 配置")
    with database(profile) as db:
        values = {k: json.loads(v) for k, v in db.execute(
            "SELECT key,value FROM records WHERE scope='preferences' AND key IN (?,?,?,?)", tuple(SETTINGS))}
        if values != SETTINGS or db.execute("SELECT prompt FROM assistant WHERE id='default'").fetchone() != ("",):
            raise RuntimeError("模型、助手、语言、主题或缩放条件已变更")
    return values


def wait_for(ax, *, empty=False, ready=False, timeout=12):
    end = time.monotonic() + timeout
    while True:
        tree = ax("tree")
        matches = re.findall(r'^\s*AXButton "发送".*$', tree, re.M)
        if (len(matches) == 1 and len(re.findall(r'^\s*AXTextArea\b', tree, re.M)) == 1
                and (not ready or "[不可用]" not in matches[0])
                and (not empty or ("RS235DONE" not in tree and 'AXButton "重新生成"' not in tree
                                   and "[不可用]" in matches[0]))):
            return tree
        if time.monotonic() >= end:
            raise RuntimeError("等待原版输入框或发送状态超时")
        time.sleep(.08)


def draft(ax, text, *, new=False):
    if new:
        ax("press", "AXButton=新对话")
        time.sleep(.65)
    tree = wait_for(ax, empty=new)
    if not re.search(r'^\s*AXButton "发送".*\[不可用\]', tree, re.M):
        raise RuntimeError("已有可发送的草稿，停止操作")
    ax("set", "AXTextArea", "-", text=text)
    wait_for(ax, ready=True)


def stored_turns(profile, topic):
    with database(profile) as db:
        result = []
        for row, in db.execute("SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (topic,)):
            m = json.loads(row)
            if m["status"] != "complete" or (m["role"] == "assistant" and
                    (m["model"]["model"] != "rs-perf" or m["model"]["endpoint"] != f"http://{HOST}:{PORT}/v1")):
                raise RuntimeError("保存的回答状态或路由有误")
            result.append((m["role"], "".join(s["text"] for s in m["segments"] if s["kind"] == "text")))
        return result


class LongReplay:
    def __init__(self):
        self.turn = 0
        self.failed = False

    def prepare(self, protocol, headers, body):
        messages = body.get("messages", [])
        expected = TURNS[:2 * self.turn + 1]
        if (self.failed or self.turn >= LAST or protocol != "chat" or body.get("model") != "rs-perf"
                or body.get("stream") is not True or body.get("tools") or not isinstance(messages, list)
                or len(messages) != len(expected) or not all(
                    isinstance(m, dict) and m.get("role") == role and
                    m.get("content") in (text, [dict(type="text", text=text)])
                    for m, (role, text) in zip(messages, expected))):
            self.failed = True
            return False, Reply("invalid", http=422), {}
        return True, Reply("answer", TURNS[self.turn * 2 + 1][1]), dict(
            usage=dict(input=64, output=40, cached=0, reasoning=3))

    def finish(self, accepted, sent):
        if not accepted or not sent:
            self.failed = True
        else:
            self.turn += 1


def build_long(profile, ax):
    # Do this after the last measured warm request. Never write SQLite underneath a running renderer.
    check_settings(profile)
    session = LongReplay()
    with HTTPServer((HOST, PORT), OneShot) as service:
        service.lock, service.session, service.whole = Lock(), session, True
        worker = Thread(target=service.serve_forever)
        worker.start()
        try:
            for n in range(1, LAST + 1):
                draft(ax, TURNS[2 * n - 2][1], new=n == 1)
                ax("press", "AXButton=发送")
                end = time.monotonic() + 12
                while True:
                    topic, _, _, count = selected(profile)
                    if session.failed:
                        raise RuntimeError(f"长对话第 {n} 轮回放未完成或历史不匹配")
                    if session.turn == n and count == n * 2:
                        tree = wait_for(ax)
                        if f'AXButton "跳转到第 {n} 轮对话"' in tree or f'第 {n} 轮。求前' in tree:
                            break
                    if time.monotonic() > end:
                        raise RuntimeError(f"长对话第 {n} 轮未到达保存及显示终点")
                    time.sleep(.08)
                if n % 8 == 0:
                    print(f"本机长对话 {n}/{LAST}", flush=True)
        finally:
            service.shutdown()
            worker.join()
    if session.turn != LAST or session.failed or stored_turns(profile, topic) != TURNS:
        raise RuntimeError("长话题逐条回读不符")
    return topic


def topic_rows(tree):
    rows = []
    for line in tree.splitlines():
        match = re.match(r'\s*AXStaticText ("(?:[^"\\]|\\.)* 归档")', line)
        if match:
            label = json.loads(match[1])
            ordinal = 1 + sum(name == label for name, _, _ in rows)
            rows.append((label, ordinal, "[已选]" in line))
    if len(rows) < 2 or sum(r[2] for r in rows) != 1:
        raise RuntimeError("无法确认长短话题的当前选择")
    return rows
