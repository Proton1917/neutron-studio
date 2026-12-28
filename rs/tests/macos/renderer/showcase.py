"""在隔离签名实例中演示快捷助手、静态样本、文件和只读旧库。没有可用的模型端点。"""

import argparse
from contextlib import closing
import importlib
import json
import os
from pathlib import Path
import select
import shutil
import signal
import sqlite3
import subprocess
import sys
import time
from uuid import uuid4

HERE = Path(__file__).resolve().parent
TESTS = HERE.parents[1]
sys.path[:0] = [str(TESTS / name) for name in ("compare", "compare/fixtures", "macos/matrix")]

import evidence
import legacy_flows
from evidence import CONTEXT, Renderer, require
from driver import EXE

LAUNCHER = CONTEXT / "rs-launch"


def initialize(folder):
    writer = legacy_flows.prepare_legacy(folder)
    try:
        with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
            db.execute("PRAGMA temp_store=MEMORY")
            db.executemany("INSERT INTO records VALUES ('preferences',?,?)", [
                ("chat.message.confirm_delete", "true"), ("menu.presentation_mode", '"cherry"')
            ])
        os.environ.update(NEUTRON_RS_BACKGROUND="1", NEUTRON_RS_DATA_DIR=str(folder))
        require(evidence.snapshot(evidence.profile())["topic"] == evidence.IDS["math"], "新样本当前话题错误")
        return writer
    except BaseException:
        writer.close()
        raise


def quick(ui):
    before = ui.state()
    require("NEUTRON_RS_AX_QUICK" not in os.environ, "请从主窗口调用快捷助手。")
    path = ui.folder / ("quick-menu-" + uuid4().hex[:10])
    path.mkdir(parents=True)
    main = json.loads(ui.ax("capture", path / "main.png"))
    ui.ax("menu", "快捷助手…")
    os.environ["NEUTRON_RS_AX_QUICK"] = "1"
    try:
        ui.wait("AXWindow=快捷助手", "AXButton=结束临时会话", "AXTextField", "AXCheckBox=窗口置顶", timeout=16)
        capture = json.loads(ui.ax("capture", path / "window.png"))
        (path / "window.ax").write_text(ui.tree)
        require(capture["window"] != main["window"] and capture["pid"] == main["pid"] == int(ui.pid),
                "快捷助手应为同一进程中的独立窗口。")
        for checked in ("1", "0"):
            ui.press("AXCheckBox=窗口置顶")
            ui.wait("AXCheckBox=窗口置顶", condition=lambda: f'"{checked}"' in next(ui.lines("AXCheckBox=窗口置顶")))
        ui.press("结束临时会话")
    finally:
        os.environ.pop("NEUTRON_RS_AX_QUICK", None)
    ui.wait(*evidence.HOME, absent=("AXButton=结束临时会话",))
    require(before == ui.state(), "快捷助手影响了原话题")
    (path / "capture.json").write_text(json.dumps(dict(capture, executableMtimeNs=ui.build, selection=before,
                                                       mainWindow=main["window"], actions=ui.actions)))


def interact(pid, writer, proc, *, allow_reopen):
    print("签名静态实例", pid, flush=True)
    print("命令 legacy、files、quick、settings、reopen、tree、quit。静态对照可用 --run PID 操作此后台实例。", flush=True)
    initial = EXE.stat()
    settings = None
    evidence_dir = evidence.directory(initial.st_mtime_ns)
    last_action = time.time()
    while proc.poll() is None:
        if not select.select([sys.stdin], [], [], 2)[0]:
            # A separate capture driver writes a PNG and JSON after each UI action.
            captures = evidence_dir / "rs"
            latest = max(last_action, captures.stat().st_mtime if captures.is_dir() else 0)
            if time.time() - latest > 120:
                print("静态会话已空闲两分钟，关闭本次隔离实例。", flush=True)
                return
            continue
        line = sys.stdin.readline()
        last_action = time.time()
        if not line or line.strip() == "quit":
            return
        current = EXE.stat()
        require(os.path.samestat(initial, current) and initial.st_mtime_ns == current.st_mtime_ns, "签名程序已变更")
        key = line.strip()
        try:
            if key == "reopen":
                require(allow_reopen and settings, "请以 --reopen 启动，在完成设置操作后再重开。")
                return settings
            require(not settings or key == "tree", "已保存设置，后续只能查看、重开或退出。")
            ui = Renderer(pid, inspect=key == "tree", settings_before=settings)
            if key == "tree":
                print(ui.tree, flush=True)
            elif key == "legacy":
                importlib.reload(legacy_flows).run(ui, writer)
            elif key == "files":
                import file_preview
                importlib.reload(file_preview).run(ui)
            elif key == "quick":
                quick(ui)
            elif key == "settings":
                import settings_flows
                settings = importlib.reload(settings_flows).run(ui)
                require(settings and settings_flows.checked_profile(settings) == ui.db, "设置样本不匹配。")
            else:
                print("未知操作", flush=True)
                continue
            if not settings:
                evidence.profile()
            print("已完成", key, flush=True)
        except (ValueError, RuntimeError, OSError, sqlite3.Error, subprocess.SubprocessError) as error:
            print("未通过", key, error, flush=True)
    raise RuntimeError("验收程序已结束")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--run", action="store_true")
    mode.add_argument("--check", action="store_true")
    parser.add_argument("--reopen", action="store_true", help="完成设置检查后允许一次受控重开")
    args = parser.parse_args()
    folder = CONTEXT / ("renderer-probe-legacy-" + uuid4().hex)
    require(not folder.exists() and folder.resolve() == folder, "隔离目录不独立")
    keep = False
    try:
        with closing(initialize(folder)) as writer:
            env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(folder), CFFIXED_USER_HOME=str(folder),
                       NEUTRON_RS_DATA_DIR=str(folder), NEUTRON_RS_BACKGROUND="1", TMPDIR=str(folder))
            subprocess.run([LAUNCHER, "check"], env=env, check=True)
            if args.check:
                print("已核对公开新库、独立旧库和启动器。没有启动窗口。")
                return
            print("本轮隔离资料", folder, flush=True)
            initial = EXE.stat()
            before = None
            for attempt in range(2):
                require(os.path.samestat(initial, EXE.stat()), "签名程序已变更")
                log = evidence.directory(initial.st_mtime_ns) / ("static-" + uuid4().hex[:10] + ".log")
                log.parent.mkdir(parents=True, exist_ok=True)
                with log.open("x") as out:
                    proc = subprocess.Popen([LAUNCHER, "run"], env=env, stdout=subprocess.PIPE, stderr=out, text=True)
                    keep = True
                    try:
                        require(select.select([proc.stdout], [], [], 25)[0], "未收到后台 PID")
                        pid = int(proc.stdout.readline())
                        require(pid > 1 and pid != proc.pid, "未取得独立 PID")
                        if attempt == 0:
                            before = interact(pid, writer, proc, allow_reopen=args.reopen)
                        else:
                            import settings_flows
                            ui = Renderer(pid, settings_before=before)
                            settings_flows.verify_reopen(ui, before)
                            print("已完成设置重开检查", flush=True)
                    finally:
                        if proc.poll() is None:
                            proc.terminate()
                        status = proc.wait(timeout=20)
                        proc.stdout.close()
                        keep = status != 0 or "terminated=true observed_active=false" not in log.read_text()
                require(not keep, "后台窗口已激活或未能正常退出，停止验收。")
                if not before:
                    break
    finally:
        if keep:
            print("未确认后台正常退出，保留隔离资料", folder, flush=True)
        elif folder.exists() and folder.resolve() == folder and folder.parent == CONTEXT:
            shutil.rmtree(folder)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    main()
