"""向已由 2.3.5 首次启动并完成生产迁移的隔离资料写入合成内容。"""

import json
import sqlite3
import subprocess
from base64 import b64decode
from contextlib import closing
from time import time_ns

from sample import ASTRA, FLASH, HELPER, MODELS, PROMPT, TIME, uid

PROVIDERS = dict(openRouter="openrouter", deepSeek="deepseek", responses="openai", anthropic="anthropic", xai="grok")
STATUS = dict(complete="success", stopped="paused", error="error")


def encode(value):
    return json.dumps(value, ensure_ascii=False) if value is not None else None


def model_id(model):
    return PROVIDERS[model["protocol"]] + "::" + model["model"] if model else None


def preferences(db, theme, model):
    for key, value in (("app.language", "zh-CN"), ("ui.theme_mode", theme),
                       ("chat.default_model_id", model)):
        if db.execute("UPDATE preference SET value=? WHERE scope='default' AND key=?", (encode(value), key)).rowcount != 1:
            raise ValueError("旧版尚未完成偏好设置初始化。")


def configure_local(db, theme, local):
    # LM Studio uses the OpenAI-compatible adapter and supports empty credentials.
    endpoint = "openai-chat-completions"
    model = local["model"]
    key = "lmstudio::" + model
    route = {endpoint: dict(baseUrl=local["endpoint"], dialect=dict(streamOptions=True))}
    prefs = "manual" if local["tools"] else "disabled"
    features = ["reasoning", "function-call"] if local["tools"] else []
    preferences(db, theme, key)
    db.execute("UPDATE preference SET value='false' WHERE scope='default' AND key='topic.naming.enabled'")
    db.execute("""UPDATE user_provider SET is_enabled=1,endpoint_configs=?,default_chat_endpoint=?
                  WHERE provider_id='lmstudio'""", (encode(route), endpoint))
    db.execute("""INSERT INTO user_model(id,provider_id,model_id,name,capabilities,endpoint_types,
                  supports_streaming,order_key,created_at,updated_at)
                  VALUES(?,'lmstudio',?,?,?,?,1,'a0',?,?)""",
               (key, model, model, encode(features), encode([endpoint]), TIME, TIME))
    db.execute("""UPDATE assistant SET name='默认助手',model_id=?,settings=json_set(settings,'$.mcpMode',?)""",
               (key, prefs))
    db.execute("UPDATE topic SET model_id=?", (key,))


def configure(db, theme):
    preferences(db, theme, model_id(FLASH))
    for i, model in enumerate(MODELS):
        provider = PROVIDERS[model["protocol"]]
        capabilities = ["function-call", "reasoning", "image-recognition"]
        if model["pdf"]:
            capabilities.append("file-input")
        db.execute("UPDATE user_provider SET is_enabled=1 WHERE provider_id=?", (provider,))
        db.execute("""INSERT INTO user_model(id,provider_id,model_id,name,capabilities,input_modalities,
                      context_window,supports_streaming,order_key,created_at,updated_at)
                      VALUES(?,?,?,?,?,?,?,1,?,?,?)""",
                   (model_id(model), provider, model["model"], model["name"], encode(capabilities),
                    encode(["text", "image"]), model["contextWindow"], f"a{i}", TIME, TIME))
    db.execute("UPDATE assistant SET name='默认助手',created_at=?,updated_at=?", (TIME - 86400000,) * 2)
    db.execute("""INSERT INTO assistant(id,name,prompt,emoji,model_id,settings,order_key,created_at,updated_at)
                  SELECT ?,'数学家',?,'📐',?,settings,'a1',?,? FROM assistant""",
               (HELPER, PROMPT, model_id(FLASH), TIME - 86300000, TIME - 86300000))


def parts(row):
    for p in row["segments"]:
        if p["kind"] == "tool":
            call = p["call"]
            tool = dict(type="dynamic-tool", toolCallId=call["id"], toolName=call["name"],
                        input=call["arguments"], providerMetadata=dict(cherry=dict(
                            tool=dict(type="mcp", serverId="python", serverName="Python"))))
            if p["approved"]:
                yield dict(tool, state="output-available", output=p["result"])
            else:
                yield dict(tool, state="output-denied",
                           approval=dict(id="approval-" + call["id"], approved=False, reason=p["result"]))
        else:
            yield dict(type="reasoning" if p["kind"] == "thinking" else "text", text=p["text"], state="done")
    if row["error"]:
        yield dict(type="data-error", data=dict(message=row["error"]))


def message(db, tid, root, row, files, created):
    stamp, model, usage = row["createdAt"], row["model"], row["usage"]
    snapshot = stats = None
    data = dict(parts=list(parts(row)))
    if model:
        snapshot = dict(id=HELPER, name="数学家", emoji="📐",
                        model=dict(id=model["model"], name=model["name"], provider=PROVIDERS[model["protocol"]]))
    if usage["input"]:
        stats = dict(inputTokens=usage["input"], outputTokens=usage["output"],
                     totalTokens=usage["input"] + usage["output"],
                     inputTokenDetails=dict(cacheReadTokens=usage["cached"]),
                     outputTokenDetails=dict(reasoningTokens=usage["reasoning"]))
    for i, item in enumerate(row["attachments"]):
        name = files / item["name"]
        entry = uid(50000 + i)
        target = files / (entry + name.suffix)
        content = item["data"].encode() if item["mime"] == "text/plain" else b64decode(item["data"])
        with target.open("xb") as file:
            created.append(target)
            file.write(content)
        db.execute("""INSERT INTO file_entry(id,origin,name,ext,size,cleanup_policy,created_at,updated_at)
                      VALUES(?,'internal',?,?,?,'delete_when_unreferenced',?,?)""",
                   (entry, name.stem, name.suffix[1:], len(content), stamp, stamp))
        data["parts"].append(dict(type="file", mediaType=item["mime"], filename=name.name, url=target.as_uri(),
                                  providerMetadata=dict(cherry=dict(fileEntryId=entry, fileTokenSourceId=uid(51000+i)))))
    db.execute("""INSERT INTO message(id,parent_id,topic_id,role,data,status,siblings_group_id,model_id,
                  message_snapshot,stats,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)""",
               (row["id"], row["parentId"] or root, tid, row["role"], encode(data), STATUS[row["status"]],
                int(row["groupId"] is not None), model_id(model), encode(snapshot), encode(stats), stamp, stamp))
    for i in range(len(row["attachments"])):
        db.execute("""INSERT INTO chat_message_file_ref(id,file_entry_id,source_id,role,created_at,updated_at)
                      VALUES(?,?,?,'attachment',?,?)""", (uid(52000+i), uid(50000+i), row["id"], stamp, stamp))


def populate(db, data, theme, files, created, local):
    # Reuse the first topic's id so a remembered empty tab opens the same question.
    first = db.execute("""SELECT topic.id,message.id FROM topic JOIN message ON topic.id=message.topic_id
                           WHERE topic.name='' AND message.role='root' AND topic.active_node_id IS NULL
                           AND topic.model_id IS NULL AND NOT EXISTS(SELECT 1 FROM assistant WHERE model_id IS NOT NULL)
                           AND (SELECT count(*) FROM assistant)=1 AND (SELECT count(*) FROM topic)=1
                           AND (SELECT count(*) FROM message)=1 AND (SELECT count(*) FROM file_entry)=0
                           AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='message_ai')""").fetchone()
    if not first:
        raise ValueError("需要 2.3.5 首次启动后还没有设置模型且只有一个空话题的隔离资料。")
    if local:
        configure_local(db, theme, local)
        return
    configure(db, theme)
    files.mkdir(exist_ok=True)
    for i, (key, tid, title, start, rows) in enumerate(data):
        leaf = rows[-1]["id"] if rows else None
        end = rows[-1]["createdAt"] if rows else start
        model = model_id(ASTRA if key == "attachments" else FLASH)
        if key == "math":
            tid, root = first
            db.execute("""UPDATE topic SET name=?,assistant_id=?,model_id=?,active_node_id=?,is_name_manually_edited=1,
                          last_activity_at=?,created_at=?,updated_at=? WHERE id=?""",
                       (title, HELPER, model, leaf, end, start, end, tid))
            db.execute("UPDATE message SET created_at=?,updated_at=? WHERE id=?", (start, start, root))
        else:
            root = uid(200 + i)
            db.execute("""INSERT INTO topic(id,name,is_name_manually_edited,assistant_id,model_id,active_node_id,
                          order_key,last_activity_at,created_at,updated_at,deleted_at) VALUES(?,?,1,?,?,?,?,?,?,?,?)""",
                       (tid, title, HELPER, model, leaf, "a" + "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[i],
                        end, start, end, time_ns() // 1_000_000 if key == "archive" else None))
            db.execute("""INSERT INTO message(id,parent_id,topic_id,role,data,status,created_at,updated_at)
                          VALUES(?,NULL,?,'root','{"parts":[]}','success',?,?)""", (root, tid, start, start))
        for row in rows:
            message(db, tid, root, row, files, created)
    if db.execute("PRAGMA foreign_key_check").fetchone():
        raise ValueError("旧版外键检查失败。")
    if not db.execute("SELECT 1 FROM message_fts WHERE message_fts MATCH '最少矩形数' LIMIT 1").fetchone():
        raise ValueError("旧版搜索索引缺少题面。")


def seed_old(directory, data, theme, local):
    path = directory / "Data/cherrystudio.sqlite"
    files = path.parent / "Files"
    if (path.resolve() != path or files.resolve() != files or not path.is_file() or path.stat().st_nlink != 1
            or any(p.is_symlink() or p.exists() and p.stat().st_nlink != 1
                   for p in (path.with_suffix(".sqlite" + suffix) for suffix in ("-wal", "-shm", "-journal")))):
        raise ValueError("旧版必须使用独立测试资料，不能使用链接。")
    check = subprocess.run(["/usr/sbin/lsof", "-nP", "-t", "--", str(path)], capture_output=True)
    if check.stdout or check.returncode != 1 or check.stderr:
        raise ValueError("旧版资料库正在使用，或无法确认是否关闭。")
    created = []
    try:
        with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.execute("PRAGMA foreign_keys=ON")
            db.execute("BEGIN IMMEDIATE")
            populate(db, data, theme, files, created, local)
    except BaseException:
        for target in created:
            target.unlink(missing_ok=True)
        raise
    print(path)
