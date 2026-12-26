"""写入一组公开对照资料。旧版先用隔离空资料启动并退出，RS 指向全新目录。"""

import argparse
import json
import sqlite3
from contextlib import closing
from pathlib import Path
from uuid import uuid4

from sample import CONTEXT, HELPER, PROMPT, ROOT, TIME, originals, topics, uid


def isolated(value):
    path = Path(value).absolute()
    if not path.resolve().is_relative_to(CONTEXT) or path.resolve() != path or path == CONTEXT:
        raise argparse.ArgumentTypeError("只能使用当前工作树 .context 内的独立测试目录，不能通过符号链接。")
    return path


def searchable(row):
    items = []
    for part in row["segments"]:
        if part["kind"] == "tool":
            items.extend([part["call"]["name"], part["result"]])
        else:
            items.append(part["text"])
    return "\n".join(items + [f["name"] for f in row["attachments"]])


def seed_rs(directory, data, local):
    directory.mkdir(parents=True, exist_ok=True)
    if any(directory.iterdir()):
        raise ValueError("请先为 RS 指定一个空目录。")
    if local:
        path = directory / "settings.json"
        with path.open("x", encoding="utf-8") as output:
            json.dump(dict(defaultModel=local["id"], models=[local], proxy=""), output, indent=2)
        print(path)
        return
    path = directory / "neutron.sqlite3"
    path.touch(exist_ok=False)
    try:
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.execute("PRAGMA foreign_keys=ON")
            schema = (ROOT / "rs/core/src/store/001.sql").read_text(encoding="utf-8")
            db.executescript("BEGIN;\n" + schema)
            db.execute("PRAGMA application_id=0x4e535253")
            db.execute("PRAGMA user_version=1")
            db.execute("UPDATE assistant SET created_at=? WHERE id='default'", (TIME - 86400000,))
            db.execute("INSERT INTO assistant(id,name,prompt,created_at) VALUES(?,?,?,?)",
                       (HELPER, "数学家", PROMPT, TIME - 86300000))
            db.execute("UPDATE selection SET topic_id=NULL")
            db.execute("DELETE FROM topic WHERE id='default'")
            for key, tid, title, start, rows in data:
                leaf = rows[-1]["id"] if rows else None
                end = rows[-1]["createdAt"] if rows else start
                db.execute("INSERT INTO topic(id,assistant_id,title,archived,active_leaf_id,updated_at) "
                           "VALUES (?,?,?,?,?,?)", (tid, HELPER, title, key == "archive", leaf, end))
                db.executemany("INSERT INTO message(searchable_text,payload) VALUES(?,?)",
                               ((searchable(row), json.dumps(row, ensure_ascii=False)) for row in rows))
            db.execute("UPDATE selection SET topic_id=?", (uid(100),))
            if db.execute("PRAGMA foreign_key_check").fetchone():
                raise ValueError("RS 会话树包含无效引用。")
    except BaseException:
        path.unlink(missing_ok=True)
        raise
    print(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rs", type=isolated, help="空 NEUTRON_RS_DATA_DIR")
    parser.add_argument("--old", type=isolated, help="仅启动过一次的旧版隔离 userData")
    parser.add_argument("--files", type=isolated, help="另存相同的三份附件，以便通过窗口手动添加")
    parser.add_argument("--theme", choices=["light", "dark"], default="light", help="旧版主题。RS 请在窗口中切换。")
    ports = {18935: "rs-perf", 18936: "rs-compare"}
    parser.add_argument("--loopback", action="store_true", help="单独创建空话题本机回放资料，不加载历史会话")
    parser.add_argument("--port", type=int, choices=ports)
    parser.add_argument("--model", choices=ports.values())
    args = parser.parse_args()
    local = None
    if args.loopback:
        port = args.port or 18936
        name = ports[port]
        if (args.model and args.model != name) or not (args.rs or args.old):
            parser.error("回放需要独立资料目录，固定端口 18935 对应 rs-perf，18936 对应 rs-compare。")
        local = dict(id=str(uuid4()), name=name, model=name, protocol="chat",
                     endpoint=f"http://127.0.0.1:{port}/v1", tools=name == "rs-compare", maxToolRounds=100)
    elif args.port or args.model:
        parser.error("端口和模型仅适用于 --loopback。")
    if args.rs and (args.rs == args.files or args.rs.exists() and any(args.rs.iterdir())):
        parser.error("请为 RS 指定新建的空目录。")
    if not (args.rs or args.old or args.files):
        parser.error("请指定 --rs、--old 或 --files。")
    if args.files:
        args.files.mkdir(parents=True, exist_ok=True)
        if any(args.files.iterdir()):
            parser.error("请选择一个新目录存放三份公开附件。")
        for name, _, content in originals():
            with (args.files / name).open("xb") as file:
                file.write(content)
        print(args.files)
        if not (args.rs or args.old):
            return
    data = [] if local else list(topics())
    if args.old:
        from electron import seed_old
        seed_old(args.old, data, args.theme, local)
    if args.rs:
        seed_rs(args.rs, data, local)
    if local:
        print(local["model"], local["endpoint"])
        return
    print(f"公开合成样本，{len(data)} 个话题，{sum(len(rows) for *_, rows in data)} 条消息。")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, sqlite3.Error) as error:
        raise SystemExit(str(error)) from None
