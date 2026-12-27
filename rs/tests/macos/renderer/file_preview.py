"""签名应用的消息附件预览。只连接已启动的隔离静态样本。

python3 -B rs/tests/macos/renderer/file_preview.py --check
python3 -B rs/tests/macos/renderer/file_preview.py --pid "$p"
"""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

TESTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(TESTS / name) for name in ("compare", "compare/fixtures", "macos/matrix")]
from driver import Missing
from evidence import CONTEXT, ENTRY, HOME, IDS, Renderer, directory, prepare, profile, require
from sample import FILES, ROOT, files

BACK = "AXButton=返回"
CLOSE = "AXButton=关闭预览"
OPEN = "AXButton=打开"
PREVIEW = ("AXButton=操作", "AXPopUpButton=操作")
LIST = ("=~所有文件", "=~上传文件", *("=~" + name for name in FILES))

# Read the original screenshot only. A PDF toolbar or a dialog title can appear over an empty preview.
PIXELS = r"""
const sharp = require('sharp')
const [path,kind,factor] = process.argv.slice(1)
sharp(path).removeAlpha().raw().toBuffer({resolveWithObject:true}).then(({data, info}) => {
 const s=Number(factor), w=info.width/s, h=info.height/s
 const rect=kind==='png' ? [w/2-60,h/2-76,120,120] :
   kind==='txt' ? [48,94,62,52] : [60,100,Math.min(w-94,w*.68),h-132]
 const [x,y,width,height]=rect.map(v=>Math.round(v*s))
 const bins=new Array(256).fill(0)
 let blue=0
 for(let row=y;row<y+height;row++) for(let col=x;col<x+width;col++){
    const i=(row*info.width+col)*info.channels
    const [r,g,b]=[data[i],data[i+1],data[i+2]]
    if(b>r+40 && b>g+10) blue++
    bins[(r+g*2+b)>>2]++
 }
 const mode=bins.indexOf(Math.max(...bins))
 const ink=bins.reduce((n,c,i)=>n+(Math.abs(i-mode)>40?c:0),0)/(s*s)
 console.log(JSON.stringify({rect,ink,blue:blue/(s*s)}))
})
"""


def verify_files(path):
    require(profile() == path, "只允许静态公开样本")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        require(db.execute("SELECT count(*) FROM file_item").fetchone() == (0,), "文件库已有独立文件")
        row, = db.execute("SELECT payload FROM message WHERE role='user' AND topic_id=?", (IDS["attachments"],))
        message = json.loads(row[0])
        require(message["attachments"] == list(files()), "公开消息附件与三份原件不符")
        return message["id"]


def row_names(tree):
    lines = [line.lstrip() for line in tree.splitlines()]
    names = [name for line in lines if line.startswith("AXCheckBox ") for name in FILES
             if f'"选择 {name}' in line]
    if not names:
        names = [name for line in lines if line.startswith("AXStaticText ") for name in FILES
                 if f'"{name}"' in line]
    require(sorted(names) == sorted(FILES), "未能唯一识别公开样本的三份文件")
    return names


def open_row(ui, name):
    names = row_names(ui.tree)
    # Exact matching excludes the adjacent “打开所在文件夹” action.
    if len(list(ui.lines(OPEN))) == len(names):
        ui.press(OPEN, names.index(name) + 1)
    else:
        label = "AXStaticText=" + name
        require(len(list(ui.lines(label))) == 1, "无法定位文件名 " + name)
        ui.press(label)


def pixels(path, kind, scale):
    result = subprocess.run(["node", "-e", PIXELS, str(path), kind, str(scale)],
                            cwd=ROOT, capture_output=True, text=True, check=True, timeout=15)
    return json.loads(result.stdout)


def capture(ui, folder, stage, data, kind=None):
    png = folder / (stage + ".png")
    info = json.loads(ui.ax("capture", png))
    require(info["pid"] == int(ui.pid) and info["window"] == (ui.window or info["window"])
            and info["window"] and png.is_file() and png.stat().st_size > 0, "签名实例或截图窗口不符")
    ui.window = info["window"]
    (folder / (stage + ".ax")).write_text(ui.tree)
    if kind:
        p = info["pixelsInPreview"] = pixels(png, kind, info["scale"])
        info["paintDetected"] = p["blue"] > 120 if kind == "png" else p["ink"] > (400 if kind == "pdf" else 35)
        if not info["paintDetected"]:
            data["needsReview"].append(stage + " 未见足够的正文像素")
        if kind == "pdf":
            info["pageTextInAX"] = all(word in ui.tree for word in ("方格覆盖", "120", "排列"))
        if "自动更新暂不可用" in ui.tree or "预览失败" in ui.tree:
            data["needsReview"].append(stage + " 出现文件预览异常")
    if not info.get("onscreen"):
        data["needsReview"].append(stage + " 为离屏截图")
    data["states"][stage] = info


def run(ui):
    """从“文件库”预览公开消息中的三份原件，然后返回进入前的对话。"""
    require(not ui.replay and os.environ.get("NEUTRON_RS_BACKGROUND") == "1", "需要静态样本的后台实例")
    source = verify_files(ui.db)
    before = ui.state()
    require(ui.folder == directory(ui.build), "签名版本与证据目录不符")
    folder = ui.folder / "file-preview" / str(time.time_ns())
    require(folder.resolve() == folder, "预览证据目录不能经过链接")
    folder.mkdir(parents=True)
    start = len(ui.actions)
    data = dict(entry=ENTRY, pid=int(ui.pid), executableMtimeNs=ui.build, sourceMessage=source,
                fileItems=0, selection=before, states={}, needsReview=[], returned=False, passed=False)
    try:
        ui.wait(*HOME)
        ui.ax("menu", "文件库")
        ui.wait(*LIST, timeout=10)
        names = data["rows"] = row_names(ui.tree)
        backs = len(list(ui.lines(BACK)))
        capture(ui, folder, "01-files", data)
        for stage, name in (("02-pdf", "03.pdf"), ("03-png", "02.png"), ("04-text", "01.txt")):
            kind = name[-3:]
            open_row(ui, name)
            if kind == "png":
                ui.wait(CLOSE, "AXButton=放大", "AXButton=向左旋转", timeout=8)
                time.sleep(.5)
                ui.wait(CLOSE)
            else:
                ui.wait(BACK, "=~" + name, condition=lambda: len(list(ui.lines(BACK))) > backs
                        and any(ui.has(t) for t in PREVIEW))
                if kind == "pdf":
                    ui.wait("AXButton=放大", "AXButton=缩小", "=~%", timeout=10)
                try:
                    ui.wait(*(("=~方格覆盖", "=~120") if kind == "pdf" else ("=~甲行", "=~乙行")), timeout=4)
                except Missing:
                    data["needsReview"].append(stage + " 的控件树缺少正文，需核对原图")
                time.sleep(.35)
                ui.wait(BACK, condition=lambda: len(list(ui.lines(BACK))) > backs)
            capture(ui, folder, stage, data, kind)
            if kind == "png":
                ui.press(CLOSE)
            else:
                # The title bar also has a Back button. The preview header adds the last one.
                ui.press(BACK, len(list(ui.lines(BACK))))
            ui.wait(*LIST, absent=(CLOSE, *PREVIEW), condition=lambda: len(list(ui.lines(BACK))) == backs)
            require(row_names(ui.tree) == names, "返回后的文件列表发生变化")
        ui.press(BACK if backs == 1 else "AXButton=对话")
        ui.wait(*HOME, absent=("=~上传文件", CLOSE))
        require(verify_files(ui.db) == source and ui.state() == before, "预览改变了原件或对话选择")
        capture(ui, folder, "05-return", data)
        data["returned"] = True
        data["passed"] = not data["needsReview"]
    except Exception as error:
        (folder / "last-window.ax").write_text(ui.tree)
        data["error"] = str(error)
        raise
    finally:
        data["actions"] = ui.actions[start:]
        (folder / "run.json").write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        print("消息附件预览", folder, data["needsReview"], flush=True)
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--check", action="store_true")
    target.add_argument("--pid", type=int)
    args = parser.parse_args()
    if args.check:
        with TemporaryDirectory(dir=CONTEXT, prefix="file-preview-check-") as root:
            sample = Path(root) / "sample"
            prepare(sample, "light")
            os.environ["NEUTRON_RS_DATA_DIR"] = str(sample)
            print("公开消息", verify_files(sample / "neutron.sqlite3"), "含 3 份原件，文件库无独立文件。未启动应用。")
    else:
        run(Renderer(args.pid))
