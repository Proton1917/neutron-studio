"""签名静态样本的收尾设置检查。所有变更来自设置页，重启后只读核对。"""

from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
from uuid import uuid4

import flows
from driver import EXE, Missing, verify_sample
from electron import model_id
from evidence import HOME, directory, profile, require
from sample import FLASH, MODELS
from stdio import config

TARGET = next(row for row in MODELS if row["id"] == "claude")
DIRECT = "AXComboBox=不使用代理"
SYSTEM = "AXComboBox=系统代理"
SERIF = "AXCheckBox=使用衬线字体"
QUICK = "启用快捷助手"
SHORTCUT = "快捷助手"
THEMES = {"light": "AXCheckBox=浅色", "dark": "AXCheckBox=深色"}
EXPECTED = {
    "chat.message.font_size": 15,
    "chat.message.font": "serif",
    "feature.quick_assistant.enabled": True,
    "feature.quick_assistant.model_id": model_id(TARGET),
    "feature.translate.model_id": model_id(TARGET),
    "shortcut.quick_assistant.toggle": {"binding": ["CommandOrControl", "E"], "enabled": True},
}


def _read(path):
    require(path.resolve() == path and path.is_file() and path.stat().st_nlink == 1, "设置记录缺失或经过链接。")
    return json.loads(path.read_text())


def _write(folder, name, data):
    with (folder / (name + ".json")).open("x", encoding="utf-8") as out:
        json.dump(data, out, ensure_ascii=False, indent=2)


def _prefs(db):
    keys = (*EXPECTED, "ui.theme_mode", "feature.quick_assistant.read_clipboard_at_startup",
            "app.proxy.mode", "app.proxy.url")
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        values = {key: json.loads(raw) for key, raw in conn.execute(
            f"SELECT key,value FROM records WHERE scope='preferences' AND key IN ({','.join('?' for _ in keys)})",
            keys)}
    require(not values.get("feature.quick_assistant.read_clipboard_at_startup"), "快捷助手不能启用剪贴板读取。")
    require(not values.get("app.proxy.url") and not values.get("app.proxy.mode"), "展示样本不应有自定义代理。")
    return values


def _chats(db):
    """公开消息逐条比对，并记录所有话题的模型和活动分支。"""
    verify_sample()
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        conn.execute("BEGIN")
        return dict(
            branches=dict(conn.execute("SELECT id,active_leaf_id FROM topic")),
            models=dict(conn.execute("""SELECT key,json_extract(value,'$.modelId') FROM records
                WHERE scope='library' AND (key LIKE 'topic:%' OR key LIKE 'assistant:%')""")),
        )


def _native(db):
    values = _read(db.parent / "settings.json")
    require(set(values) == {"models", "defaultModel", "proxy"} and values["models"] == MODELS,
            "仅接受应用内置的公开模型配置。")
    return dict(defaultModel=values["defaultModel"], proxy=values["proxy"])


def _saved(db, theme):
    values = _prefs(db)
    require(theme in THEMES and values.get("ui.theme_mode") == theme and
            all(values.get(k) == v for k, v in EXPECTED.items()), "外观、快捷助手或关联模型偏好未保存。")
    native = _native(db)
    require(native == dict(defaultModel=TARGET["id"], proxy=""), "默认模型或直连模式未保存。")
    return dict(preferences=values, native=native)


def checked_profile(before):
    """只允许同一构建中本次设置检查写出的已知公开样本。"""
    db = Path(os.environ["NEUTRON_RS_DATA_DIR"]) / "neutron.sqlite3"
    chats = _chats(db)
    build = EXE.stat().st_mtime_ns
    folder = Path(before)
    require(folder.parent == directory(build) and folder.name.startswith("settings-") and not config(),
            "设置验证仅接受本次静态样本和本次构建。")
    info = _read(folder / "saved.json")
    require(info["build"] == build and info["profile"] == db.parent.name and info["pid"] > 0 and
            chats == info["chats"] and _saved(db, info["theme"]) == info["saved"],
            "重开资料、程序或已保存设置发生变化。")
    return db


def _row(ui, label, roles):
    """以详情区的行标题定位无名控件，避开左侧同名导航项。"""
    lines = [s.lstrip() for s in ui.tree.splitlines()]
    rows = [i for i, s in enumerate(lines) if s.startswith("AXStaticText ") and f'"{label}"' in s]
    if not rows:
        raise Missing(f"未见设置行 {label}")
    start = rows[-1]
    for i in range(start + 1, min(len(lines), start + 13)):
        line = lines[i]
        role = line.split()[0]
        if role in roles:
            return role, sum(s.startswith(role + " ") for s in lines[:i + 1]), line
        if role == "AXSplitter":
            break
    raise Missing(f"未找到 {label} 对应的控件。")


def _checked(ui, name):
    role, index, line = _row(ui, name, ("AXCheckBox",))
    require("[不可用]" not in line and ('"0"' in line or '"1"' in line), f"{name} 开关不可用。")
    return role, index, '"1"' in line


def _capture(ui, folder, name):
    ui.wait()
    meta = json.loads(ui.ax("capture", folder / (name + ".png")))
    require(meta["pid"] == int(ui.pid) and meta["window"] and meta["window"] == (ui.window or meta["window"])
            and meta["viewport"] == [1160, 780], "设置采集窗口或尺寸发生变化。")
    ui.window = meta["window"]
    (folder / (name + ".ax")).write_text(ui.tree)
    _write(folder, name, dict(capture=meta, actions=list(ui.actions)))
    ui.actions.clear()
    print("已采集", name, flush=True)


def _appearance(ui, folder, theme, edit):
    ui.press("外观")
    ui.wait(SERIF, THEMES[theme], "AXStaticText=消息字体大小", "AXSlider")
    if edit:
        require('"0"' in next(ui.lines(SERIF)) and '"0"' in next(ui.lines(THEMES[theme])),
                "初始字体或主题与展示样本不符。")
        ui.press(THEMES[theme])
        ui.press(SERIF)
    ui.wait(SERIF, THEMES[theme], condition=lambda: all(
        '"1"' in next(ui.lines(t)) for t in (SERIF, THEMES[theme])) and _prefs(ui.db).get("ui.theme_mode") == theme)
    _capture(ui, folder, "theme")
    role, index, line = _row(ui, "消息字体大小", ("AXSlider",))
    ui.action("scroll", role, index)
    if edit:
        require('"14"' in line, "消息字号初始值应为 14。")
        ui.action("increment", role, index)
    ui.wait("AXSlider", condition=lambda: '"15"' in _row(ui, "消息字体大小", ("AXSlider",))[2] and
            _prefs(ui.db).get("chat.message.font_size") == 15 and _prefs(ui.db).get("chat.message.font") == "serif")
    _capture(ui, folder, "font")


def _quick(ui, folder, edit):
    for tab, label, key, name in (("快捷助手", QUICK, "feature.quick_assistant.enabled", "quick"),
                                  ("快捷键", SHORTCUT, "shortcut.quick_assistant.toggle", "shortcut")):
        ui.press(tab)
        ui.wait("AXStaticText=" + label, absent=("AXStaticText=" + QUICK,) if tab == "快捷键" else ())
        role, index, enabled = _checked(ui, label)
        ui.action("scroll", role, index)
        if edit:
            require(not enabled, f"{label} 初始开关已经打开。")
            ui.action("press", role, index)
        ui.wait("AXStaticText=" + label, condition=lambda: _checked(ui, label)[2] and
                _prefs(ui.db).get(key) == EXPECTED[key])
        if tab == "快捷键":
            # 同一个页面上有多个包含 ⌘ 和 E 的绑定，只核对快捷助手这一行。
            row = ui.tree.rsplit('AXStaticText "快捷助手"', 1)[-1].split("AXCheckBox ", 1)[0]
            require("⌘" in row and "E" in row, "快捷助手一行未显示 ⌘E。")
        _capture(ui, folder, name)


def _proxy(ui, folder, edit):
    ui.press("通用")
    if edit:
        ui.wait(SYSTEM)
        ui.press(SYSTEM)
        flows.click(ui, "不使用代理")
    expected = dict(defaultModel=(FLASH if edit else TARGET)["id"], proxy="")
    ui.wait(DIRECT, condition=lambda: (ui.db.parent / "settings.json").is_file() and _native(ui.db) == expected)
    _capture(ui, folder, "proxy")


def _model(ui, folder, edit):
    ui.press("默认模型")
    roles = ("AXPopUpButton", "AXButton", "AXComboBox")
    labels = ("默认助手模型", "快速模型", "翻译模型")

    def shows(model):
        return all(model["name"] in _row(ui, label, roles)[2] for label in labels)

    ui.wait(*("AXStaticText=" + label for label in labels), condition=lambda: shows(FLASH if edit else TARGET))
    if edit:
        role, index, _ = _row(ui, "默认助手模型", roles)
        ui.action("press", role, index)
        ui.wait(flows.MODEL, "AXList", "=~" + TARGET["name"])
        ui.press(*flows.model_target(ui.tree, TARGET["name"]))

    def saved():
        values = _prefs(ui.db)
        return (shows(TARGET) and _native(ui.db)["defaultModel"] == TARGET["id"]
                and all(values.get(key) == value for key, value in EXPECTED.items()))

    ui.wait("AXStaticText=默认助手模型", absent=(flows.MODEL,), condition=saved)
    _capture(ui, folder, "model")


def _visit(ui, folder, theme, edit):
    ui.wait(*HOME)
    if not ui.has("AXWindow=~1160×780]"):
        ui.ax("resize", 1160, 780)
    ui.wait("AXWindow=~1160×780]", *HOME)
    with flows.settings(ui):
        try:
            _appearance(ui, folder, theme, edit)
            _quick(ui, folder, edit)
            _proxy(ui, folder, edit)
            _model(ui, folder, edit)
        except (Missing, ValueError, OSError, RuntimeError):
            (folder / "last-window.ax").write_text(ui.tree)
            raise
    _capture(ui, folder, "home")


def run(ui):
    require(not ui.replay and profile() == ui.db and not config(), "请在静态对照和 MCP 清理结束后检查设置。")
    original = ui.state()
    initial = original["preferences"]["ui.theme_mode"]
    require(initial in THEMES and _prefs(ui.db) == {"ui.theme_mode": initial},
            "设置已变化，请在新的静态样本中执行完整设置检查。")
    chats = _chats(ui.db)
    theme = "light" if initial == "dark" else "dark"
    folder = ui.folder / ("settings-" + uuid4().hex)
    folder.mkdir(parents=True)
    print("设置证据", folder, flush=True)
    _visit(ui, folder, theme, True)
    saved = _saved(ui.db, theme)
    state = ui.state()
    require(_chats(ui.db) == chats and all(state[k] == original[k] for k in ("topic", "leaf", "modelId")),
            "更改默认模型影响了已有对话。")
    _write(folder, "saved", dict(pid=int(ui.pid), build=ui.build, profile=ui.db.parent.name, theme=theme,
                                 original=original, selection=state, chats=chats, saved=saved))
    return folder


def verify_reopen(ui, before):
    require(not ui.replay and ui.db == checked_profile(before), "需要本轮设置验证资料。")
    info = _read(Path(before) / "saved.json")
    require(ui.build == info["build"] and int(ui.pid) != info["pid"] and ui.state() == info["selection"],
            "未在同一构建的新进程恢复原话题。")
    folder = Path(before) / "reopened"
    folder.mkdir()
    _visit(ui, folder, info["theme"], False)
    values = _saved(ui.db, info["theme"])
    require(values == info["saved"] and ui.state() == info["selection"] and _chats(ui.db) == info["chats"],
            "重开检查改变了设置或已有对话。")
    _write(folder, "verified", dict(pid=int(ui.pid), sourcePid=info["pid"], build=ui.build, saved=values))
    print("重开后已核对默认模型、代理、字号、字体、主题和快捷助手快捷键。", flush=True)
