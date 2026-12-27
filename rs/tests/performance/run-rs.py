"""从本工作树的签名应用量取原版 React 入口启动、热调用、长短话题切换和进程 RSS。"""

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
from contextlib import contextmanager
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory

from conversation import (LAST, build_long, check_settings, database, draft, prepare_database, selected,
                          stored_turns, topic_rows, wait_for)
from replay import ANSWER, HOST, PORT, QUESTION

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
    prepare_database(work / "profile", model)
    check_settings(work / "profile")
    totals(work / "profile", 0)
    return json.loads(sp.check_output([work / "bench", "rs", "size"]))


def totals(profile, turns):
    with database(profile) as db:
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
    missing = [item for item in ['AXButton "打开全局搜索"', 'AXPopUpButton "已选模型"', 'AXButton "编辑助手: ',
                                 "AXTextArea", 'AXButton "发送"', 'AXButton "新对话"']
               if item not in tree]
    if missing or len(frames) != 2 or (not startup and frames["AXWebArea"] != [1160, 780]):
        raise RuntimeError(f"窗口条件不符，实际为 {frames}，未见 {missing}")
    return frames


def warm(work, pid, ax, index, targeted=False):
    profile = work / "profile"
    check_settings(profile)
    draft(ax, QUESTION, new=index > 0)
    topic, _, leaf, count = selected(profile)
    if count or leaf:
        raise RuntimeError("未切到独立空话题")
    with child(sys.executable, "-B", HERE / "replay.py", stdout=sp.PIPE, stderr=sp.PIPE) as server:
        ready(server.stderr, f"http://{HOST}:{PORT}/v1")
        with child(work / "bench", "rs", "observe" if targeted else "warm", str(pid), work / "profile",
                   stdin=server.stdout, stdout=sp.PIPE, stderr=sp.PIPE,
                   env=dict(os.environ, NEUTRON_RS_BACKGROUND="1")) as probe:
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
    if targeted:
        row["press_to_last_line_ms"] = elapsed + row["last_line_ms"]
        row["bounds"] = observation_bounds(row)
    totals(profile, index + 1)
    if selected(profile)[0] != topic or stored_turns(profile, topic) != [("user", QUESTION), ("assistant", ANSWER)]:
        raise RuntimeError("当前话题的实际提问、模型或回答不符")
    row.update(topic=topic)
    return row


def sidebar_trace(row, returned):
    """Split the AX action, selected tab, content and full-tree completion on the same uptime clock."""
    pressed, scans, mode = row["pressed_ns"], row["scans"], row["mode"]
    if returned < pressed or not scans or scans[-1]["end_ns"] != row["seen_ns"] or not scans[-1]["reached"]:
        raise RuntimeError("侧栏操作或控件树时序不完整")
    row.update(press_return_ns=returned, press_call_ms=(returned - pressed) / 1e6,
               scan_count=len(scans), failed_reads=sum(s["failed_reads"] for s in scans),
               max_scan_ms=max(s["end_ns"] - s["start_ns"] for s in scans) / 1e6,
               max_read_ms=max(s["longest_read_ms"] for s in scans))
    marker = "search_ns" if mode == "topics" else "assistant_row_ns"
    for scan in scans:
        controls = scan["controls"]
        if controls.get(mode) == 1 and controls[mode + "_ns"] >= pressed:
            row.setdefault("tab_upper_bound_ms", (controls[mode + "_ns"] - pressed) / 1e6)
        if marker in controls and controls[marker] >= pressed:
            row.setdefault("content_upper_bound_ms", (controls[marker] - pressed) / 1e6)
        # A missing subtree or a failed read alone is not evidence of an unchanged tab.
        if (scan["start_ns"] >= pressed and not scan["reached"] and scan["web"]
                and controls.get(mode) == 0 and not scan["failed_reads"]):
            row["confirmed_previous_scan_ns"] = scan["start_ns"]


def interact(work, pid, ax, mode, *target, trace=False):
    profile = work / "profile"
    with child(work / "bench", "rs", mode, pid, profile, stdout=sp.PIPE, stderr=sp.PIPE,
               env=dict(os.environ, NEUTRON_RS_BACKGROUND="1", NEUTRON_RS_TRACE_SIDEBAR=str(int(trace)))) as probe:
        if target:
            ready(probe.stderr, "观察已就绪")
            if trace:
                pressed, returned = map(int, ax("timed-press", *target, span=True).split())
            else:
                pressed = int(ax("timed-press", *target))
        row = result(probe)
    if target:
        if row["seen_ns"] < pressed:
            raise RuntimeError("交互前已有目标内容")
        row.update(pressed_ns=pressed, latency_ms=(row["seen_ns"] - pressed) / 1e6)
        if trace:
            sidebar_trace(row, returned)
    if mode in ("idle", "short", "long"):
        samples = [row[f"memory_after_{t}s"].get("rss_kib") for t in (3, 4, 5)]
        if None not in samples:
            row.update(settled_rss_kib=median(samples), rss_range_kib=max(samples)-min(samples))
    return row


def observation_bounds(row):
    bounds = {}
    for name, end, interval in (("first_body", "first_body_ms", "first_body_probe_interval_ms"),
                                ("last_line", "last_line_ms", "last_line_probe_interval_ms"),
                                ("ready", "latency_ms", "last_probe_interval_ms")):
        high, span = row[end], row[interval]
        if not 0 <= span <= high:
            raise ValueError("AX 采样时间范围无效")
        bounds[name] = dict(lower_ms=high-span, upper_ms=high, width_ms=span, upper_bound_only=(high == span))
    return bounds


def warm_rounds(runs, targeted=False, both=False):
    methods = ("tree", "targeted") if both else ("targeted" if targeted else "tree",)
    for batch, method in enumerate(methods):
        for index in range(runs + 1):
            # The topic count spans batches, but each observer has its own discarded warm-up.
            yield batch * (runs + 1) + index, method, index


def label_observation(row):
    """Report AX reads as bounds, keeping request and server timings on their original clocks."""
    if row["mode"] in ("cold", "idle"):
        return
    if "bounds" not in row:
        start = row["received_ns"] if row["mode"] == "warm_tree" else row["pressed_ns"]
        row["method"] = "full_tree"
        row["bounds"] = {}
        for marker, field, previous in (("first_body", "first_body_ms", "first_body_previous_scan_ns"),
                                        ("ready", "latency_ms", "previous_scan_ns")):
            if field not in row:
                continue
            if "scans" in row:
                previous = "confirmed_previous_scan_ns"
            # AX can change during a traversal. Its end is too late to bound the previous negative read.
            low = max(0, row.get(previous, start) - start) / 1e6
            high = row[field]
            if not 0 <= low <= high:
                raise ValueError("AX 遍历时间范围无效")
            row["bounds"][marker] = dict(lower_ms=low, upper_ms=high, width_ms=high-low,
                                         upper_bound_only=low == 0)
    for key in ("latency", "first_body", "last_line", "press_to_body", "press_to_last_line", "press_to_done"):
        if key + "_ms" in row:
            row[key + "_upper_bound_ms"] = row.pop(key + "_ms")


def summarize(rows):
    summary = {}
    for mode in dict.fromkeys(r["mode"] for r in rows):
        group = [row for row in rows if row["mode"] == mode]
        values = {k: median(r[k] for r in group) for k in group[0]
                  if (k.endswith("_ms") or k in ("settled_rss_kib", "rss_range_kib")) and all(k in r for r in group)}
        if all("rss_kib" in r.get("memory_after_3s", {}) for r in group):
            values["rss_kib"] = median(r["memory_after_3s"]["rss_kib"] for r in group)
        if all("bounds" in r for r in group):
            values["methods"] = sorted({r["method"] for r in group})
            values["bounds"] = {}
            for marker in group[0]["bounds"]:
                if not all(marker in r["bounds"] for r in group):
                    continue
                samples = [r["bounds"][marker] for r in group]
                values["bounds"][marker] = dict(
                    median_lower_ms=median(s["lower_ms"] for s in samples),
                    median_upper_ms=median(s["upper_ms"] for s in samples),
                    widest_ms=max(s["width_ms"] for s in samples),
                    upper_bound_only_count=sum(s["upper_bound_only"] for s in samples))
        count = sum("latency_ms" in row or ("bounds" in row and not row["bounds"]["ready"]["upper_bound_only"])
                    for row in group)
        summary[mode] = dict(count=count, samples=len(group), **values)
    return summary


def historical():
    # The reference may be absent in a source checkout. Never launch the old application to fill it in.
    path = CONTEXT / "old-profile/metrics.jsonl"
    if not path.is_file():
        return None
    if path.resolve() != path or path.stat().st_nlink != 1:
        raise RuntimeError("历史基准不能通过链接")
    rows = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    if not all(r["target"] == r["version"] == "2.3.5" and r["mode"] in ("cold", "warm") for r in rows):
        raise RuntimeError("旧版基准记录与目标不符")
    return summarize([r for r in rows if not r["warmup"]])


def comparison(summary, reference):
    notes = [
        "冷启动仅各自报告。2.3.5 包含 Inspector 暂停与隔离准备，RS 只启动一次且要求不激活。",
        "热调用统一从解析本机请求体到 AX 发现末行、输入框及发送按钮。不是绘制时间或真实推理速度。",
        "RSS 为同一时点进程求和，共享页会重复计算。WebKit 归属不足时不给出总和。",
        "侧栏、长短话题和 3 至 5 秒的连续采样仅有 RS 结果。",
    ]
    result = dict(notes=notes, rs=summary, reference=reference)
    if "warm_tree" in summary:
        notes.extend([
            "warm_tree 沿用 2.3.5 的全树遍历和判定条件，warm_targeted 单独定点查询。两组同题、同进程，分别预热。",
            "带 upper_bound_ms 的字段为 AX 首见上界。samples 含仅有上界的观测，count 只计能确定前次未命中的观测。",
            "历史 latency_ms 是 AX 首次观察到就绪的读数。两组均保留观察区间，不从上界计算提速。",
        ])
        return result
    if "bounds" in summary["warm"]:
        notes.append("本批为定点 AX 观察，旧基准为全树遍历。起点与就绪条件沿用，观察开销不同，不能据此计算提速。")
        notes.append("bounds 为相邻检测给出的 AX 观察区间，不含系统通知、辅助功能树同步或画面合成的未知延迟。")
        return result
    if reference and "warm" in reference:
        current, old = summary["warm"], reference["warm"]
        difference = current["latency_ms"] - old["latency_ms"]
        interval = max(old["last_probe_interval_ms"], current["last_probe_interval_ms"])
        result.update(warm_delta_ms=difference, within_probe_interval=abs(difference) <= interval,
                      same_warm_sample_count=current["count"] == old["count"])
    return result


def measure(work, runs, output, targeted=False, both=False, diagnose_sidebar=False):
    profile = work / "profile"
    env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(work), CFFIXED_USER_HOME=str(work),
               TMPDIR=str(work), NEUTRON_RS_DATA_DIR=str(profile), NEUTRON_RS_BACKGROUND="1")
    rows = []

    def record(row, index):
        if row["pid"] != int(pid) or row["process_start_ns"] != cold["process_start_ns"]:
            raise RuntimeError("目标进程已变化")
        if both:
            label_observation(row)
        row.update(round=index, warmup=index == 0)
        with (output / "metrics.jsonl").open("a", encoding="utf-8") as log:
            print(json.dumps(row, ensure_ascii=False), file=log)
        latency = f'{row["latency_ms"]:.2f} ms' if "latency_ms" in row else ""
        if "latency_upper_bound_ms" in row:
            latency = f'AX 上界 {row["latency_upper_bound_ms"]:.2f} ms'
        memory = row.get("memory_after_3s")
        print(row["mode"], index, latency, memory.get("rss_kib", "未覆盖全部进程") if memory else "",
              "KiB" if memory else "", flush=True)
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

            executable = EXE.stat()

            def ax(*args, text=None, span=False):
                current = EXE.stat()
                if (launcher.poll() is not None or not os.path.samestat(current, executable)
                        or current.st_mtime_ns != executable.st_mtime_ns):
                    raise RuntimeError("后台启动器已退出或包已更新，停止操作")
                options = dict(env, NEUTRON_RS_AX_PRESS_SPAN="1") if span else env
                return sp.check_output([work / "ax", pid, *args], text=True, input=text, env=options, timeout=12)

            def capture(row, name):
                row["screenshot"] = False
                if os.getenv("NEUTRON_RS_AX_ONLY") != "1":
                    try:
                        info = json.loads(ax("capture", output / name))
                        if info["pid"] != int(pid):
                            raise RuntimeError("截图 PID 不符")
                        row.update(info)
                        row["screenshot"] = True
                    except sp.CalledProcessError as error:
                        row["capture_exit"] = error.returncode
                if not row["screenshot"]:
                    row["onscreen"] = None
                (output / name.replace(".png", ".ax")).write_text(ax("tree"), encoding="utf-8")

            tree = wait_for(ax, empty=True)
            if 'AXButton "编辑助手: 默认助手"' not in tree or selected(profile)[2:] != (None, 0):
                raise RuntimeError("请确认当前选中的是默认助手的空白话题")
            cold.update(frames=geometry(tree, startup=True), fresh_profile=True,
                        database_prepared=True, preferences=check_settings(profile), background_requested=True)
            cold["viewport_matched"] = cold["frames"]["AXWebArea"] == [1160, 780]
            totals(profile, 0)
            capture(cold, "empty.png")
            record(cold, 1)
            if not cold["viewport_matched"]:
                width, height = cold["frames"]["AXWindow"]
                w, h = cold["frames"]["AXWebArea"]
                ax("resize", str(width + 1160 - w), str(height + 780 - h))
                time.sleep(.25)
                geometry(ax("tree"))
            for serial, method, index in warm_rounds(runs, targeted, both):
                row = warm(work, pid, ax, serial, method == "targeted")
                if both:
                    row.update(mode="warm_" + method, request=serial + 1)
                row["frames"] = geometry(ax("tree"))
                if index == runs:
                    capture(row, f"answer-{method}.png" if both else "answer.png")
                record(row, index)
            if not targeted:
                additional_runs(work, pid, ax, profile, runs, record, capture, diagnose_sidebar)
            check_settings(profile)
            launcher.terminate()
            code = launcher.wait(timeout=20)
            if code == 2:
                raise RuntimeError("启动器曾观察到窗口在前台，本批作废")
            if code:
                raise RuntimeError("启动器未能确认后台测试应用退出")

    return summarize(rows)


def sidebar_runs(work, pid, ax, runs, record, phase=None):
    if not re.search(r'AXCheckBox "话题" "0"', ax("tree")):
        ax("press", "AXCheckBox=助手")
        time.sleep(.3)
    if phase:
        profile = work / "profile"
        before = selected(profile)
        if before[3] != (2 if phase == "early" else LAST * 2):
            raise RuntimeError("侧栏测量时当前话题轮数不符")
    for index in range(1, runs + 1):
        for mode, button in (("topics", "话题"), ("assistants", "助手")):
            row = interact(work, pid, ax, mode, "AXCheckBox=" + button, trace=bool(phase))
            if phase:
                if selected(profile) != before:
                    raise RuntimeError("侧栏页签切换改变了当前话题或回答")
                row.update(mode=f"{phase}_{mode}", phase=phase, topic=before[0], message_count=before[3])
            record(row, index)


def additional_runs(work, pid, ax, profile, runs, record, capture, diagnose_sidebar=False):
    record(interact(work, pid, ax, "idle"), 1)
    if diagnose_sidebar:
        sidebar_runs(work, pid, ax, runs, record, "early")
    long_id = build_long(profile, ax)
    long_title = selected(profile)[1]
    print("长对话已回读", LAST, "轮，开始交互计时", flush=True)
    sidebar_runs(work, pid, ax, runs, record, "long" if diagnose_sidebar else None)
    if diagnose_sidebar:
        time.sleep(6)
        sidebar_runs(work, pid, ax, runs, record, "settled")
    ax("press", "AXCheckBox=话题")
    time.sleep(.3)
    entries = topic_rows(ax("tree"))
    long_row, = [(name, n) for name, n, active in entries if active]
    short_row = next((name, n) for name, n, active in entries if not active)
    for index in range(1, runs + 1):
        for mode, (label, n) in [("short", short_row), ("long", long_row)]:
            row = interact(work, pid, ax, mode, "AXStaticText=" + label, str(n))
            topic, title, _, count = selected(profile)
            if mode == "long":
                if topic != long_id or title != long_title or count != LAST * 2:
                    raise RuntimeError("未选中目标长对话")
            elif count != 2 or stored_turns(profile, topic) != [("user", QUESTION), ("assistant", ANSWER)]:
                raise RuntimeError("未选中基准单轮回答")
            row.update(topic=topic, message_count=count, frames=geometry(ax("tree")))
            if index == runs:
                capture(row, mode + ".png")
            record(row, index)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="默认仅核对签名、驱动、资料和体积，不启动 GUI 或监听端口")
    mode.add_argument("--run", action="store_true", help="后台启动签名应用一次，复用同一窗口在 18935 端口回放")
    parser.add_argument("--runs", type=int, default=3, help="预热后的热调用与交互取样次数，旧基准为 3")
    observer = parser.add_mutually_exclusive_group()
    observer.add_argument("--targeted", action="store_true", help="只测启动与短答，热调用使用定点 AX 观察器")
    observer.add_argument("--both", action="store_true", help="同进程先全树、再定点，各预热一次并取样，再测长短切换")
    parser.add_argument("--diagnose-sidebar", action="store_true", help="在 --both 基础上记录短答、48 轮与空闲后每次侧栏 AX 遍历")
    args = parser.parse_args()
    if args.diagnose_sidebar:
        if args.targeted:
            parser.error("--diagnose-sidebar 需要完整的长短话题流程")
        args.both = True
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
        reference = historical()
        if reference:
            print("2.3.5 既有基准", json.dumps(reference, ensure_ascii=False), flush=True)
        if not args.run:
            return
        prefix = "rs-sidebar-" if args.diagnose_sidebar else "rs-both-" if args.both else "rs-targeted-" if args.targeted else "rs-"
        output = base / time.strftime(prefix + "%Y%m%dT%H%M%SZ", time.gmtime())
        output.mkdir(parents=True)
        print(output, flush=True)
        size.update(macos=sp.check_output(["/usr/bin/sw_vers", "-productVersion"], text=True).strip(),
                    executable_mtime_ns=EXE.stat().st_mtime_ns, cold_runs=1, warm_runs=args.runs,
                    entry="src/renderer/windows/main/entryPoint.tsx", long_turns=0 if args.targeted else LAST,
                    warm_observer="both" if args.both else "targeted" if args.targeted else "tree",
                    synthetic=True, background=True, database_prepared=True, target_viewport=[1160, 780])
        if args.both:
            size.update(warm_observers=["tree", "targeted"], warm_runs_total=2 * args.runs, warmups=2)
        if args.diagnose_sidebar:
            size.update(sidebar_phases=["early", "long", "settled"], sidebar_idle_seconds=6)
        (output / "bundle.json").write_text(json.dumps(size) + "\n")
        try:
            summary = measure(work, args.runs, output, args.targeted, args.both, args.diagnose_sidebar)
            if size["executable_mtime_ns"] != EXE.stat().st_mtime_ns:
                raise RuntimeError("测量期间签名应用发生变化，本批作废")
        except BaseException as error:
            (output / "incomplete.json").write_text(json.dumps(
                dict(complete=False, reason=str(error), error=type(error).__name__), ensure_ascii=False) + "\n")
            raise
        (output / "comparison.json").write_text(json.dumps(
            comparison(summary, reference), indent=2, ensure_ascii=False) + "\n")
        (output / "medians.json").write_text(json.dumps(summary, indent=2) + "\n")
        print("单次冷启与热调用中位数", json.dumps(summary), flush=True)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("测量已终止"))
    try:
        main()
    except (OSError, ValueError, RuntimeError, sqlite3.Error, sp.SubprocessError) as error:
        sys.exit(str(error))
