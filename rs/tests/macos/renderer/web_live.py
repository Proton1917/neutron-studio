"""原版实时对照清单。用隔离的隐藏 WKWebView 采集聊天、审批、停止与重开状态。

在此目录执行 python3 -B web_live.py。用 --theme light 或 --flow tools 可单独复测。
"""

import argparse
import json
import shutil
import sqlite3
import struct
import time
from contextlib import ExitStack, contextmanager

import web_mcp as mcp
import web_streams as chat
import webview

# isort: split
from compare_flow import GCD_QUESTION
from evidence import REFERENCE, RESULTS, manifest, require
from live import body, loopback
from server import Session

CHAT = ("thinking", "partial", "stop", "resume", "regenerate", "reopen")
TOOLS = ("approval", "deny", "running", "result", "tool-reopen")
METRICS = """
(() => {
 const query=s=>document.querySelector(s);
 const inputs=[...document.querySelectorAll('.message-user .message-content-container')];
 const count=e=>{
   let opacity=1;
   const hiddenBy=[];
   let {left,top,right,bottom}=e.getBoundingClientRect();
   for(let n=e;n;n=n.parentElement){
     const s=getComputedStyle(n), r=n.getBoundingClientRect();
     opacity*=Number(s.opacity);
     if(s.opacity==='0' || s.visibility!=='visible') hiddenBy.push({
        className:n.className,visibility:s.visibility,opacity:s.opacity,
        animations:n.getAnimations().map(a=>[a.animationName||a.transitionProperty,a.startTime,a.currentTime])});
     if (s.overflowY!=='visible') {top=Math.max(top,r.top);bottom=Math.min(bottom,r.bottom)}
     if (s.overflowX!=='visible') {left=Math.max(left,r.left);right=Math.min(right,r.right)}
   }
   return {text:e.innerText.trim(),raw:e.textContent.trim(),opacity,hiddenBy,
    visible:opacity>0 && getComputedStyle(e).visibility==='visible' &&
    Math.max(left,0)<Math.min(right,innerWidth) && Math.max(top,0)<Math.min(bottom,innerHeight)};
 };
 const find=s=>[...document.querySelectorAll(s)].map(count);
 return {theme:document.body.className,viewport:[innerWidth,innerHeight],scale:devicePixelRatio,hidden:document.hidden,
   input:inputs.at(-1)?.innerText.trim(),approval:find('[data-testid=permission-actions] button'),
   branches:[...document.querySelectorAll('.message-assistant .MessageFooter [role=radio]')].map(e=>({
     ...count(e),id:e.dataset.glassChoice,selected:e.ariaChecked==='true'})),
   results:find('.message-assistant pre'),pause:find('button[aria-label="暂停"]'),
   tools:find('.message-assistant button').filter(e=>e.raw.includes('gcd')),
   composer:!!query('.composer-tiptap')};
})()
""".replace("\n", " ")


def dump(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def png_size(path):
    with path.open("rb") as file:
        header = file.read(24)
    require(header.startswith(b"\x89PNG\r\n\x1a\n"), "截图不是 PNG")
    return list(struct.unpack(">II", header[16:]))


def approved_target(view, server):
    model = chat.settings(view.profile, server)
    require(
        model["model"] == "rs-compare" and model["protocol"] == "chat" and not model["retries"],
        "应使用隔离的本机兼容接口并关闭自动重试",
    )
    require(view.js("document.hidden && location.origin==='tauri://localhost'"), "测试入口或窗口状态异常")


class Live:
    def __init__(self):
        self.build = webview.RUNNER.stat().st_mtime_ns
        self.out = RESULTS / f"web-live-{self.build}"
        require(self.out.resolve() == self.out, "证据目录不得经过链接")
        self.out.mkdir(parents=True, exist_ok=True)
        self.plan = {
            s["slug"]: s
            for s in manifest()
            if s["slug"].startswith("live-")
        }
        expected = {f"live-{stage}-{theme}-1160" for stage in CHAT + TOOLS for theme in ("light", "dark")}
        require(set(self.plan) == expected, "实时对照清单已变动")
        self.index = self.out / "summary.json"
        self.report = (
            json.loads(self.index.read_text())
            if self.index.exists()
            else {
                "build": self.build,
                "surface": "Tauri WKWebView",
                "hidden": True,
                "syntheticProvider": True,
                "cases": {name: {"status": "未采集"} for name in self.plan},
                "errors": [],
            }
        )
        print(self.out, flush=True)

    @contextmanager
    def window(self, server, stack, folder=None):
        purpose = "mcp" if self.flow == "tools" else "wire"

        def prepare(path):
            require(
                path.parent == webview.CONTEXT
                and path.name.startswith("renderer-probe-" + purpose + "-")
                and not path.exists(),
                "测试资料必须是工作树内的全新私有目录",
            )
            stack.callback(lambda: path.exists() and shutil.rmtree(path))
            chat.seed(path, server, self.theme)

        require(webview.RUNNER.stat().st_mtime_ns == self.build, "探针版本已变化")
        with webview.WebView(purpose, setup=prepare, profile=folder, port=server.server_port) as view:
            view.build = self.build
            approved_target(view, server)
            view.resize(1160, 780)
            view.wait(
                "!!document.querySelector('.composer-tiptap') && document.body.innerText.includes('rs-compare')"
            )
            view.wait("document.body.classList.contains(" + json.dumps(self.theme) + ")")
            try:
                yield view
            except (ValueError, TimeoutError, RuntimeError, sqlite3.Error):
                approved_target(view, server)
                print("当前内容", view.js("document.body.innerText.slice(-480)"), flush=True)
                print("回环事件", chat.wire(server), flush=True)
                raise

    def record(self, view, server, folder, stage):
        if stage in ("first-branch", "second-branch"):
            return chat.capture(view, server, folder, stage)
        name = f"{stage}-{self.theme}-1160"
        item = self.plan[name]
        source = REFERENCE / "old" / name
        ref = json.loads(source.with_suffix(".json").read_text())
        approved_target(view, server)
        row = mcp.saved(view)
        require(row is not None, "找不到当前回答")
        event = chat.wire(server)
        observed = view.js(METRICS)
        screen = view.js(chat.DETAIL)
        image = view.capture(name)
        pixels = png_size(image)
        snapshot = mcp.saved(view)
        issues = []

        def check(condition, reason):
            if not condition:
                issues.append(reason)

        for key in ("input", "theme", "viewport"):
            check(observed.get(key) == ref[key] == item[key], key + " 不同")
        check(
            observed["scale"] == ref["scale"] and pixels == png_size(source.with_suffix(".png")),
            "截图尺寸或倍率不同",
        )
        check(snapshot["id"] == row["id"] and snapshot["status"] == row["status"], "截图期间选中回答或状态变化")
        check(not event["failures"] and not screen["errors"], "回环检查或公式渲染失败")
        if "wire" in ref:
            check(event["counts"] == ref["wire"]["counts"], "请求顺序或次数不同")
        rendered = "".join(screen["rendered"].split()).replace("\u200b", "")
        if stage == "live-thinking":
            check(
                not body(row) and bool(body(row, "thinking")) and "Thinking" in screen["text"], "没有显示实时思考"
            )
        elif stage in ("live-partial", "live-stop"):
            check("7个矩形" in rendered and "5!=120" in rendered, "正文缺失")
            if stage == "live-partial":
                check(
                    "R(" in rendered
                    and any(tex.endswith("R(") and shown for tex, shown, _ in screen["math"] if tex),
                    "半截公式不可见",
                )
            else:
                check(any(v["visible"] for v in screen["recovery"]), "停止后继续按钮不可见")
        elif stage in ("live-resume", "live-regenerate", "live-reopen"):
            check(
                "R(π)=7" in rendered
                and "7个矩形" in rendered
                and "最优排列" in rendered
                and len(screen["math"]) == 3
                and all(shown for _, shown, _ in screen["math"]),
                "完整公式或正文不可见",
            )
            check(
                screen["answerCount"] == 1
                and any((b.get("id") or "").startswith(row["id"] + "-part-") for b in screen["blocks"]),
                "当前可见回答与选中分支不同",
            )
        elif stage == "live-approval":
            check(
                {b["raw"][:2] for b in observed["approval"] if b["visible"]} >= {"允许", "拒绝"}, "审批入口不可见"
            )
        elif stage == "live-deny":
            check("收到拒绝信息" in rendered, "拒绝提示不可见")
        elif stage == "live-running":
            check(row["status"] == "running" and any(b["visible"] for b in observed["pause"]), "未显示执行中状态")
        elif stage in ("live-result", "live-tool-reopen"):
            check("最大公约数为36" in rendered, "结果正文不可见")
            if stage == "live-tool-reopen":
                check(
                    any(e["visible"] and e["raw"] == "36" for e in observed["results"]),
                    "已保存的工具输出未在展开区域显示",
                )
        differences = []
        if "wire" in ref:
            for key in ("action", "phase", "http", "protocol", "model", "tools", "turns"):
                actual = [step.get(key) for step in event["events"]]
                baseline = [step.get(key) for step in ref["wire"]["events"]]
                if actual != baseline:
                    differences.append(f"{key} 原版 {baseline}，本轮 {actual}")
        if stage == "live-stop" and "R(" in rendered:
            differences.append("停止后仍可见公式前缀，参考图只显示已完成的段落")
        if stage in ("live-reopen", "live-tool-reopen"):
            differences.append("原版同进程重载，本轮退出后新进程重开")
        if stage == "live-regenerate":
            tabs = [tab for tab in observed["branches"] if tab["visible"]]
            if len(tabs) == 2:
                check([tab.get("id") for tab in tabs if tab["selected"]] == [row["id"]], "标签与选定回答不符")
            else:
                differences.append("原版参考图可见两个模型标签，本轮可见 " + str(len(tabs)) + " 个")
        if stage == "live-reopen" and len(screen["math"]) == 3:
            differences.append("原版重载图同为 2/2，但公式留白。本轮重开显示三个公式")
        if stage == "live-tool-reopen":
            differences.append("参考图中的工具组处于折叠状态，本轮还点击了工具组和 gcd 详情")
        tool = [s for s in row["segments"] if s["kind"] == "tool"]
        data = {
            **item,
            **observed,
            "slug": name,
            "build": self.build,
            "pid": view.proc.pid,
            "pixels": pixels,
            "surface": "Tauri WKWebView",
            "wire": event,
            "screen": screen,
            "audit": mcp.audit(view),
            "observed": {
                k: row.get(k)
                for k in (
                    "topicId",
                    "parentId",
                    "id",
                    "attemptId",
                    "revision",
                    "sequence",
                    "status",
                    "finishReason",
                    "remainingRounds",
                    "timings",
                    "usage",
                    "roundUsage",
                )
            },
            "text": body(row),
            "thinking": body(row, "thinking"),
            "tool": tool,
            "reference": str(source.relative_to(REFERENCE)),
            "differences": differences,
            "issues": issues,
        }
        status = "需复核" if issues else "已采集"
        shutil.copyfile(image, self.out / (name + ".png"))
        dump(self.out / (name + ".json"), data)
        self.report["cases"][name] = {
            "status": status,
            "pid": view.proc.pid,
            "issues": issues,
            "differences": differences,
        }
        dump(self.index, self.report)
        print(name, status, issues, flush=True)
        return {**data, "id": row["id"]}

    def chat(self, server, stack):
        with self.window(server, stack) as view:
            profile = view.profile
            pid = view.proc.pid
            stage = self.out / f"branches-{self.theme}-{time.time_ns()}"
            stage.mkdir()
            final = chat.compare(view, server, stage, self.record)
        with self.window(server, stack, profile) as view:
            chat.await_visible_answer(view, final)
            require(
                pid != view.proc.pid and chat.active(view) == final and chat.wire(server)["requests"] == 3,
                "新进程未恢复当前分支或发出了额外请求",
            )
            self.record(view, server, None, "live-reopen")

    def question(self, view, server, alias, allow):
        approved_target(view, server)
        topic = mcp.selected(view)[0]
        require(mcp.saved(view) is None, "问题须从空白话题发出")
        require(view.text(GCD_QUESTION), "未能输入算术问题")
        view.wait("document.querySelector('.composer-tiptap').innerText.trim()===" + json.dumps(GCD_QUESTION))
        chat.press(view, "发送")
        view.wait("!!document.querySelector('[data-testid=permission-actions]')", 15)
        row = mcp.saved(view)
        [tool] = [part for part in row["segments"] if part["kind"] == "tool"]
        expected = {"id": f"call_{server.session.generation}_1", "name": alias, "arguments": mcp.ARGS}
        require(
            row["topicId"] == topic
            and row["status"] == "approval"
            and tool["status"] == "pending"
            and tool["approved"] is None
            and tool["call"] == expected,
            "当前批准对象不符合公开算术输入",
        )
        mcp.check_audit(mcp.audit(view), view.proc.pid, [])
        if not allow:
            self.record(view, server, None, "live-approval")
        mcp.decide(view, allow, "gcd")
        if allow:
            mcp.wait_for(lambda: any(r["event"] == "call" for r in mcp.audit(view)))
            mcp.wait_for(lambda: mcp.saved(view)["status"] == "running")
            mcp.check_audit([r for r in mcp.audit(view) if r["event"] != "progress"], view.proc.pid, ["call"])
            self.record(view, server, None, "live-running")
        marker = "最大公约数为 36" if allow else "收到拒绝信息"
        view.wait("document.body.innerText.includes(" + json.dumps(marker) + ")", 15)
        result = mcp.saved(view)
        [part] = [s for s in result["segments"] if s["kind"] == "tool"]
        require(
            result["id"] == row["id"]
            and result["status"] == "complete"
            and part["call"] == expected
            and part["approved"] is allow
            and part["status"] == ("success" if allow else "rejected"),
            "审批状态或执行结果不符",
        )
        mcp.check_audit(
            [r for r in mcp.audit(view) if r["event"] != "progress"],
            view.proc.pid,
            ["call", "completed"] if allow else [],
        )
        require(
            [e["action"] for e in chat.wire(server)["events"]] == ["call", "answer" if allow else "refused"],
            "工具结果回传顺序不同",
        )
        self.record(view, server, None, "live-result" if allow else "live-deny")
        return result

    def tools(self, server, stack):
        with self.window(server, stack) as view:
            profile = view.profile
            pid = view.proc.pid
            old = mcp.OUT
            mcp.OUT = profile / "service-checks"
            mcp.OUT.mkdir()
            stack.callback(setattr, mcp, "OUT", old)
            mcp.bind(view)
            service = mcp.setup_stdio(view)
            view.wait("!document.body.innerText.includes('服务器添加成功')", 10)
            denied = self.question(view, server, service["alias"], False)
            mcp.new_topic(view)
            with server.lock:
                server.session = Session("compare-mcp", server.session.generation + 1)
            result = self.question(view, server, service["alias"], True)
            ledger = mcp.audit(view)
            receipt = chat.wire(server)
        with self.window(server, stack, profile) as view:
            view.wait("document.body.innerText.includes('最大公约数为 36')", 12)
            mcp.expand(view)
            view.wait("[...document.querySelectorAll('pre')].some(p=>p.textContent.trim()==='36')")
            time.sleep(0.35)
            require(
                pid != view.proc.pid and mcp.saved(view) == result and mcp.saved(view, denied["id"]) == denied,
                "重开后未保留已批准与拒绝记录",
            )
            require(mcp.audit(view) == ledger and chat.wire(server) == receipt, "重开后出现额外执行或请求")
            self.record(view, server, None, "live-tool-reopen")

    def run(self, theme, flow):
        self.theme, self.flow = theme, flow
        slugs = [f"live-{s}-{theme}-1160" for s in (CHAT if flow == "chat" else TOOLS)]
        captured = [s for s in slugs if all((self.out / (s + suffix)).exists() for suffix in (".png", ".json"))]
        if len(captured) == len(slugs):
            return
        if captured:
            earlier = self.out / f"partial-{time.time_ns()}"
            earlier.mkdir()
            for name in captured:
                for suffix in (".png", ".json"):
                    path = self.out / (name + suffix)
                    path.rename(earlier / path.name)
                self.report["cases"][name] = {"status": "未采集"}
        dump(self.index, self.report)
        with loopback(0, "compare" if flow == "chat" else "compare-mcp") as server, ExitStack() as stack:
            require(server.server_port not in (18935, 18936), "保留端口不可使用")
            try:
                (self.chat if flow == "chat" else self.tools)(server, stack)
            except (ValueError, TimeoutError, RuntimeError, sqlite3.Error) as exc:
                self.report["errors"].append({"theme": theme, "flow": flow, "error": str(exc)[:400]})
                dump(self.index, self.report)
                raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--theme", choices=["light", "dark"])
    parser.add_argument("--flow", choices=["chat", "tools"])
    args = parser.parse_args()
    live = Live()
    for flow in [args.flow] if args.flow else ["tools", "chat"]:
        for theme in [args.theme] if args.theme else ["light", "dark"]:
            live.run(theme, flow)


if __name__ == "__main__":
    main()
