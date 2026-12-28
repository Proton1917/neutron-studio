"""只读取 2.3.5 基准，按本次签名包分目录保存新入口的证据。"""

from contextlib import closing
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

import frame_check

from driver import Driver, EXE, Missing, verify_sample
from electron import model_id
from report import capture, render
from sample import ASTRA, CONTEXT, FLASH, HELPER, ROOT, TIME, topics
from seed import isolated, seed_rs
from states import live_states, states
from stdio import ENDPOINT, SERVICE, config

AX_FIXTURES = Path(__file__).resolve().parent / "fixtures"
REFERENCE = CONTEXT / "rs-notes/compare"
RESULTS = CONTEXT / "rs-notes/renderer"
ENTRY = "src/renderer/windows/main/entryPoint.tsx"
HOME = ("AXButton=打开全局搜索", "AXButton=设置", "AXButton=发送")
SIDEBAR = ("=隐藏侧边栏", "=显示侧边栏")
IDS = {key: tid for key, tid, *_ in topics()}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def manifest():
    cases = [*states(None), *live_states(None)]
    path = REFERENCE / "states.json"
    if not path.exists():
        return cases
    original = json.loads(path.read_text())
    require(len(original) == len(cases) and all(
        all(a.get(k) == b[k] for k in ("slug", "viewport", "theme", "input"))
        for a, b in zip(original, cases)), "清单与 2.3.5 基准不一致。")
    return original


def library_rows(sample):
    def iso(stamp):
        return datetime.fromtimestamp(stamp / 1000, timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")

    # 和 2.3.5 的 electron.populate 一致。消息中的历史模型不会替当前话题选定模型。
    settings = dict(temperature=1, enableTemperature=False, topP=1, enableTopP=False, streamOutput=True,
                    reasoning_effort="default", mcpMode="manual", maxToolCalls=100, enableMaxToolCalls=True,
                    enableWebSearch=False, enableGenerateImage=False, customParameters=[])
    for i, (aid, emoji, model) in enumerate((("default", "⚫", None), (HELPER, "📐", model_id(FLASH)))):
        yield "assistant:" + aid, dict(emoji=emoji, description="", modelId=model, groupId=None,
                                        settings=settings, mcpServerIds=[], knowledgeBaseIds=[],
                                        orderKey=f"a{i}", updatedAt=iso(TIME - 86400000 + i * 1000))
    for index, (key, tid, _, start, rows) in enumerate(sample):
        yield "topic:" + tid, dict(modelId=model_id(ASTRA if key == "attachments" else FLASH),
                                   isNameManuallyEdited=True, orderKey="a" + "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[index],
                                   createdAt=iso(start), updatedAt=iso(rows[-1]["createdAt"] if rows else start))


def prepare(directory, theme, replay=False):
    folder = isolated(directory)
    require(not folder.exists() and not folder.is_relative_to(REFERENCE) and not folder.is_relative_to(RESULTS),
            "仅在证据目录之外的新目录内准备公开样本。")
    local = dict(id=str(uuid4()), name="rs-compare", model="rs-compare", protocol="chat",
                 endpoint="http://127.0.0.1:18936/v1", tools=True, maxToolRounds=100) if replay else None
    sample = [] if replay else list(topics())
    seed_rs(folder, sample, local)
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA foreign_keys=ON")
        for version in range(1 if replay else 2, 5):
            sql = ROOT / f"rs/core/src/store/{version:03d}.sql"
            db.executescript(f"BEGIN;\n{sql.read_text()}\nPRAGMA user_version={version};\nCOMMIT;")
        db.execute("PRAGMA application_id=0x4e535253")
        db.executemany("INSERT INTO records(scope,key,value) VALUES (?,?,?)", [
            ("preferences", "app.language", json.dumps("zh-CN")),
            ("preferences", "app.zoom_factor", "1"),
            ("preferences", "ui.theme_mode", json.dumps(theme)),
            ("cache", "ui.chat.last_used_assistant_id", json.dumps("default" if replay else HELPER)),
        ])
        if replay:
            db.execute("INSERT INTO records VALUES ('preferences','topic.naming.enabled','false')")
        else:
            db.executemany("INSERT INTO records VALUES ('library',?,?)",
                           [(key, json.dumps(value)) for key, value in library_rows(sample)])


def profile():
    verify_sample()
    folder = Path(os.environ["NEUTRON_RS_DATA_DIR"])
    require(not (folder / "settings.json").exists(), "仅允许未经模型配置的独立展示资料。")
    servers = config()
    require(not servers or len(servers) == 1 and servers[0]["config"]["name"] == SERVICE
            and servers[0]["config"]["endpoint"] == ENDPOINT, "发现非公开算术样本的 MCP 服务。")
    return folder / "neutron.sqlite3"


def snapshot(path, replay=False):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        row = db.execute("""SELECT t.id, t.active_leaf_id FROM selection s
                            JOIN topic t ON t.id=s.topic_id""").fetchone()
        require(row and (replay or row[0] in IDS.values()), "当前未选中公开样本话题。")
        model = db.execute("SELECT json_extract(value,'$.modelId') FROM records WHERE scope='library' AND key=?",
                           ("topic:" + row[0],)).fetchone()
        preferences = {k: json.loads(v) for k, v in db.execute("""
            SELECT key,value FROM records WHERE scope='preferences' AND key IN
            ('ui.theme_mode','app.language','app.zoom_factor','chat.code.collapsible','chat.code.execution.enabled')
        """)}
    return dict(topic=row[0], leaf=row[1], modelId=model and model[0], preferences=preferences)


def directory(build):
    path = RESULTS / str(build)
    require(type(build) is int and build > 0 and (path / "rs").resolve() == path / "rs",
            "新版证据目录必须在本工作树内，且不得经过符号链接。")
    return path


def check_report(build, items):
    folder = directory(build)
    by_slug = {s["slug"]: s for s in items}
    for file in (folder / "rs").glob("*"):
        if file.suffix not in {".json", ".png"}:
            continue
        require(file.stem in by_slug and file.resolve() == file and file.stat().st_nlink == 1,
                f"{file.name} 不属于本次独立采集。")
        item = by_slug[file.stem]
        meta = file.with_suffix(".json")
        require(meta.is_file() and meta.resolve() == meta, f"{file.name} 缺少独立采集记录。")
        if file.suffix != ".json":
            continue
        info = json.loads(meta.read_text())
        controls = info.get("entryControls", [])
        require(info.get("entry") == ENTRY and info.get("executableMtimeNs") == build and
                info.get("pid", 0) > 0 and info.get("window", 0) > 0 and
                any(line.startswith("AXButton ") and '"打开全局搜索"' in line for line in controls) and
                any("侧边栏" in line for line in controls) and
                all(info.get(k) == item[k] for k in ("viewport", "theme", "input")) and
                (info.get("onscreen") is True or info.get("comparable") is False),
                f"{file.name} 与新版入口、签名包或采集条件不符。")
        image = capture(folder, item, "rs")
        require("size" in image and image.get("error") in (None, "采集记录指定仅供参考"),
                f"{file.name} 截图缺失或尺寸错误。")


def report(build, items):
    folder = directory(build)
    check_report(build, items)
    require(any((folder / "rs").glob("*.png")), "本版尚无窗口截图。")
    manifest = folder / "states.json"
    if manifest.exists():
        require(manifest.resolve() == manifest and json.loads(manifest.read_text()) == items, "清单与基准不符。")
    else:
        with manifest.open("x", encoding="utf-8") as out:
            json.dump(items, out, ensure_ascii=False, indent=2)
    render(folder, reference=REFERENCE)


class Renderer(Driver):
    def __init__(self, pid, *, inspect=False, replay=None, settings_before=None):
        require(pid > 0 and os.getenv("NEUTRON_RS_BACKGROUND") == "1", "请指定已在后台运行的隔离 PID。")
        if settings_before is not None:
            require(replay is None, "设置验证不能混用回放资料。")
            from settings_flows import checked_profile
            self.db = checked_profile(settings_before)
        else:
            self.db = replay or profile()
        self.replay = replay is not None
        require(EXE.is_file() and EXE.resolve() == EXE, "未找到本工作树的签名发布包。")
        self.build = EXE.stat().st_mtime_ns
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--deep",
                        '-R=anchor apple generic and identifier "com.proton1917.neutronstudio.rs"',
                        EXE.parents[2]], check=True)
        self.pid, self.tree, self.actions = str(pid), "", []
        self.folder = directory(self.build)
        if inspect:
            self.wait("AXWebArea", timeout=12)
            return
        required = HOME[:2] if self.replay else HOME
        self.wait(*required, condition=lambda: any(self.has(s) for s in SIDEBAR), timeout=12)
        self.entry_controls = [next(self.lines(k)) for k in required] + [next(self.lines(s)) for s in SIDEBAR if self.has(s)]
        self.window = None
        print("本次构建", self.build, self.folder, flush=True)

    def ax(self, action, *args, text=None):
        require(not self.replay or action in ("tree", "capture"), "回放观察不发送任何窗口事件。")
        if action == "menu":
            require(args in (("旧版资料与导入…",), ("重命名话题…",), ("文件库",), ("快捷助手…",)), "不支持的展示菜单。")
        else:
            require(action in ("tree", "capture", "resize", "press", "hover", "hover-title", "scroll",
                               "escape", "set", "replace", "increment", "decrement", "focus", "rename-topic",
                               "select", "choose", "check-fixtures", "pick-fixtures"), "该动作不在对照流程中。")
        value = super().ax(action, *args, text=text)
        if action not in ("tree", "capture"):
            self.actions.append([action, *args, *([text] if text is not None else [])])
        return value

    def state(self):
        return snapshot(self.db, self.replay)

    def take(self, item, *markers, topic=None, absent=(), note="", verify=None, verify_image=None, visible=()):
        def ready():
            state = self.state()
            prefs = state["preferences"]
            require(prefs.get("ui.theme_mode") == item["theme"] and prefs.get("app.zoom_factor", 1) == 1,
                    "实际主题或缩放与当前对照条件不符。")
            if topic and state["topic"] != IDS[topic]:
                raise Missing("当前话题与样本不符。")
            if verify:
                state["detail"] = verify()
                require(state["detail"] is not None, "未核对到期望的状态。")
            return state

        slug = item["slug"]
        self.wait(*markers, absent=absent)
        state = ready()
        time.sleep(.35)
        output = self.folder / "rs"
        output.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=self.folder) as work:
            image = Path(work) / (slug + ".png")
            try:
                info = frame_check.capture(self, item, image, lambda path: json.loads(self.ax("capture", path)),
                                           visible, verify_image)
            except Missing:
                if image.is_file():
                    failed = self.folder / f"frame-unconfirmed-{time.time_ns()}"
                    failed.mkdir()
                    image.replace(failed / image.name)
                    (failed / (slug + ".ax")).write_text(self.tree)
                raise
            require(self.window in (None, info["window"]), "应用窗口已变化。")
            self.window = info["window"]
            self.wait(*markers, absent=absent, timeout=0)
            require(state == ready(), "截图期间话题、回答或设置已变化。")
            info["controls"] = [next(self.lines(marker)) for marker in markers]
            info.update(entry=ENTRY, entryControls=self.entry_controls, executableMtimeNs=self.build,
                        actions=self.actions, observed=state, input=item["input"], theme=item["theme"],
                        note=f"2.3.5 React · WKWebView · PID {self.pid}。{note}")
            meta = image.with_suffix(".json")
            meta.write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
            image.replace(output / image.name)
            meta.replace(output / meta.name)
        self.actions.clear()
        print(slug, note, flush=True)
