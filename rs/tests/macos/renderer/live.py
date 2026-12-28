"""同一签名包、后台实例和本机 18936 回放。--check 不启动应用或监听端口。
--run --hold 启动一次后等候指令。只有指定 --reopen 时才允许集中重开一次。
"""

import argparse
from contextlib import closing, contextmanager
from copy import deepcopy
import importlib.util
import json
import os
from pathlib import Path
import select
import shutil
import signal
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory, mkdtemp
import time
from types import SimpleNamespace

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
MATRIX = HERE.parent / "matrix"
TESTS = HERE.parents[1]
sys.path[:0] = [str(p) for p in (MATRIX, HERE, HERE.parent, TESTS / "compare", TESTS / "compare/fixtures")]

# 原有专项脚本通过 import live 使用 matrix/live.py 中的受控 AX 和回放服务。
from matrix import live as base
if __name__ == "live":
    sys.modules["live"] = base
else:
    sys.modules.setdefault("live", base)

import evidence
from driver import Driver, EXE, Missing
from matrix.live import LAUNCHER, PORT, require
from sample import CONTEXT

MODULES = {"mcp": "mcp_flows", "python": "python_flows", "routes": "protocol_flows", "recovery": "recovery_flows",
           "pro": "pro_flows", "attachments": "attachments", "library": "library_flows", "compare": "compare_flows"}
ORDER = ("python", "routes", "pro", "mcp", "library", "compare")
LOCAL = f"http://127.0.0.1:{PORT}/v1"


def write(path, value):
    pending = path.with_suffix(".part")
    pending.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    pending.replace(path)


def load_suite(server, selected, previous=None):
    """固定新入口模块路径。热重载失败时保留上一次的脚本和设置。"""
    needed = {"python", "mcp", *selected}
    if "pro" in needed:
        needed.add("routes")
    names = ["flows", "observe", "revisit"] + [module for group, module in MODULES.items() if group in needed]
    paths = {name: HERE / (name + ".py") for name in names}
    saved = {name: sys.modules.get(name) for name in paths}
    search = sys.path[:]
    try:
        for name, path in paths.items():
            require(path.resolve() == path and path.is_file(), f"缺少本工作树的专项驱动 {path.name}")
            spec = importlib.util.spec_from_file_location(name, path)
            module = sys.modules[name] = importlib.util.module_from_spec(spec)
            sys.path[:0] = [str(MATRIX), str(HERE)]
            spec.loader.exec_module(module)
        modules = {group: sys.modules[MODULES[group]] for group in needed}
        python = modules["python"]
        models = {python.MODEL["id"]: python.MODEL}
        for group in (*ORDER, "attachments", "recovery"):
            if group not in modules:
                continue
            mod = modules[group]
            require(getattr(mod, "CASES", None) and callable(getattr(mod, "run", None)), f"{group} 缺少 CASES 或 run")
            rows = mod.local_models(server) if hasattr(mod, "local_models") else []
            for model in rows.values() if isinstance(rows, dict) else rows:
                require(model["endpoint"] == LOCAL and model["id"] and model["name"],
                        f"{group} 的模型不是本机专用配置")
                require(models.setdefault(model["id"], model) == model, f"{group} 回放模型 ID 冲突")
        config = deepcopy(list(models.values()))
        require(len({m["name"] for m in config}) == len(config), "回放模型显示名需要唯一")
        require(previous is None or previous == config, "模型定义已变更，不在当前实例中重载")
        return modules, config
    except BaseException:
        for name, old in saved.items():
            if old is None:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = old
        raise
    finally:
        sys.path[:] = search


def create_profile(folder, modules, models):
    modules["python"].seed(folder, models)
    if "pro" in modules:
        modules["pro"].configure(folder)
    if set(modules) == {"attachments", "python", "mcp"}:
        modules["attachments"].configure(folder)
    path = modules["python"].check(folder, models)
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        require(not db.execute("PRAGMA foreign_key_check").fetchall(), "隔离库外键错误")
        rows = db.execute("""SELECT json_extract(value,'$.modelId') FROM records
                             WHERE scope='library' AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')""").fetchall()
        require(rows and all(value == "openrouter::" + models[0]["model"] for value, in rows),
                "助手或话题没有指向首个回放模型")
        require(db.execute("""SELECT count(*) FROM records WHERE scope='library' AND key LIKE 'assistant:%'
                              AND json_type(value,'$.settings.enableWebSearch')='false'""").fetchone() == (2,),
                "助手偏好不完整或外部网页搜索已打开。")
    return path


def catalog(dbfile):
    with closing(sqlite3.connect(dbfile.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        require(not db.execute("SELECT 1 FROM message WHERE status IN ('streaming','approval','running') LIMIT 1").fetchone(),
                "仍有生成中、等待决定或执行中的回答，请先完成或停止。")
        return {
            "selected": db.execute("SELECT topic_id FROM selection").fetchone()[0],
            "assistants": db.execute("SELECT id,name,prompt FROM assistant ORDER BY id").fetchall(),
            "topics": db.execute("SELECT id,assistant_id,title,archived,active_leaf_id FROM topic ORDER BY id").fetchall(),
            "messages": db.execute("SELECT id,payload FROM message ORDER BY id").fetchall(),
        }


def launch_env(profile):
    return dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(profile), CFFIXED_USER_HOME=str(profile),
                TMPDIR=str(profile), NEUTRON_RS_DATA_DIR=str(profile), NEUTRON_RS_BACKGROUND="1")


def check_launcher(profile):
    require(LAUNCHER.resolve() == LAUNCHER and LAUNCHER.is_file(), "请先编译 rs-launch")
    subprocess.run([LAUNCHER, "check"], check=True, env=launch_env(profile), timeout=10)


def validate_cases(modules, name, cases):
    require(name in modules, "此组未装入本轮驱动")
    if cases:
        require(len(set(cases)) == len(cases) and set(cases) <= set(modules[name].CASES),
                f"请核对 {name} 用例。可用项为 {' '.join(modules[name].CASES)}")
        if name == "compare":
            require(len(set(cases) & {"chat", "tools"}) <= 1 and
                    len(set(cases) & {"light", "dark"}) <= 1, "请指定一种场景和一种主题，省略则全选。")


def boundary(ui, label):
    result = ui.capture_window(ui.out / f"{label}.png")
    result.update(pid=int(ui.pid), executableMtimeNs=ui.build, entry=evidence.ENTRY, selection=ui.state())
    write(ui.out / f"{label}.json", result)


def permits_start(starts, running, reopening, allowed):
    return not running and ((starts == 0 and not reopening) or (starts == 1 and reopening and allowed))


class Suite(Driver):
    def __init__(self, profile, server, modules, models, selected, reopen):
        self.profile, self.server = profile, server
        self.modules, self.models, self.selected = modules, models, selected
        self.allow_reopen = reopen
        self.process, self.pid, self.tree = None, "", ""
        self.initial = EXE.stat()
        self.build = self.initial.st_mtime_ns
        self.history = {}
        self.pending = {}
        self.reopened = None
        self.starts, self.attempts = 0, 0
        self.ax_only = os.getenv("NEUTRON_RS_AX_ONLY") == "1"
        self.db = create_profile(profile, modules, models)
        check_launcher(profile)
        parent = evidence.directory(self.build) / "sessions"
        require(parent.resolve() == parent, "证据目录不能经过符号链接")
        parent.mkdir(parents=True, exist_ok=True)
        self.out = Path(mkdtemp(prefix="session-", dir=parent))
        self.log = self.out / "launcher.log"
        print("本轮隔离资料", profile, "\n联合验收证据", self.out, flush=True)

    def guard(self):
        current = EXE.stat()
        require(EXE.resolve() == EXE and os.path.samestat(current, self.initial)
                and current.st_mtime_ns == self.build, "签名应用已更换")
        require(self.process is not None and self.process.poll() is None, "应用提前退出，联调已停止。")
        require(" active=true " not in self.log.read_text(), "观察到应用进入前台，本轮停止")

    def start(self, *, reopening=False):
        require(permits_start(self.starts, self.process is not None, reopening, self.allow_reopen),
                "拒绝额外启动应用")
        self.modules["python"].check(self.profile, self.models)
        self.starts += 1
        with self.log.open("a") as output:
            self.process = subprocess.Popen([LAUNCHER, "run"], env=launch_env(self.profile),
                                            stdout=subprocess.PIPE, stderr=output, text=True)
        require(select.select([self.process.stdout], [], [], 20)[0], "后台启动器未返回 PID")
        pid = self.process.stdout.readline().strip()
        require(pid.isdecimal() and int(pid) > 0 and int(pid) != self.process.pid and pid != self.pid,
                "未确认本次应用 PID")
        self.pid = pid
        print("签名后台实例", pid, "第", self.starts, "次启动", flush=True)
        deadline = time.monotonic() + 25
        while True:
            self.guard()
            try:
                self.wait(*evidence.HOME, "AXTextArea", timeout=1)
                return
            except RuntimeError as error:
                transient = isinstance(error, Missing) or any(part in str(error) for part in
                    ("隔离资料库锁", "未找到唯一的 RS 标准窗口", "未找到 AXMainWindow"))
                if not transient or time.monotonic() >= deadline:
                    raise
                time.sleep(.2)

    def close(self):
        process = self.process
        if process is None:
            return
        if process.poll() is None:
            process.terminate()
        status = process.wait(timeout=20)
        process.stdout.close()
        require(status == 0 and f"pid={self.pid} terminated=true observed_active=false" in self.log.read_text(),
                f"未确认签名实例在后台正常结束。保留资料 {self.profile}，不重试启动。")
        self.process = None

    def window(self, output):
        self.guard()
        ui = self.modules["python"].PythonWindow(int(self.pid), self.profile, deepcopy(self.models), out=output)
        ui.server, ui.ax_only = self.server, self.ax_only
        ui.preflight()
        self.modules["mcp"].guard(ui)
        return ui

    def wire(self):
        with self.server.lock:
            return deepcopy(self.server.session.status())

    def state(self):
        return evidence.snapshot(self.db, replay=True)

    @contextmanager
    def attempt(self, name, cases):
        self.attempts += 1
        stage = self.out / f"{self.attempts:03d}-{name}"
        stage.mkdir()
        record = dict(group=name, cases=cases, pid=int(self.pid), executableMtimeNs=self.build,
                      startedNs=time.monotonic_ns(), axOnly=self.ax_only, synthetic=True, status="进行中")
        receipt = stage / "attempt.json"
        initial_wire = self.wire()
        write(receipt, record)
        try:
            print("开始", name, cases, "PID", self.pid, flush=True)
            yield stage
            self.guard()
            record.update(status="操作与断言通过，画面待复核")
        except BaseException as error:
            record.update(status="未通过", error=f"{type(error).__name__} {error}")
            raise
        finally:
            last_wire = self.wire()
            if last_wire != initial_wire:
                record["lastWire"] = last_wire
            record.update(endPid=int(self.pid), elapsedMs=(time.monotonic_ns()-record["startedNs"])//1_000_000)
            write(receipt, record)

    def run(self, name, cases=None):
        if name == "all":
            require(not cases, "请在单个专项中指定用例")
            require(any(group in self.selected for group in ORDER), "附件组需显式指定操作步骤。")
            for group in ORDER:
                if group in self.selected:
                    self.run(group)
            return
        require(name in self.selected, "此组未列入本次验收")
        validate_cases(self.modules, name, cases)
        module = self.modules[name]
        with self.attempt(name, cases or list(module.CASES)) as out:
            ui = self.window(out)
            ui.idle()
            try:
                result = module.run(ui, cases=cases)
                ui.preflight()
                ui.idle()
            except Exception:
                (out / "last-window.ax").write_text(ui.tree)
                raise
            require(ui.pid == self.pid and ui.server is self.server and ui.out == out,
                    "专项改变了共享进程、服务或证据目录")
            if name == "compare":
                self.pending.update(result)
            needed = {"pro": "branches", "recovery": "checkpoint"}.get(name)
            if not needed or name not in self.history or not cases or needed in cases:
                self.history[name] = out

    def reopen(self):
        self.guard()
        require(self.allow_reopen and self.starts == 1 and self.history,
                "需指定 --reopen 并完成至少一组验证，整轮仅允许重开一次。")
        with self.attempt("reopen", list(self.history)) as out:
            old = self.window(out)
            old.idle()
            boundary(old, "before-quit")
            before = catalog(self.db)
            state = old.state()
            wire = self.wire()
            mcp = self.modules["mcp"]
            def calls():
                return [row for row in mcp.audit(old) if row["event"] != "discover"]
            prior = calls()
            previous_pid = self.pid
            self.close()
            self.start(reopening=True)
            ui = self.window(out)
            require(before == catalog(self.db) and ui.state() == state, "重开时选中项、话题、分支、消息或设置发生变化")
            boundary(ui, "after-reopen")
            write(out / "reopen.json", dict(oldPid=int(previous_pid), pid=int(self.pid), selection=state,
                                             topics=len(before["topics"]), messages=len(before["messages"])))
            self.reopened = before["messages"], wire, prior
            self.review(ui, out)

    def review(self, ui, out):
        """重复读取已有记录不用再次重启。只有全部核对后才消费恢复检查点。"""
        messages, wire, prior = self.reopened

        def unchanged():
            calls = [row for row in self.modules["mcp"].audit(ui) if row["event"] != "discover"]
            require(self.wire() == wire and calls == prior, "重开期间出现了额外请求或工具调用。")
            require(messages == catalog(self.db)["messages"], "回读操作改变了已保存消息。")

        unchanged()
        for group, previous in self.history.items():
            if group == "pro" and not (previous / "branch-next.json").exists():
                continue
            hook = getattr(self.modules[group], "verify_reopen", None)
            if hook is None:
                continue
            ui.out = ui.evidence_dir = out / group
            ui.out.mkdir()
            try:
                hook(ui, self.pending if group == "compare" else previous)
                print("重开核对通过", group, flush=True)
            except Exception:
                (ui.out / "last-window.ax").write_text(ui.tree)
                raise
            unchanged()
        self.reopened = None
        if "recovery" in self.history:
            ui.out = ui.evidence_dir = out / "recovery"
            self.modules["recovery"].resume_after_reopen(ui, self.history["recovery"])

    def command(self, line):
        name, *cases = line.split()
        if name in ("tree", "status", "stop", "ax-only", "reload", "reopen", "escape", "light"):
            require(not cases, "此命令不接受额外参数。")
        if name == "tree":
            print(self.ax("tree"), flush=True)
        elif name == "status":
            print("PID", self.pid, "启动次数", self.starts, "已完成", list(self.history),
                  "当前选择", evidence.snapshot(self.db, replay=True), "回放", self.wire(), flush=True)
        elif name == "reload":
            modules, models = load_suite(self.server, self.selected, self.models)
            self.modules, self.models = modules, models
            print("已重新读取专项驱动，沿用现有进程和资料。", flush=True)
        elif name == "escape":
            self.ax("escape")
        elif name == "light":
            sys.modules["flows"].prepare(self, dict(theme="light", viewport=[1160, 780]))
        elif name == "stop":
            self.wait()
            if self.has("AXButton=暂停"):
                self.press("AXButton=暂停")
            elif self.has("AXButton=停止"):
                self.press("AXButton=停止")
            self.wait("AXButton=发送", absent=("AXButton=暂停", "AXButton=停止"), timeout=15)
        elif name == "ax-only":
            self.ax_only = True
            print("后续仅记录 AX、回放和存储证据。", flush=True)
        elif name == "reopen":
            self.reopen()
        elif name == "review":
            require(self.starts == 2 and self.reopened is not None, "没有待复核的重开记录。")
            with self.attempt("review", list(self.history)) as out:
                self.review(self.window(out), out)
        else:
            self.run(name, cases or None)

    def hold(self):
        print("等待命令", *self.selected, "all tree status stop escape light ax-only reload reopen review quit", flush=True)
        pending = b""
        last_action = time.monotonic()
        while True:
            self.guard()
            if b"\n" not in pending:
                if not select.select([sys.stdin], [], [], 2)[0]:
                    if time.monotonic() - last_action > 120:
                        print("联调会话已空闲两分钟，关闭本次隔离实例。", flush=True)
                        return
                    continue
                chunk = os.read(sys.stdin.fileno(), 4096)
                if not chunk:
                    return
                pending += chunk
                continue
            raw, _, pending = pending.partition(b"\n")
            line = raw.decode().strip()
            if line == "quit":
                return
            if not line:
                continue
            try:
                self.command(line)
                print("已完成", line.strip(), flush=True)
            except Exception as error:
                print("未通过", type(error).__name__, str(error), file=sys.stderr, flush=True)
                self.guard()
            last_action = time.monotonic()
            print("等待命令", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--list", action="store_true")
    action.add_argument("--check", action="store_true")
    action.add_argument("--run", action="store_true")
    parser.add_argument("--suite", choices=["all", *MODULES], default="all")
    parser.add_argument("--only", nargs="+")
    parser.add_argument("--hold", action="store_true")
    parser.add_argument("--reopen", action="store_true")
    args = parser.parse_args()
    if args.only and (args.suite == "all" or args.hold):
        parser.error("--only 仅用于单个专项，交互模式请在命令中指定用例。")
    if args.suite == "attachments" and args.run and not args.hold:
        parser.error("附件组需要 --hold 交互模式。")
    if (args.hold or args.reopen) and not args.run:
        parser.error("--hold 和 --reopen 只适用于 --run。")
    selected = [*ORDER, "attachments", "recovery"] if args.suite == "all" else [args.suite]
    modules, models = load_suite(SimpleNamespace(server_port=PORT), selected)
    if args.only:
        validate_cases(modules, args.suite, args.only)
    if args.list:
        for group in selected:
            print(group, *modules[group].CASES)
        return
    if args.check:
        with TemporaryDirectory(prefix="renderer-check-", dir=CONTEXT) as home:
            profile = Path(home) / "profile"
            path = create_profile(profile, modules, models)
            check_launcher(profile)
            for group in ("routes", "pro", "attachments", "library", "compare", "recovery"):
                if group in modules and callable(getattr(modules[group], "check", None)):
                    modules[group].check()
            load_suite(SimpleNamespace(server_port=PORT), selected, models)
            state = catalog(path)
            print("已检查", *selected, len(models), "个本机模型", len(state["topics"]), "话题",
                  len(state["messages"]), "条公开消息。未打开应用或启动服务。")
        return

    base.preflight_app()
    with base.loopback(PORT) as server:
        home = Path(mkdtemp(prefix="renderer-live-", dir=CONTEXT))
        profile = home / "profile"
        os.environ.update(NEUTRON_RS_DATA_DIR=str(profile), NEUTRON_RS_BACKGROUND="1")
        session = None
        try:
            session = Suite(profile, server, modules, models, selected, args.reopen)
            session.start()
            if args.hold:
                session.hold()
            else:
                session.run(args.suite, args.only)
                if args.reopen:
                    session.reopen()
        finally:
            if session:
                session.close()
                audit = modules["mcp"].audit_path(profile)
                if audit.exists():
                    shutil.copyfile(audit, session.out / audit.name)
            shutil.rmtree(home)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("本轮终止"))
    try:
        main()
    except (RuntimeError, ValueError, OSError, sqlite3.Error, subprocess.SubprocessError) as exc:
        sys.exit("联调停止，" + str(exc))
