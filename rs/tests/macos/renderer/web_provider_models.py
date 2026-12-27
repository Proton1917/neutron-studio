"""从模型服务新建匿名供应商、选择额外端点并核对同步清理后的默认模型。"""

import json
import shutil
import threading
import time

import web_mcp as ui
import web_streams
from evidence import require
from web_router import DIALOG, Router, check, key, local, models, node
from web_settings import EVENTS, ROWS
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "reading-models"
PRIMARY = "/primary/v1"
EXTRA = "/extra/v1"
MODEL = "本机 GPT-4o"
CATALOG = {
    "claude-sonnet-5-5": "Claude Sonnet 5.5",
    "deepseek-v4-flash": "DeepSeek V4 Flash",
    "gpt-4o-mini": "GPT-4o mini",
}
PROTOCOL = DIALOG + ' button[id$="-chat-protocol"]'
HOST = 'input[aria-label="API 地址"]'
TABLIST = DIALOG + " [role=tablist]"
STALE = TABLIST + " [data-glass-choice=stale]"
PREVIEW = DIALOG + " [data-added]"
CHIPS = DIALOG + " [data-testid=provider-settings-model-endpoint-type-field] button"


class Catalog(Router):
    def do_GET(self):
        event = self.endpoint("GET")
        if not event:
            return
        if self.path != PRIMARY + "/models":
            return self.fail(404)
        if not self.server.gate.wait(8):
            return self.fail(408)
        if len(self.server.events) == 1:
            event["status"] = 503
            return self.fail(503)
        event.update(status=200, models=list(self.server.catalog))
        self.json_reply(200, {"data": [{"id": m, "name": n} for m, n in self.server.catalog.items()]})

    def do_POST(self):
        self.server.events.append({"unexpected": "POST"})
        self.fail(405)


def press(v, css):
    ui.press(v, node(css))


def click(v, name, within="button"):
    ui.press(v, ui.find(name, within))


def fill(v, value, css):
    v.wait("!!" + node(css))
    require(v.text(value, css), "未能填写 " + css)


def close(v):
    press(v, DIALOG + " button[aria-label=关闭]")
    v.wait("!" + node(DIALOG))


def enter(v, server):
    check(v, server)
    require(v.js(EVENTS), "需要隔离窗口")
    v.resize(1160, 780)
    v.wait("!!document.querySelector('.composer-tiptap')")
    press(v, "button[aria-label=设置]")
    click(v, "模型服务")


def configure(v, base):
    click(v, "添加服务商")
    fill(v, "本机模型", DIALOG + ' input[id$="-name-input"]')
    fill(v, base + PRIMARY, DIALOG + ' input[id$="-url-input"]')
    click(v, "添加", DIALOG + " button")
    v.wait(node(DIALOG) + "?.innerText.includes('添加 API 密钥')")
    press(v, DIALOG + " button[data-slot=dialog-close]")
    v.wait("!" + node(DIALOG))
    v.wait(node(HOST) + "?.value===" + json.dumps(base + PRIMARY))
    provider = v.wait(
        "document.querySelector('[data-selected=true][data-testid^=provider-list-item-]')?.dataset.testid"
    )
    click(v, "添加端点")
    click(v, "添加端点", DIALOG + " button")
    click(v, "OpenAI Responses")
    fill(v, base + EXTRA, "#provider-request-config-endpoint-openai-responses")
    click(v, "保存", DIALOG + " button")
    v.wait("!" + node(DIALOG))
    press(v, "button[aria-label=手动添加模型]")
    fill(v, "gpt-4o", DIALOG + ' input[aria-label="模型 ID"]')
    fill(v, MODEL, DIALOG + ' input[aria-label="模型名称"]')
    press(v, PROTOCOL)
    option = ui.find("OpenAI Responses", "[role=option]")
    v.wait("!!(" + option + ")")
    key(v, option, "Enter")
    v.wait(node(PROTOCOL) + ".innerText==='OpenAI Responses'")
    click(v, "添加模型", DIALOG + " button")
    v.wait("!" + node(DIALOG))
    return provider


def sync(v, server, record):
    server.gate.clear()
    try:
        click(v, "同步模型")
        v.wait("!!" + node(TABLIST) + "?.closest('[hidden]')")
        record(v, "loading")
    finally:
        server.gate.set()
    retry = DIALOG + ' button[aria-label="拉取模型失败。"]'
    v.wait("!!" + node(retry))
    require(
        v.js(node(PREVIEW) + "?.innerText.includes('本机 GPT-4o')") and not v.js("!!" + node(STALE)),
        "拉取失败时错误标记本地模型",
    )
    record(v, "unavailable")
    press(v, retry)
    v.wait("!!" + node(STALE))
    viewport = node(DIALOG + " [data-horizontal-scroll-viewport]")
    press(v, DIALOG + ' button[aria-label="向右滚动模型类型"]')
    v.wait(viewport + ".scrollLeft>0")
    v.js(viewport + ".scrollTo({left:35,behavior:'instant'})")
    press(v, STALE)
    v.wait(
        node(STALE) + ".ariaSelected==='true' && !" + node(DIALOG) + ".innerText.includes('Claude Sonnet')"
    )
    require(v.js(node(PREVIEW) + ".innerText.includes('本机 GPT-4o')"), "失效筛选遗漏本机模型")
    record(v, "stale")
    v.js(viewport + ".scrollTo({left:0,behavior:'instant'})")
    press(v, TABLIST + " [data-glass-choice=all]")
    fill(v, "gpt-4o-mini", DIALOG + " input[aria-label=搜索]")
    v.wait(node(PREVIEW) + "?.innerText.includes('gpt-4o-mini')")
    press(v, DIALOG + ' button[aria-label="添加"]')
    v.wait(node(PREVIEW) + "?.dataset.added==='true'")
    require(any(m["model"] == "gpt-4o-mini" for m in models(v)), "模型添加未写入")
    record(v, "selected")
    press(v, DIALOG + ' button[aria-label="删除模型"]')
    v.wait(node(PREVIEW) + "?.dataset.added==='false'")
    require(all(m["model"] != "gpt-4o-mini" for m in models(v)), "模型移除未写入")
    record(v, "removed")
    press(v, DIALOG + ' button[aria-label="清除"]')
    v.wait(node(DIALOG) + ".innerText.includes('Claude Sonnet')")
    click(v, "添加全部模型", DIALOG + " button")
    ui.wait_for(lambda: len(models(v)) == 5)
    record(v, "added")
    close(v)


def assign(v, kind, uid):
    trigger = f"#setting-model-{kind}-model [data-model-picker-trigger=default]"
    press(v, trigger)
    press(v, f'.model-picker[data-state=open] [data-testid$="::{uid}"]')
    v.wait(node(trigger) + ".innerText.includes(" + json.dumps(CATALOG[uid]) + ")")


def edit_sample(v):
    group = "[data-testid=provider-list-group-new-api]"
    v.wait("!!" + node(group))
    if v.js(node(group) + ".ariaExpanded==='false'"):
        press(v, group)
    press(v, "[data-testid=provider-list-item-rs-compare]")
    press(
        v,
        '[data-ui~="ui.model-list-row"]:has(.model-display-name[title="rs-compare"]) button[aria-label=设置]',
    )
    v.wait("!!" + node(CHIPS))


def endpoint_types(v):
    rows = ui.inspect(v, "SELECT value FROM records WHERE scope='providers' AND key='metadata'")
    return json.loads(rows[0][0])["models"].get("rs-compare::rs-compare", {}).get("endpointTypes")


def run():
    output = CONTEXT / "rs-notes/renderer/web-reading-models" / str(time.time_ns())
    output.mkdir(parents=True)
    print(output, flush=True)
    with local() as (server, stack):
        server.RequestHandlerClass = Catalog
        server.catalog = CATALOG
        server.gate = threading.Event()
        base = f"http://127.0.0.1:{server.server_port}"
        report = {"build": RUNNER.stat().st_mtime_ns, "events": server.events, "steps": []}

        def setup(path):
            require(
                path.parent == CONTEXT
                and not path.exists()
                and path.name.startswith("renderer-probe-" + PURPOSE + "-"),
                "需要新测试目录",
            )
            stack.callback(lambda: path.exists() and shutil.rmtree(path))
            web_streams.seed(path, server)

        def record(v, phase):
            check(v, server)
            step = {
                "stage": phase,
                "pid": v.proc.pid,
                "errors": v.js("readSettingsErrors()"),
                "models": {m["model"]: [m["protocol"], m["endpoint"]] for m in models(v)},
                "sheet": v.js(node(DIALOG) + "?.innerText"),
                "defaults": v.js(ROWS),
                "tablist": v.js(node(TABLIST) + "?.role"),
            }
            if phase in ("before-clean", "after-clean", "defaults-reopened"):
                ids = ui.inspect(
                    v,
                    "SELECT key, value FROM records WHERE scope='preferences' AND key IN "
                    "('feature.quick_assistant.model_id','feature.translate.model_id')",
                )
                prefix = provider.removeprefix("provider-list-item-") + "::"
                step["savedDefaults"] = {name: json.loads(value) for name, value in ids}
                require(
                    step["savedDefaults"]
                    == {
                        "feature.quick_assistant.model_id": prefix + "claude-sonnet-5-5",
                        "feature.translate.model_id": prefix + "gpt-4o-mini",
                    },
                    "默认模型引用发生变化",
                )
            if phase == "after-clean":
                step["notice"] = ["已清理 1 个失效模型", "已跳过 2 个默认模型"]
                v.wait(json.dumps(step["notice"]) + ".every(text=>document.body.innerText.includes(text))")
            if phase.startswith("types-"):
                step["savedTypes"] = endpoint_types(v)
                step["selectedTypes"] = v.js(
                    "[...document.querySelectorAll("
                    + json.dumps(CHIPS)
                    + ")].filter(e=>e.ariaPressed==='true').map(e=>e.innerText)"
                )
            report["steps"].append(step)
            (output / "results.json").write_text(json.dumps(report, ensure_ascii=False, indent=2))
            print(phase, list(step["models"]), flush=True)
            require(not step["errors"], "页面抛出异常")
            require(step["models"].get("gpt-4o") == ["responses", base + EXTRA], "额外端点发生变化")
            require(step["models"].get("rs-compare") == ["chat", base + "/v1"], "已有对话的请求端点发生变化")
            return step

        with WebView(PURPOSE, setup=setup, port=server.server_port) as v:
            profile = v.profile
            enter(v, server)
            provider = configure(v, base)
            record(v, "manual")
            sync(v, server, record)

        with WebView(PURPOSE, profile=profile, port=server.server_port) as v:
            enter(v, server)
            press(v, f'[data-testid="{provider}"]')
            press(
                v,
                f'[data-ui~="ui.model-list-row"]:has(.model-display-name[title="{MODEL}"]) button[aria-label=设置]',
            )
            v.wait(node(PROTOCOL) + "?.innerText==='OpenAI Responses'")
            step = record(v, "reopened")
            require(
                all(step["models"].get(uid) == ["chat", base + PRIMARY] for uid in CATALOG),
                "同步模型未使用主端点",
            )
            close(v)
            click(v, "默认模型")
            assign(v, "quick", "claude-sonnet-5-5")
            assign(v, "translate", "gpt-4o-mini")
            click(v, "模型服务")
            press(v, f'[data-testid="{provider}"]')
            v.wait(node(HOST) + "?.value===" + json.dumps(base + PRIMARY))
            server.catalog = {"gpt-4o": MODEL}
            click(v, "同步模型")
            v.wait(node(STALE) + "?.innerText.includes('3')")
            locks = v.js(
                "[...document.querySelectorAll("
                + json.dumps(PREVIEW)
                + ")].filter(e=>e.querySelector('button[aria-label=删除模型]')?.disabled).map(e=>e.innerText)"
            )
            require(
                len(locks) == 2
                and any("Claude" in x for x in locks)
                and any("GPT-4o mini" in x for x in locks),
                "逐行删除未保护两个默认模型",
            )
            record(v, "before-clean")
            click(v, "清理失效模型", DIALOG + " button")
            ui.wait_for(lambda: not any(m["model"] == "deepseek-v4-flash" for m in models(v)))
            step = record(v, "after-clean")
            require(
                set(step["models"]) == {"gpt-4o", "rs-compare", "gpt-4o-mini", "claude-sonnet-5-5"},
                "清理误删了默认模型",
            )
            close(v)
            edit_sample(v)
            click(v, "图像编辑 (OpenAI)", CHIPS)
            ui.wait_for(lambda: endpoint_types(v) == ["openai-chat-completions", "openai-image-edit"])
            close(v)
            edit_sample(v)
            require(
                record(v, "types-added")["selectedTypes"] == ["OpenAI", "图像编辑 (OpenAI)"], "附加端点丢失"
            )
            click(v, "图像编辑 (OpenAI)", CHIPS)
            ui.wait_for(lambda: endpoint_types(v) == ["openai-chat-completions"])
            click(v, "OpenAI", CHIPS)
            ui.wait_for(lambda: endpoint_types(v) == [])
            close(v)
            edit_sample(v)
            require(record(v, "types-cleared")["selectedTypes"] == [], "抽屉未保留已清空的端点")
            close(v)

        with WebView(PURPOSE, profile=profile, port=server.server_port) as v:
            enter(v, server)
            edit_sample(v)
            require(
                record(v, "types-reopened")["selectedTypes"] == [] and endpoint_types(v) == [],
                "重启后端点被重新选中",
            )
            close(v)
            click(v, "默认模型")
            v.wait("(" + ROWS + ")[1]==='Claude Sonnet 5.5' && (" + ROWS + ")[2]==='GPT-4o mini'")
            step = record(v, "defaults-reopened")
            require(len(step["models"]) == 4, "移除的模型重新出现")
            require(
                [item.get("status") for item in server.events] == [503, 200, 200]
                and all(item.get("anonymous") for item in server.events),
                "出现额外请求或使用了身份凭据",
            )


if __name__ == "__main__":
    run()
