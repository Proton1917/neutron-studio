"""合并同一签名版本的原始窗口截图和明确指定的离屏参考素材。"""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import shutil
import sys
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
TESTS = HERE.parents[1]
sys.path[:0] = [str(TESTS / p) for p in ("compare", "compare/fixtures", "macos/matrix")]
from evidence import ENTRY, REFERENCE, RESULTS, check_report, directory, require
from report import capture, read_json, records, render


def display_limits(slug, info):
    observed = info.get("observed", info)
    target = observed.get("target") or {}
    if target.get("opacity") == 0 or any(d["opacity"] == 0 for d in observed.get("disclosures", [])):
        return "目标不可见", "展开内容或浮层的实际不透明度为 0。"
    if any(layer["height"] == 0 for layer in target.get("clipped", [])):
        return "目标不可见", "展开区域高度为 0。"
    if slug.startswith("live-tool-reopen-") and any(x["opacity"] == 0 for x in info.get("results", [])):
        return "目标不可见", "工具详情已展开，但输出层不透明度为 0。"
    if slug.startswith("hover-") and info.get("controls", {}).get("after", {}).get("hovered") is False:
        return "目标未确认", "页内指针事件没有触发悬停样式。"
    if info.get("issues"):
        return "目标未确认", "。".join(info["issues"]) + "。"
    if target.get("opacity", 1) < .99:
        return "目标未确认", f"浮层不透明度仍为 {target['opacity']}。"
    if info.get("paintDiagnostic"):
        return "目标未确认", "显示或点击区域待实拍确认。"
    if slug.startswith(("math-", "sidebar-hidden-")) and observed.get("assistant"):
        bottom = observed.get("bottom") or observed["composer"][1]
        _, y, _, height = observed["assistant"][:4]
        if y >= bottom:
            return "目标不可见", "回答起点已在输入框下方。"
        if y + height > bottom:
            return "部分遮挡", "输入框遮住回答末尾，需滚动查看。"
    return "离屏参考", ""


def read_probe(folder, item):
    slug = item["slug"]
    meta = folder / (slug + ".json")
    group = folder.parent if folder.name.startswith("run-") else folder
    build = int(re.search(r"\d+$", group.name)[0])
    if group.name.startswith("web-messages-"):
        meta = folder / ("-".join(slug.rsplit("-", 2)[1:]) + ".json")
        require(meta.resolve() == meta, "不能通过链接加载消息记录")
        (saved,) = [r for r in read_json(meta) if r["name"] == slug]
        info = dict(saved["observed"], input=saved["topic"])
    else:
        require(meta.resolve() == meta, "不能通过链接加载截图记录")
        info = read_json(meta)
    if folder.parent.name == "web-appearance":
        run = folder / "run.json"
        require(run.resolve() == run, "不能通过链接加载侧栏记录")
        build = read_json(run)["runnerMtimeNs"]
        require(info["reference"] == slug and info["sidebarHidden"] and slug.startswith("sidebar-hidden-")
                and info["saved"]["app.zoom_factor"] == 1, slug + " 侧栏状态不符")
        info["input"] = item["input"]
    require(info.get("hidden") is True and info.get("build", build) == build
            and info.get("slug", slug) == slug and info.get("entry", ENTRY) == ENTRY
            and not info.get("signed") and all(info[field] == item[field] for field in ("input", "theme", "viewport")),
            slug + " 离屏采集与清单不符")
    status, reason = display_limits(slug, info)
    note = [status + "。", reason, "离屏 WebKit 不含系统窗口按钮，动画可能停在首帧。"]
    if info.get("note") and not info["note"].startswith(("隐藏窗口辅助记录", "隐藏 WKWebView 内容截图")):
        note.append(info["note"])
    note.extend(info.get("differences", []))
    return dict(theme=info["theme"], viewport=info["viewport"], scale=info["scale"], input=info["input"],
                surface="WKWebView.takeSnapshot", hidden=True, comparable=False, build=build,
                status=status, reason=reason, record=str(meta.relative_to(RESULTS)),
                note=" ".join(filter(None, note)))


def reference_status(item):
    old = capture(REFERENCE, item, "old")
    if "size" not in old:
        return "仅 RS" if item.get("comparable") is False else "缺原图"
    name = item["slug"].rsplit("-", 2)[0]
    if name == "long":
        data = read_json(REFERENCE / "old" / (item["slug"] + ".json"))
        formulas = data.get("observed", {}).get("formulas", [])
        if formulas and formulas[-1][1][1] >= old["viewport"][1]:
            return "末轮在屏外"
    if name == "settings":
        return "供应商待核"
    if old.get("error") or name.startswith("live-"):
        return "条件不同"
    return "有原图"


def coverage(build, plan, index):
    rows = list(index.values())
    lines = [f"# 界面对照 · {len(rows)} 项", "",
             f"签名应用编号为 `{build}`。各项优先使用同版签名应用原图，缺项仅列指定的公开离屏样本。",
             "离屏图不含系统窗口控件。隐藏 WebKit 的动画可能停在首帧，控件已打开时画面仍可能空白。"
             "“目标不可见”只说明截图无法展示目标内容。实拍数量仅表示采集覆盖。", ""]
    for label, key in (("来源", "source"), ("画面", "status"), ("原版 2.3.5", "reference")):
        counts = Counter(row[key] for row in rows)
        lines += [f"**{label}**  " + " · ".join(f"{k} {n}" for k, n in counts.items()), ""]
    lines += ["560 × 480 低于原版最小窗口尺寸。实时回放使用的原版参考图来自隐藏窗口，重开时原版只重载页面。"
              "协作 Pro 和部分编辑操作的参考条件也有差异。模型服务页需核对选中的供应商。"
              "点击状态名查看两侧的采集说明。", "",
              "| 状态 | 主题 | 窗口 | 原版 | RS 来源 | 画面 | 限制 |", "|---|---|---|---|---|---|---|"]
    for item in plan:
        slug = item["slug"]
        row = index[slug]
        theme = "浅色" if item["theme"] == "light" else "深色"
        size = " × ".join(map(str, item["viewport"]))
        link = f"[{item['title']}](gallery.html#{slug})"
        lines.append(f"| {link} | {theme} | {size} | {row['reference']} | {row['source']} | "
                     f"{row['status']} | {row.get('reason') or '—'} |")
    return "\n".join(lines) + "\n"


def publish(build, probes):
    target = directory(build)
    plan = list(records(REFERENCE))
    check_report(build, plan)
    target.mkdir(parents=True, exist_ok=True)
    folders = []
    for name in probes:
        require(re.fullmatch(r"web-(?:messages-\d+(?:/run-\d+)?|(?:actions|drafts|panels|nav|live)-\d+|appearance/\d+)", name),
                "只接受公开对照样本的离屏采集目录")
        path = RESULTS / name
        require(path.resolve() == path and path.is_dir(), f"找不到原始采集目录 {name}")
        folders.append(path)
    index = {}
    with TemporaryDirectory(dir=target, prefix="gallery-") as work:
        output = Path(work)
        (output / "rs").mkdir()
        for item in plan:
            slug = item["slug"]
            reference = reference_status(item)
            image = slug + ".png"
            source = target / "rs" / image
            if source.is_file():
                meta = read_json(source.with_suffix(".json"))
                if reference == "供应商待核":
                    expected = "硅基流动" if slug == "settings-light-1160" else "OpenRouter"
                    if any(line.startswith("AXHeading ") and expected in line for line in meta.get("controls", [])):
                        reference = "有原图"
                kind = "签名窗口" if meta.get("onscreen") else "签名应用离屏"
                status = "已实拍" if meta.get("onscreen") else "离屏参考"
                record = str(source.with_suffix(".json").relative_to(RESULTS))
            else:
                source = next((path / image for path in folders
                               if (path.parent.name != "web-appearance" or slug.startswith("sidebar-hidden-"))
                               and (path / image).is_file()), None)
                if not source:
                    index[slug] = dict(source="待采集", status="缺图", reference=reference)
                    continue
                meta = read_probe(source.parent, item)
                status, record = meta["status"], meta["record"]
                kind = "离屏参照" if status == "离屏参考" else "离屏待核"
            if reference in ("条件不同", "末轮在屏外", "供应商待核"):
                meta["comparable"] = False
                item["note"] = " ".join(filter(None, (item.get("note"), f"原版{reference}，仅供参考。")))
            require(source.resolve() == source, "不能通过链接加载截图")
            shutil.copyfile(source, output / "rs" / image)
            (output / "rs" / (slug+".json")).write_text(json.dumps(meta, ensure_ascii=False))
            captured = capture(output, item, "rs")
            require("size" in captured and captured.get("error") in (None, "采集记录指定仅供参考"),
                    f"{slug} 原图尺寸或内容不符")
            index[slug] = dict(source=kind, image=str(source.relative_to(RESULTS)), record=record,
                               status=status, reference=reference, reason=meta.get("reason", ""))
        (output / "states.json").write_text(json.dumps(plan, ensure_ascii=False))
        render(output, reference=REFERENCE)
        (output / "index.html").replace(target / "gallery.html")
        (output / "sources.json").write_text(json.dumps(index, ensure_ascii=False, indent=2) + "\n")
        (output / "sources.json").replace(target / "sources.json")
        (output / "coverage.md").write_text(coverage(build, plan, index))
        (output / "coverage.md").replace(target / "coverage.md")
    print(dict(Counter(r["source"] for r in index.values())))
    print(target / "coverage.md")
    print(target / "gallery.html")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=int, help="签名应用的 executableMtimeNs")
    parser.add_argument("--probe", nargs="+", default=[], help="按优先顺序列出同一入口的公开离屏采集目录")
    args = parser.parse_args()
    publish(args.build, args.probe)
