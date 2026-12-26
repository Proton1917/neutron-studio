"""从本工作树的签名应用量取冷启动、单轮热调用和整组进程 RSS。"""

import argparse
import json
import os
import re
import select
import signal
import sqlite3
import subprocess as sp
import sys
import time
from contextlib import closing, contextmanager
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory

from replay import HOST, PORT, QUESTION

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CONTEXT = ROOT / ".context"
BUNDLE = ROOT / "rs/target/release/bundle/macos/Neutron Studio RS.app"
EXE = BUNDLE / "Contents/MacOS/neutron-studio-rs"
LAUNCH = CONTEXT / "rs-launch"


@contextmanager
def child(*cmd, **options):
    with sp.Popen(cmd, text=True, **options) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=20)
                except sp.TimeoutExpired:
                    process.kill()


def ready(stream, token):
    if not select.select([stream], [], [], 15)[0]:
        raise RuntimeError(f"等待 {token} 超时")
    line = stream.readline().strip()
    if token not in line:
        raise RuntimeError(f"未就绪，预期 {token}，实得 {line}")


def result(probe):
    line, errors = probe.communicate(timeout=26)
    if probe.returncode:
        raise RuntimeError(errors.strip())
    row = json.loads(line)
    if row.get("frontmost_at_ready"):
        raise RuntimeError("测试应用意外进入前台，停止本轮测量")
    return row


def prepare(work):
    if LAUNCH.resolve() != LAUNCH or not os.access(LAUNCH, os.X_OK):
        raise RuntimeError("请先按 rs/tests/performance/README.md 准备本工作树的后台启动器")
    sp.run(["/usr/bin/codesign", "--verify", "--strict", "--deep",
            '-R=anchor apple generic and identifier "com.proton1917.neutronstudio.rs"', BUNDLE], check=True)
    sp.run(["/usr/bin/lipo", EXE, "-verify_arch", "arm64"], check=True)
    for name, source in [("bench", HERE / "probe.swift"), ("ax", HERE.parent / "macos/ax.swift")]:
        sp.run(["/usr/bin/xcrun", "swiftc", "-target", "arm64-apple-macosx14", "-warnings-as-errors",
                "-module-cache-path", work / "cache", "-o", work / name, source], check=True)
    sp.run([work / "ax", "trust"], check=True)
    sp.run([sys.executable, "-B", HERE.parent / "compare/fixtures/seed.py", "--loopback",
            "--rs", work / "profile", "--port", str(PORT)], check=True)
    sp.run([LAUNCH, "check"], check=True, env=dict(NEUTRON_RS_DATA_DIR=str(work / "profile"), TMPDIR=str(work)))
    config = json.loads((work / "profile/settings.json").read_text())
    model, = config["models"]
    if (config["proxy"] != "" or model["endpoint"] != f"http://{HOST}:{PORT}/v1"
            or model["model"] != "rs-perf" or model["protocol"] != "chat" or model["tools"]):
        raise RuntimeError("仅接受不带工具、直连本机回放的 rs-perf 配置")
    return json.loads(sp.check_output([work / "bench", "rs", "size"]))


def totals(profile, turns):
    path = profile / "neutron.sqlite3"
    if not path.is_file() or path.resolve() != path or path.stat().st_nlink != 1:
        raise ValueError("资料目录不符")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        counts = db.execute("""SELECT (SELECT count(*) FROM topic), count(*),
            count(DISTINCT topic_id) FILTER (WHERE role='assistant' AND status='complete'
              AND instr(searchable_text,'RS235DONE')>0) FROM message""").fetchone()
        if counts != (max(turns, 1), turns * 2, turns):
            raise RuntimeError(f"话题、消息、成功回答数与轮次 {turns} 不符，实际为 {counts}")


def geometry(tree, *, startup=False):
    frames = {}
    for role in ("AXWindow", "AXWebArea"):
        match = re.search(rf"^ *{role} .*? (\d+)×(\d+)\]", tree, re.MULTILINE)
        if match:
            frames[role] = list(map(int, match.groups()))
    missing = [item for item in ["切换到深色模式", "rs-perf", "默认助手", "AXTextArea", "发送"]
               if item not in tree]
    if missing or len(frames) != 2 or (not startup and frames["AXWebArea"] != [1160, 780]):
        raise RuntimeError(f"窗口条件不符，实际为 {frames}，未见 {missing}")
    return frames


def warm(work, pid, ax, index):
    if index:
        ax("press", "AXButton=新对话")
        time.sleep(.65)
    ax("set", "AXTextArea=消息", QUESTION)
    with child(sys.executable, "-B", HERE / "replay.py", stdout=sp.PIPE, stderr=sp.PIPE) as server:
        ready(server.stderr, f"http://{HOST}:{PORT}/v1")
        with child(work / "bench", "rs", "warm", str(pid), work / "profile",
                   stdin=server.stdout, stdout=sp.PIPE, stderr=sp.PIPE) as probe:
            ready(probe.stderr, "观察已就绪")
            pressed = int(ax("timed-press", "AXButton=发送"))
            if server.wait(timeout=15):
                raise RuntimeError("本机没有收到指定的单轮问题，或回放失败")
            row = result(probe)
    elapsed = (row["received_ns"] - pressed) / 1e6
    if elapsed < 0:
        raise RuntimeError("回放请求早于发送动作")
    row.update(press_to_request_ms=elapsed, press_to_done_ms=elapsed + row["latency_ms"])
    if "first_body_ms" in row:
        row["press_to_body_ms"] = elapsed + row["first_body_ms"]
    totals(work / "profile", index + 1)
    return row


def measure(work, runs, output):
    profile = work / "profile"
    env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(work), CFFIXED_USER_HOME=str(work),
               TMPDIR=str(work), NEUTRON_RS_DATA_DIR=str(profile), NEUTRON_RS_BACKGROUND="1")
    rows = []

    def record(row, index):
        row.update(round=index, warmup=index == 0)
        with (output / "metrics.jsonl").open("a", encoding="utf-8") as log:
            print(json.dumps(row, ensure_ascii=False), file=log)
        latency = round(row["latency_ms"], 2) if "latency_ms" in row else "仅上界 " + str(row["latency_upper_bound_ms"])
        print(row["mode"], index, latency, "ms",
              row["memory_after_3s"].get("rss_kib", "未覆盖全部进程"), "KiB", flush=True)
        if index:
            rows.append(row)

    with child(work / "bench", "rs", "cold", "-", profile,
               stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE, env=env) as probe:
        ready(probe.stdout, "ready")
        with (output / "launch.log").open("x") as log, child(LAUNCH, "run", env=env, stdout=sp.PIPE, stderr=log) as launcher:
            if not select.select([launcher.stdout], [], [], 20)[0]:
                raise RuntimeError("后台启动器未及时返回签名应用 PID")
            pid = launcher.stdout.readline().strip()
            if not pid.isdecimal() or int(pid) < 2:
                raise RuntimeError("后台启动器未返回有效的签名应用 PID")
            print(pid, file=probe.stdin, flush=True)
            cold = result(probe)

            def ax(*args):
                if launcher.poll() is not None:
                    raise RuntimeError("后台启动器已退出，停止操作")
                return sp.check_output([work / "ax", pid, *args], text=True, env=env, timeout=12)

            def capture(row, name):
                row["screenshot"] = False
                if "first_window_ms" in cold and os.getenv("NEUTRON_RS_AX_ONLY") != "1":
                    try:
                        row.update(json.loads(ax("capture", output / name)))
                        row["screenshot"] = True
                    except sp.CalledProcessError as error:
                        row["capture_exit"] = error.returncode
                if not row["screenshot"]:
                    (output / name.replace(".png", ".txt")).write_text(ax("tree"), encoding="utf-8")

            cold.update(frames=geometry(ax("tree"), startup=True), fresh_profile=True, background_requested=True)
            cold["viewport_matched"] = cold["frames"]["AXWebArea"] == [1160, 780]
            totals(profile, 0)
            capture(cold, "empty.png")
            record(cold, 1)
            if not cold["viewport_matched"]:
                ax("resize", "1160", "780")
                time.sleep(.25)
                geometry(ax("tree"))
            for index in range(runs + 1):
                row = warm(work, pid, ax, index)
                row["frames"] = geometry(ax("tree"))
                if index == runs:
                    capture(row, "answer.png")
                record(row, index)
            launcher.terminate()
            code = launcher.wait(timeout=20)
            if code == 2:
                raise RuntimeError("启动器曾观察到窗口在前台，本批作废")
            if code:
                raise RuntimeError("启动器未能确认后台测试应用退出")

    summary = {}
    for mode in ("cold", "warm"):
        group = [row for row in rows if row["mode"] == mode]
        values = {k: median(r[k] for r in group) for k in group[0]
                  if k.endswith("_ms") and all(k in r for r in group)}
        if all("rss_kib" in r["memory_after_3s"] for r in group):
            values["rss_kib"] = median(r["memory_after_3s"]["rss_kib"] for r in group)
        summary[mode] = dict(count=sum("latency_ms" in row for row in group), **values)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="默认仅核对签名、驱动、资料和体积，不启动 GUI 或监听端口")
    mode.add_argument("--run", action="store_true", help="后台启动签名应用一次，复用同一窗口在 18935 端口回放")
    parser.add_argument("--runs", type=int, default=5, help="预热后的热调用取样次数")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("取样次数须为正整数")
    tmp = CONTEXT / "tmp"
    base = CONTEXT / "rs-notes/performance"
    if EXE != EXE.resolve() or tmp != tmp.resolve() or base != base.resolve() or os.getenv("TMPDIR") != str(tmp):
        parser.error("请先执行 source .context/env.sh，不能通过符号链接重定向应用或测试目录")
    with TemporaryDirectory(dir=tmp, prefix="rs-bench-") as directory:
        work = Path(directory)
        size = prepare(work)
        print(json.dumps(size), flush=True)
        if not args.run:
            return
        output = base / time.strftime("rs-%Y%m%dT%H%M%SZ", time.gmtime())
        output.mkdir(parents=True)
        print(output, flush=True)
        size.update(macos=sp.check_output(["/usr/bin/sw_vers", "-productVersion"], text=True).strip(),
                    executable_mtime_ns=EXE.stat().st_mtime_ns, cold_runs=1, warm_runs=args.runs)
        (output / "bundle.json").write_text(json.dumps(size) + "\n")
        summary = measure(work, args.runs, output)
        if size["executable_mtime_ns"] != EXE.stat().st_mtime_ns:
            raise RuntimeError("测量期间签名应用发生变化，本批作废")
        (output / "medians.json").write_text(json.dumps(summary, indent=2) + "\n")
        print("单次冷启与热调用中位数", json.dumps(summary), flush=True)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("测量已终止"))
    try:
        main()
    except (OSError, ValueError, RuntimeError, sqlite3.Error, sp.SubprocessError) as error:
        sys.exit(str(error))
