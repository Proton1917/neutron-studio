"""在已启动的隔离 RS 上逐项采集对照图。

先用 tests/compare/fixtures/seed.py --rs 创建隔离资料，按 tests/macos/README.md
编译 rs-ax。只复用已分配的后台签名包 PID，设置 NEUTRON_RS_BACKGROUND=1 和相同的
NEUTRON_RS_DATA_DIR。脚本不会启动、激活或退出应用，也不会打开系统文件面板。
从工作树根目录执行 python3 -B rs/tests/macos/matrix PID --width 1160 --theme light
--only math reasoning。默认运行全部静态状态，替换 .context/rs-notes/compare/rs
中对应的同名截图。含公开的 Python 脚本、MCP 算术服务与设置回读，不发送提问。
"""

import argparse
import os
import sqlite3
import subprocess
import sys
from pathlib import Path

sys.dont_write_bytecode = True
COMPARE = Path(__file__).resolve().parents[2] / "compare"
sys.path[:0] = [str(COMPARE / "fixtures"), str(COMPARE)]

from driver import Driver, EXE, Missing, OUTPUT, verify_sample
from report import capture
from states import STATES, states
import chat
import panels
import stdio


def completed(item):
    try:
        image = capture(OUTPUT.parent, item, "rs")
    except (OSError, ValueError):
        return False
    return ("size" in image and not image["planned"] and
            image.get("error") in (None, "采集记录指定仅供参考") and
            all(image[k] == item[k] for k in ("viewport", "theme", "input")))


def scenario(ui, wait_files=False):
    def attempt(keys, action):
        targets = ui.todo.intersection(keys)
        if targets:
            try:
                action()
            except Missing as error:
                print("操作未完成", *sorted(targets), str(error), file=sys.stderr, flush=True)
                for key in targets & ui.todo:
                    ui.record_missing(key, str(error))
                if not targets & ui.todo:
                    raise

    ui.prepare()
    if set(ui.items) == {"draft-files"}:
        chat.show_math(ui)
        attempt(["draft-files"], lambda: panels.pending_files(ui, wait_files))
        return
    chat.run(ui, attempt)
    if ui.todo:
        panels.run(ui, attempt)
    if ui.todo.intersection(stdio.KEYS):
        attempt(stdio.KEYS, lambda: stdio.run(ui))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    keys = {key for entries in STATES.values() for key, _, _ in entries}
    parser.add_argument("pid", nargs="?", type=int, help="签名 RS 的 PID")
    parser.add_argument("--theme", choices=["light", "dark"])
    parser.add_argument("--width", type=int, choices=[1160, 960, 560])
    parser.add_argument("--only", nargs="+", choices=sorted(keys), metavar="STATE")
    parser.add_argument("--list", action="store_true", help="列出匹配的状态和输入")
    parser.add_argument("--check-profile", action="store_true", help="只核对隔离样本，不操作窗口")
    parser.add_argument("--resume", action="store_true", help="仅补缺失或记录不符的静态图，保留历史图片")
    parser.add_argument("--wait-files", action="store_true", help="到附件组时停一次，等已排班人员添加三份样本后按回车")
    args = parser.parse_args()
    batches = {}
    for item in states(None):
        slug = item["slug"]
        key = slug.rsplit("-", 2)[0]
        pair = item["viewport"][0], item["theme"]
        if (args.width and args.width != pair[0]) or (args.theme and args.theme != pair[1]):
            continue
        if args.only and key not in args.only:
            continue
        if args.resume and completed(item):
            continue
        batches.setdefault(pair, {})[key] = item
        if args.list:
            print(slug, item["title"], repr(item["input"]), sep="\t")
    if not batches and not args.resume:
        parser.error("所选窗口没有这些状态。")
    if args.list or (not batches and not args.check_profile):
        return 0
    if not args.check_profile and (not args.pid or args.pid < 1):
        parser.error("请指定已启动的签名应用 PID。")
    missing = []
    try:
        verify_sample()
        if args.check_profile:
            print("检测到公开合成话题和配套 Python 统计代码。")
            return 0
        if os.environ.get("NEUTRON_RS_BACKGROUND") != "1":
            parser.error("静态采集仅使用已分配的后台实例，请设置 NEUTRON_RS_BACKGROUND=1。")
        # 附件只添加一次。未确认该草稿时不反复切换窗口。
        groups = [(pair, {k: v for k, v in items.items() if (k == "draft-files") == files})
                  for files in (False, True) for pair, items in batches.items()]
        build = EXE.stat().st_mtime_ns
        skip_files = False
        wait_files = args.wait_files
        for pair, items in groups:
            if not items:
                continue
            if skip_files:
                missing.append(items["draft-files"]["slug"])
                continue
            print("开始采集", *pair, len(items), "项", flush=True)
            ui = Driver(args.pid, items, build=build)
            scenario(ui, wait_files)
            missing.extend(item["slug"] for key, item in items.items() if key in ui.todo)
            if "draft-files" in items:
                wait_files = False
                skip_files = bool(ui.todo)
    except (ValueError, OSError, sqlite3.Error, RuntimeError, subprocess.TimeoutExpired) as error:
        print("本轮停止，", error, file=sys.stderr)
        return 2
    total = sum(map(len, batches.values()))
    print(f"本轮已采集 {total - len(missing)}/{total} 项")
    if missing:
        print("待补", *missing)
    return int(bool(missing))


if __name__ == "__main__":
    sys.exit(main())
