"""检查原版聊天输入框与附件显示，保存隐藏 WKWebView 的实测图、几何及像素证据。"""

import argparse
from contextlib import closing, contextmanager
import json
import shutil
import sqlite3
import struct
import subprocess
import time

from webview import CONTEXT, ROOT, RUNNER, WebView
from web_files import NAMES, drop, wait_ui
from web_messages import open_topic
from evidence import manifest, ENTRY, IDS, REFERENCE, RESULTS, prepare, require, snapshot
from sample import FLASH, ASTRA, TOPICS, files
from electron import model_id

GROUPS = ("draft", "draft-multiline", "draft-files", "attachments")
PLAN = {item["slug"]: item for item in manifest()
        if item["slug"].rsplit("-", 2)[0] in GROUPS}
EDITOR = "document.querySelector('.composer-tiptap')"
PICKER = "document.querySelector('[data-model-picker-trigger]')"
METRICS = r"""
(() => {
 const q=s=>document.querySelector(s), all=s=>Array.from(document.querySelectorAll(s));
 function rect(r) {return [r.x,r.y,r.width,r.height]}
 function describe(e, r=e?.getBoundingClientRect()) {
   if(!e || !r) return null;
   const s=getComputedStyle(e);
   let opacity=1,left=0,top=0,right=innerWidth,bottom=innerHeight;
   for(let n=e;n;n=n.parentElement) {
     const p=getComputedStyle(n), b=n.getBoundingClientRect();
     opacity*=Number(p.opacity);
     if(n===e) continue;
     if(p.overflowX!=='visible'){left=Math.max(left,b.left);right=Math.min(right,b.right)}
     if(p.overflowY!=='visible'){top=Math.max(top,b.top);bottom=Math.min(bottom,b.bottom)}
   }
   const x=Math.max(left,r.x), y=Math.max(top,r.y);
   const w=Math.max(0,Math.min(right,r.right)-x), h=Math.max(0,Math.min(bottom,r.bottom)-y);
   const hit=document.elementFromPoint(x+w/2,y+h/2);
   return {xywh:rect(r),clip:[x,y,w,h],opacity,visibility:s.visibility,hit:!!hit&&e.contains(hit),
     overflow:e.scrollWidth-e.clientWidth};
 }
 const field=q('.composer-tiptap'), scroll=q('[data-message-virtual-list-scroller]');
 const height=e=>({client:e.clientHeight,content:e.scrollHeight,top:e.scrollTop,limit:getComputedStyle(e).maxHeight});
 const sizes={frame:height(field.closest('[data-composer-editor-frame]')),
   viewport:height(field.closest('[data-slot=scroll-area-viewport]')),editor:height(field)};
 const runs=Array.from(field.querySelectorAll('p')).flatMap(p=>[...p.childNodes])
   .filter(n=>n.nodeType===3 && n.textContent.trim()).map(n=>{
     const range=document.createRange(); range.selectNodeContents(n);
     return {text:n.textContent,lines:[...range.getClientRects()].map(r=>describe(n.parentElement,r))};
   });
 const chips=all('.composer-tiptap [data-composer-token-kind=file]').map(e=>({
   name:e.innerText.trim(),...describe(e)}));
 const cards=all('.message-user .message-attachments').map(e=>({
   label:e.innerText.trim(),...describe(e)}));
 const images=all('.message-user img[src^="rsfile:"]').map(e=>({
   decoded:e.complete&&e.naturalWidth>0,natural:[e.naturalWidth,e.naturalHeight],...describe(e)}));
 const send=q('[data-ui~="chat.composer.action.send"]');
 return {viewport:[innerWidth,innerHeight],scale:devicePixelRatio,theme:document.body.className,hidden:document.hidden,
   origin:location.origin,model:q('[data-model-picker-trigger]')?.innerText,composer:describe(field),
   text:[...field.querySelectorAll('p')].map(p=>p.innerText).join('\n'),innerText:field.innerText,
   focused:document.activeElement===field,sizes,runs,chips,images,cards,
   dictation:!!q('[data-ui~="chat.composer"] button[aria-label="开始听写"]'),
   send:{enabled:!!send&&!send.disabled&&send.getAttribute('aria-disabled')!=='true',...describe(send)},
   question:q('.message-user .message-content-container')?.innerText,
   answer:q('.message-assistant .message-content-container')?.innerText,
   scroller:{top:scroll.scrollTop,bottom:scroll.scrollHeight-scroll.scrollTop-scroll.clientHeight,...describe(scroll)}};
})()
""".replace("\n", " ")

# Count visible pixels only inside glyph, chip and media bounds on the unmodified screenshot.
INK = r"""
const sharp=require('sharp')
const items=JSON.parse(require('fs').readFileSync(0,'utf8'))
;(async()=>{
 for(const {path,scale,regions} of items){
  const {data,info}=await sharp(path).ensureAlpha().raw().toBuffer({resolveWithObject:true})
  const measured=regions.map(([x,y,w,h])=>{
   const bins=new Array(256).fill(0)
   for(let i=Math.max(0,Math.ceil(y*scale));i<Math.min(info.height,Math.floor((y+h)*scale));i++)
    for(let j=Math.max(0,Math.ceil(x*scale));j<Math.min(info.width,Math.floor((x+w)*scale));j++){
     const k=4*(i*info.width+j)
     if(data[k+3]>128) bins[(data[k]+2*data[k+1]+data[k+2])>>2]++
    }
   const mode=bins.indexOf(Math.max(...bins))
   const ink=bins.reduce((n,c,i)=>n+(Math.abs(i-mode)>40?c:0),0)
   return {background:mode,ink}
  })
  console.log(JSON.stringify(measured))
 }
})()
"""


@contextmanager
def isolated(theme):
    folder = None

    def setup(path):
        nonlocal folder
        folder = path
        prepare(folder, theme)

    try:
        with WebView("drafts", setup=setup, port=None) as view:
            view.resize(1160, 780)
            view.wait("document.querySelectorAll('.katex').length===3 && !!" + EDITOR)
            view.wait(PICKER + "?.innerText.includes(" + json.dumps(FLASH["name"]) + ")")
            require(view.js("document.hidden && location.origin==='tauri://localhost'"), "隐藏页面或地址不符")
            require(view.click("话题"), "找不到话题栏")
            view.wait("!!document.querySelector('[data-ui*=\"topic-list\"] [role=option]')")
            yield view
            with closing(sqlite3.connect((folder / "neutron.sqlite3").as_uri() + "?mode=ro", uri=True)) as db:
                require(db.execute("SELECT count(*) FROM message").fetchone() == (120,), "草稿不应新增消息")
                row, = db.execute("SELECT payload FROM message WHERE topic_id=? AND role='user'", (IDS["attachments"],))
                require(json.loads(row[0])["attachments"] == list(files()), "已保存的附件原件改变")
                require(db.execute("SELECT count(*) FROM file_item").fetchone() == (0,), "草稿不应导入独立文件")
    finally:
        if folder and folder.parent == CONTEXT and folder.name.startswith("renderer-probe-drafts-") and folder.resolve() == folder:
            shutil.rmtree(folder)


def dimensions(path):
    with path.open("rb") as stream:
        data = stream.read(24)
        stream.seek(-12, 2)
        require(data[:8] == b"\x89PNG\r\n\x1a\n" and stream.read(8) == b"\0\0\0\0IEND", "截图不完整")
        return list(struct.unpack(">II", data[16:]))


def targets(name, observed):
    if name == "attachments":
        return [*observed["images"], *observed["cards"]]
    if name == "draft-files":
        return observed["chips"]
    return [line for run in observed["runs"] for line in run["lines"] if line["xywh"][2] > 0]


def shoot(view, out, build, theme, name, **extra):
    topic = "attachments" if name == "attachments" else "math"
    model = ASTRA if topic == "attachments" else FLASH
    db = view.profile / "neutron.sqlite3"
    for width in (1160, 960, 560):
        slug = f"{name}-{theme}-{width}"
        if slug not in PLAN:
            continue
        item = PLAN[slug]
        view.resize(*item["viewport"])
        view.wait("document.fonts.status==='loaded' && !!" + EDITOR)
        time.sleep(.32)
        state = snapshot(db)
        m = view.js(METRICS)
        require(m["hidden"] and m["origin"] == "tauri://localhost" and RUNNER.stat().st_mtime_ns == build,
                "测试程序、入口或展示状态已变更")
        require(state["topic"] == IDS[topic] and state["modelId"] == model_id(model)
                and state["preferences"]["app.zoom_factor"] == 1, f"话题、模型或缩放不符 {state}")
        if width >= 960:
            require(model["name"] in m["model"], "未识别顶部模型标签 " + str(m["model"]))
        require(m["theme"] == state["preferences"]["ui.theme_mode"] == theme
                and m["viewport"] == item["viewport"] and m["scale"] == 2, "主题、显示倍率或尺寸不符")
        require(not m["dictation"], "未提供语音识别时仍显示开始听写按钮")
        if topic == "attachments":
            actual = TOPICS[topic]
            require(len(m["images"]) == 1 and m["images"][0]["natural"] == [128,128]
                    and m["images"][0]["decoded"] and [x["label"].splitlines()[0] for x in m["cards"]] == ["01", "03"],
                    "已保存附件与三份公开文件不符")
        elif name == "draft-files":
            actual = "、".join(chip["name"] for chip in m["chips"])
        else:
            actual = m["text"]
            require(not m["chips"], "纯文字草稿中出现附件")
        require(item["input"] == actual and m["send"]["enabled"] == (topic == "math"),
                f"{slug} 输入或发送状态不符 {actual!r}")
        shot = view.capture(slug)
        size = dimensions(shot)
        require(size == [d*2 for d in item["viewport"]] and state == snapshot(db), "截图期间视口或主题已变化")
        old = REFERENCE / "old" / (slug + ".png")
        reference = json.loads(old.with_suffix(".json").read_text()) if old.exists() else None
        same = bool(reference and dimensions(old) == size and reference["input"] == actual
                    and all(reference[k] == m[k] for k in ("theme", "viewport", "scale")))
        require(same or item.get("comparable") is False, "旧版参考条件不匹配")
        details = dict(**{k:item[k] for k in ("slug","title","group","theme","viewport","input")},
                       entry=ENTRY, pid=view.proc.pid, build=build, surface="WKWebView.takeSnapshot", signed=False,
                       hidden=True, pixels=size, scale=m["scale"], reference=old.name if reference else None,
                       referenceNote=reference.get("note") if reference else None, sameViewport=same, observed=m,
                       selection=state, controls=extra)
        shutil.copyfile(shot, out / shot.name)
        (out / (slug+".json")).write_text(json.dumps(details, ensure_ascii=False, indent=2))
        print(slug, [t["clip"] for t in targets(name,m)], flush=True)
    view.resize(1160, 780)


def check_tool_menu(view, draft):
    button = "输入快捷面板"
    view.wait("!!document.querySelector('button[aria-label=输入快捷面板]')", timeout=3)
    require(view.click(button), "无法打开输入快捷面板")
    view.wait("(()=>{const p=document.querySelector('[data-slot=quick-panel-content]');"
              "return p && getComputedStyle(p).opacity==='1' && p.clientHeight>0 && "
              "['上传附件','MCP'].every(label=>p.innerText.split('\\n').includes(label))})()")
    require(view.click(button), "无法收起输入快捷面板")
    view.wait("!document.body.innerText.includes('上传附件')")
    require(view.js(EDITOR + ".innerText") == draft, "快捷面板改变了草稿")


def run_theme(view, out, build, theme):
    first = PLAN[f"draft-{theme}-1160"]["input"]
    require(view.text(first), "单行录入失败")
    view.wait(EDITOR + ".innerText===" + json.dumps(first))
    check_tool_menu(view, first)
    shoot(view,out,build,theme,"draft")
    last = PLAN[f"draft-multiline-{theme}-1160"]["input"].split("\n")[1]
    accepted = view.js("(()=>{const el="+EDITOR+";el.focus(); const opts={key:'Enter',code:'Enter',shiftKey:true,"
                       "bubbles:true,cancelable:true};const e=new KeyboardEvent('keydown',opts);el.dispatchEvent(e);"
                       "el.dispatchEvent(new KeyboardEvent('keyup',opts));return e.defaultPrevented})()")
    require(accepted and view.js("document.execCommand('insertText',false,"+json.dumps(last)+")"), "Shift+Enter 换行失败")
    shoot(view,out,build,theme,"draft-multiline",shiftEnterHandled=accepted)
    view.js("(()=>{const el="+EDITOR+";el.focus(); const r=document.createRange();r.selectNodeContents(el);"
            "const s=getSelection();s.removeAllRanges();s.addRange(r);return document.execCommand('delete')})()")
    wait_ui(view,"!s.enabled && !s.draft.length")
    data = drop(view,"draft")
    require(wait_ui(view,"s.draft.length===3")["draft"] == NAMES, "待发附件顺序错误")
    shoot(view,out,build,theme,"draft-files",drag=data)
    open_topic(view,"attachments","依次是文本")
    view.wait("!!document.querySelector('.message-user img[src^=\"rsfile:\"]')?.naturalWidth")
    view.wait(PICKER + "?.innerText.includes(" + json.dumps(ASTRA["name"]) + ")")
    shoot(view,out,build,theme,"attachments")


def classify(out):
    rows = []
    jobs = []
    for slug in PLAN:
        path = out / (slug+".json")
        if not path.exists():
            continue
        info = json.loads(path.read_text())
        elements = targets(slug.rsplit("-",2)[0], info["observed"])
        rows.append((path,info,elements))
        jobs.append(dict(path=str(path.with_suffix(".png")),scale=info["scale"],regions=[t["clip"] for t in elements]))
    call = subprocess.run(["node","-e",INK], input=json.dumps(jobs), text=True, cwd=ROOT, capture_output=True, check=True)
    lines = call.stdout.splitlines()
    require(len(lines)==len(rows), "像素记录数量不匹配")
    clipped = []
    for (path,info,elements), line in zip(rows,lines):
        info["paint"] = json.loads(line)
        painted = bool(elements) and all(e["visibility"]=="visible" and e["opacity"]>.95 and
            e["clip"][2]>8 and e["clip"][3]>6 and p["ink"]>30 for e,p in zip(elements,info["paint"]))
        if info["slug"].startswith("draft-multiline-"):
            painted = painted and len(elements) >= len(info["input"].splitlines()) and all(
                e["hit"] and e["clip"][3] >= e["xywh"][3] - 1 for e in elements)
            if not painted:
                clipped.append(info["slug"])
        info["paintDiagnostic"] = not painted
        info["comparable"] = info["sameViewport"] and painted
        info["note"] = ("隐藏 WKWebView 内容截图，不含原生标题栏控件。" +
            ("目标未完整展示，仅供观察。" if not painted else "") +
            ("原版没有相同窗口尺寸。" if not info["sameViewport"] else ""))
        path.write_text(json.dumps(info,ensure_ascii=False,indent=2)+"\n")
        print(info["slug"], "可叠放" if info["comparable"] else "仅供观察", info["paint"],flush=True)
    require(not clipped, "多行草稿未完整绘出 " + "、".join(clipped))


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--theme", nargs="+", choices=["light","dark"], default=["light","dark"])
    args=parser.parse_args()
    build=RUNNER.stat().st_mtime_ns
    out=RESULTS / f"web-drafts-{build}"
    require(out.resolve()==out and len(PLAN)==20, "输出目录或对照清单异常")
    out.mkdir(parents=True,exist_ok=True)
    print(out,flush=True)
    for theme in args.theme:
        with isolated(theme) as view:
            run_theme(view,out,build,theme)
    classify(out)
