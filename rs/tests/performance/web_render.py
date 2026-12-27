"""Record DOM latency for the original composer in the isolated, hidden WKWebView.

Run from rs/tests/macos/renderer with python3 -B ../../performance/web_render.py.
DOM insertion is independent of painting, animation completion and AX availability.
"""

import argparse
from contextlib import contextmanager
from datetime import datetime, timezone
from http.server import HTTPServer
import json
from pathlib import Path
import shutil
from statistics import median
import sys
from threading import Lock, Thread
import time
from uuid import uuid4

from conversation import SETTINGS, database, prepare_database, selected
from replay import ANSWER, HOST, QUESTION, OneShot, Replay

RENDERER = Path(__file__).resolve().parents[1] / "macos/renderer"
sys.path.insert(0, str(RENDERER))
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "web-render"
SEND = """document.querySelector('[data-ui~="chat.composer"] [aria-label="发送"]')"""
NEW = """document.querySelector('[data-ui~="chat.composer"] button[aria-label="新对话"]')"""
EDITOR = "document.querySelector('.composer-tiptap')"
EMPTY = f"{EDITOR} && !{EDITOR}.textContent.trim() && !document.querySelector('.message-assistant') && {SEND}?.getAttribute('aria-disabled')==='true'"
FORMULAS = ["5!=120", "(1,3,5,2,4)"]


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def uptime():
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)


class Request(OneShot):
    def do_POST(self):
        self.server.headers_at = uptime()
        self.server.posts += 1
        super().do_POST()


class Service(HTTPServer):
    posts = 0

    def get_request(self):
        connection = super().get_request()
        self.accepted_at = uptime()
        return connection


@contextmanager
def loopback():
    with Service((HOST, 0), Request) as server:
        require(server.server_address == ("127.0.0.1", server.server_port) and server.server_port != 18936,
                "仅允许独立回环端口")
        server.session, server.lock, server.whole = Replay(), Lock(), True
        worker = Thread(target=server.serve_forever, args=(.05,))
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


def setup(folder, settings):
    folder.mkdir(mode=0o700)
    with (folder / "settings.json").open("x") as stream:
        json.dump(settings, stream)
    prepare_database(folder, settings["models"][0])


def check_profile(folder, settings):
    config = folder / "settings.json"
    require(config.resolve() == config and config.stat().st_nlink == 1 and json.loads(config.read_text()) == settings,
            "回放设置不符")
    with database(folder) as db:
        values = {k: json.loads(v) for k, v in db.execute(
            "SELECT key,value FROM records WHERE scope='preferences' AND key IN (?,?,?,?)", tuple(SETTINGS))}
        require(values == SETTINGS and db.execute("SELECT prompt FROM assistant WHERE id='default'").fetchone() == ("",),
                "助手和显示设置不符")


def read_back(profile, topic, endpoint):
    with database(profile) as db:
        rows = [json.loads(p) for p, in db.execute("SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (topic,))]
    require(len(rows) == 2, "话题未保存唯一的一问一答")
    for row, role, text in zip(rows, ("user", "assistant"), (QUESTION, ANSWER)):
        actual = "".join(s["text"] for s in row["segments"] if s["kind"] == "text")
        require(row["role"] == role and row["status"] == "complete" and actual == text, "保存的角色、状态或正文不符")
    model = rows[1]["model"]
    require(model["endpoint"] == endpoint and model["model"] == "rs-perf", "保存的模型或地址不符")
    return rows[1].get("timings")


def calibrate(view):
    # WebKit exposes a reduced precision clock. Bracket each reading with the server's uptime clock.
    samples = []
    for _ in range(7):
        begin = uptime() / 1e6
        now = view.js("performance.now()")
        end = uptime() / 1e6
        samples.append((begin - now, end - now))
    left = uptime()
    epoch = time.time_ns()
    right = uptime()
    return {"low": max(a for a, _ in samples) - 1, "high": min(b for _, b in samples) + 1,
            "min_rtt_ms": min(b - a for a, b in samples), "epoch_offset_ms": (epoch - (left+right)/2)/1e6,
            "epoch_window_ms": (right-left)/1e6}


# Sampling happens during DOM mutation delivery. No styles, layout or text serialization through IPC on this path.
ARM = """
(()=>{
  const button=%s;
  if(!button || button.disabled || document.querySelector('.message-assistant'))return null;
  const marks=window.__renderBench={checks:0,cpu:0,hidden:document.hidden};
  const stamp=()=>performance.now();
  const inspect=()=>{
    const sample=FIRST_STYLE;
    if(!sample)return;
    marks.firstStyle??=sample;
    if(sample.cssReady){
      marks.cssReady??=sample.sampleAt;
      styles.disconnect();
    }
  };
  const styles=new MutationObserver(inspect);
  const observer=new MutationObserver(()=>{
    const now=stamp();
    const answer=document.querySelector('.message-assistant');
    if(marks.user==null && document.querySelector('.message-user'))marks.user=now;
    if(answer){
      marks.assistant??=now;
      const text=answer.textContent;
      if(text.includes('【本机回放】'))marks.body??=now;
      if(text.includes('RS235DONE'))marks.done??=now;
      if(marks.body!=null && marks.math==null){
        const formulas=[...answer.querySelectorAll('.katex annotation')].map(n=>n.textContent);
        if(formulas.length===2 && formulas[0]==='5!=120' && formulas[1]==='(1,3,5,2,4)' &&
           answer.querySelectorAll('.katex .katex-html').length===2)marks.math=now;
      }
      if(marks.math!=null && marks.done!=null){
        observer.disconnect();
        queueMicrotask(()=>{
          styles.observe(document.body,{attributes:true,attributeFilter:['class','style','hidden'],childList:true,subtree:true});
          inspect();
          const frame=requestAnimationFrame(()=>{marks.frame=stamp();if(!marks.cssReady)inspect()});
          window.__finishRenderBench=()=>{
            styles.disconnect();
            cancelAnimationFrame(frame);
            return marks;
          };
        });
      }
    }
    marks.cpu+=stamp()-now;
    marks.checks++;
  });
  window.addEventListener('pointerdown',()=>{marks.pointer=stamp()},{capture:true,once:true});
  window.addEventListener('click',event=>{
    if(!button.contains(event.target))return;
    marks.click=stamp();
    observer.observe(document.body,{childList:true,characterData:true,subtree:true});
    queueMicrotask(()=>{marks.microtask=stamp()});
  },{capture:true,once:true});
  return button;
})()
""".replace("\n", " ") % SEND


# Inspect paint prerequisites only after the measured operations. Geometry does not prove pixels were painted.
DETAIL = """
(()=>{
 const row=document.querySelector('.message-assistant');
 if(!row)return null;
 const tree=document.createTreeWalker(row,NodeFilter.SHOW_TEXT);
 let leaf;
 while(tree.nextNode())if(tree.currentNode.data.includes('【')){leaf=tree.currentNode;break}
 const inspect=n=>{
   if(!n)return null;
   const range=document.createRange();range.selectNodeContents(n);
   const r=range.getBoundingClientRect(),blocked=[];
   for(let e=n.nodeType===Node.TEXT_NODE?n.parentElement:n;e;e=e.parentElement){
     const s=getComputedStyle(e);
     const inheritsHidden=s.visibility==='hidden' && e.parentElement &&
       getComputedStyle(e.parentElement).visibility==='hidden';
     if(s.opacity!=='1'||(s.visibility!=='visible'&&!inheritsHidden)||s.display==='none'||s.animationName!=='none'){
      blocked.push({tag:e.tagName,classes:e.getAttribute('class')?.slice(0,100),
       inline:e.style.visibility,opacity:s.opacity,visibility:s.visibility,display:s.display,
       animation:s.animationName,playState:s.animationPlayState,
       times:e.getAnimations().map(a=>[a.currentTime,a.startTime])});
     }
   }
   const ready=r.width>0&&r.height>0&&r.right>0&&r.bottom>0&&r.x<innerWidth&&r.y<innerHeight&&
     blocked.every(s=>s.visibility==='visible'&&s.display!=='none'&&Number(s.opacity)>0);
   return {box:[r.x,r.y,r.width,r.height],ancestors:blocked,ready};
 };
 const formulas=[...row.querySelectorAll('.katex')];
 const body=inspect(leaf),math=formulas.map(k=>inspect(k.querySelector('.katex-html')));
 return {hidden:document.hidden,visibility:document.visibilityState,width:innerWidth,height:innerHeight,
         scale:devicePixelRatio,body,math,cssReady:!!body?.ready&&math.length===2&&math.every(m=>m?.ready),
         formulas:formulas.map(k=>k.querySelector('annotation')?.textContent),errors:row.querySelectorAll('.katex-error').length,
         sampleAt:performance.now()};
})()
""".replace("\n", " ")


def measure(view, server, settings, index):
    if index:
        require(view.press(NEW), "未找到新对话")
        time.sleep(.65)
    view.wait(EMPTY)
    check_profile(view.profile, settings)
    topic, _, leaf, count = selected(view.profile)
    require(not leaf and count == 0, "未选中独立空话题")
    require(view.text(QUESTION), "编辑器未接受题目")
    view.wait(f"{EDITOR}.textContent.trim()==={json.dumps(QUESTION)} && {SEND}?.getAttribute('aria-disabled')==='false'")
    with server.lock:
        require(server.posts == index, "上一轮的回放次数不符")
        server.session = Replay()
    before = calibrate(view)
    require(view.press(ARM.replace("FIRST_STYLE", DETAIL)), "未找到可用的发送控件")
    # No host polling while the normal single-write reply is expected.
    time.sleep(.35)
    view.wait("!!window.__renderBench?.firstStyle")
    marks = view.js("window.__finishRenderBench()")
    after = calibrate(view)
    view.wait(f"{SEND}?.getAttribute('aria-disabled')==='true'")
    detail = view.js(DETAIL)
    require(detail["formulas"] == FORMULAS and not detail["errors"], "公式不完整")
    require(marks["hidden"] and detail["hidden"] and [detail["width"], detail["height"]] == [1160, 780],
            "窗口可见性或尺寸不符")
    require(selected(view.profile)[0] == topic, "测量时选中的话题改变")
    saved = read_back(view.profile, topic, settings["models"][0]["endpoint"])
    with server.lock:
        require(server.posts == index + 1 and server.session.times, "未收到唯一且符合协议的请求")
        received, sent = server.session.times
        accepted, headers = server.accepted_at, server.headers_at
    low, high = max(before["low"], after["low"]), min(before["high"], after["high"])
    require(low <= high, "网页与主机时钟偏移不稳定")
    offset = (low + high) / 2
    click = marks["click"]
    incoming = received / 1e6 - offset
    outgoing = sent / 1e6 - offset
    require(click <= incoming + (high-low)/2 and outgoing <= marks["body"] + (high-low)/2, "跨进程时间次序异常")
    metrics = {
        "pointer_to_click_ms": click - marks["pointer"],
        "click_to_microtask_ms": marks["microtask"] - click,
        "click_to_accept_ms": accepted / 1e6 - offset - click,
        "accept_to_headers_ms": (headers - accepted) / 1e6,
        "headers_to_request_ms": (received - headers) / 1e6,
        "click_to_request_ms": incoming - click,
        "server_ms": (sent - received) / 1e6,
        "request_to_body_ms": marks["body"] - incoming,
        "write_to_body_ms": marks["body"] - outgoing,
        "click_to_body_ms": marks["body"] - click,
        "click_to_done_ms": marks["done"] - click,
        "click_to_math_ms": marks["math"] - click,
        "body_to_math_ms": marks["math"] - marks["body"],
        "observer_ms": marks["cpu"],
        "clock_half_width_ms": (high - low) / 2
    }
    if saved:
        require(len(saved["rounds"]) == 1 and saved["rounds"][0] and not saved["spans"], "计时回执不符合单轮条件")
        record = saved["rounds"][0]
        metrics["provider_roundtrip_ms"] = record["timeCompletionMs"]
        metrics["provider_first_token_ms"] = record["timeFirstTokenMs"]
        metrics["engine_ms"] = saved["completedAt"] - saved["startedAt"]
        # UTC milliseconds in the Rust receipt are quantized separately from performance.now().
        drift = abs(after["epoch_offset_ms"] - before["epoch_offset_ms"])
        require(drift < 1, "系统时钟与开机时钟不同步")
        epoch_offset = (before["epoch_offset_ms"] + after["epoch_offset_ms"]) / 2 + offset
        metrics["click_to_engine_ms"] = saved["startedAt"] - epoch_offset - click
        metrics["engine_end_to_body_ms"] = marks["body"] - (saved["completedAt"] - epoch_offset)
        metrics["epoch_alignment_ms"] = metrics["clock_half_width_ms"] + 1 + drift / 2
    for key in ("user", "assistant"):
        if key in marks:
            metrics[f"click_to_{key}_ms"] = marks[key] - click
    if "cssReady" in marks:
        metrics["click_to_css_ready_ms"] = marks["cssReady"] - click
        metrics["math_to_css_ready_ms"] = marks["cssReady"] - marks["math"]
    return dict(round=index, warmup=index == 0, topic=topic, metrics=metrics, marks=marks, screen=detail,
                calibration=[before, after], accepted_ns=accepted, headers_ns=headers, received_ns=received, sent_ns=sent,
                timings=saved)


def main():
    parser = argparse.ArgumentParser(description="隐藏 WKWebView 本机回放 DOM 延迟")
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    require(args.runs > 0, "热调用次数必须为正数")
    start = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    output = CONTEXT / "rs-notes/renderer" / ("web-render-" + start)
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    print(output, flush=True)
    runner = RUNNER.stat().st_mtime_ns
    rows, profile = [], None
    with loopback() as server:
        model = dict(id=str(uuid4()), name="rs-perf", model="rs-perf", protocol="chat",
                     endpoint=f"http://127.0.0.1:{server.server_port}/v1", tools=False, maxToolRounds=100)
        settings = dict(defaultModel=model["id"], models=[model], proxy="")
        def seed(folder):
            nonlocal profile
            profile = folder
            setup(folder, settings)
            check_profile(folder, settings)

        try:
            with WebView(PURPOSE, setup=seed, port=server.server_port) as view:
                require(view.js("document.hidden"), "仅支持隐藏的 WebView")
                view.wait(f"{EDITOR} && document.querySelector('[aria-label=已选模型]') && document.hidden")
                view.resize(1160, 780)
                require(RUNNER.stat().st_mtime_ns == runner, "启动期间探针已替换")
                for index in range(args.runs + 1):
                    try:
                        row = measure(view, server, settings, index)
                    except Exception:
                        state = view.js("""({hidden:document.hidden,marks:window.__renderBench,
                           buttons:[...document.querySelectorAll('button,[role=button]')].map(b=>[b.ariaLabel,b.disabled,b.ariaDisabled]),
                           math:[...document.querySelectorAll('annotation')].map(n=>n.textContent)})""".replace("\n"," "))
                        print("未完成", index, server.posts, state, flush=True)
                        raise
                    with (output / "metrics.jsonl").open("a") as f:
                        print(json.dumps(row, ensure_ascii=False), file=f)
                    if index:
                        rows.append(row)
                    print(index, {k: round(v, 3) for k, v in row["metrics"].items()}, flush=True)
                shutil.copyfile(view.capture("last"), output / "last.png")
                pid = view.proc.pid
            require(view.proc.returncode == 0, "隐藏进程未正常退出")
            require(server.posts == args.runs + 1, "回放请求次数与样本数量不符")
        finally:
            if profile and profile.parent == CONTEXT and profile.name.startswith("renderer-probe-" + PURPOSE + "-"):
                shutil.rmtree(profile)
            if not any(output.iterdir()):
                output.rmdir()
    keys = set.intersection(*(set(row["metrics"]) for row in rows))
    summary = dict(runner_mtime_ns=runner, pid=pid, runs=len(rows), synthetic=True, hidden=True,
                   frame_callbacks=sum("frame" in r["marks"] for r in rows),
                   initially_ready=sum(r["marks"]["firstStyle"]["cssReady"] for r in rows),
                   settled_ready=sum(r["screen"]["cssReady"] for r in rows),
                   endpoint=model["endpoint"], medians={k: median(r["metrics"][k] for r in rows) for k in sorted(keys)})
    (output / "medians.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n")


if __name__ == "__main__":
    main()
