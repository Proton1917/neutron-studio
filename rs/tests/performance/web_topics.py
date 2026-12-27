"""Time opening a saved math conversation and switching between conversations in hidden WKWebView.

Run with python3 -B ../../performance/web_topics.py from rs/tests/macos/renderer.
No live model, clipboard, private database or visible window. DOM and CSS readiness do not imply paint.
"""

import argparse
import json
import shutil
import sqlite3
import sys
import time
from contextlib import closing
from copy import deepcopy
from pathlib import Path
from statistics import median

from replay import ANSWER

TESTS = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(TESTS / "macos/renderer"), str(TESTS / "compare/fixtures")]
from sample import uid
from seed import searchable
from web_messages import (
    IDS,
    METRICS,
    RESULTS,
    SCROLLER,
    TOPICS,
    end,
    key,
    open_topic,
    prepare,
    require,
)
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "reading-bench"


def seed(folder, turns, plain):
    prepare(folder, "light")
    with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA foreign_keys=ON")
        rows = [
            json.loads(payload)
            for (payload,) in db.execute(
                "SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (IDS["long"],)
            )
        ]
        require(len(rows) == 96, "需要 48 轮公开样本")
        for i in range(49, turns + 1):
            for template, text in zip(
                rows[:2],
                (
                    f"第 {i} 轮。求前 {i} 个正整数的和。",
                    f"由等差数列求和公式，$S_{{{i}}}=\\frac{{{i}\\times {i + 1}}}{{2}}={i * (i + 1) // 2}$。",
                ),
            ):
                row = deepcopy(template)
                row.update(
                    id=uid(100000 + len(rows)),
                    attemptId=uid(200000 + len(rows)),
                    parentId=rows[-1]["id"],
                    createdAt=rows[-1]["createdAt"] + 10000,
                    segments=[{"kind": "text", "text": text}],
                )
                db.execute(
                    "INSERT INTO message(searchable_text,payload) VALUES(?,?)",
                    (searchable(row), json.dumps(row, ensure_ascii=False)),
                )
                rows.append(row)
        db.execute("UPDATE topic SET active_leaf_id=? WHERE id=?", (rows[-1]["id"], IDS["long"]))
        if plain:
            db.execute(
                """UPDATE message SET searchable_text=replace(searchable_text,'$',' '),
                payload=replace(payload,'$',' ') WHERE topic_id=? AND role='assistant'""",
                (IDS["long"],),
            )
        db.execute(
            """UPDATE message SET payload=json_set(payload,'$.segments[#-1].text',?),searchable_text=?
            WHERE topic_id=? AND role='assistant'""",
            (ANSWER, ANSWER, IDS["math"]),
        )
        require(not db.execute("PRAGMA foreign_key_check").fetchone(), "公开样本引用不完整")


# Keep the native fetch and JSON promises intact. Only IPC route names, timings and row counts are collected.
OBSERVE = r"""
(()=>{
 const stamp=()=>performance.now(), original=window.fetch, parse=Response.prototype.json;
 const requests=new WeakMap();
 let trace, observer, frame;
 window.fetch=function(...args){
   const url=args[0], start=stamp();
   const result=Reflect.apply(original,this,args);
   if(trace && typeof url==='string' && url.startsWith('ipc://')){
     const call={route:url.split('/').at(-1).split('?')[0], start};
     trace.calls.push(call);
     result.then(r=>{call.headers=stamp(); requests.set(r,call)},()=>{call.failed=true});
   }
   return result;
 };
 Response.prototype.json=function(...args){
   const result=Reflect.apply(parse,this,args), call=requests.get(this);
   if(call)result.then(value=>{
     call.end=stamp();
     if(call.route==='message_data' && Array.isArray(value?.items))call.rows=value.items.length;
   },()=>{call.failed=true});
   return result;
 };
 window.__recordSwitch=(target,plain,round)=>{
   const seen=new WeakSet();
   let lastCount=0;
   const scan=()=>{
     const t=stamp();
     const list=document.querySelector('[data-message-virtual-list-scroller]');
     if(!list)return;
     const rows=list.querySelectorAll('.message-assistant .message-content-container');
     const matches=[...rows].filter(e=>target==='short'?e.textContent.includes('RS235DONE'):
       e.textContent.includes('由等差数列求和公式')&&(!round||e.textContent.includes('='+round*(round+1)/2)));
     if(!matches.length)return;
     trace.dom??=t;
     const formulas=list.querySelectorAll('.katex');
     for(const node of formulas)if(!seen.has(node)){seen.add(node);trace.created++}
     if(rows.length!==lastCount){
       trace.changes.push([t,rows.length,formulas.length]);
       lastCount=rows.length;
     }
     if(trace.ready!=null)return;
     const frame=list.getBoundingClientRect();
     const bottom=document.querySelector('[data-ui~="chat.composer"]')?.getBoundingClientRect().top ?? frame.bottom;
     const node=matches.find(e=>{
       const rect=e.getBoundingClientRect();
       return rect.height>0 && rect.bottom>frame.top && rect.top<bottom && getComputedStyle(e).visibility==='visible'
         && (plain||!!e.querySelector('.katex .katex-html'));
     });
     if(!node)return;
     for(let e=node;e;e=e.parentElement)if(Number(getComputedStyle(e).opacity)===0)return;
     trace.ready=stamp();
   };
   window.addEventListener(round?'keydown':'click',()=>{
     trace={start:stamp(),calls:[],created:0,changes:[],hidden:document.hidden};
     observer=new MutationObserver(scan);
     observer.observe(document.body,{subtree:true,childList:true,attributes:true,attributeFilter:['style','class']});
     document.addEventListener('scroll',scan,true);
     frame=requestAnimationFrame(()=>{trace.frame=stamp()});
   },{capture:true,once:true});
   window.__finishSwitch=()=>{
     scan();
     observer?.disconnect();
     cancelAnimationFrame(frame);
     document.removeEventListener('scroll',scan,true);
     const report=trace;
     trace=null;
     return report;
   };
 };
 return true;
})()
""".replace("\n", " ")


def observe(view, target, plain, turns, repeat):
    end = target == "end"
    title = json.dumps(TOPICS["math" if target == "short" else "long"])
    row = (
        """[...document.querySelectorAll('[data-ui~="chat.topic-list"] [role=option]')].find(e=>e.innerText.trim()==="""
        + title
        + ")"
    )
    if not end:
        view.wait("!!(" + row + ")")
        view.js(row + ".scrollIntoView({block:'nearest',behavior:'instant'})")
    view.js(
        f"window.__recordSwitch('{target}',{str(plain and target != 'short').lower()},{turns if end else 0})"
    )
    if end:
        key(view, "End")
    else:
        require(view.press(row), "找不到话题")
    time.sleep(0.65)
    trace = view.js("window.__finishSwitch()")
    data = view.js(METRICS)
    require(
        trace and "ready" in trace and trace["hidden"] and data["hidden"], f"未观测到 {target} 就绪 {trace}"
    )
    require(not data["overflow"] and not data["mathErrors"], "公式或滚动区域异常")
    if end:
        require(any(i == turns for i, _ in data["visible"]), "没有到达末轮")
    with closing(sqlite3.connect((view.profile / "neutron.sqlite3").as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA temp_store=MEMORY")
        topic = db.execute("SELECT topic_id FROM selection").fetchone()[0]
        require(topic == IDS["math" if target == "short" else "long"], "话题选择未保存")
    report = {
        "target": target,
        "repeat": repeat,
        "trace": trace,
        "viewport": data["visible"],
        "end_gap": data["endGap"],
        "ready_ms": trace["ready"] - trace["start"],
        "dom_ms": trace["dom"] - trace["start"],
        "formulas": len(data["formulas"]),
        "created": trace["created"],
    }
    require(all(not call.get("failed") for call in trace["calls"]), "测量期间 IPC 请求失败")
    pages = [call for call in trace["calls"] if call["route"] == "message_data" and "rows" in call]
    report.update(
        page_rows=sum(call["rows"] for call in pages),
        page_ms=sum(call["end"] - call["start"] for call in pages),
        ipc_calls=len(trace["calls"]),
    )
    print(
        repeat,
        target,
        report["dom_ms"],
        report["ready_ms"],
        report["created"],
        report["viewport"],
        flush=True,
    )
    return report


def scroll_check(view, turns):
    """A synthetic wheel has no native default scroll in this runner. Drive the same viewport explicitly."""
    inspect = """(()=>{
      const scroller=document.querySelector('[data-message-virtual-list-scroller]');
      const top=scroller.getBoundingClientRect().top;
      const bottom=document.querySelector('[data-ui~="chat.composer"]').getBoundingClientRect().top;
      const visible=[...scroller.querySelectorAll('.message-assistant,.message-user')].filter(el=>{
       const r=el.getBoundingClientRect();
       return r.bottom>top && r.top<bottom && getComputedStyle(el).visibility==='visible';
      });
      return {count:visible.length,top:visible[0]?.closest('[data-message-index]')?.dataset.messageIndex,
              y:scroller.scrollTop, height:scroller.scrollHeight};
    })()""".replace("\n", " ")
    readings = []
    for direction in (-1, 1):
        for _ in range(8):
            delta = direction * 380
            prefix = (
                "(()=>{const s=" + SCROLLER + ",deltaY=" + str(delta) + ";"
                "s.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY}));"
                "s.scrollBy({top:deltaY,behavior:'instant'});return "
            )
            immediate = view.js(prefix + inspect + "})()")
            time.sleep(0.035)
            readings.append({"immediate": immediate, "next": view.js(inspect)})
    # Each Home reaches the oldest loaded page. Observe prepends before addressing a numbered tick.
    pages = []
    for _ in range((turns + 74) // 75 + 1):
        key(view, "Home")
        time.sleep(0.65)
        head = view.js(METRICS)
        pages.append(view.js("document.querySelectorAll('[data-message-anchor-tick]').length"))
        if head["visible"] and head["visible"][0][0] == 1:
            break
    key(view, "End")
    time.sleep(0.6)
    tail = view.js(METRICS)
    require(head["visible"] and any(n == turns for n, _ in tail["visible"]), "首尾定位失败")
    target = 24
    current = view.js("document.querySelectorAll('[data-message-anchor-tick]').length")
    require(current == turns, "历史消息尚未加载完整")
    require(view.click(f"跳转到第 {target} 轮对话"), "找不到轮次导航")
    time.sleep(0.45)
    anchor = view.js(METRICS)["visible"]
    time.sleep(0.4)
    held = view.js(METRICS)["visible"]
    return {
        "wheel": readings,
        "pages": pages,
        "home": head["visible"],
        "end": tail["visible"],
        "end_gap": tail["endGap"],
        "target": target,
        "anchor": anchor,
        "held": held,
    }


def run(turns, plain, runs):
    folder = None

    def setup(path):
        nonlocal folder
        folder = path
        seed(path, turns, plain)

    output = RESULTS / ("reading-" + str(time.time_ns()))
    output.mkdir(mode=0o700)
    version = RUNNER.stat().st_mtime_ns
    print(output, version, flush=True)
    rows = []
    try:
        with WebView(PURPOSE, setup=setup, port=None) as view:
            require(view.js("document.hidden && location.origin==='tauri://localhost'"), "需隐藏本地网页")
            view.resize(1160, 780)
            view.wait("document.querySelector('.message-assistant')?.textContent.includes('RS235DONE')")
            if not view.js("!!document.querySelector('[data-ui*=topic-list]')"):
                require(view.click("话题"), "找不到话题列表")
            view.wait("!!document.querySelector('[data-ui*=topic-list]')")
            view.js(OBSERVE)
            for run_id in range(runs + 1):
                for target in ("long", "end", "short"):
                    result = observe(view, target, plain, turns, run_id)
                    rows.append(result)
                    with (output / "metrics.jsonl").open("a") as stream:
                        print(json.dumps(result, ensure_ascii=False), file=stream)
                    if run_id == runs:
                        shutil.copyfile(view.capture(target), output / (target + ".png"))
            open_topic(view, "long", "正整数的和")
            end(view)
            time.sleep(0.45)
            scroll = scroll_check(view, turns)
            (output / "scroll.json").write_text(json.dumps(scroll, ensure_ascii=False, indent=2) + "\n")
            shutil.copyfile(view.capture("anchor"), output / "anchor.png")
            print(
                "wheel empty",
                sum(not r["immediate"]["count"] for r in scroll["wheel"]),
                sum(not r["next"]["count"] for r in scroll["wheel"]),
                "anchor",
                scroll["anchor"],
                scroll["held"],
                flush=True,
            )
        require(view.proc.returncode == 0, "隐藏进程未正常退出")
    finally:
        if (
            folder
            and folder.is_dir()
            and folder.parent == CONTEXT
            and folder.name.startswith("renderer-probe-" + PURPOSE + "-")
        ):
            shutil.rmtree(folder)
    aggregate = {
        target: {
            field: median(row[field] for row in rows if row["target"] == target and row["repeat"])
            for field in ("dom_ms", "ready_ms", "formulas", "created", "ipc_calls", "page_rows", "page_ms")
        }
        for target in ("short", "long", "end")
    }
    summary = {"probe_ns": version, "turns": turns, "plain": plain, "runs": runs, "medians": aggregate}
    (output / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n")
    print(summary, flush=True)
    require(all(r["next"]["count"] for r in scroll["wheel"]), "快速滚动后出现空白视口")
    require(scroll["home"][0][0] == 1 and abs(scroll["end_gap"]) <= 2, "长话题没有加载到首尾")
    tops = [dict(scroll[key]).get(scroll["target"]) for key in ("anchor", "held")]
    require(None not in tops and abs(tops[0] - tops[1]) <= 2, "轮次定位失败或回跳")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="隐藏网页长短对话切换与公式挂载测量")
    parser.add_argument("--plain", action="store_true")
    parser.add_argument("--turns", type=int, choices=(48, 192), default=48)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    require(args.runs > 0, "至少一次热调用")
    run(args.turns, args.plain, args.runs)
