"""新资料的设置和模型持久化检查。隐藏 WKWebView 不发送提问，不打开系统面板。"""

import json
import shutil
import sqlite3
import time
from contextlib import closing

from web_appearance import SHORTCUT, SLIDER, click, element, key, press, switch
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "reading-settings"
OUTPUT = CONTEXT / "rs-notes/renderer/web-settings"
MODEL = "#setting-model-default-assistant-model [data-model-picker-trigger=default]"
DEFAULT = "DeepSeek Flash 1214 · OpenRouter"
CLAUDE = "Claude Sonnet 5.5"
ASTRA = "GPT-6.3 Astra"
SEARCH = "input[aria-label=搜索设置]"
MAIN = '[data-ui~="settings.content"]'
PAGES = (
    "默认模型",
    "本地模型",
    "统一网关",
    "MCP",
    "内置工具",
    "通用",
    "外观",
    "语音",
    "数据",
    "归档",
    "用量",
    "设备互联",
    "快捷键",
    "快捷助手",
    "环境依赖",
)
EVENTS = """(()=>{const messages=[];
  window.addEventListener("error",e=>messages.push(["error",String(e.message).slice(0,180)]));
  window.addEventListener("unhandledrejection",e=>messages.push(["rejection",String(e.reason?.message ?? e.reason).slice(0,180)]));
  window.readSettingsErrors=()=>messages.slice();
  return document.hidden && location.origin==="tauri://localhost"})()""".replace("\n", " ")
DETAILS = """(()=>{const c=document.querySelector('[data-ui~="settings.content"]');
  if(!c)return null;
  const text=c.innerText.trim();
  const brief=n=>n.innerText.trim().replace(/\\s+/g,' ').slice(0,140);
  return {title:brief(c),length:text.length,buttons:c.querySelectorAll("button").length,
  alerts:[...document.querySelectorAll("[role=alert]")].map(brief).filter(Boolean),
  notes:[...text.matchAll(/.{0,12}(?:失败|未支持|不支持|不可用|异常|重试|未能|加载中|错误|未提供).{0,24}/g)].map(x=>x[0]).slice(0,7),
  errors:window.readSettingsErrors()}})()""".replace("\n", " ")
ROWS = """[...document.querySelectorAll('[data-model-picker-trigger=default]')].map(b=>b.innerText.trim().split('\\n')[0])"""


def require(ok, message):
    if not ok:
        raise AssertionError(message)


def state(view):
    path = view.profile / "neutron.sqlite3"
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        require(db.execute("SELECT count(*) FROM message").fetchone() == (0,), "新用户资料中出现消息")
        require(db.execute("SELECT topic_id FROM selection").fetchone() == ("default",), "初始话题已变化")
        return {
            k: json.loads(v)
            for k, v in db.execute("""SELECT key,value FROM records WHERE scope='preferences'
          AND key IN ('ui.theme_mode','chat.message.font_size','shortcut.app.sidebar.toggle',
                      'feature.quick_assistant.model_id','feature.translate.model_id')""")
        }


def wait_saved(view, expected):
    end = time.monotonic() + 4
    while True:
        current = state(view)
        if all(current.get(k) == v for k, v in expected.items()):
            return
        if time.monotonic() >= end:
            raise AssertionError((expected, current))
        time.sleep(0.08)


def start(view):
    require(view.js(EVENTS), "未处于本机隐藏视图")
    view.wait("!!document.querySelector('.composer-tiptap')")
    view.wait("document.body.innerText.includes('默认助手')")
    state(view)
    label = view.wait("document.querySelector('button[aria-label=已选模型]')?.innerText.trim()")
    click(view, "设置")
    view.wait("!!" + element(MAIN))
    click(view, "默认模型")
    view.wait("!!" + element(MODEL))
    return label


def choose(view, uid, name):
    press(view, MODEL)
    target = f'.model-picker[data-state=open] [data-testid="model-selector-item-{uid}"]'
    press(view, target)
    view.wait(element(MODEL) + ".innerText.includes(" + json.dumps(name) + ")")
    view.wait("!document.querySelector('.model-picker[data-state=open]')")
    return view.js(ROWS)


def find(view, phrase):
    click(view, "搜索设置")
    view.wait("!!" + element(SEARCH))
    require(view.text(phrase, SEARCH), "设置搜索框没有接收文字")
    view.wait(element(SEARCH) + ".value===" + json.dumps(phrase))
    return view.wait(
        "[...document.querySelectorAll('[id^=settings-search-option-]')].map(n=>n.innerText.trim()).filter(s=>s.includes("
        + json.dumps(phrase)
        + ")).join(' | ')"
    )


def search_and_edit(view):
    result = find(view, "消息字体大小")
    require(key(view, element(SEARCH), "Enter"), "无法按回车打开字号设置")
    view.wait("!!document.querySelector('#setting-appearance-message-font-size.search-hit-highlight')")
    y = view.js("document.querySelector('#setting-appearance-message-font-size').getBoundingClientRect().y")
    require(0 < y < view.js("innerHeight"), "搜索结果未滚动至目标")
    mode = "浅色" if view.js("document.body.classList.contains('dark')") else "深色"
    theme = "light" if mode == "浅色" else "dark"
    click(view, mode)
    require(key(view, SLIDER, "ArrowRight"), "字号未改变")
    expected = {"chat.message.font_size": 15, "ui.theme_mode": theme}
    wait_saved(view, expected)
    click(view, "快捷键")
    view.wait("!!" + element(SHORTCUT))
    switch(view, SHORTCUT + " [role=switch]", False)
    expected["shortcut.app.sidebar.toggle"] = {"binding": ["CommandOrControl", "["], "enabled": False}
    wait_saved(view, expected)
    return {"term": "消息字体大小", "result": result, "targetTop": y, "expected": expected}


def observe(view, label):
    initial = view.js(DETAILS)
    click(view, label)
    if initial:
        view.wait("(" + DETAILS + ")?.title!==" + json.dumps(initial["title"]), timeout=6)
    time.sleep(0.45)
    current = view.js(DETAILS)
    require(current and current["length"] > 0, "页面内容为空 " + label)
    if label == "数据":
        details = view.js("document.querySelector('#setting-data-data-app-data')?.innerText")
        current["profileVisible"] = str(view.profile) in (details or "")
        require(current["profileVisible"], "数据页未显示当前独立资料路径")
        require(
            view.js("document.querySelector('#setting-data-data-reset button')?.disabled"), "重置按钮仍可触发"
        )
    if label == "语音":
        require(
            "加载中" not in view.js("document.querySelector('[data-ui~=\"settings.content\"]').innerText"),
            "语音状态未结束加载",
        )
    if label == "环境依赖":
        require("RS 不管理外部工具" in current["title"], "环境依赖页面缺少状态")
    print(label, current, flush=True)
    return current


def run():
    profiles = []

    def setup(path):
        profiles.append(path)
        path.mkdir(mode=0o700)

    report = {"runnerMtimeNs": RUNNER.stat().st_mtime_ns, "surface": "WKWebView", "pages": {}}
    output = OUTPUT / (str(time.time_ns()) + ".json")
    output.parent.mkdir(parents=True, exist_ok=True)
    print(output, flush=True)
    try:
        with WebView(PURPOSE, setup=setup, port=None) as view:
            report["initialChatModel"] = start(view)
            report["initialPid"] = view.proc.pid
            require(DEFAULT in report["initialChatModel"], "新资料未选默认模型")
            require(view.js(ROWS)[:3] == [DEFAULT] * 3, "模型页与聊天初始值不一致")
            report["firstSelection"] = choose(view, "anthropic::claude-sonnet-5-5", CLAUDE)
            require(report["firstSelection"][:3] == [CLAUDE] * 3, "首次更改未填充未选的快速和翻译模型")
            report["secondSelection"] = choose(view, "openai::gpt-6.3-astra", ASTRA)
            require(report["secondSelection"][:3] == [ASTRA, CLAUDE, CLAUDE], "已选择的快速或翻译模型被覆写")
            report["search"] = search_and_edit(view)
            for label in PAGES:
                report["pages"][label] = observe(view, label)
            report["saved"] = state(view)
            report["errors"] = view.js("window.readSettingsErrors()")
            print("saved", report["saved"], flush=True)
        require(view.proc.returncode == 0, "首进程退出异常")
        with WebView(PURPOSE, profile=profiles[0], port=None) as view:
            report["reopenedChatModel"] = start(view)
            report["reopenedPid"] = view.proc.pid
            report["reopenedModels"] = view.js(ROWS)
            require(report["reopenedPid"] != report["initialPid"], "进程未重启")
            require(report["reopenedModels"][:3] == [ASTRA, CLAUDE, CLAUDE], "重开后模型未恢复")
            require(state(view) == report["saved"], "重开后设置发生变化")
            click(view, "外观")
            view.wait("!!" + element("#setting-appearance-message-font-size"))
            view.wait(SLIDER + ".ariaValueNow==='15'")
            require(
                view.js(f"document.body.classList.contains('{report['saved']['ui.theme_mode']}')"),
                "重开主题不符",
            )
            click(view, "快捷键")
            view.wait(element(SHORTCUT + " [role=switch]") + "?.ariaChecked==='false'")
            print("reopened", report["reopenedChatModel"], report["reopenedModels"], flush=True)
        require(
            view.proc.returncode == 0 and RUNNER.stat().st_mtime_ns == report["runnerMtimeNs"],
            "测试进程或构建发生变化",
        )
        require(not report["errors"], "检测到未处理的页面错误")
        report["complete"] = True
    finally:
        for folder in profiles:
            if (
                folder.parent == CONTEXT
                and folder.resolve() == folder
                and folder.name.startswith("renderer-probe-reading-settings-")
                and folder.is_dir()
            ):
                shutil.rmtree(folder)
        output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")


if __name__ == "__main__":
    run()
