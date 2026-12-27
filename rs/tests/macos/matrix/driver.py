"""由同工作树的 rs-ax 校验 PID、隔离资料目录与窗口。只保存公开样本的截图。"""

import json
import os
import re
import sqlite3
import subprocess
import time
from contextlib import closing, contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

from sample import CONTEXT, HELPER, PROMPT, ROOT, TOPICS, topics

OUTPUT = CONTEXT / "rs-notes/compare/rs"
EXE = ROOT / "rs/target/release/bundle/macos/Neutron Studio RS.app/Contents/MacOS/neutron-studio-rs"
THEMES = {"light": "切换到深色模式", "dark": "切换到浅色模式"}


def verify_sample():
    profile = Path(os.environ.get("NEUTRON_RS_DATA_DIR", ""))
    path = profile / "neutron.sqlite3"
    if (not profile.is_absolute() or not profile.is_relative_to(CONTEXT) or path != path.resolve()
            or not path.is_file() or path.stat().st_nlink != 1):
        raise ValueError("请用 seed.py --rs 准备 .context 下独立的 NEUTRON_RS_DATA_DIR。")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        assistants = set(db.execute("SELECT id,name,prompt FROM assistant"))
        titles = set(db.execute("SELECT id,title,assistant_id FROM topic"))
        sample = list(topics())
        if assistants != {("default", "默认助手", ""), (HELPER, "数学家", PROMPT)} or (
                titles != {(tid, title, HELPER) for _, tid, title, _, _ in sample}):
            raise ValueError("话题与助手不符，仅支持本轮公开对照样本。")
        messages = {mid: json.loads(payload) for mid, payload in db.execute("SELECT id,payload FROM message")}
        if messages != {row["id"]: row for *_, rows in sample for row in rows}:
            raise ValueError("消息、Python 代码或附件与公开样本不符。")


class Missing(RuntimeError):
    """本项尚未到达目标界面。"""


class Driver:
    def __init__(self, pid, items, *, build=None):
        self.pid = str(pid)
        self.build = build
        self.items = items
        self.todo = set(items)
        self.tree = ""
        self.theme = next(iter(items.values()))["theme"]
        if OUTPUT.resolve() != OUTPUT:
            raise ValueError("截图目录不能经过符号链接。")
        OUTPUT.mkdir(parents=True, exist_ok=True)

    def ax(self, action, *args, text=None):
        if self.build is not None and EXE.stat().st_mtime_ns != self.build:
            raise RuntimeError("验收期间签名包已变化，本轮停止。")
        cmd = [CONTEXT / "rs-ax", self.pid, action, *map(str, args)]
        # Only retry a failed lookup or screenshot. Never replay a dispatched action.
        for attempt in range(3):
            p = subprocess.run(cmd, input=text, capture_output=True, text=True, timeout=35)
            if p.returncode != 1:
                break
            reason = p.stderr.strip()
            lookup = reason.startswith(("未找到唯一的 RS 标准窗口", "RS 主窗口尚未暴露 AXWebArea", "读取控件 失败"))
            capture = action == "capture" and "could not create image from window" in reason
            if not (lookup or capture) or attempt == 2:
                break
            time.sleep(.12 * (attempt + 1))
        if p.returncode:
            if p.returncode < 0:
                raise RuntimeError(f"rs-ax {action} 收到信号 {-p.returncode}，操作是否生效需重新核对。")
            message = p.stderr.strip()
            if action == "tree" and any(part in message for part in (
                "主窗口尚未暴露 AXWebArea", "未找到唯一的 RS 标准窗口", "AX 错误 -25202", "AX 错误 -25204"
            )):
                return ""
            if action in ("hover", "hover-title") and "系统未允许发送事件" in message:
                raise Missing("系统未允许向目标发送悬停事件，未申请新权限。")
            if action in ("press", "focus", "hover", "hover-title", "choose", "replace", "set", "scroll") and (
                    "匹配到" in message or "控件不可用" in message or "AX 错误" in message or "回读" in message):
                raise Missing(f"{action} {args[0] if args else ''}，{message}")
            raise RuntimeError(f"rs-ax {action} 失败，{message}")
        return p.stdout

    def lines(self, target):
        role, _, name = target.partition("=")
        for line in self.tree.splitlines():
            line = line.lstrip()
            if role and not line.startswith(role + " "):
                continue
            if not name or (name.startswith("~") and name[1:] in line) or f'"{name}"' in line:
                yield line

    def has(self, target):
        return next(self.lines(target), None) is not None

    def wait(self, *targets, absent=(), timeout=5, condition=None):
        until = time.monotonic() + timeout
        while True:
            self.tree = self.ax("tree")
            missing = [t for t in targets if not self.has(t)]
            extra = [t for t in absent if self.has(t)]
            if self.tree and not missing and not extra and (condition is None or condition()):
                return
            if time.monotonic() >= until:
                if not self.tree:
                    raise Missing("RS 主窗口尚未暴露 AXWebArea。")
                raise Missing(f"未见 {missing}，仍有 {extra}" if missing or extra else "控件状态未就绪")
            time.sleep(.12)

    def action(self, method, target, ordinal=None, value=None):
        if "=~" in target:
            lines = list(self.lines(target))
            if len(lines) != 1:
                raise Missing(f"需要唯一匹配 {target}，找到 {len(lines)} 项")
            role, name = target.split("=~", 1)
            label = next(s for s in re.findall(r'"((?:[^"\\]|\\.)*)"', lines[0]) if name in s)
            target = (role or lines[0].split()[0]) + "=" + json.loads('"' + label + '"')
        args = [target]
        if value is not None:
            args.append("-" if method in ("set", "replace") else value)
        if ordinal:
            args.append(ordinal)
        self.ax(method, *args, text=value if method in ("set", "replace") else None)

    def press(self, label, ordinal=None):
        self.action("press", label if "=" in label else "AXButton=" + label, ordinal)

    def fill(self, field, value):
        self.action("set", field, value=value)

    def sidebar(self, show):
        def visible():
            return self.has("AXRadioButton=话题")

        if visible() != show:
            if show:
                self.press("显示侧栏")
            elif self.has("AXButton=隐藏侧栏"):
                self.press("隐藏侧栏")
            else:
                # 窄窗打开侧栏时聊天区为 inert，只有菜单可直接收起。
                self.ax("menu", "显示或隐藏侧栏")
            self.wait("AXRadioButton=话题" if show else "AXButton=显示侧栏",
                      condition=lambda: visible() == show)

    def prepare(self):
        width, height = next(iter(self.items.values()))["viewport"]
        self.narrow = width < 800
        self.wait("AXButton=搜索消息", "AXButton=设置")
        if not self.has(f"AXWindow=~{width}×{height}]"):
            self.ax("resize", width, height)
        self.wait(f"AXWindow=~{width}×{height}]", f"AXWebArea=~{width}×{height}]")
        self.sidebar(not self.narrow)
        self.wait("AXTextArea=消息", condition=lambda: any(self.has("AXButton=" + t) for t in THEMES.values()))
        if not self.has("AXButton=" + THEMES[self.theme]):
            opposite = "dark" if self.theme == "light" else "light"
            self.press(THEMES[opposite])
            self.wait("AXButton=" + THEMES[self.theme])

    def topic(self, key, *markers):
        title = TOPICS[key]
        if self.has("AXGroup=" + title) and self.has("AXTextArea=消息") and not self.has("AXButton=新建助手"):
            self.wait(*markers, timeout=12)
            return
        self.sidebar(True)
        if self.has("AXButton=新建助手"):
            self.press("AXRadioButton=话题")
        self.wait("AXButton=" + title)
        self.press(title, 1)
        self.wait("AXGroup=" + title, "AXTextArea=消息", *markers, timeout=12,
                  absent=("AXRadioButton=话题",) if self.narrow else ())

    @contextmanager
    def dialog(self, label, *markers, ordinal=None):
        self.press(label, ordinal)
        close = "返回" if label == "设置" else "关闭"
        self.wait("AXButton=" + close)
        try:
            self.wait(*markers)
            yield
        finally:
            self.press(close)
            self.wait("AXButton=搜索消息", absent=("AXButton=" + close,))

    @contextmanager
    def popup(self, label, marker):
        close = {"搜索消息": "关闭全局搜索", "选择模型": "关闭模型选择", "响应设置": "关闭响应设置"}[label]
        self.press(label if label == "搜索消息" else "AXPopUpButton=" + label)
        try:
            self.wait(marker)
            yield
        finally:
            self.wait()
            if self.has("AXButton=" + close):
                self.press(close)
            self.wait("AXTextArea=消息", absent=(marker,))

    def record_missing(self, key, reason):
        stem = OUTPUT / self.items[key]["slug"]
        if not stem.with_suffix(".png").exists():
            with TemporaryDirectory(dir=OUTPUT) as work:
                temp = Path(work) / "note.json"
                temp.write_text(json.dumps({"note": reason}, ensure_ascii=False) + "\n", encoding="utf-8")
                temp.replace(stem.with_suffix(".json"))

    def shot(self, key, note="", verify=None):
        if key not in self.todo:
            return
        item = self.items[key]
        slug = item["slug"]
        time.sleep(.25)  # 状态已核实，给 WebKit 的玻璃动效及合成留出时间。
        with TemporaryDirectory(dir=OUTPUT) as work:
            image = Path(work) / (slug + ".png")
            meta = image.with_suffix(".json")
            info = json.loads(self.ax("capture", image))
            if info.get("pid") != int(self.pid):
                raise RuntimeError("截图缺少正确的目标进程号，请核对 rs-ax 版本。")
            if info["viewport"] != item["viewport"]:
                raise Missing(f"实际尺寸 {info['viewport']} 与目标 {item['viewport']} 不符")
            if verify:
                verify(image, info)
            if info.get("onscreen") is False:
                note += "后台离屏窗口采集，需另验屏幕显示。"
                info["comparable"] = False
            info.update(theme=self.theme, input=item["input"], note=note, executableMtimeNs=self.build)
            meta.write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
            image.replace(OUTPUT / image.name)
            meta.replace(OUTPUT / meta.name)
        self.todo.remove(key)
        print(f"已采集 {slug} @{info['scale']}x", flush=True)
