"""签名 RS 的 Python 验收。先按 macos/README.md 编译后台启动器和 rs-ax，从工作树根运行
python3 -B rs/tests/macos/python_flows.py --run。独立执行只启动一次，共用 run(ui) 不启停应用。
--check 仅检查驱动、签名和隔离资料。截图与记录位于 .context/rs-notes/signed_python。
"""

import argparse
from contextlib import nullcontext
from copy import deepcopy
from datetime import datetime, timezone
import json
from os.path import samestat
from pathlib import Path
import re
import signal
import subprocess
import sys
from tempfile import mkdtemp
import time
from types import SimpleNamespace
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent / "matrix"))

import live
from checks import check_tool
from live import Live, body, now, require
from sample import CODE, CONTEXT, FLASH, PROMPT, QUESTION
from scenarios import ANSWER, CODE as RECTANGLE, REFUSED, RESULT, Session
from wire import Call, Reply

OUTPUT = CONTEXT / "rs-notes/signed_python"
CASES = ("cold", "rectangle", "concurrent", "cancel", "timeout", "remount", "plot", "long")
RUN = "AXButton=运行 Python"
STOP = "AXButton=停止执行"
TOOL = "AXButton=~python_execute"
WAIT = "AXStaticText=~等待 Python 执行结果"
DONE = "【本地合成】收到 Python 执行结果。"
INFINITE = "while True:\n    pass"
MANUAL = """import asyncio
from pathlib import Path
manual_value = 13
Path('manual.txt').write_text('manual')
await asyncio.sleep(6)
print('手动', manual_value)"""
QUEUED = """from pathlib import Path
print('工具', item, 'manual_value' in globals(), Path('manual.txt').exists())"""
PLOT = """import numpy as np
import sympy as sp
import matplotlib.pyplot as plt
x = sp.symbols('x')
print('求和', np.arange(7).sum(), '导数', sp.diff(sp.sin(x), x))
plt.figure(figsize=(4, 2), dpi=100)
plt.plot(np.arange(5), np.arange(5)**2, 'o-')
plt.show()"""
LONG = "import asyncio\nawait asyncio.sleep(61)\nprint('完成', 6 * 7)"
TIMEOUT = "Python 执行超时（含排队和启动，共 3000 毫秒）"


class PythonCase(Session):
    """响应公开提问。仅返回围栏代码或工具参数，服务端不运行脚本。"""

    def __init__(self, key, question, code, result=None, **options):
        super().__init__(key)
        self.question = question
        self.arguments = dict(code=code, **options)
        self.result = result
        self.final = ("\x60\x60\x60python\n" + code + "\n\x60\x60\x60" if result is None else
                      ANSWER if result == RESULT else live.DENIED if result == REFUSED else DONE)

    def choose(self, event, request, turns, names, serial):
        checks = event["checks"]
        checks["route"] = event["router"] and event["model"] == FLASH["model"]
        checks["python"] = names.count("python_execute") == 1
        n = event["n"]
        if n == 1:
            checks["question"] = turns[-1] == dict(role="user", content=self.question)
            if self.result is None:
                return Reply("block", self.final)
            call = Call("python_" + self.scenario, "python_execute", self.arguments)
            reply = Reply("call", call=call)
            self.rounds.append((serial, reply))
            return reply
        checks["one_result"] = n == 2 and self.result is not None
        check_tool(event, turns, self.rounds, self.result, self.result in (TIMEOUT, REFUSED))
        return Reply("answer", self.final)


class PythonWindow(Live):
    def setup(self):
        self.original_pid = self.pid
        self.exe = live.EXE.stat()
        self.model, = [m for m in self.models if m["protocol"] == FLASH["protocol"]
                       and m["model"] == FLASH["model"] and m["name"] == FLASH["name"] and m["tools"]]
        require(OUTPUT.resolve() == OUTPUT, "证据目录不能经过符号链接")
        OUTPUT.mkdir(parents=True, exist_ok=True)
        self.out = self.evidence_dir = Path(mkdtemp(prefix=f"{self.build}-{self.pid}-", dir=OUTPUT))
        print("本轮 Python 证据", self.out, flush=True)
        self.stages = []
        self.wait("AXTextArea=消息", "AXButton=设置", "AXWindow=~1160×780]", "AXButton=切换到深色模式")
        self.sidebar(True)
        if not self.has("AXButton=新建助手"):
            self.press("AXRadioButton=助手")
        self.wait("AXButton=新建助手")
        if self.has("AXButton=数学家"):
            if not self.has("AXButton=编辑助手: 数学家"):
                self.press("数学家", 1)
        else:
            self.press("新建助手")
            try:
                self.wait("AXButton=创建", "AXTextField=给助手起个名字", "AXTextArea=系统提示词")
                self.fill("AXTextField=给助手起个名字", "数学家")
                self.fill("AXTextArea=系统提示词", PROMPT)
                self.wait("AXButton=创建", condition=lambda: "[不可用]" not in next(self.lines("AXButton=创建")))
                self.press("创建")
                self.wait("AXTextArea=消息", absent=("AXButton=创建",))
            finally:
                if self.has("AXButton=创建") and self.has("AXButton=取消"):
                    self.press("取消")
        self.wait("AXButton=编辑助手: 数学家", "AXTextArea=消息", absent=("AXButton=创建",))

    def network_sample(self):
        require(self.pid == self.original_pid and samestat(self.exe, live.EXE.stat()), "应用进程或可执行文件已变更")
        query = subprocess.run(["/usr/sbin/lsof", "-nP", "-a", "-p", self.pid, "-i", "-Fn"],
                               capture_output=True, text=True, timeout=5)
        require(query.returncode in (0, 1) and not query.stderr, "无法核对测试进程的 IP 连接")
        links = [line[1:] for line in query.stdout.splitlines() if line.startswith("n") and line != "n*:*"]
        require(all(link.endswith(f"->127.0.0.1:{self.server.server_port}") for link in links),
                "测试进程存在其他网络连接，停止本轮验收")
        return len(links)

    def inspect(self, status="complete", tool=None):
        case = self.case
        actions = ["block"] if case.result is None else ["call"]
        if tool and status == "complete":
            actions.append("answer")
        with self.server.lock:
            flow = deepcopy(case.status())
            require(self.server.session is case and not flow["failures"] and
                    [e["action"] for e in flow["events"]] == actions and
                    all(e["sent"] for e in flow["events"]), f"本机接口回放不符 {flow}")
        answer, messages = self.saved()
        require(answer["status"] == status and body(answer) == (case.final if status == "complete" else "")
                and body(messages[answer["parentId"]]) == case.question
                and answer["system"] == PROMPT and answer["model"] == self.model,
                f"提问、回答或模型不符，状态 {answer['status']}")
        if tool:
            part, = [s for s in answer["segments"] if s["kind"] == "tool"]
            approved = None if tool == "pending" else tool != "rejected"
            call = dict(id="python_" + case.scenario, name="python_execute", arguments=case.arguments)
            result = case.result if status in ("complete", "stopped") else None
            results = [r for turn in answer["rounds"] for r in turn["results"]]
            expected = [] if result is None else [dict(id=call["id"], name=call["name"], content=result,
                                                       failed=tool != "success")]
            require(part["call"] == call and part["approved"] is approved and part["status"] == tool
                    and part["result"] == result and results == expected,
                    f"工具参数、审批或结果不符，状态 {part['status']}，结果 {str(part['result'])[:180]}")
        return dict(status=status, tool=tool, answer=answer["id"], wire=flow,
                    approval=part["approved"] if tool else None, finishReason=answer["finishReason"])

    def record(self, name, note, *markers, status="complete", tool=None, timeout=12, **extra):
        self.wait(*markers, timeout=timeout)
        elapsed = (now() - self.started) // 1_000_000
        info = self.inspect(status, tool)
        self.preflight()
        if self.has("AXButton=回到最新消息"):
            self.press("回到最新消息")
            self.wait(*markers, absent=("AXButton=回到最新消息",))
        time.sleep(.18)
        viewport = self.capture_window(self.out / (name + ".png"))
        require(viewport["viewport"] == [1160, 780], "窗口尺寸不符")
        self.wait(*markers, timeout=0)
        require(self.inspect(status, tool) == info, "取证期间执行状态发生变化")
        info.update(viewport, **extra, pid=int(self.pid), executableMtimeNs=self.build,
                    endpoint=self.model["endpoint"], loopbackSockets=self.network_sample(), note=note,
                    elapsedMs=elapsed, action=self.action_name, checks=markers,
                    observed=[next(self.lines(target)) for target in markers],
                    question=self.case.question, arguments=self.case.arguments, theme=self.theme)
        if tool and status in ("complete", "stopped"):
            info.update(result=self.case.result)
        path = self.out / (name + ".json")
        with (self.profile / "record.json").open("w", encoding="utf-8") as file:
            json.dump(info, file, ensure_ascii=False, indent=2)
        Path(file.name).replace(path)
        self.stages.append((name, note, info.get("terminalMs", elapsed), viewport["screenshot"], viewport.get("onscreen")))
        print(name, status, tool or "", elapsed, "ms", flush=True)

    def ask(self, key, question, code, result=None, *, followup=False, **options):
        self.preflight()
        if not followup and self.has("AXButton=编辑消息"):
            self.press("新对话")
        self.wait("AXTextArea=消息", "AXButton=发送", absent=() if followup else ("AXButton=编辑消息",))
        self.choose_model(self.model["name"])
        self.fill("AXTextArea=消息", question)
        self.wait("AXButton=发送", condition=lambda: "[不可用]" not in next(self.lines("AXButton=发送")))
        self.case = PythonCase(key, question, code, result, **options)
        with self.server.lock:
            self.server.session = self.case
            self.server.whole = False
        self.click("发送")
        if result is None:
            self.wait(RUN, "AXButton=重新生成", absent=(STOP,))
            self.inspect()
        else:
            self.wait("AXButton=批准执行", "AXButton=拒绝", TOOL, "=~python_" + key)
            self.inspect("approval", "pending")

    def result(self, tool, note, *markers, timeout=15):
        label = {"success": "执行完成", "failed": "执行失败", "rejected": "已拒绝", "cancelled": "已取消"}[tool]
        status = "stopped" if tool == "cancelled" else "complete"
        self.wait(TOOL, "=~" + label, "AXButton=重新生成", absent=("AXButton=停止生成",), timeout=timeout)
        elapsed = (now() - self.started) // 1_000_000
        self.inspect(status, tool)
        if not self.has("AXButton=复制执行结果"):
            self.press(TOOL)
        self.record(self.case.scenario, note, "AXButton=复制执行结果", "AXStaticText=" + self.case.result,
                    "=~" + label, *markers, status=status, tool=tool, terminalMs=elapsed)
        return elapsed

    def cold(self):
        self.ask("cold", "请用 Python 统计方格的空格排列数。", CODE)
        self.wait(RUN, "=~permutations", absent=("AXStaticText=120",))
        self.network_sample()
        self.click("运行 Python")
        self.record("cold", "从代码块运行标准库排列统计，输出 120", RUN, "AXStaticText=120", timeout=30)

    def rectangle(self):
        self.ask("refuse", QUESTION, RECTANGLE, REFUSED)
        self.click("拒绝")
        self.result("rejected", "拒绝矩形题，回传拒绝信息", "=~收到拒绝信息")
        self.ask("approve", QUESTION, RECTANGLE, RESULT)
        self.click("批准执行")
        self.result("success", "批准后遍历 120 种排列，最少 7 个矩形，示例 (1, 3, 5, 2, 4)", "=~一组最优排列")

    def concurrent(self):
        self.ask("manual", "请给出一个手动执行的脚本。", MANUAL)
        self.ask("concurrent", "请用 Python 检查能否读到另一脚本的变量和文件。", QUEUED,
                 "工具 37 False False", followup=True, context={"item": 37})
        self.click("运行 Python")
        self.wait(STOP, WAIT, "AXButton=批准执行")
        self.click("批准执行")
        self.record("overlap", "手动代码仍在等待结果时批准工具，两个任务同时在途",
                    STOP, WAIT, "=~正在执行", status="running", tool="running")
        self.result("success", "手动输出 13，工具输出 37，未读到手动脚本的变量和文件", RUN, "AXStaticText=手动 13")
        require(not self.has(STOP), "手动任务未正常结束")

    def recover(self, key):
        self.ask(key, "请给出计算 6 乘以 7 的代码。", "6 * 7")
        self.click("运行 Python")
        self.record(key, "下一条手动计算 6 × 7 得到 42", RUN, "AXStaticText=42")

    def cancel(self):
        self.ask("cancel", "请给出用于验证停止的循环。", INFINITE)
        self.click("运行 Python")
        self.wait(STOP, WAIT)
        time.sleep(2)
        self.click("停止执行")
        self.record("cancel", "停止代码块中的循环，界面显示已取消", RUN, "AXStaticText=Python 执行已取消")
        self.recover("after-cancel")
        self.ask("stop", "请调用 Python 运行循环，等待我停止。", INFINITE, "Python 执行已取消")
        self.click("批准执行")
        self.wait("=~正在执行")
        self.inspect("running", "running")
        time.sleep(2)
        self.click("停止生成", 1)
        self.result("cancelled", "生成已停止，工具已取消，没有发送后续请求", "=~已停止", "AXButton=继续生成")
        self.recover("after-stop")

    def timeout(self):
        self.ask("timeout", "请用 3 秒时限运行循环。", INFINITE, TIMEOUT, timeout=3000)
        self.click("批准执行")
        self.wait("=~正在执行")
        self.inspect("running", "running")
        elapsed = self.result("failed", "3 秒时限生效，超时信息已保存并回传", "=~收到 Python 执行结果")
        require(3000 <= elapsed < 10000, "3 秒超时未按时结束")
        self.recover("after-timeout")

    def remount(self):
        title = "请给出一个延迟计算的代码块。"
        self.ask("remount", title, "import asyncio\nawait asyncio.sleep(5)\n6 * 7")
        original = self.saved()
        self.click("运行 Python")
        self.wait(STOP, WAIT)
        self.press("新对话")
        self.wait("AXTextArea=消息", absent=(STOP, RUN, WAIT))
        self.press("AXRadioButton=话题")
        self.wait("AXButton=" + title)
        self.press(title, 1)
        self.wait(RUN, absent=(STOP, WAIT, "AXStaticText=42"))
        require(self.saved() == original, "切回后原话题或代码块不符")
        self.click("运行 Python")
        self.record("remount", "运行中切换话题，切回后重新执行得到 42", RUN, "AXStaticText=42")

    def plot(self):
        self.ask("plot", "请给出 NumPy 求和、SymPy 求导和 Matplotlib 绘图的代码。", PLOT)
        self.click("运行 Python")
        image = "AXImage=Python 绘图结果"
        self.record("plot", "NumPy 求和 21，SymPy 求导 cos(x)，检测到 Matplotlib 绘图控件",
                    RUN, "AXStaticText=求和 21 导数 cos(x)", image, timeout=70)
        size = re.search(r" (\d+)×(\d+)\]", next(self.lines(image)))
        # WebKit exposes an enclosing AX frame; its origin can fall between device-independent points.
        require(size and abs(int(size[1])-400) <= 1 and abs(int(size[2])-200) <= 1,
                "4×2 英寸、100 dpi 的绘图应显示为 400×200 点，允许 AX 边界取整一像素")

    def long(self):
        self.ask("long", "请用 120 秒时限等待 61 秒后计算 6 乘以 7。", LONG, "完成 42", timeout=120000)
        self.wait("=~120000")
        self.click("批准执行")
        self.record("long-running", "在 120 秒时限下批准 61 秒脚本", "=~正在执行", status="running", tool="running")
        time.sleep(max(0, 58 - (now() - self.started) / 1e9))
        self.wait("=~正在执行")
        self.network_sample()
        elapsed = self.result("success", "等待 61 秒后输出 42，结果已回传", "=~收到 Python 执行结果", timeout=65)
        require(61000 <= elapsed < 120000, "61 秒任务未在 120 秒内正常完成")

    def report(self):
        self.preflight()
        self.network_sample()
        modified = datetime.fromtimestamp(self.exe.st_mtime, timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
        rows = [
            "# 签名版 Python 验收", "",
            f"本轮全部操作来自同一进程 PID {self.pid}。应用为 {live.BUNDLE.name}，可执行文件修改时间为 {modified}。",
            f"模型回复由 {self.model['endpoint']} 合成。脚本由应用执行。记录了主进程 IP 连接采样，未断开整机网络。",
            "切换话题仅验证同一窗口中的恢复。未重启应用或重载 WebView。", "",
            "耗时从 AX 按下到首次观察到目标状态，包含界面等待。", "",
            "| 操作与观察 | 耗时 | 证据 |", "| --- | ---: | --- |",
        ]
        for key, note, ms, image, onscreen in self.stages:
            visual = f"[截图]({key}.png)" if image else "仅 AX，画面待验"
            if image and not onscreen:
                visual += "（未确认屏幕显示）"
            rows.append(f"| {note} | {ms} 毫秒 | {visual} · [记录]({key}.json) |")
        (self.out / "report.md").write_text("\n".join(rows) + "\n", encoding="utf-8")
        print("Python 验收记录", self.out / "report.md", flush=True)


def run(ui, cases=None):
    keys = list(dict.fromkeys(cases or CASES))
    require(set(keys) <= set(CASES), "未知的 Python 验收项")
    previous_whole = ui.server.whole
    try:
        ui.setup()
        for name in keys:
            print("开始 Python", name, ui.pid, flush=True)
            getattr(ui, name)()
        ui.select_default()
    except Exception as error:
        if hasattr(ui, "out"):
            with ui.server.lock:
                info = dict(reason=str(error), pid=int(ui.pid), executableMtimeNs=ui.build,
                            action=ui.action_name, wire=deepcopy(ui.server.session.status()), axTree=ui.tree)
            (ui.out / "failure.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
        raise
    finally:
        ui.server.whole = previous_whole
    ui.report()
    return ui.out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--run", action="store_true")
    parser.add_argument("--only", nargs="+", choices=CASES)
    args = parser.parse_args()
    live.preflight_app()
    service = nullcontext(SimpleNamespace(server_port=live.PORT)) if args.check else live.loopback()
    with service as server:
        model = dict(FLASH, id=str(uuid4()), endpoint=f"http://127.0.0.1:{server.server_port}/v1")
        with live.isolated(server, [model], cls=PythonWindow) as ui:
            if args.check:
                print("签名、驱动、隔离回放模型检查通过，未启动应用或监听端口。")
                return
            try:
                ui.launch()
                run(ui, args.only)
            except (ValueError, RuntimeError):
                print(server.session.status(), file=sys.stderr)
                print("\n".join(ui.tree.splitlines()[-85:]), file=sys.stderr)
                raise


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("测试中止"))
    main()
