"""2.3.5 React · Python 与 MCP。复用指定的签名应用后台 PID，不启停应用。

先设置 NEUTRON_RS_DATA_DIR 为工作树 .context 内的新目录，NEUTRON_RS_BACKGROUND=1。
--seed "$NEUTRON_RS_DATA_DIR" 创建隔离公开样本。--check 只检查资料，不启动服务或应用。
启动隔离签名实例后运行 --run PID，按需通过 --only 选择 cold、rectangle 或 gcd 等场景。
先单独执行 cold 时无需回环服务。其余场景在本机临时监听 127.0.0.1:18936。
"""

import argparse
from contextlib import closing
from copy import deepcopy
import importlib.util
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
from tempfile import mkdtemp
import time
from types import SimpleNamespace
from uuid import UUID

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "compare"), str(HERE.parent / "matrix")]
spec = importlib.util.spec_from_file_location("signed_python", HERE.parent / "python_flows.py")
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)

import evidence
import flows
import live
from electron import model_id
from live import body, require
from sample import CODE, FLASH, HELPER, PROMPT, QUESTION, topics
from seed import isolated

MODEL = dict(FLASH, endpoint=f"http://127.0.0.1:{live.PORT}/v1")
CASES = base.CASES
RUN, STOP, SEND = "AXButton=运行代码", "AXButton=停止", "AXButton=发送"
NEW = "AXButton=新对话"
ASSISTANT = "AXButton=编辑助手: 数学家"
CODE_TITLE = "请给出一个延迟计算的代码块。"
DECISIONS = {"AXButton=允许": ("允许", "允许Enter"), "AXButton=拒绝": ("拒绝", "拒绝Esc")}


def button_label(line):
    match = re.match(r'AXButton ("(?:[^"\\]|\\.)*")', line)
    return json.loads(match[1]) if match else ""


def fixture_settings(models):
    models = [MODEL] if models is None else models
    require(models and all(models[0][k] == MODEL[k] for k in ("name", "model", "protocol", "id"))
            and all(m["endpoint"] == MODEL["endpoint"] for m in models)
            and len(set(m["id"] for m in models)) == len(models),
            "首项应为 Flash，全体模型必须使用独立标识及本机 18936 回环地址")
    return dict(defaultModel=MODEL["id"], models=models, proxy="")


def seed(folder, models=None):
    cfg = fixture_settings(models)
    evidence.prepare(folder, "light")
    with (folder / "settings.json").open("x", encoding="utf-8") as stream:
        json.dump(cfg, stream, ensure_ascii=False, indent=2)
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.executemany("INSERT INTO records VALUES ('preferences',?,?)", [
            ("topic.naming.enabled", "false"), ("chat.code.execution.enabled", "true"),
            ("chat.code.execution.timeout_minutes", "2"), ("chat.code.wrappable", "false")
        ])
        db.execute("""UPDATE records SET value=json_set(value,'$.modelId',?)
                      WHERE scope='library' AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')""",
                   (model_id(MODEL),))
        db.execute("UPDATE selection SET topic_id=?", (evidence.IDS["code"],))


def check(folder, models=None):
    folder = isolated(folder)
    dbfile = folder / "neutron.sqlite3"
    settings = folder / "settings.json"
    for path in [dbfile, settings]:
        require(path.resolve() == path and path.is_file() and path.stat().st_nlink == 1, "需使用 --seed 的隔离资料")
    require(json.loads(settings.read_text()) == fixture_settings(models), "仅允许本轮 18936 回环模型和直连代理")
    with closing(sqlite3.connect(dbfile.as_uri() + "?mode=ro", uri=True)) as db:
        assistants = set(db.execute("SELECT id,name,prompt FROM assistant"))
        required = {("default", "默认助手", ""), (HELPER, "数学家", PROMPT)}
        extra = assistants - required
        require(required <= assistants and len(extra) <= 1 and
                all((name, prompt) == ("组合数学验收", "仅讨论公开组合数学样本。") and str(UUID(key)) == key
                    for key, name, prompt in extra), "助手或系统提示与公开样本不符")
        code = db.execute("SELECT payload FROM message WHERE topic_id=? ORDER BY rowid",
                          (evidence.IDS["code"],)).fetchall()
        public = next(rows for key, *_, rows in topics() if key == "code")
        require([json.loads(row[0]) for row in code] == public, "拒绝执行与公开标准库样本不符的代码")
    prefs = evidence.snapshot(dbfile, replay=True)["preferences"]
    require(prefs.get("chat.code.execution.enabled") and prefs.get("ui.theme_mode") == "light"
            and prefs.get("app.zoom_factor") == 1, "需要浅色 100% 缩放并开启 Python 代码块")
    return dbfile


class PythonWindow(base.PythonWindow):
    def __init__(self, pid, profile, models=None, *, out=None):
        self.db = check(profile, models)
        self.pid, self.profile = str(pid), profile
        self.env = {k: os.environ.get(k) for k in ("NEUTRON_RS_DATA_DIR", "NEUTRON_RS_BACKGROUND")}
        self.server = SimpleNamespace(server_port=live.PORT)
        self.models = fixture_settings(models)["models"]
        self.model = self.models[0]
        self.exe = self.executable = live.EXE.stat()
        self.original_pid, self.build = self.pid, self.exe.st_mtime_ns
        self.shared, self.ax_only, self.theme = True, os.getenv("NEUTRON_RS_AX_ONLY") == "1", "light"
        self.tree, self.stages, self.action_name = "", [], "准备"
        self.preflight()
        self.wait(*evidence.HOME, "AXTextArea", ASSISTANT, flows.PICKER, timeout=15)
        if not self.has("AXWindow=~1160×780]"):
            self.ax("resize", 1160, 780)
        self.wait("AXWindow=~1160×780]", "AXWebArea=~1160×780]")
        self.folder = evidence.directory(self.build)
        dest = self.folder / "python"
        require(dest.resolve() == dest, "证据目录不能经过链接")
        if out is None:
            dest.mkdir(parents=True, exist_ok=True)
            out = Path(mkdtemp(prefix=f"{pid}-", dir=dest))
        require(out.resolve() == out and out.is_relative_to(evidence.RESULTS) and out.is_dir(),
                "需使用本轮工作树中的独立证据目录")
        self.out = self.evidence_dir = out
        print("原版入口 Python 证据", self.out, flush=True)

    def state(self):
        return evidence.snapshot(self.db, replay=True)

    def lines(self, target):
        # WebKit can include the shortcut in a button's accessible name.
        if target in DECISIONS:
            for line in super().lines("AXButton"):
                if "".join(button_label(line).split()) in DECISIONS[target]:
                    yield line
        else:
            yield from super().lines(target)

    def press(self, label, ordinal=None):
        if label in DECISIONS:
            matches = list(self.lines(label))
            require(len(matches) == 1, "审批操作必须唯一")
            label = "AXButton=" + button_label(matches[0])
        super().press(label, ordinal)

    def idle(self):
        self.wait("AXTextArea", SEND, ASSISTANT, NEW, absent=("AXButton=暂停", STOP), timeout=15)

    def send_case(self, case, followup=False, model=None):
        model = model or self.model
        self.preflight()
        self.idle()
        if not followup and self.state()["leaf"]:
            previous = self.state()["topic"]
            self.press(NEW)
            self.wait(SEND, ASSISTANT, "AXTextArea", absent=("AXButton=编辑",),
                      condition=lambda: self.state()["topic"] != previous and not self.state()["leaf"])
        require(model in self.models, "目标模型不在本机回放列表内")
        expected = (model["id"] if "::" in model["id"] else "rs-" + model["id"] + "::" + model["model"]
                    if model["protocol"] == "chat" else model_id(model))
        if self.state()["modelId"] != expected:
            flows.choose_model(self, model["name"])
        self.wait(flows.PICKER, condition=lambda: self.state()["modelId"] == expected)
        require(len(list(self.lines("AXTextArea"))) == 1 and "[不可用]" in next(self.lines(SEND)),
                "需要唯一且空白的聊天输入框")
        flows.enter_text(self, "AXTextArea", case.question)
        self.wait(SEND, condition=lambda: "[不可用]" not in next(self.lines(SEND)))
        self.preflight()
        self.case = case
        with self.server.lock:
            self.server.session = case
            self.server.whole = False
        self.click("发送")

    def selected_status(self, status):
        with closing(sqlite3.connect(self.db.as_uri() + "?mode=ro", uri=True)) as db:
            row = db.execute("""SELECT m.status FROM selection s JOIN topic t ON t.id=s.topic_id
                              JOIN message m ON m.id=t.active_leaf_id WHERE m.role='assistant'""").fetchone()
        return row == (status,)

    def inspect(self, status="complete", tool=None):
        answer, messages = self.saved()
        case = self.case
        parent = messages[answer["parentId"]]
        require(answer["status"] == status and body(parent) == case.question and
                body(answer) == (case.final if status == "complete" else "") and answer["system"] == PROMPT,
                "数学家助手、当前问题、回答正文或状态不符")
        info = dict(status=status, tool=tool, answer=answer["id"], questionId=parent["id"],
                    topic=answer["topicId"], finishReason=answer["finishReason"], entry=evidence.ENTRY)
        if case.scenario == "cold":
            require(answer["topicId"] == evidence.IDS["code"] and CODE in body(answer), "不是公开标准库样本")
            return dict(info, inputSource="预置公开代码块", serviceStarted=hasattr(self.server, "session"))
        model = answer["model"]
        require(all(model[k] == self.model[k] for k in ("id", "protocol", "endpoint", "model")),
                "实际使用的模型或端点与回环配置不符")
        with self.server.lock:
            wire = deepcopy(case.status())
            require(self.server.session is case and not wire["failures"], "回放服务未收到预期请求")
        expected = ["block"] if tool is None else ["call"] + (["answer"] if status == "complete" else [])
        require([e["action"] for e in wire["events"]] == expected and all(e["sent"] for e in wire["events"]),
                "请求轮次或回传状态不符")
        info["wire"] = wire
        parts = [s for s in answer["segments"] if s["kind"] == "tool"]
        if tool:
            part, = parts
            approved = None if tool == "pending" else tool != "rejected"
            call = dict(id="python_" + case.scenario, name="python_execute", arguments=case.arguments)
            result = case.result if status in ("complete", "stopped") else None
            results = [r for turn in answer["rounds"] for r in turn["results"]]
            expected_result = [] if result is None else [
                dict(id=call["id"], name=call["name"], content=result, failed=tool != "success")]
            require(part["status"] == tool and part["call"] == call and part["approved"] is approved and
                    part["result"] == result and results == expected_result, "保存的调用、输入、审批或结果不符")
            info.update(approval=approved, call=call["id"])
        else:
            require(not parts, "手动代码块不应执行工具")
        return info

    def ask(self, key, question, code, result=None, *, followup=False, **options):
        import mcp_flows
        self.send_case(base.PythonCase(key, question, code, result, **options), followup)
        if result is None:
            self.wait(SEND, "AXButton=复制源代码", condition=lambda: self.selected_status("complete"), timeout=25)
            self.inspect()
            self.show_run()
        else:
            self.wait(mcp_flows.ALLOW, mcp_flows.DENY, "=~python_execute",
                      condition=lambda: self.selected_status("approval"), timeout=25)
            self.record(key + "-approval", "核对工具名、参数和待审批状态", mcp_flows.ALLOW, mcp_flows.DENY,
                        "=~python_execute", status="approval", tool="pending")

    def show_run(self):
        self.wait(condition=lambda: self.has(RUN) or self.has("AXButton=更多"))
        if not self.has(RUN):
            self.press("更多")
        self.wait(RUN)
        require(len(list(self.lines(RUN))) == 1, "需要唯一的可执行代码块")

    def start_block(self):
        self.show_run()
        self.click("运行代码")
        self.wait(STOP, absent=(RUN,))

    def decision(self, yes=True):
        import mcp_flows
        self.inspect("approval", "pending")
        start = mcp_flows.approve(self, yes, "python_execute")
        self.started = live.now() - (time.monotonic_ns() - start)
        self.action_name = "允许" if yes else "拒绝"

    def running(self):
        self.wait("AXButton=暂停", condition=lambda: self.selected_status("running"), timeout=8)
        self.inspect("running", "running")

    def result(self, tool, note, *markers, timeout=65):
        status = "stopped" if tool == "cancelled" else "complete"
        self.wait(SEND, *markers, condition=lambda: self.selected_status(status), timeout=timeout)
        elapsed = (live.now() - self.started) // 1_000_000
        self.inspect(status, tool)
        row = "AXButton=~python_execute"
        result = "AXStaticText=~" + self.case.result
        if not self.has(row):
            self.wait("AXButton=~次工具调用")
            self.press("AXButton=~次工具调用")
        self.wait(row)
        if not self.has(result):
            self.press(row)
        if tool == "rejected":
            self.wait(condition=lambda: self.has(result) or self.has("=~已拒绝"))
            result = result if self.has(result) else "=~已拒绝"
        self.record(self.case.scenario, note, row, result, *markers, status=status, tool=tool, terminalMs=elapsed)
        return elapsed

    def cold(self):
        check(self.profile, self.models)
        flows.topic(self, "code")
        answer, messages = self.saved()
        self.case = SimpleNamespace(scenario="cold", arguments={"code": CODE},
                                    question=body(messages[answer["parentId"]]), final=body(answer))
        self.inspect()
        self.wait("AXStaticText=print(count)", absent=("AXStaticText=120",))
        self.network_sample()
        self.start_block()
        self.record("cold", "从预置标准库代码块执行 120 种排列的统计", RUN, "AXStaticText=120", timeout=65)

    def rectangle(self):
        self.ask("refuse", QUESTION, base.RECTANGLE, base.REFUSED)
        self.decision(False)
        self.result("rejected", "拒绝后回传拒绝信息", "=~收到拒绝信息")
        first = self.saved()[0]["topicId"]
        self.ask("approve", QUESTION, base.RECTANGLE, base.RESULT)
        require(first != self.saved()[0]["topicId"], "拒绝后没有另起话题")
        self.decision()
        self.result("success", "批准后遍历 120 种排列，最少 7 个矩形，示例 (1, 3, 5, 2, 4)", "=~一组最优排列")

    def concurrent(self):
        self.ask("manual", "请给出一个手动执行的脚本。", base.MANUAL)
        self.ask("concurrent", "请用 Python 检查能否读到另一脚本的变量和文件。", base.QUEUED,
                 "工具 37 False False", followup=True, context={"item": 37})
        self.start_block()
        self.decision()
        self.running()
        self.record("overlap", "手动代码停止按钮和工具任务同时在途", STOP, "AXButton=暂停",
                    status="running", tool="running")
        self.result("success", "工具输出 37，读不到手动变量和文件", "AXStaticText=手动 13", RUN)

    def recover(self, key):
        self.ask(key, "请给出计算 6 乘以 7 的代码。", "6 * 7")
        self.start_block()
        self.record(key, "下一条手动执行 6 × 7 得到 42", RUN, "AXStaticText=42", timeout=65)

    def cancel(self):
        self.ask("cancel", "请给出用于验证停止的循环。", base.INFINITE)
        self.start_block()
        self.record("cancel-running", "运行按钮原位变为停止", STOP)
        self.click("停止")
        self.record("cancel", "手动循环已取消，运行入口恢复", RUN, "AXStaticText=Python 执行已取消")
        self.recover("after-cancel")
        self.ask("stop", "请调用 Python 运行循环，等待我停止。", base.INFINITE, "Python 执行已取消")
        self.decision()
        self.running()
        self.click("暂停")
        self.result("cancelled", "停止生成时工具同步取消，没有后续请求", "AXButton=继续生成")
        self.recover("after-stop")

    def timeout(self):
        self.ask("timeout", "请用 3 秒时限运行循环。", base.INFINITE, base.TIMEOUT, timeout=3000)
        self.decision()
        self.running()
        elapsed = self.result("failed", "3 秒后返回超时信息", "=~收到 Python 执行结果", timeout=12)
        require(3000 <= elapsed < 10000, "3 秒时限未按时生效")
        self.recover("after-timeout")

    def remount(self):
        self.ask("remount", CODE_TITLE, "import asyncio\nawait asyncio.sleep(5)\n6 * 7")
        original = self.saved()
        self.start_block()
        self.press(NEW)
        self.wait(SEND, absent=(STOP, RUN), condition=lambda: not self.state()["leaf"])
        if self.has("AXCheckBox=显示侧边栏"):
            self.press("AXCheckBox=显示侧边栏")
        self.wait("AXCheckBox=话题")
        if '"0"' in next(self.lines("AXCheckBox=话题")):
            self.press("AXCheckBox=话题")
        topic_id = original[0]["topicId"]
        with closing(sqlite3.connect(self.db.as_uri() + "?mode=ro", uri=True)) as db:
            title, = db.execute("SELECT title FROM topic WHERE id=?", (topic_id,)).fetchone()
            ids = [r[0] for r in db.execute("""SELECT id FROM topic WHERE assistant_id=? AND title=? AND archived=0
                              ORDER BY updated_at DESC,rowid DESC""", (HELPER, title))]
        label = "AXStaticText=" + (title or "新对话") + " 归档"
        self.wait(label, condition=lambda: len(list(self.lines(label))) == len(ids))
        self.press(label, ids.index(topic_id) + 1)
        self.wait("AXButton=复制源代码", absent=(STOP, "AXStaticText=42"),
                  condition=lambda: self.state()["topic"] == original[0]["topicId"])
        require(self.saved() == original, "切回话题后原代码块或回答已改变")
        self.start_block()
        self.record("remount", "运行时切走，切回后重新执行得到 42", RUN, "AXStaticText=42", timeout=65)

    def plot(self):
        self.ask("plot", "请给出 NumPy 求和、SymPy 求导和 Matplotlib 绘图的代码。", base.PLOT)
        self.start_block()
        image = "AXImage=Matplotlib plot"
        self.record("plot", "NumPy 求和 21，SymPy 求导 cos(x)，检测到绘图控件",
                    RUN, "AXStaticText=求和 21 导数 cos(x)", image, timeout=120)
        size = re.search(r" (\d+)×(\d+)\]", next(self.lines(image)))
        # The original flex column scales the 400×200 PNG to its content width.
        require(size and 400 <= int(size[1]) <= 1160 and abs(int(size[1]) - 2 * int(size[2])) <= 3,
                "绘图应等比显示，AX 包围框各轴允许 1 点取整")

    def long(self):
        self.ask("long", "请用 120 秒时限等待 61 秒后计算 6 乘以 7。", base.LONG, "完成 42", timeout=120000)
        self.decision()
        self.running()
        self.record("long-running", "批准 120 秒时限的 61 秒任务", "AXButton=暂停",
                    status="running", tool="running")
        time.sleep(max(0, 58 - (live.now() - self.started) / 1e9))
        self.running()
        self.network_sample()
        elapsed = self.result("success", "等待 61 秒后完成 42，已回传", "=~收到 Python 执行结果")
        require(61000 <= elapsed < 120000, "未在 120 秒时限下完成 61 秒脚本")


def run(ui, cases=None):
    import mcp_flows
    keys = list(dict.fromkeys(cases or CASES))
    require(set(keys) <= set(CASES), "未知的 Python 场景")
    try:
        if "cold" in keys:
            ui.cold()
            keys.remove("cold")
        if keys:
            require(hasattr(ui.server, "session"), "其他场景需共用本机回环服务")
            mcp_flows.setup_python(ui)
        for key in keys:
            print("开始 Python", key, ui.pid, flush=True)
            getattr(ui, key)()
        ui.report()
        return ui.out
    except Exception as error:
        info = dict(reason=str(error), pid=int(ui.pid), executableMtimeNs=ui.build, action=ui.action_name,
                    entry=evidence.ENTRY, axTree=ui.tree)
        if hasattr(ui.server, "session"):
            with ui.server.lock:
                info["wire"] = deepcopy(ui.server.session.status())
        with (ui.out / "python-failure.json").open("x", encoding="utf-8") as log:
            json.dump(info, log, ensure_ascii=False, indent=2)
        raise


def verify_reopen(ui, before):
    """同版重开后回读已提交的工具调用，不重新执行脚本或更换当前话题。"""
    ui.preflight()
    checked = []
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        for key in ("refuse", "approve", "concurrent", "stop", "timeout", "long"):
            path = before / (key + ".json")
            if not path.exists():
                continue
            require(path.resolve() == path and path.is_relative_to(evidence.RESULTS), "回读记录超出本轮目录")
            old = json.loads(path.read_text())
            require(old["pid"] != int(ui.pid) and old["executableMtimeNs"] == ui.build, "需要同一签名版本真实重开")
            row = db.execute("SELECT payload FROM message WHERE id=? AND topic_id=?",
                             (old["answer"], old["topic"])).fetchone()
            require(row, "重开后 Python 工具回答丢失")
            answer = json.loads(row[0])
            part, = [s for s in answer["segments"] if s["kind"] == "tool"]
            call = dict(id=old["call"], name="python_execute", arguments=old["arguments"])
            results = [r for turn in answer["rounds"] for r in turn["results"]]
            require(answer["parentId"] == old["questionId"] and answer["status"] == old["status"]
                    and part["call"] == call and part["status"] == old["tool"] and part["approved"] is old["approval"]
                    and part["result"] == old["result"] and results == [dict(
                        id=old["call"], name="python_execute", content=old["result"], failed=old["tool"] != "success")],
                    f"重开后 {key} 的状态、调用、参数、批准或结果变化")
            checked.append(dict(sourcePid=old["pid"], topic=old["topic"], answer=old["answer"],
                                call=old["call"], approved=old["approval"], tool=old["tool"]))
    if checked:
        with (ui.out / "python-reopen.json").open("x", encoding="utf-8") as stream:
            json.dump(dict(pid=int(ui.pid), executableMtimeNs=ui.build, records=checked),
                      stream, ensure_ascii=False, indent=2)
        print("同版重开回读", len(checked), "条 Python 工具记录", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--seed", type=isolated, metavar="DIR")
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--run", type=int, metavar="PID")
    parser.add_argument("--only", nargs="+", choices=(*CASES, "gcd"))
    args = parser.parse_args()
    if args.seed:
        seed(args.seed)
        check(args.seed)
        print("新版 Python 公开样本已准备", args.seed)
        return
    profile = isolated(os.environ["NEUTRON_RS_DATA_DIR"])
    check(profile)
    if args.check:
        print("已核对数学家、标准库代码、代码执行开关与单一本机模型。未启动服务或应用。")
        return
    live.preflight_app()
    ui = PythonWindow(args.run, profile)
    keys = list(dict.fromkeys(args.only or CASES))
    if "cold" in keys:
        run(ui, ["cold"])
        keys.remove("cold")
    if keys:
        with live.loopback(live.PORT) as ui.server:
            rest = [key for key in keys if key != "gcd"]
            if rest:
                run(ui, rest)
            if "gcd" in keys:
                import mcp_flows
                mcp_flows.run(ui)


if __name__ == "__main__":
    main()
