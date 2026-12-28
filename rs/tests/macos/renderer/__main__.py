"""对照 2.3.5 React 原版和签名 WKWebView。只连接已启动的后台实例。"""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys

sys.dont_write_bytecode = True
TESTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(TESTS / path) for path in ("compare", "compare/fixtures", "macos/matrix")]

from evidence import HOME, REFERENCE, Renderer, check_report, manifest, prepare, profile, report, require, snapshot
from driver import Missing
import flows
from observe import STAGES, replay_profile, watch
from manual import MANUAL, hold
from report import capture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--list", action="store_true", help="列出基准、自动操作和待专项采集的状态")
    mode.add_argument("--seed", type=Path, help="在 .context 下的新目录写入静态公开样本")
    mode.add_argument("--seed-replay", type=Path, help="另建空话题的本机回放资料，不启动应用或回放服务")
    mode.add_argument("--check-profile", action="store_true", help="只读核对公开样本和初始选择")
    mode.add_argument("--tree", type=int, metavar="PID", help="输出静态样本的辅助功能控件树")
    mode.add_argument("--run", type=int, metavar="PID", help="在同一签名实例执行可自动化的静态操作")
    mode.add_argument("--hold", type=int, metavar="PID", help="在新入口等候录入专项截图名，不驱动任何控件")
    mode.add_argument("--watch", type=int, metavar="PID", help="只观察本机公开回放，需指定主题和时点")
    mode.add_argument("--report", type=int, metavar="BUILD", help="只打包本次构建的新图和原版基准")
    parser.add_argument("--theme", choices=["light", "dark"])
    parser.add_argument("--width", type=int, choices=[1160, 960, 560])
    parser.add_argument("--only", nargs="+", help="指定状态名，例如 math reasoning models")
    parser.add_argument("--resume", action="store_true", help="只跳过本次构建已采集的状态")
    args = parser.parse_args()
    cases = manifest()
    if args.seed or args.seed_replay:
        target = args.seed or args.seed_replay
        prepare(target, args.theme or "light", replay=bool(args.seed_replay))
        os.environ["NEUTRON_RS_DATA_DIR"] = str(target.absolute())
    if args.seed_replay:
        print(json.dumps(snapshot(replay_profile(), replay=True), ensure_ascii=False))
        return
    if args.check_profile or args.seed:
        print(json.dumps(snapshot(profile()), ensure_ascii=False))
        return
    if args.report is not None:
        return report(args.report, cases)
    if args.tree is not None:
        ui = Renderer(args.tree, inspect=True)
        print(ui.tree)
        return
    if args.watch is not None:
        require(args.theme and args.only and set(args.only) <= set(STAGES) and args.width in (None, 1160),
                "请用 --theme 和 --only 指定本机回放时点。")
        ui = Renderer(args.watch, replay=replay_profile())
        check_report(ui.build, cases)
        by_slug = {case["slug"]: case for case in cases}
        return watch(ui, {k: by_slug[f"{k}-{args.theme}-1160"] for k in args.only})
    if args.hold is not None:
        ui = Renderer(args.hold)
        check_report(ui.build, cases)
        return hold(ui, cases)
    if args.only and args.run is not None:
        invalid = set(args.only) - flows.AUTOMATIC if args.only != ["draft-files"] else set()
        require(not invalid, f"以下状态需单独采集或名称不符：{sorted(invalid)}")
    groups = {}
    for case in cases:
        key = case["slug"].rsplit("-", 2)[0]
        width, theme = case["viewport"][0], case["theme"]
        if args.width and args.width != width or args.theme and args.theme != theme:
            continue
        if args.only and key not in args.only:
            continue
        if args.list:
            old = capture(REFERENCE, case, "old")
            how = "自动" if key in flows.AUTOMATIC else "观察回放" if key in STAGES else "专项" if key in MANUAL else "未覆盖"
            if key == "draft-files":
                how = "单独选取附件"
            print(case["slug"], "原版" if "size" in old else "仅 RS" if width == 560 else "缺原版", how,
                  case["title"], sep="\t")
        groups.setdefault((width, theme), {})[key] = case
    require(groups, "没有符合筛选条件的状态。")
    if args.list:
        return
    ui = Renderer(args.run)
    check_report(ui.build, cases)
    if args.only == ["draft-files"]:
        pending = [group["draft-files"] for group in groups.values()
                   if not args.resume or not (ui.folder / "rs" / (group["draft-files"]["slug"] + ".png")).is_file()]
        if pending:
            flows.draft_files(ui, pending)
        return check_report(ui.build, cases)
    missed = []
    for pair, items in groups.items():
        pending = {k: item for k, item in items.items() if k in flows.AUTOMATIC and
                   (not args.resume or not (ui.folder / "rs" / (item["slug"] + ".png")).is_file())}
        if not pending:
            continue
        print("采集", *pair, len(pending), flush=True)
        flows.prepare(ui, next(iter(pending.values())))
        for group in flows.GROUPS:
            if any(k in pending for k in group):
                print("操作", *[k for k in group if k in pending], flush=True)
                try:
                    flows.collect(ui, group, pending)
                except Missing as error:
                    if group[0] not in flows.HOVER:
                        raise
                    ui.wait(*HOME)
                    missed.append(pending[group[0]]["slug"])
                    print("未确认", missed[-1], error, flush=True)
        profile()
    check_report(ui.build, cases)
    require(not missed, "悬停或用量详情尚未通过：" + "、".join(missed))


if __name__ == "__main__":
    try:
        main()
    except (argparse.ArgumentTypeError, ValueError, OSError, RuntimeError, sqlite3.Error, subprocess.SubprocessError) as error:
        sys.exit("采集停止，" + str(error))
