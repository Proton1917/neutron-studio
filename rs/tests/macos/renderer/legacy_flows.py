"""签名窗口中的旧版只读资料验收。启动器在同一进程保留样本写入连接，直到面板刷新前。"""

import json
import os
from pathlib import Path
import sqlite3
import sys
import time
from contextlib import closing
from uuid import uuid4

if __name__ == "__main__":
    sys.dont_write_bytecode = True

import web_legacy as fixture
from evidence import CONTEXT, ENTRY, RESULTS, require

MENU = "旧版资料与导入…"
CLOSE = "AXButton=关闭旧版资料"
REFRESH = "AXButton=刷新旧资料"
WAL = "=~旧版仍有写入日志"
OWNER = "=~" + fixture.CURRENT
ORIGINAL = ("=~旧模型", "=~方格.txt", "=~最少需要", "=~共 2 条消息", "AXButton=下一分支")
ALTERNATE = ("=~请解释。", "=~已暂停", "=~共 3 条消息", "AXButton=上一分支")


def _profile(path):
    path = Path(path)
    require(path.parent == CONTEXT and path.name.startswith("renderer-probe-legacy-")
            and path.resolve() == path, "仅接受本工作树内独立的旧库合成样本。")
    return path


def _checkpoint(profile, pending):
    path = profile / fixture.OLD
    wal = path.with_suffix(".sqlite-wal")
    size = wal.stat().st_size if wal.is_file() else 0
    require((size > 0) == pending, "旧库写入日志与当前验收阶段不符。")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
        db.execute("PRAGMA temp_store=MEMORY")
        name, leaf = db.execute("""SELECT a.name,t.active_node_id FROM topic t
            JOIN assistant a ON a.id=t.assistant_id WHERE t.id='topic'""").fetchone()
        require(name == ("数学家" if pending else fixture.CURRENT) and leaf == "answer",
                "旧库已写回的助手名称或活动分支不符。")
    return dict(assistant=name, activeNodeId=leaf, walBytes=size)


def _writer(profile, db):
    path = profile / fixture.OLD
    main = next(file for _, name, file in db.execute("PRAGMA database_list") if name == "main")
    require(Path(main) == path == path.resolve() and path.stat().st_nlink == 1,
            "旧库写入连接与隔离目录不匹配。")
    require(not db.in_transaction and db.execute("SELECT count(*) FROM message").fetchone() == (102,)
            and db.execute("SELECT name FROM assistant WHERE id='assistant'").fetchone() == (fixture.CURRENT,),
            "旧库缺少已提交但尚未写回的样本。")
    return _checkpoint(profile, True)


def prepare_legacy(profile):
    """使用尚不存在的 renderer-probe-legacy-<UUID> 目录，返回尚未关闭的 WAL 写入连接。"""
    profile = _profile(profile)
    db = fixture.seed(profile)
    try:
        _writer(profile, db)
        require(not db.execute("PRAGMA foreign_key_check").fetchall(), "旧库样本的外键不完整。")
        return db
    except Exception:
        db.close()
        raise


def _current(path):
    """比较主库实际内容，避免漏掉数量不变的编辑或换分支。"""
    require(path == path.resolve() and path.stat().st_nlink == 1, "主库路径异常。")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("BEGIN")
        return {name: db.execute(sql).fetchall() for name, sql in (
            ("assistants", "SELECT * FROM assistant ORDER BY id"),
            ("topics", "SELECT * FROM topic ORDER BY id"),
            ("messages", "SELECT id,payload,searchable_text FROM message ORDER BY id"),
            ("selection", "SELECT * FROM selection"),
            ("library", "SELECT key,value FROM records WHERE scope='library' ORDER BY key"),
        )}


def _capture(ui, folder, result, name, markers, absent=()):
    ui.wait(CLOSE, REFRESH, *markers, absent=absent)
    time.sleep(.35)
    png = folder / (name + ".png")
    info = json.loads(ui.ax("capture", png))
    require(info["pid"] == int(ui.pid) and info["window"] and info["window"] == (ui.window or info["window"])
            and png.is_file() and png.stat().st_size > 0, "旧资料截图的进程或窗口不匹配。")
    ui.window = info["window"]
    ui.wait(CLOSE, REFRESH, *markers, absent=absent, timeout=0)
    require(fixture.SECRETLESS_FILE not in ui.tree and "file:///" not in ui.tree, "面板暴露了附件正文或路径。")
    info.update(entry=ENTRY, executableMtimeNs=ui.build, state=name, image=png.name,
                controls=[next(ui.lines(marker)) for marker in (CLOSE, REFRESH, *markers)],
                comparable=info.get("onscreen") is True)
    (folder / (name + ".json")).write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
    result["states"].append(name)


def _tool(ui, call, output):
    """WebKit 暴露工具的可操作摘要时，核对展开后的调用 ID 和结果。"""
    for role in ("AXDisclosureTriangle", "AXButton", "AXCheckBox"):
        target = role + "=~工具 · python"
        if ui.has(target):
            ui.press(target)
            ui.wait("=~" + call, "=~" + output)
            return ("=~" + call, "=~" + output)
    raise RuntimeError("未定位到旧版工具记录的展开控件。")


def run(ui, legacy_db):
    """只连接 Renderer 已核验的签名实例。预检通过后，本函数负责关闭样本写入连接。"""
    profile = _profile(ui.db.parent)
    require(not ui.replay and ui.db == profile / "neutron.sqlite3"
            and os.environ.get("NEUTRON_RS_DATA_DIR") == str(profile), "当前窗口未绑定旧库隔离样本。")
    initial = _writer(profile, legacy_db)
    before = _current(ui.db)
    require(len(before["messages"]) == 120 and len(before["topics"]) == 13, "主库不是公开静态样本。")
    base = ui.folder / "legacy"
    require(base.resolve() == base and base.is_relative_to(RESULTS), "证据目录必须在本工作树内且没有链接。")
    folder = base / str(time.time_ns()) if base.exists() else base
    folder.mkdir(parents=True)
    data = dict(entry=ENTRY, menu=MENU, pid=int(ui.pid), executableMtimeNs=ui.build, states=[],
                mainTopic=fixture.main_topic(profile), beforeCheckpoint=initial, oldRows=102, passed=False)
    original = fixture.image_of_files(profile)
    start = len(ui.actions)
    phase = "walFiles"
    try:
        ui.wait("AXWebArea", absent=(CLOSE,))
        ui.ax("menu", MENU)
        _capture(ui, folder, data, "01-catalog", ("=旧版资料与导入", WAL, "=~数学家", "AXButton=矩形覆盖",
                 "AXButton=已归档 · 已归档的独立话题"), (OWNER,))
        ui.press("已归档 · 已归档的独立话题")
        _capture(ui, folder, data, "02-archived", (WAL, "=~这个话题还没有消息", "AXButton=返回话题列表"))
        ui.press("返回话题列表")
        ui.wait("AXButton=矩形覆盖")
        ui.press("矩形覆盖")
        ui.wait(*ORIGINAL)
        first = _tool(ui, "call-1", "stdout")
        _capture(ui, folder, data, "03-selected", (WAL, *ORIGINAL, *first), (OWNER, "=~请解释。"))
        ui.press("下一分支")
        ui.wait(*ALTERNATE)
        other = _tool(ui, "call-2", "已取消")
        _capture(ui, folder, data, "04-other", (WAL, *ALTERNATE, *other), (OWNER, "=~旧模型"))
        data["toolDetails"] = {"call-1": bool(first), "call-2": bool(other)}
        ui.press("上一分支")
        ui.wait(*ORIGINAL, absent=("=~请解释。",))
        ui.press("下一分支")
        ui.wait(*ALTERNATE)
        data[phase] = fixture.compare_files(profile, original)

        # 只有样本写入端在这里主动写回 WAL。前后分别按文件内容、节点和修改时间核对。
        legacy_db.close()
        phase = "checkpointedFiles"
        original = fixture.image_of_files(profile)
        data["afterCheckpoint"] = _checkpoint(profile, False)
        ui.press("刷新旧资料")
        _capture(ui, folder, data, "05-refreshed", (OWNER, *ORIGINAL), (WAL, "=~请解释。"))
        ui.press("关闭旧版资料")
        ui.wait("AXWebArea", absent=(CLOSE, REFRESH))
        data[phase] = fixture.compare_files(profile, original)
        data["mainUnchanged"] = before == _current(ui.db)
        require(data["mainUnchanged"], "旧库浏览改变了主库的选择、助手、话题、消息或资料元数据。")
        data["passed"] = True
    except Exception as error:
        data["error"] = str(error)
        data["lastTree"] = ui.tree.splitlines()
        data["mainUnchanged"] = before == _current(ui.db)
        data[phase] = fixture.compare_files(profile, original)
        raise
    finally:
        legacy_db.close()
        data["actions"] = ui.actions[start:]
        (folder / "run.json").write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        print("旧资料只读验收", folder, flush=True)
    return data


def check_fixture():
    """离线验证样本的两个读阶段和写回边界。"""
    import shutil

    profile = CONTEXT / ("renderer-probe-legacy-" + uuid4().hex)
    require(not profile.exists() and profile.resolve() == profile, "样本目录已占用。")
    try:
        with closing(prepare_legacy(profile)) as db:
            new_db = profile / "neutron.sqlite3"
            initial = _current(new_db)
            files = fixture.image_of_files(profile)
            before = _writer(profile, db)
            fixture.compare_files(profile, files)
        files = fixture.image_of_files(profile)
        after = _checkpoint(profile, False)
        fixture.compare_files(profile, files)
        require(len(initial["messages"]) == 120 and initial == _current(new_db), "离线核对期间主库有变化。")
        print(json.dumps(dict(before=before, after=after, mainUnchanged=True), ensure_ascii=False))
    finally:
        if profile.is_dir() and profile.resolve() == profile:
            shutil.rmtree(profile)


if __name__ == "__main__":
    if sys.argv[1:] != ["--check"]:
        raise SystemExit("离线核对请使用 --check。")
    check_fixture()
