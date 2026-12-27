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


def read_probe(folder, item):
    slug = item["slug"]
    meta = folder / (slug + ".json")
    build = int(re.search(r"\d+$", folder.name)[0])
    if folder.name.startswith("web-messages-"):
        meta = folder / ("-".join(slug.rsplit("-", 2)[1:]) + ".json")
        require(meta.resolve() == meta, "不能通过链接加载消息记录")
        (saved,) = [r for r in read_json(meta) if r["name"] == slug]
        info = dict(saved["observed"], input=saved["topic"])
    else:
        require(meta.resolve() == meta, "不能通过链接加载截图记录")
        info = read_json(meta)
    if folder.parent.name == "web-appearance":
        require(info["reference"] == slug and info["sidebarHidden"] and slug.startswith("sidebar-hidden-")
                and info["saved"]["app.zoom_factor"] == 1, slug + " 侧栏状态不符")
        info["input"] = item["input"]
    require(info.get("hidden") is True and info.get("build", build) == build
            and info.get("slug", slug) == slug and info.get("entry", ENTRY) == ENTRY
            and not info.get("signed") and all(info[field] == item[field] for field in ("input", "theme", "viewport")),
            slug + " 离屏采集与清单不符")
    diagnostic = info.get("paintDiagnostic") or info.get("issues")
    note = ["离屏 WebKit，未包含系统窗口按钮。动画可能停在首帧。"]
    if diagnostic:
        note.append("目标内容的显示或点击区域仍待实拍确认。")
    if info.get("note") and not info["note"].startswith(("隐藏窗口辅助记录", "隐藏 WKWebView 内容截图")):
        note.append(info["note"])
    note.extend(info.get("issues", []))
    return dict(theme=info["theme"], viewport=info["viewport"], scale=info["scale"], input=info["input"],
                surface="WKWebView.takeSnapshot", hidden=True, comparable=False, build=build,
                paintDiagnostic=bool(diagnostic), note=" ".join(note))


def publish(build, probes):
    target = directory(build)
    plan = list(records(REFERENCE))
    check_report(build, plan)
    folders = []
    for name in probes:
        require(re.fullmatch(r"web-(?:(?:messages|actions|drafts|panels|nav|live)-|appearance/)\d+", name),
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
            image = slug + ".png"
            source = target / "rs" / image
            if source.is_file():
                meta = read_json(source.with_suffix(".json"))
                kind = "签名窗口" if meta.get("onscreen") else "签名应用离屏"
            else:
                source = next((path / image for path in folders if (path / image).is_file()), None)
                if not source:
                    index[slug] = {"source": "待采集"}
                    continue
                meta = read_probe(source.parent, item)
                kind = "离屏待核" if meta["paintDiagnostic"] else "离屏参照"
            require(source.resolve() == source, "不能通过链接加载截图")
            shutil.copyfile(source, output / "rs" / image)
            (output / "rs" / (slug+".json")).write_text(json.dumps(meta, ensure_ascii=False))
            captured = capture(output, item, "rs")
            require("size" in captured and captured.get("error") in (None, "采集记录指定仅供参考"),
                    f"{slug} 原图尺寸或内容不符")
            index[slug] = dict(source=kind, image=str(source.relative_to(RESULTS)))
        (output / "states.json").write_text(json.dumps(plan, ensure_ascii=False))
        render(output, reference=REFERENCE)
        (output / "index.html").replace(target / "gallery.html")
        (output / "sources.json").write_text(json.dumps(index, ensure_ascii=False, indent=2) + "\n")
        (output / "sources.json").replace(target / "sources.json")
    print(dict(Counter(r["source"] for r in index.values())))
    print(target / "gallery.html")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=int, help="签名应用的 executableMtimeNs")
    parser.add_argument("--probe", nargs="+", default=[], help="按优先顺序列出同一入口的公开离屏采集目录")
    args = parser.parse_args()
    publish(args.build, args.probe)
