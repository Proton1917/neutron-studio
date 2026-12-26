"""签名 RS 真实窗口与 127.0.0.1 回放。--run 独占 18936，多个场景和主题共用一个后台实例。
--reopen 仅在明确安排重开时使用。最后一次退出并重开后逐个回查所有选中的对照话题。
--hold 中 reload 重新读取验收驱动和用例，原进程、资料、端口和模型不变。stop 仅停止当前话题的任务。
compare 可附加场景和主题，如 compare tools dark。此时只执行该子集，不重开。
先按 rs/tests/macos/README.md 编译驱动。采集输出见 .context/rs-notes/compare/rs/live-*。
"""

import argparse
from contextlib import closing, contextmanager, nullcontext
from copy import deepcopy
import importlib.util
import json
import os
from pathlib import Path
import re
import select
from shutil import copyfile
import signal
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory, mkdtemp
import threading
import time
from types import SimpleNamespace
from uuid import uuid4

sys.dont_write_bytecode = True
TESTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(TESTS / "compare/fixtures"), str(TESTS / "loopback")]

from compare_flow import GCD_QUESTION, PREFIX, TAIL
from driver import Driver, Missing, OUTPUT, THEMES
from gcd_audit import ARGS
from sample import CONTEXT, QUESTION, ROOT, THINKING
from server import Server, Session
from states import live_states
import stdio

PORT = 18936
BUNDLE = ROOT / "rs/target/release/bundle/macos/Neutron Studio RS.app"
EXE = BUNDLE / "Contents/MacOS/neutron-studio-rs"
LAUNCHER = CONTEXT / "rs-launch"
MCP_ARGS = ["-B", str(Path(__file__).resolve().with_name("gcd_audit.py")), "--audit", "rs"]
LOG = OUTPUT.parent / "rs-gcd.jsonl"
DENIED = "【本地合成】收到拒绝信息，本轮没有计算结果。"
ANSWER = "【本地合成】最大公约数为 36。"


def now():
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)


def require(ok, reason):
    if not ok:
        raise Missing(reason)


def audit_rows():
    require(LOG.resolve() == LOG and (not LOG.exists() or LOG.stat().st_nlink == 1), "计数文件不能通过链接")
    return [json.loads(line) for line in LOG.read_text().splitlines()] if LOG.exists() else []


def body(message, kind="text"):
    return "".join(s["text"] for s in message["segments"] if s["kind"] == kind)


class Live(Driver):
    process = None
    shared = False

    def __init__(self, home, server, items, *, models=None):
        super().__init__(0, items)
        self.profile = Path(home) / "profile"
        require(self.profile.is_relative_to(CONTEXT) and self.profile.resolve() == self.profile,
                "请为签名应用指定工作树 .context 内的新目录")
        self.env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=home, CFFIXED_USER_HOME=home,
                        TMPDIR=home, NEUTRON_RS_DATA_DIR=str(self.profile), NEUTRON_RS_BACKGROUND="1")
        self.server = server
        self.executable = EXE.stat()
        self.build = self.executable.st_mtime_ns
        self.models = deepcopy(models)
        self.pending = []
        self.restarted = False
        self.ax_only = os.getenv("NEUTRON_RS_AX_ONLY") == "1"
        self.offset = len(audit_rows())
        if models is None:
            subprocess.run([sys.executable, "-B", TESTS / "compare/fixtures/seed.py", "--rs", self.profile,
                            "--loopback", "--model", "rs-compare"], check=True)
            model, = json.loads((self.profile / "settings.json").read_text())["models"]
            self.models = [dict(id=model["id"], name="rs-compare", model="rs-compare", protocol="chat",
                                endpoint=f"http://127.0.0.1:{PORT}/v1", tools=True, maxToolRounds=100)]
        else:
            require(models and all(m["endpoint"] == f"http://127.0.0.1:{server.server_port}/v1" for m in models),
                    "签名验收仅允许使用本机回放服务")
            self.profile.mkdir()
            with (self.profile / "settings.json").open("x", encoding="utf-8") as file:
                json.dump(dict(models=models, defaultModel=models[0]["id"], proxy=""), file, ensure_ascii=False)
        os.environ["NEUTRON_RS_DATA_DIR"] = str(self.profile)
        os.environ["NEUTRON_RS_BACKGROUND"] = "1"

    def preflight(self):
        current = EXE.stat()
        require(EXE.resolve() == EXE and current.st_mtime_ns == self.build
                and os.path.samestat(current, self.executable), "签名包已变更，请重新采集")
        require(self.env.get("NEUTRON_RS_BACKGROUND") == "1"
                and self.env.get("NEUTRON_RS_DATA_DIR") == str(self.profile)
                and os.environ.get("NEUTRON_RS_BACKGROUND") == "1"
                and os.environ.get("NEUTRON_RS_DATA_DIR") == str(self.profile), "必须使用隔离资料和后台模式")
        path = self.profile / "settings.json"
        require(path.resolve() == path and path.is_file() and path.stat().st_nlink == 1, "设置文件不能通过链接")
        settings = json.loads(path.read_text())
        require(settings == dict(models=self.models, defaultModel=self.models[0]["id"], proxy="")
                and all(m["endpoint"] == f"http://127.0.0.1:{self.server.server_port}/v1" for m in self.models),
                "隔离回放模型或代理已变更")

    def launch(self, *, offline=False):
        require(not self.shared and self.process is None, "复用中的窗口不能再次启动")
        self.preflight()
        self.started = now()
        self.action_name = "启动签名应用"
        self.pid = ""
        self.offline = offline
        if offline:
            # Launch Services 不会继承调用方的 sandbox-exec，仅用于单独安排的断网冷启。
            self.process = subprocess.Popen(["/usr/bin/sandbox-exec", "-p",
                '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))', EXE], env=self.env)
            self.pid = str(self.process.pid)
        else:
            self.process = subprocess.Popen([LAUNCHER, "run"], env=self.env, stdout=subprocess.PIPE, text=True)
            require(select.select([self.process.stdout], [], [], 20)[0], "等待启动器返回应用 PID 超时")
            self.pid = self.process.stdout.readline().strip()
            require(self.pid.isdecimal() and int(self.pid) > 0 and int(self.pid) != self.process.pid,
                    "未收到独立的 RS 应用 PID")
        print("隔离 RS", self.pid, flush=True)
        deadline = time.monotonic() + 15
        while True:
            try:
                self.wait("AXTextArea=消息", "AXButton=设置", timeout=1)
                break
            except RuntimeError as error:
                startup = isinstance(error, Missing) or any(reason in str(error) for reason in (
                    "不能核对隔离资料库锁", "未持有指定隔离资料库锁", "未找到唯一的 RS 标准窗口", "未找到 AXMainWindow"))
                if not startup or self.process.poll() is not None or time.monotonic() > deadline:
                    raise
                time.sleep(.15)
        self.prepare()

    def close(self):
        require(not self.shared, "共享测试不能关闭实例")
        if not self.process:
            return
        process = self.process
        try:
            if process.poll() is None:
                if self.offline:
                    self.ax("menu", "退出 Neutron Studio RS")
                else:
                    # 启动器只向本次返回的 NSRunningApplication 发退出请求，后台不操作菜单栏。
                    process.terminate()
            require(process.wait(timeout=15) == 0, "未确认目标结束或观察到窗口激活")
        finally:
            if process.poll() is None and self.offline:
                process.terminate()
                process.wait(timeout=10)
            if process.stdout:
                process.stdout.close()
            self.process = None

    def as_flow(self, cls):
        require(self.process and self.process.poll() is None, "缺少运行中的隔离窗口")
        flow = cls.__new__(cls)
        flow.__dict__.update(self.__dict__, shared=True)
        flow.idle()
        return flow

    def capture_window(self, path):
        if not self.ax_only:
            info = dict(json.loads(self.ax("capture", path)), screenshot=True)
            require(info.get("pid") == int(self.pid), "截图进程与目标不符，请先按 README.md 更新 rs-ax")
            if info.get("onscreen") is False:
                info.update(note="后台离屏窗口采集，需另验屏幕显示。", comparable=False)
            return info
        tree = self.ax("tree")
        size = re.search(r"^AXWindow\b.* (\d+)×(\d+)\]", tree, re.MULTILINE)
        require(size and "AXWebArea" in tree, "未确认隔离主窗口尺寸或网页区域")
        return dict(screenshot=False, viewport=[int(size[1]), int(size[2])], axTree=tree,
                    note="仅有辅助功能控件树，尚未核对实际画面。", comparable=False)

    def click(self, name, ordinal=None):
        self.action_name = name
        args = ["AXButton=" + name] + ([ordinal] if ordinal else [])
        self.started = int(self.ax("timed-press", *args))

    def idle(self):
        self.wait("AXTextArea=消息", "AXButton=发送", absent=("AXButton=停止生成", "AXButton=停止执行"))

    def stop(self):
        self.preflight()
        self.wait("AXTextArea=消息")
        if self.has("AXButton=停止生成"):
            self.click("停止生成", len(list(self.lines("AXButton=停止生成"))))
            self.wait("AXButton=发送", absent=("AXButton=停止生成",))
        if self.has("AXButton=停止执行"):
            self.click("停止执行")
        self.idle()

    def choose_model(self, name):
        selected = "AXPopUpButton=" + name
        if not self.has(selected):
            with self.popup("选择模型", "AXTextField=搜索模型"):
                if self.has("=~并排回答将分别计费"):
                    self.action("press", "多选")
                    self.wait(absent=("=~并排回答将分别计费",))
                self.wait("=" + name)
                self.action("press", name)
                self.wait(selected, absent=("AXTextField=搜索模型",))

    def select_default(self):
        self.sidebar(True)
        if not self.has("AXButton=新建助手"):
            self.press("AXRadioButton=助手")
        self.wait("AXButton=新建助手", "AXButton=默认助手")
        if not self.has("AXButton=编辑助手: 默认助手"):
            self.press("默认助手", 1)
        self.wait("AXButton=编辑助手: 默认助手", "AXTextArea=消息")

    def send(self, question):
        if self.has("AXButton=编辑消息"):
            self.press("新对话")
        self.wait("AXTextArea=消息", "AXButton=发送", "AXWebArea=~1160×780]",
                  absent=("AXButton=编辑消息",))
        self.choose_model("rs-compare")
        self.fill("AXTextArea=消息", question)
        self.wait("AXButton=发送", condition=lambda: "[不可用]" not in next(self.lines("AXButton=发送")))
        with self.server.lock:
            case = "compare" if question == QUESTION else "compare-mcp"
            self.server.session = Session(case, self.server.session.generation + 1)
        self.click("发送")

    def saved(self):
        path = self.profile / "neutron.sqlite3"
        require(path == path.resolve() and path.stat().st_nlink == 1, "资料库不能通过链接")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            rows = db.execute("""SELECT t.active_leaf_id, m.payload FROM selection s
                              JOIN topic t ON s.topic_id=t.id JOIN message m ON t.id=m.topic_id""").fetchall()
        require(rows, "当前话题未保存消息")
        messages = {m["id"]: m for m in (json.loads(row[1]) for row in rows)}
        answer = messages[rows[0][0]]
        return answer, messages

    def select_saved(self, answer):
        path = self.profile / "neutron.sqlite3"
        topic = answer["topicId"]
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            title, = db.execute("SELECT title FROM topic WHERE id=? AND assistant_id='default'", (topic,)).fetchone()
            ids = [r[0] for r in db.execute("""SELECT id FROM topic WHERE assistant_id='default'
                       AND archived=0 AND title=? ORDER BY updated_at DESC,rowid DESC""", (title,))]
        self.press("AXRadioButton=话题")
        self.wait("AXButton=" + title, condition=lambda: len(list(self.lines("AXButton=" + title))) == len(ids))
        self.press(title, ids.index(topic) + 1)
        self.wait("AXGroup=" + title, "AXButton=重新生成",
                  condition=lambda: self.saved()[0]["id"] == answer["id"])
        self.press("AXRadioButton=助手")
        self.wait("AXButton=新建助手")

    def check(self, key, status, text, actions, phase, tool):
        with self.server.lock:
            flow = deepcopy(self.server.session.status())
        events = flow["events"]
        require(not flow["failures"] and [e["action"] for e in events] == actions,
                f"回放顺序或请求不符 {flow['counts']} {flow['failures']}")
        require(events[-1].get("phase") == phase and all(e["sent"] is True or
                e.get("phase") in {"disconnected", "thinking", "partial"} for e in events),
                "回放阶段已变化或发送未完成")
        answer, messages = self.saved()
        parent = messages[answer["parentId"]]
        pair = key in ("regenerate", "reopen")
        require(parent["role"] == "user" and body(parent) == self.items[key]["input"]
                and len(messages) == (3 if pair else 2), "问题或回答分支数不符")
        require(answer["status"] == status and body(answer) == text,
                f"已保存的状态或正文不符，状态 {answer['status']}，正文 {len(body(answer))} 字")
        record = dict(topic=answer["topicId"], question=parent["id"], answer=answer["id"],
                      status=status, branches=len(messages)-1, text=body(answer), thinking=body(answer, "thinking"),
                      usage=answer["usage"], wire=flow)
        if not tool:
            require(body(answer, "thinking").startswith("【本地合成】" + THINKING), "思考未完整保存")
            if key == "thinking":
                self.first = answer["id"]
            require((answer["id"] != self.first) == pair, "继续或重新生成未选中预期分支")
            if pair:
                first = messages[self.first]
                require(first["parentId"] == parent["id"] and body(first) == text
                        and first["status"] == "complete", "重新生成后原回答丢失")
                record.update(original=first["id"])
        else:
            segment, = [s for s in answer["segments"] if s["kind"] == "tool"]
            require(segment["call"] == self.call and segment["status"] == tool,
                    "保存的调用、参数或状态不符")
            expected = {"pending": None, "rejected": False, "running": True, "success": True}[tool]
            require(segment["approved"] is expected and (tool != "success" or segment["result"] == "36"),
                    "审批或运算结果未正确保存")
            rows = audit_rows()[self.offset:]
            calls = [r for r in rows if r["event"] != "discover"]
            expected = {"pending": [], "rejected": [], "running": ["call"], "success": ["call", "completed"]}[tool]
            require([r["event"] for r in calls] == expected and all(r["ppid"] == self.mcp_pid for r in rows)
                    and (tool != "success" or calls[-1]["result"] == 36), "工具进程、次数或结果异常")
            record.update(audit=rows, tool=segment)
        return record

    def capture(self, key, status, text, actions, *markers, phase=None, tool=None, timeout=8, previous=None):
        def verify():
            if previous is None:
                return self.check(key, status, text, actions, phase, tool)
            require(self.saved() == previous, "回读时原回答、选择、工具或原分支发生变化")
            with self.server.lock:
                require(self.server.session.status() == self.idle_wire and audit_rows() == self.idle_audit,
                        "回读期间出现额外模型请求或工具调用")
            answer, messages = previous
            return dict(answer=answer["id"], topic=answer["topicId"], question=answer["parentId"],
                        status=answer["status"], text=body(answer), usage=answer["usage"], branches=len(messages)-1,
                        tools=[part for part in answer["segments"] if part["kind"] == "tool"])

        item = self.items[key]
        targets = ("AXButton=" + THEMES[self.theme], *markers)
        deadline = time.monotonic() + timeout
        while True:
            self.wait(*targets, timeout=max(0, deadline - time.monotonic()))
            try:
                record = verify()
                break
            except Missing:
                if time.monotonic() > deadline:
                    raise
                time.sleep(.12)
        seen = now()
        output = CONTEXT / "rs-notes/ax-only" / self.pid if self.ax_only else OUTPUT
        require(output.resolve() == output and self.evidence_dir.resolve() == self.evidence_dir, "证据目录不能经过链接")
        output.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=output) as work:
            image = Path(work) / (item["slug"] + ".png")
            time.sleep(.20)
            info = self.capture_window(image)
            elapsed = (now() - self.started) // 1_000_000
            self.wait(*targets, timeout=0)
            require(record == verify(), "截图期间状态发生变化")
            require(info["viewport"] == item["viewport"], "实际窗口尺寸不符")
            note = info.get("note", "") + f"{self.action_name}后 {elapsed} 毫秒采集。"
            if previous is not None:
                info.update(restarted=self.restarted, sourcePid=self.original_pid,
                            comparable=self.restarted and info.get("comparable", True))
                note += ("已集中退出并重新启动一次。" if self.restarted else "仅在同一进程切换话题后回读，未重启应用。")
                note += "已核对原回答 ID 和保存的全部消息，未触发模型或工具。"
            elif tool:
                calls = sum(r["event"] == "call" for r in record["audit"])
                note += f"本轮实际调用 gcd 共 {calls} 次。"
            elif key in ("regenerate", "reopen"):
                note += "同一问题保留两份回答，当前为新分支。"
            self.preflight()
            if previous is None:
                info.update(wire=record.pop("wire"), audit=record.pop("audit", []))
            info.update(theme=self.theme, input=item["input"], note=note, pid=int(self.pid), executableMtimeNs=self.build,
                        action=self.action_name, seenMs=(seen-self.started)//1_000_000, captureMs=elapsed,
                        observed=record)
            meta = image.with_suffix(".json")
            meta.write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
            # 对照工具读取固定文件名。每次验收另存原始记录，避免下一次重试覆盖本次证据。
            copyfile(meta, self.evidence_dir / meta.name)
            if info["screenshot"]:
                copyfile(image, self.evidence_dir / image.name)
                image.replace(output / image.name)
            meta.replace(output / meta.name)
        self.todo.remove(key)
        print(item["slug"], note, flush=True)
        return record

    def chat(self):
        self.send(QUESTION)
        first = ["compare"]
        working = ("AXButton=停止生成", "AXButton=思考过程", "=~7 个矩形")
        self.capture("thinking", "streaming", "", first, "AXButton=正在思考", "AXButton=停止生成",
                     phase="thinking")
        self.capture("partial", "streaming", PREFIX, first, *working, phase="partial", timeout=13)
        self.click("停止生成", len(list(self.lines("AXButton=停止生成"))))
        self.capture("stop", "stopped", PREFIX, first, "AXButton=继续生成", "=~已停止", "=~7 个矩形",
                     phase="disconnected")
        self.click("继续生成")
        result = ("complete", PREFIX + TAIL)
        done = ("AXButton=重新生成", "=~一组最优排列", "AXStaticText=π", "AXStaticText=R")
        self.capture("resume", *result, first + ["answer"], *done)
        self.click("重新生成")
        branch = (*result, first + ["answer", "compare"], *done, "AXButton=上一分支", "AXButton=下一分支")
        self.capture("regenerate", *branch, phase="complete", timeout=35)
        self.pending.append((self.theme, "reopen", self.saved(), branch))

    def setup_tool(self):
        with stdio.menu(self):
            self.press("添加")
            self.wait("AXButton=发现工具和资源")
            self.fill("AXTextField=服务名称", stdio.SERVICE)
            self.fill("AXTextField=可执行文件", "/usr/bin/python3")
            self.fill("AXTextArea=启动参数（每行一个）", "\n".join(MCP_ARGS))
            self.press("发现工具和资源")
            self.wait("AXButton=gcd", stdio.RESOURCES)
            stdio.save(self)
        require(any(r["event"] == "discover" and r["ppid"] == int(self.pid)
                    for r in audit_rows()[self.offset:]), "未发现公开算术工具")

    def ask_tool(self):
        self.send(GCD_QUESTION)
        self.wait("AXButton=拒绝", "AXButton=批准执行", "=~gcd", "=~调用 ID", "=~108", "=~72")
        self.call = dict(id=f"call_{self.server.session.generation}_1", name=self.alias, arguments=ARGS)
        self.check("approval", "approval", "", ["call"], None, "pending")

    def tools(self):
        if not stdio.config():
            self.setup_tool()
        entry, = stdio.config()
        require(entry["enabled"] and entry["config"]["endpoint"] == dict(
            type="stdio", command="/usr/bin/python3", args=MCP_ARGS)
            and [(t["name"], t["enabled"]) for t in entry["tools"]] == [("gcd", True)],
            "隔离资料中未启用唯一公开算术工具")
        self.alias = entry["tools"][0]["alias"]
        self.mcp_pid = int(self.pid)
        self.offset = len(audit_rows())
        for action in ("拒绝", "批准执行"):
            self.ask_tool()
            if action == "拒绝":
                self.capture("approval", "approval", "", ["call"], "AXButton=拒绝", "AXButton=批准执行",
                             "=~gcd", "=~108", "=~72", tool="pending")
                self.click(action)
                self.capture("deny", "complete", DENIED, ["call", "refused"], "=~已拒绝",
                             "=~收到拒绝信息", tool="rejected")
            else:
                self.click(action)
                self.capture("running", "running", "", ["call"], "=~正在执行", "=~gcd", tool="running", timeout=4)
        result = ("complete", ANSWER, ["call", "answer"], "=~执行完成", "=~最大公约数为 36")
        self.capture("result", *result, tool="success")
        self.pending.append((self.theme, "tool-reopen", self.saved(),
                             (*result, "AXButton=复制执行结果", "=~已批准", "AXStaticText=36")))

    def compare(self, groups, restart):
        require(not self.restarted, "本轮已经完成唯一一次重开，不能再次开启采集")
        self.pending.clear()
        self.original_pid = int(self.pid)
        for key, action in (("thinking", self.chat), ("approval", self.tools)):
            for theme, items in groups.items():
                if key not in items:
                    continue
                self.theme, self.items, self.todo = theme, items, set(items)
                self.prepare()
                action()
        with self.server.lock:
            self.idle_wire = deepcopy(self.server.session.status())
            self.idle_audit = audit_rows()
        if restart:
            self.restarted = True
            last = self.saved()
            self.close()
            self.launch()
            require(int(self.pid) != self.original_pid and self.saved() == last, "重启后选中的回答或内容变更")
        for theme, key, previous, fields in self.pending:
            self.theme, self.items, self.todo = theme, groups[theme], {key}
            self.prepare()
            self.started = now()
            self.action_name = "重新打开话题"
            if self.saved()[0]["id"] == previous[0]["id"] and not restart:
                self.press("新对话")
                self.wait("AXButton=发送", absent=("AXButton=编辑消息",))
            self.select_saved(previous[0])
            if key == "tool-reopen":
                self.wait("AXButton=~gcd", "=~执行完成")
                self.action("press", "AXButton=~gcd")
                self.action_name += "并展开计算结果"
            self.capture(key, *fields, previous=previous)


def preflight_app():
    require(EXE.resolve() == EXE and EXE.is_file() and CONTEXT.resolve() == CONTEXT, "签名包或隔离目录路径不符")
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--deep",
                    '-R=anchor apple generic and identifier "com.proton1917.neutronstudio.rs"', BUNDLE], check=True)
    subprocess.run([CONTEXT / "rs-ax", "trust"], check=True)
    usage = subprocess.check_output([CONTEXT / "rs-ax", "--help"], text=True)
    require("timed-press" in usage and "退出 Neutron Studio RS" in usage, "请先按 README.md 重新编译 rs-ax")
    require(LAUNCHER.is_file() and LAUNCHER.resolve() == LAUNCHER, "请先按 README.md 编译 rs-launch")


@contextmanager
def loopback(port=0, scenario="text"):
    with Server(port, scenario) as server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


@contextmanager
def isolated(server, models, *, cls=Live, items=None):
    previous = {key: os.environ.get(key) for key in ("NEUTRON_RS_DATA_DIR", "NEUTRON_RS_BACKGROUND")}
    with TemporaryDirectory(prefix="rs-live-", dir=CONTEXT) as home:
        ui = cls(home, server, items or {"main": dict(theme="light", viewport=[1160, 780])}, models=models)
        try:
            ui.preflight()
            subprocess.run([LAUNCHER, "check"], env=ui.env, check=True)
            yield ui
        finally:
            try:
                ui.close()
            finally:
                for key, value in previous.items():
                    if value is None:
                        os.environ.pop(key, None)
                    else:
                        os.environ[key] = value


def prepare_suite(server, existing=None):
    sys.path.insert(0, str(TESTS / "macos"))
    import pro_flows
    import protocol_flows
    import python_flows

    routes = protocol_flows.local_models(server)
    models = [dict(id=str(uuid4()), name="rs-compare", model="rs-compare", protocol="chat",
                   endpoint=f"http://127.0.0.1:{server.server_port}/v1", tools=True, maxToolRounds=100),
              *routes.values(), *pro_flows.local_models(server)]
    require(len({m["name"] for m in models}) == len(models), "模型显示名必须唯一")
    if existing is not None:
        require(len(existing) == len(models), "模型数量已变化，无法沿用本轮资料")
        for model, configured in zip(models, existing):
            model["id"] = configured["id"]
            require(model == configured, "回放模型定义已变化，无法沿用本轮资料")
    work = {
        "python": (python_flows.PythonWindow, python_flows, {}),
        "routes": (protocol_flows.Protocols, protocol_flows, dict(models=routes)),
        "pro": (pro_flows.ProFlows, pro_flows, {}),
    }
    return models, work


def reload_suite(ui, work):
    """先在独立模块中加载，语法或配置不符时保留上一套可用驱动。"""
    ui.preflight()
    matrix = TESTS / "macos/matrix"
    paths = {name: matrix / (name + ".py") for name in ("driver", "stdio", "live")}
    if work:
        paths.update({name: matrix.parent / (name + ".py")
                      for name in ("python_flows", "protocol_flows", "pro_flows")})
    old = {name: sys.modules[name] for name in paths}
    search = sys.path[:]
    try:
        for name, path in paths.items():
            require(path.resolve() == path and Path(old[name].__file__).resolve() == path,
                    f"验收模块 {name} 不属于本工作树")
            spec = importlib.util.spec_from_file_location(name, path)
            module = importlib.util.module_from_spec(spec)
            sys.modules[name] = module
            spec.loader.exec_module(module)
        driver = sys.modules["live"]
        updated = driver.prepare_suite(ui.server, ui.models)[1] if work else {}
        for cls, module, _ in updated.values():
            require(issubclass(cls, driver.Live) and module.CASES and callable(module.run), "验收入口不完整")
        driver.Live.preflight(ui)
        runner = driver.execute
        ui.__class__ = driver.Live
        return runner, updated
    except BaseException:
        sys.modules.update(old)
        raise
    finally:
        sys.path[:] = search


@contextmanager
def record_attempt(ui, flow, name, cases):
    if not hasattr(ui, "journal"):
        base = CONTEXT / "rs-notes/signed_suite"
        require(base.resolve() == base, "验收目录不能经过链接")
        base.mkdir(exist_ok=True)
        ui.journal = Path(mkdtemp(prefix=f"{ui.pid}-", dir=base))
        ui.attempt = 0
        print("联合验收记录", ui.journal, flush=True)
    ui.attempt += 1
    stem = f"{ui.attempt:03d}-{name}"
    flow.evidence_dir = None
    if name == "compare":
        flow.evidence_dir = ui.journal / stem
        flow.evidence_dir.mkdir()
    record = dict(group=name, cases=cases, pid=int(ui.pid), executableMtimeNs=ui.build, synthetic=True,
                  axOnly=ui.ax_only, startedNs=now(), status="进行中")

    def save():
        temp = ui.journal / (stem + ".part")
        temp.write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        temp.replace(ui.journal / (stem + ".json"))

    save()
    try:
        yield
        record.update(status="自动检查通过，画面待验")
    except (KeyboardInterrupt, SystemExit):
        record.update(status="已中止")
        raise
    except Exception as error:
        record.update(status="未通过", error=f"{type(error).__name__} {error}", lastTree=flow.tree)
        if name == "compare":
            with ui.server.lock:
                record["wire"] = deepcopy(ui.server.session.status())
        raise
    finally:
        if flow.evidence_dir:
            record["evidence"] = str(flow.evidence_dir.relative_to(CONTEXT))
        record.update(endPid=int(ui.pid) if ui.pid else None, elapsedMs=(now()-record["startedNs"])//1_000_000)
        save()


def select_groups(groups, filters):
    subset = groups
    for value in filters:
        if value in THEMES:
            subset = {theme: items for theme, items in subset.items() if theme == value}
        else:
            require(value in ("chat", "tools"), "对照筛选支持 chat、tools、light 或 dark")
            subset = {theme: {key: item for key, item in items.items()
                              if (item["input"] == QUESTION) == (value == "chat")}
                      for theme, items in subset.items()}
    require(subset and all(subset.values()), "所选对照场景不在本轮范围内")
    return subset


def execute(ui, work, groups, restart, name="all", cases=None):
    require(name in {*work, "compare", "all"}, "未知验收组")
    if name == "all":
        require(not cases, "请为单组指定场景")
        for part in [*work, "compare"]:
            execute(ui, work, groups, restart, part)
        return
    ui.preflight()
    ui.idle()
    if name == "compare":
        if cases:
            groups = select_groups(groups, cases)
            restart = False
        slugs = [item["slug"] for group in groups.values() for item in group.values()]
        with record_attempt(ui, ui, name, slugs):
            ui.select_default()
            ui.idle()
            ui.compare(groups, restart)
            ui.preflight()
            ui.idle()
            require(all((ui.evidence_dir / (slug + ".json")).is_file() for slug in slugs), "缺少对照记录")
    else:
        cls, module, options = work[name]
        require(not cases or set(cases) <= set(module.CASES), "场景名与验收组不符")
        print("开始", name, ui.pid, flush=True)
        flow = ui.as_flow(cls)
        with record_attempt(ui, flow, name, list(cases or module.CASES)):
            flow.items = {"main": dict(theme="light", viewport=[1160, 780])}
            flow.theme = "light"
            flow.prepare()
            if name != "python":
                flow.select_default()
                flow.idle()
            module.run(flow, cases=cases, **options)
            ui.preflight()
            require(flow.pid == ui.pid and ui.process.poll() is None, "共享实例已变化")
            ui.idle()


def interactive(ui, work, groups, restart):
    print("隔离资料", ui.profile, flush=True)
    runner = execute
    while ui.process.poll() is None:
        print("等待命令", *work, "compare all tree ax-only reload stop quit", flush=True)
        line = sys.stdin.readline()
        if not line or line.strip() == "quit":
            return
        if not line.strip():
            continue
        name, *cases = line.split()
        try:
            if name in ("tree", "ax-only", "reload", "stop"):
                require(not cases, "此命令不接受额外参数")
            if name == "tree":
                print(ui.ax("tree"), flush=True)
            elif name == "ax-only":
                ui.ax_only = True
                print("当前会话后续仅保留辅助功能控件树及实际回放、保存记录，视觉待验。", flush=True)
            elif name == "reload":
                require(ui.ax("tree"), "未确认隔离窗口")
                runner, work = reload_suite(ui, work)
                print("已重载驱动和用例，保留原窗口", ui.pid, flush=True)
            elif name == "stop":
                ui.stop()
                print("当前话题已空闲", ui.pid, flush=True)
            else:
                runner(ui, work, groups, restart, name, cases or None)
                print("已完成", name, flush=True)
        except Exception as error:
            print("本项未通过", name, type(error).__name__, str(error), file=sys.stderr, flush=True)
            with ui.server.lock:
                print("当前回放", ui.server.session.status(), file=sys.stderr, flush=True)
    raise Missing("后台实例提前退出")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--list", action="store_true", help="只列出匹配的采集清单")
    mode.add_argument("--check", action="store_true", help="核对签名、驱动与隔离资料，不启动应用或占用端口")
    mode.add_argument("--run", action="store_true", help="采集真实窗口，覆盖所选的同名截图及记录")
    parser.add_argument("--theme", choices=THEMES)
    parser.add_argument("--group", choices=("chat", "tools"))
    parser.add_argument("--suite", choices=("compare", "all"), default="compare",
                        help="all 在同一实例先运行 Python、协议、并排和协作验收")
    parser.add_argument("--reopen", action="store_true", help="单独获准后，末尾真实重开一次核验各对照话题")
    parser.add_argument("--hold", action="store_true", help="启动后等待分组命令，读到 quit 或输入结束时退出")
    args = parser.parse_args()
    if (args.reopen or args.hold) and not args.run:
        parser.error("--reopen 和 --hold 仅能用于 --run")
    groups = {}
    for item in live_states(None):
        theme = item["theme"]
        key = item["slug"][5:].rsplit("-", 2)[0]
        groups.setdefault(theme, {})[key] = item
    groups = select_groups(groups, filter(None, (args.theme, args.group)))
    if args.list:
        for items in groups.values():
            for item in items.values():
                print(item["slug"], "chat" if item["input"] == QUESTION else "tools", item["title"])
        return
    preflight_app()
    service = nullcontext(SimpleNamespace(server_port=PORT)) if args.check else loopback(PORT, "compare")
    with service as server:
        models, work = prepare_suite(server) if args.suite == "all" else (None, {})
        with isolated(server, models) as ui:
            if args.check:
                _, work = reload_suite(ui, work)
                if work:
                    _, routes, options = work["routes"]
                    routes.check_routes(ui, routes.CASES, options["models"])
                    for name, (_, module, _) in work.items():
                        print(name, len(module.CASES), "个场景")
                print("驱动重载与隔离资料已核对，模型数量", len(ui.models), "对照项", sum(map(len, groups.values())))
                return
            try:
                ui.launch()
                if args.hold:
                    interactive(ui, work, groups, args.reopen)
                else:
                    execute(ui, work, groups, args.reopen)
            except (RuntimeError, sqlite3.Error, ValueError):
                print("当前回放", server.session.status(), file=sys.stderr)
                print("\n".join(ui.tree.splitlines()[-75:]), file=sys.stderr)
                raise


if __name__ == "__main__":
    sys.modules.setdefault("live", sys.modules[__name__])
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("本轮终止"))
    main()
