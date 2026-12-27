"""从模型服务配置本机 OpenRouter 回环，核对模型、路由、令牌上限和推理历史。"""

import json
import shutil
import threading
import time
from contextlib import ExitStack, contextmanager

import web_mcp as ui
import web_messages as messages
import web_streams as chat
from checks import ROUTER
from evidence import require
from sample import FLASH
from server import Handler, Server
from webview import CONTEXT, RUNNER, WebView
from wire import DETAILS, Reply

MODEL = FLASH["model"]
TITLE = "回环 Flash 1214"
INPUT = "在矩形覆盖问题中，请计算 5 的阶乘。"
FOLLOW = "请接着解释这个数与排列数的关系。"
PUBLIC = "【本机回放】共有 120 种排列。"
RESPONSE = "【本机回放】五行各选一列，对应 $5!=120$ 个排列。"
PURPOSE = "wire-router"
BASE = "http://127.0.0.1"
USAGE = {"input": 23, "output": 11, "reasoning": 3, "cached": 2}


class Router(Handler):
    def endpoint(self, verb):
        # Check presence only. Never read or persist a credential value.
        allowed = (
            self.allowed()
            and "?" not in self.path
            and not any(h in self.headers for h in ("cookie", "api-key", "x-goog-api-key"))
        )
        item = {"method": verb, "path": self.path.split("?")[0], "anonymous": allowed}
        self.server.events.append(item)
        if not allowed:
            self.fail(403)
            return None
        return item

    def do_GET(self):
        event = self.endpoint("GET")
        if not event:
            return
        if self.path.endswith("/models"):
            return self.json_reply(
                200,
                {
                    "data": [
                        {
                            "name": TITLE,
                            "id": MODEL,
                            "context_length": 1048576,
                            "top_provider": {"max_completion_tokens": 393216},
                            "endpoints": ["/api/v1/chat/completions"],
                            "supported_parameters": ["max_tokens", "reasoning", "tools"],
                        }
                    ]
                },
            )
        if self.path.endswith("/models/" + MODEL + "/endpoints"):
            return self.json_reply(
                200,
                {
                    "data": {
                        "endpoints": [
                            {"provider_name": "DeepSeek", "tag": "deepseek", "status": 0},
                            {"provider_name": "Example", "tag": "example", "status": 0},
                        ]
                    }
                },
            )
        self.fail(404)

    def do_POST(self):
        event = self.endpoint("POST")
        if not event:
            return
        count = int(self.headers.get("Content-Length", "0"))
        if not self.path.endswith("/chat/completions") or not 0 < count < 65536:
            return self.fail(400)
        body = json.loads(self.rfile.read(count))
        if any(k in body for k in ("api_key", "apiKey", "authorization", "access_token")):
            event["anonymous"] = False
            return self.fail(403)
        rows = body.get("messages", [])
        history = [r for r in rows if r.get("role") == "assistant"]
        asked = [r["content"] for r in rows if r.get("role") == "user"]
        if not asked or not all(t in (INPUT, FOLLOW) for t in asked) or len(history) + 1 != len(asked):
            return self.fail(422)
        event.update(
            model=body.get("model"),
            tools=body.get("tools", []),
            stream=body.get("stream"),
            cap=body.get("max_tokens"),
            caps=[k for k in ("max_tokens", "max_output_tokens", "max_completion_tokens") if k in body],
            provider=body.get("provider"),
            roles=[r["role"] for r in rows],
            attribution=all(self.headers.get(k) == v for k, v in ROUTER.items()),
            includeUsage=body.get("stream_options", {}).get("include_usage"),
            history=[
                {
                    "matches": row.get("reasoning_details") == DETAILS,
                    "redacted": all(
                        k not in row for k in ["reasoning_details", "reasoning", "reasoning_content"]
                    ),
                    "answer": row.get("content") == (PUBLIC if question == INPUT else RESPONSE),
                }
                for question, row in zip(asked[:-1], history)
            ],
        )
        reply = Reply("answer", PUBLIC if asked[-1] == INPUT else RESPONSE)
        self.stream("chat", reply, {"usage": USAGE, "router": True}, event)


def seed(folder, server):
    chat.seed(folder, server)
    settings = folder / "settings.json"
    cfg = json.loads(settings.read_text())
    base = f"{BASE}:{server.server_port}/v1"
    cfg["models"].append(
        dict(FLASH, model="public/initial", id="router-original", name="初始匿名", endpoint=base)
    )
    settings.write_text(json.dumps(cfg, ensure_ascii=False))


def models(view):
    return json.loads((view.profile / "settings.json").read_text())["models"]


def open_router(view):
    ui.press(view, "document.querySelector('button[aria-label=设置]')")
    ui.press(view, ui.find("模型服务"))
    ui.press(view, "document.querySelector('[data-testid=provider-list-item-openrouter]')")
    view.wait("!!document.querySelector('aside [data-testid=provider-list-item-openrouter][data-selected=true]')")


@contextmanager
def launch(server, stack, folder=None):
    def setup(path):
        require(
            path.parent == CONTEXT
            and path.name.startswith("renderer-probe-" + PURPOSE + "-")
            and not path.exists(),
            "需要全新的测试目录",
        )
        stack.callback(lambda: path.exists() and shutil.rmtree(path))
        seed(path, server)

    with WebView(PURPOSE, setup=setup, port=server.server_port, profile=folder) as view:
        require(view.js("document.hidden && location.origin==='tauri://localhost'"), "非隐藏测试入口")
        view.resize(1160, 780)
        view.wait("!!document.querySelector('.composer-tiptap')")
        yield view


@contextmanager
def local():
    with Server(0) as server, ExitStack() as stack:
        server.RequestHandlerClass = Router
        require(server.server_port not in (18935, 18936), "端口冲突")
        server.events = []
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server, stack
        finally:
            server.shutdown()
            worker.join()


DIALOG = "[role=dialog][data-state=open]"
EDIT = f'[data-ui~="ui.model-list-row"]:has(.model-display-name[title="{TITLE}"]) button[aria-label=设置]'
PICKER = 'button[aria-label="已选模型"]'
OPTION = f'[data-model-selector-option][data-testid="model-selector-item-openrouter::{MODEL}"]'
UPSTREAM = DIALOG + ' [id$="-upstream"]'
LIMIT = DIALOG + ' input[aria-label="最大输出 Token"]'
QUERY = ".model-picker[data-state=open] input[placeholder]"


def node(css):
    return "document.querySelector(" + json.dumps(css) + ")"


def key(view, selector, name):
    view.js(
        "(()=>{const e="
        + selector
        + ";e.focus();e.dispatchEvent(new KeyboardEvent('keydown',{key:"
        + json.dumps(name)
        + ",bubbles:true,cancelable:true}));})()"
    )


def config(view):
    return next((row for row in models(view) if row["model"] == MODEL), None)


def binding(view):
    topic, aid, meta = ui.selected(view)
    rows = ui.inspect(
        view,
        "SELECT json_extract(value,'$.modelId') FROM records WHERE scope='library' AND key=?",
        ("topic:" + topic,),
    )
    return {
        "topic": topic,
        "assistant": aid,
        "topicModel": rows[0][0] if rows else None,
        "assistantModel": meta.get("modelId"),
        "trigger": view.js(node(PICKER) + "?.innerText"),
    }


def check(view, server):
    require(view.js("document.hidden && location.origin==='tauri://localhost'"), "仅允许隔离的本机页面")
    cfg = json.loads((view.profile / "settings.json").read_text())
    require(
        cfg["proxy"] == ""
        and all(m["endpoint"].startswith(f"{BASE}:{server.server_port}/") for m in cfg["models"]),
        "非本机模型地址",
    )


def address(view, server, path):
    url = f"{BASE}:{server.server_port}{path}"
    css = 'input[aria-label="API 地址"]'
    view.wait("!!" + node(css))
    require(view.text(url, css), "无法填写 API 地址")
    view.js("document.activeElement.blur()")
    ui.wait_for(lambda: all(m["endpoint"] == url for m in models(view) if m["protocol"] == "openRouter"))
    check(view, server)


def route(view, value, display):
    view.wait(node(UPSTREAM) + "?.disabled===false")
    ui.press(view, node(UPSTREAM))
    option = ui.find(display, "[role=option]")
    view.wait("!!(" + option + ")")
    key(view, option, "Enter")
    expected = {"allow_fallbacks": False, "only": [value], "order": [value]} if value else None
    ui.wait_for(lambda: config(view)["provider"] == expected)
    view.wait(node(UPSTREAM) + ".innerText.trim()===" + json.dumps(display))


def back(view):
    if view.js("!!" + node(DIALOG)):
        ui.press(view, node(DIALOG + " button[aria-label=关闭]"))
        view.wait("!" + node(DIALOG))
    require(view.click("返回"), "设置页面缺少返回")
    view.wait("!!document.querySelector('.composer-tiptap')")


class Flow:
    def __init__(self, server):
        self.server = server
        self.out = CONTEXT / "rs-notes/renderer" / ("web-router-" + str(time.time_ns()))
        self.out.mkdir()
        self.report = {"build": RUNNER.stat().st_mtime_ns, "operations": [], "events": server.events}
        print(self.out, flush=True)

    def save(self):
        (self.out / "results.json").write_text(json.dumps(self.report, ensure_ascii=False, indent=2))

    def record(self, v, stage, **observed):
        check(v, self.server)
        image = v.capture(stage)
        shutil.copyfile(image, self.out / image.name)
        current = config(v) or {}
        row = {
            "stage": stage,
            "pid": v.proc.pid,
            "binding": binding(v),
            "cap": current.get("maxTokens"),
            "endpoint": current.get("endpoint"),
            "route": current.get("provider"),
            "displayedLimit": v.js(node(LIMIT) + "?.value"),
            **observed,
        }
        self.report["operations"].append(row)
        self.save()
        print(stage, v.proc.pid, flush=True)

    def setup(self, v):
        open_router(v)
        address(v, self.server, "/api/v1")
        ui.press(v, node("button[aria-label=手动添加模型]"))
        identity = DIALOG + ' input[aria-label="模型 ID"]'
        v.wait("!!" + node(identity))
        require(
            v.text(MODEL, identity) and v.text(TITLE, DIALOG + ' input[aria-label="模型名称"]'), "模型输入失败"
        )
        require(v.click("更多设置"), "未展开模型选项")
        ui.press(v, ui.find("工具", DIALOG + " button"))
        ui.press(v, ui.find("推理", DIALOG + " button"))
        ui.press(v, node(DIALOG + ' button[aria-label="最大输出 Token: 32K (32768)"]'))
        ui.press(v, ui.find("添加模型", DIALOG + " button"))
        ui.wait_for(lambda: config(v))
        v.wait("!" + node(DIALOG))
        ui.press(v, node(EDIT))
        route(v, "deepseek", "DeepSeek")
        require(config(v)["maxTokens"] == 32768, "未保存 32K 上限")
        self.record(v, "configured")
        back(v)

    def choose(self, v):
        ui.press(v, node(PICKER))
        v.wait("!!" + node(OPTION))
        self.record(v, "first-open", listed=True)
        require(v.text("1214", QUERY), "输入模型搜索词失败")
        v.wait("document.querySelectorAll('[data-model-selector-option]').length===1 && !!" + node(OPTION))
        self.record(v, "first-open-search", listed=True)
        ui.press(v, node(OPTION))
        self.bound(v, "bound")

    def bound(self, v, stage):
        v.wait(node(PICKER) + "?.innerText.includes(" + json.dumps(TITLE) + ")")
        ui.wait_for(lambda: binding(v)["topicModel"] == "openrouter::" + MODEL)
        self.record(v, stage)

    def ask(self, v, text, stage, cap, history):
        check(v, self.server)
        require(v.js(node(PICKER) + ".innerText.includes(" + json.dumps(TITLE) + ")"), "当前模型不匹配")
        prior = ui.saved(v)
        if prior:
            # Settings can restore the topic to an older reading position.
            v.wait("!!" + messages.SCROLLER)
            messages.end(v)
            previous = node(f'[data-message-part-id^="{prior["id"]}-part-"]')
            v.wait(previous + "?.closest('.message-assistant')?.innerText.includes('【本机回放】')")

        def posts():
            return [e for e in self.server.events if e["method"] == "POST"]

        n = len(posts())
        require(v.text(text), "未能输入题目")
        v.wait("document.querySelector('.composer-tiptap').innerText.trim()===" + json.dumps(text))
        v.wait("document.querySelector('[aria-label=发送]')?.getAttribute('aria-disabled')==='false'")
        chat.press(v, "发送")

        def finished():
            row = ui.saved(v)
            if row and (not prior or row["id"] != prior["id"]) and row["status"] == "complete":
                return row

        answer = ui.wait_for(finished, 12)
        require(chat.body(answer) == (PUBLIC if text == INPUT else RESPONSE), "回答正文不符")
        require(answer["usage"] == dict(USAGE, cost=None), "各项用量未保留")
        require(len(posts()) == n + 1, "请求次数不符")
        post = posts()[-1]
        expected_tools = [
            {"type": "openrouter:web_search", "max_results": 5},
            {"type": "openrouter:web_fetch"},
        ] if stage == "follow-up" else []
        require(post["tools"] == expected_tools, f"网络搜索工具不符 {post['tools']}")
        current = config(v)
        require(
            post["model"] == MODEL
            and post["provider"] == current["provider"]
            and f"{BASE}:{self.server.server_port}{post['path']}" == current["endpoint"] + "/chat/completions"
            and post["anonymous"]
            and post["stream"]
            and post["attribution"]
            and post["includeUsage"],
            "路由或请求字段不符",
        )
        require(
            post["cap"] == cap and post["caps"] == (["max_tokens"] if cap is not None else []), "实际输出上限不符"
        )
        require(
            post["roles"] == ["user", "assistant"] * len(history) + ["user"]
            and post["history"] == [{"matches": keep, "redacted": not keep, "answer": True} for keep in history],
            "推理历史不符",
        )
        part = node(f'[data-message-part-id^="{answer["id"]}-part-"]')
        expected = "共有 120 种排列" if text == INPUT else "五行各选一列"
        messages.end(v)
        v.wait(part + "?.closest('.message-assistant')?.innerText.includes(" + json.dumps(expected) + ")")
        screen = v.wait(
            "(()=>{const d="
            + chat.DETAIL
            + ";return d.rendered.includes("
            + json.dumps(expected)
            + ")?d:null})()"
        )
        self.record(
            v,
            stage,
            answer=answer["id"],
            actual=post,
            usage=answer["usage"],
            rendered=screen["rendered"],
            math=screen["math"],
        )

    def exercise(self, v):
        self.ask(v, INPUT, "limited", 32768, [])
        search = node('button[aria-label="网络搜索"]')
        ui.press(v, search)
        v.wait(search + "?.getAttribute('aria-pressed')==='true'")
        self.ask(v, FOLLOW, "follow-up", 32768, [True])
        ui.press(v, search)
        v.wait(search + "?.getAttribute('aria-pressed')==='false'")
        open_router(v)
        ui.press(v, node(EDIT))
        v.wait(node(LIMIT) + "?.value==='32768'")
        require(
            v.js(
                "(()=>{const n="
                + node(LIMIT)
                + ";n.focus();n.select();const ok=document.execCommand('delete');n.blur();return ok})()"
            ),
            "未清空上限",
        )
        ui.wait_for(lambda: config(v)["maxTokens"] is None)
        self.record(v, "cleared")
        back(v)
        self.ask(v, INPUT, "automatic-limit", 393216, [True, True])
        open_router(v)
        ui.press(v, node(EDIT))
        route(v, "example", "Example")
        self.record(v, "alternative-upstream")
        v.js(
            "(()=>{const n="
            + node(LIMIT)
            + ";n.scrollIntoView({block:'center',behavior:'instant'});n.focus();n.blur()})()"
        )
        v.wait(node(LIMIT) + ".value===''")
        self.record(v, "after-blur")
        back(v)
        self.ask(v, FOLLOW, "upstream-changed", None, [False] * 3)
        self.ask(v, INPUT, "upstream-follow-up", None, [False] * 3 + [True])
        open_router(v)
        ui.press(v, node(EDIT))
        route(v, None, "自动路由")
        back(v)
        self.ask(v, FOLLOW, "automatic-upstream", 393216, [False] * 5)
        open_router(v)
        before = config(v)["id"]
        address(v, self.server, "/v1")
        require(before != config(v)["id"], "切换地址后认证范围未变化")
        self.record(v, "new-endpoint", newScope=True)
        back(v)
        self.ask(v, INPUT, "scope-changed", 393216, [False] * 6)


def run():
    with local() as (server, stack):
        flow = Flow(server)
        with launch(server, stack) as v:
            folder = v.profile
            try:
                flow.setup(v)
                flow.choose(v)
                flow.exercise(v)
            except Exception:
                flow.record(v, "failure")
                raise
        with launch(server, stack, folder) as v:
            flow.bound(v, "reopened")
            require(config(v)["maxTokens"] is None, "打开编辑框后意外写回上限")
            flow.ask(v, FOLLOW, "resumed", 393216, [False] * 6 + [True])
        require(all(e["anonymous"] for e in server.events), "请求中出现了身份验证数据")
        flow.save()


if __name__ == "__main__":
    run()
