"""把两组原始截图和采集记录打包为单个离线对照页。"""

import argparse
import base64
import json
import math
import re
import struct
from pathlib import Path
from tempfile import NamedTemporaryFile

HERE = Path(__file__).resolve().parent
DEFAULT_DIR = HERE.parents[2] / ".context/rs-notes/compare"
CONDITIONS = {"viewport": "窗口", "scale": "显示倍率", "theme": "主题", "input": "输入"}
SIDES = {"old": "原版", "rs": "RS"}


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def records(directory):
    manifest = directory / "states.json"
    names = {p.stem for side in SIDES for p in (directory / side).glob("*.png")}
    rows = read_json(manifest) if manifest.exists() else [{"slug": s} for s in sorted(names)]
    if not isinstance(rows, list) or not rows:
        raise ValueError("请提供 states.json 清单或至少一张原始 PNG。")
    seen = set()
    for item in rows:
        slug = item.get("slug") if isinstance(item, dict) else None
        if not isinstance(slug, str) or not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", slug):
            raise ValueError("每项都需要小写英文或数字开头的 slug，只可含小写英文、数字、- 和 _。")
        if slug in seen:
            raise ValueError(f"清单中的状态名重复了 {slug}")
        seen.add(slug)
        yield item
    if names - seen:
        print("有未列入清单的截图，本次未打包", *sorted(names - seen))


def capture(directory, item, side):
    stem = directory / side / item["slug"]
    path = stem.with_suffix(".png")
    meta = stem.with_suffix(".json")
    extra = read_json(meta) if meta.exists() else {}
    image = {k: extra.get(k, item.get(k)) for k in CONDITIONS}
    image["note"] = extra.get("note", "")
    if extra.get("executableMtimeNs") and extra.get("onscreen") is True:
        image["surface"] = "签名窗口"
    elif extra.get("hidden") and extra.get("surface") == "WKWebView.takeSnapshot":
        image["surface"] = "离屏 WebKit"
    image["planned"] = [v for k, v in CONDITIONS.items() if k not in extra and k in item]
    view, scale = image["viewport"], image["scale"]
    if view is not None and not (isinstance(view, list) and len(view) == 2 and
                                 all(type(n) is int and n > 0 for n in view)):
        raise ValueError(f"{stem.name} 的 viewport 需要两个正整数")
    if scale is not None and not (type(scale) in (int, float) and math.isfinite(scale) and scale > 0):
        raise ValueError(f"{stem.name} 的 scale 需要填正数")
    if not path.exists():
        image["error"] = "未采集"
        return image
    with path.open("rb") as f:
        header = f.read(24)
        if len(header) != 24 or header[:16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR":
            image["error"] = " PNG 文件头无效"
            return image
        f.seek(-12, 2)
        if f.read(8) != b"\0\0\0\0IEND":
            image["error"] = " PNG 文件不完整"
            return image
    w, h = image["size"] = list(struct.unpack(">II", header[16:]))
    if extra.get("pixels", [w, h]) != [w, h]:
        image["error"] = "截图尺寸与像素记录不符"
    elif view and [round(n * (scale or w / view[0])) for n in view] != [w, h]:
        image["error"] = "截图尺寸与窗口记录不符"
    elif extra.get("comparable") is False:
        image["error"] = "采集记录指定仅供参考"
    return image


def state(directory, item, reference=None):
    row = {k: item.get(k, "") for k in ("slug", "title", "group", "note")}
    old = capture(reference or directory, item, "old")
    rs = capture(directory, item, "rs")
    row.update(old=old, rs=rs)
    problems = [label + row[side]["error"] for side, label in SIDES.items() if row[side].get("error")]
    if "size" in old and "size" in rs:
        if old["size"] != rs["size"]:
            problems.append("截图尺寸不同")
        for key, label in CONDITIONS.items():
            if old[key] != rs[key]:
                problems.append(label + ("记录不全" if None in (old[key], rs[key]) else "不同"))
        if item.get("comparable") is False:
            problems.append("采集记录指定仅并排")
        elif (problems and all(side.get("error") in (None, "采集记录指定仅供参考") for side in (old, rs))
              and all(old[k] is not None and old[k] == rs[k] for k in ("size", "viewport", "theme", "scale"))):
            row["referenceOnly"] = True
    elif "size" in rs and item.get("comparable") is False and old.get("error") == "未采集":
        problems = ["2.3.5 的最小窗口宽度大于此尺寸，仅展示 RS。"]
    row["reason"] = "，".join(problems)
    return row


def render(directory, reference=None):
    rows = [state(directory, item, reference) for item in records(directory)]
    start, end = (HERE / "viewer.html").read_text(encoding="utf-8").split("<!--CAPTURES-->")
    # 逐张嵌入，保留 PNG 原始字节，也避免 file:// 读取画布时触发跨域限制。
    output = directory / "index.html"
    with NamedTemporaryFile(dir=directory, mode="w", encoding="utf-8", delete=False) as f:
        pending = Path(f.name)
        try:
            f.write(start)
            data = json.dumps(rows, ensure_ascii=False, allow_nan=False).replace("<", "\\u003c")
            f.write(f'<script id="states" type="application/json">{data}</script>\n')
            for row in rows:
                for side in SIDES:
                    if "size" not in row[side]:
                        continue
                    slug = row["slug"]
                    source = reference if reference and side == "old" else directory
                    png = source / side / f"{slug}.png"
                    f.write(f'<script type="image/png" id="{side}-{slug}">')
                    f.write(base64.b64encode(png.read_bytes()).decode("ascii"))
                    f.write("</script>\n")
            f.write(end)
            f.close()
            pending.replace(output)
        finally:
            pending.unlink(missing_ok=True)
    print(f"{len(rows)} 项，允许叠放 {sum(not row['reason'] for row in rows)} 项。浏览器打开时解码原图。")
    for row in rows:
        if row["reason"]:
            print(row["slug"], row["reason"])
    print(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path, default=DEFAULT_DIR, help="包含 old 和 rs 截图目录的路径")
    try:
        render(parser.parse_args().directory)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
