"""离屏检查聊天布局、外观偏好、快捷键和重启恢复。只展示公开数学样本，网络关闭。"""

import json
import shutil
import sqlite3
import sys
import time
from contextlib import closing
from pathlib import Path

from webview import CONTEXT, RUNNER, WebView

TESTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(TESTS / name) for name in ("compare", "compare/fixtures", "macos/matrix")]
from evidence import IDS, REFERENCE, prepare, require

OUTPUT = CONTEXT / "rs-notes/renderer/web-appearance"
HANDLE = "[data-resource-list-pane-resize-handle]"
COMPOSER = ".composer-tiptap"
SHORTCUT = "#setting-shortcut-app-sidebar-toggle"
SLIDER = "document.querySelector('#setting-appearance-message-font-size').parentElement.querySelector('[role=slider]')"
WIDE = "#setting-appearance-wide-mode [role=switch]"
SERIF = "#setting-appearance-use-serif-font [role=switch]"
NAVIGATION = "#setting-appearance-message-navigation [role=combobox]"
ZOOM = "#setting-appearance-zoom"
PREFERENCES = (
    "ui.theme_mode",
    "chat.message.font_size",
    "chat.message.font",
    "chat.narrow_mode",
    "chat.message.navigation_mode",
    "app.zoom_factor",
    "topic.tab.show",
    "shortcut.app.sidebar.toggle",
)
COLORS = {"light": "浅色", "dark": "深色"}
SIZES = ((1160, 780), (960, 600))
CUSTOM = {"binding": ["CommandOrControl", "Shift", "B"], "enabled": True}

# Values are CSS pixels, with the native WebView scale and page zoom reported separately.
METRICS = """(() => {
  const read = n => {
    if (!n) return null;
    const box = n.getBoundingClientRect(), style = getComputedStyle(n);
    return [box.x, box.y, box.width, box.height, style.fontSize, style.lineHeight, style.fontFamily.split(',')[0]];
  };
  const select = s => document.querySelector(s);
  const group = name => select('[data-ui~="'+name+'"]');
  const assistant = select('[data-ui~="chat.message-item-content"][data-ui~="part:message-content"]');
  const side = select('[data-resource-list-pane]');
  const zoom = Number(getComputedStyle(document.documentElement).getPropertyValue('--rs-page-zoom') || 1);
  return {viewport:[innerWidth,innerHeight],scale:devicePixelRatio,zoom,theme:document.body.classList.contains('dark')?'dark':'light',
    user:read(group('chat.user-bubble-message.message-content')),assistant:read(assistant),
    identity:read(select('.message-assistant-pill')),thought:read(group('part:message-reasoning')),
    formulas:[...document.querySelectorAll('.katex')].map(n=>[n.querySelector('annotation')?.textContent,read(n)]),
    font:getComputedStyle(assistant).fontFamily,composer:read(group('chat.composer')),main:read(group('part:conversation-main')),
    sidebar:read(side),hidden:document.hidden,sidebarHidden:!side || side.ariaHidden==='true',
    selected:side?.querySelector('[data-selected=true]')?.innerText,
    actions:[...document.querySelectorAll('[data-ui~="part:message-actions"] button')].map(n=>n.ariaLabel),
    quickPanel:!!select('#inputbar button[aria-label="输入快捷面板"]'),
    pickerDisabled:select('button[aria-label="已选模型"]')?.disabled,
    tokens:[...document.querySelectorAll('button')].find(n=>/^\\d+ Tokens$/.test(n.innerText.trim()))?.innerText,
    model:select('button[aria-label="已选模型"]')?.innerText.trim(), anchor:!!group('chat.message-anchor-line.navigation')};
})()""".replace("\n", " ")


def element(selector):
    return f"document.querySelector({json.dumps(selector)})"


def click(view, label):
    text = json.dumps(label)
    view.wait(
        f"""[...document.querySelectorAll('button')].some(n=>n.getClientRects().length && (n.ariaLabel==={text} || n.innerText.trim()==={text}))"""
    )
    require(view.click(label), f"未找到 {label}")


def press(view, selector):
    pick = element(selector)
    view.wait("!!" + pick)
    require(view.press(pick), f"无法操作 {selector}")


def key(view, target, name, code=None, meta=False, shift=False):
    fields = json.dumps(
        {
            "key": name,
            "code": code or name,
            "metaKey": meta,
            "shiftKey": shift,
            "bubbles": True,
            "cancelable": True,
            "composed": True,
        }
    )
    return view.js(
        "(()=>{const n="
        + target
        + ";n.focus();const init="
        + fields
        + ";const event=new KeyboardEvent('keydown',init);n.dispatchEvent(event);"
        + "n.dispatchEvent(new KeyboardEvent('keyup',init));return event.defaultPrevented})()"
    )


def shortcut(view, name, code, shift=False):
    return key(view, element(COMPOSER), name, code, True, shift)


def preferences(view):
    path = view.profile / "neutron.sqlite3"
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        require(db.execute("SELECT topic_id FROM selection").fetchone() == (IDS["math"],), "数学话题已切换")
        require(db.execute("SELECT count(*) FROM message").fetchone() == (120,), "公开会话数量已变更")
        values = db.execute(
            f"""SELECT key,value FROM records
             WHERE (scope='preferences' AND key IN ({",".join("?" for _ in PREFERENCES)}))
                OR (scope='cache' AND key='ui.chat.sidebar.width')""",
            PREFERENCES,
        )
        return {key: json.loads(value) for key, value in values}


def saved(view, expected):
    deadline = time.monotonic() + 4
    while True:
        current = preferences(view)
        if all(current.get(k) == value for k, value in expected.items()):
            return current
        if time.monotonic() >= deadline:
            raise AssertionError(f"保存与预期不符 {expected!r}，实际 {current!r}")
        time.sleep(0.08)


def ready(view):
    view.wait(
        """!document.querySelector('[data-ui~="settings.view"]') &&
      document.querySelectorAll('.katex').length===3 &&
      !!document.querySelector('.composer-tiptap') && document.body.innerText.includes('数学家') &&
      document.body.innerText.includes('最少需要 7 个矩形')""".replace("\n", " ")
    )


def settings(view, tab="外观"):
    click(view, "设置")
    view.wait(
        """!!document.querySelector('[data-ui~="settings.view"]') && !document.querySelector('.composer-tiptap')"""
    )
    click(view, tab)
    view.wait("!!" + element(SHORTCUT if tab == "快捷键" else WIDE))


def topics(view):
    click(view, "话题")
    view.wait(element("[data-resource-list-pane] [data-selected=true]") + "?.innerText.trim()==='矩形覆盖'")


def back(view):
    click(view, "返回")
    ready(view)


def theme(view, mode):
    click(view, COLORS[mode])
    view.wait(f"document.body.classList.contains('{mode}')")
    saved(view, {"ui.theme_mode": mode})


def switch(view, selector, value):
    control = element(selector)
    if view.js(control + ".ariaChecked") != str(value).lower():
        press(view, selector)
    view.wait(control + ".ariaChecked==='" + str(value).lower() + "'")


def set_navigation(view, label):
    press(view, NAVIGATION)
    option = (
        "[...document.querySelectorAll('[role=option]')].find(n=>n.innerText.trim()==="
        + json.dumps(label)
        + ")"
    )
    view.wait("!!" + option)
    key(view, option, "Enter")
    view.wait(element(NAVIGATION) + ".innerText.trim()===" + json.dumps(label))


def set_sidebar_width(view):
    view.wait("!!" + element(HANDLE))
    view.js(
        """(()=>{const h=document.querySelector('[data-resource-list-pane-resize-handle]');
       const x=document.querySelector('[data-resource-list-pane]').getBoundingClientRect().left;
       const mouse=(n,e,p)=>n.dispatchEvent(new MouseEvent(e,{bubbles:true,cancelable:true,view:window,
          clientX:p,clientY:250,button:0,buttons:e==='mouseup'?0:1}));
       mouse(h,'mousedown',h.getBoundingClientRect().x+2);
       mouse(document,'mousemove',x+240);mouse(document,'mouseup',x+240)})()""".replace("\n", " ")
    )
    saved(view, {"ui.chat.sidebar.width": 240})
    view.wait(element(HANDLE) + ".ariaValueNow==='240'")
    for name, width in [("ArrowRight", 256), ("ArrowLeft", 240), ("Home", 200)]:
        require(key(view, element(HANDLE), name), f"分隔条未处理 {name}")
        view.wait(element(HANDLE) + f".ariaValueNow==='{width}'")
        saved(view, {"ui.chat.sidebar.width": width})


def sidebar(view, show, actions, *, command=False, custom=False):
    if command:
        accepted = shortcut(view, "B", "KeyB", True) if custom else shortcut(view, "[", "BracketLeft")
        require(accepted, "侧栏快捷键未被响应")
    else:
        click(view, "显示侧边栏" if show else "隐藏侧边栏")
    saved(view, {"topic.tab.show": show})
    view.wait("!!" + element('button[aria-label="' + ("隐藏" if show else "显示") + '侧边栏"]'))
    time.sleep(0.35)
    metrics = view.js(METRICS)
    require(metrics["sidebarHidden"] != show, "侧栏可访问状态未同步")
    remounted = bool(metrics["sidebar"] and metrics["sidebar"][2] > 1) != show
    if remounted:
        # A hidden WebView may suspend a Motion transition. Preserve both observations.
        require(metrics["hidden"], "可见窗口的侧栏宽度未同步")
        settings(view)
        back(view)
    result = view.js(METRICS)
    require(bool(result["sidebar"] and result["sidebar"][2] > 1) == show, "重新进入后侧栏宽度错误")
    actions.append(
        {
            "action": "⌘⇧B" if custom else "⌘[" if command else "button",
            "show": show,
            "initial": metrics["sidebar"],
            "remounted": remounted,
            "settled": result["sidebar"],
        }
    )


def capture(view, folder, name, reference=None):
    ready(view)
    time.sleep(0.3)
    data = view.js(METRICS)
    data["saved"] = preferences(view)
    require("DeepSeek Flash 1214" in (data.get("model") or ""), "当前模型与样本不一致")
    require(
        abs(data["assistant"][0] - data["composer"][0]) < 0.1
        and abs(data["assistant"][2] - data["composer"][2]) < 0.1,
        "正文与输入框未对齐",
    )
    if reference:
        old = json.loads((REFERENCE / "old" / (reference + ".json")).read_text())
        require(all(data[k] == old[k] for k in ("viewport", "theme", "scale")), "窗口、主题或显示倍率不一致")
        data["reference"] = reference
        if "observed" in old:
            require(data.get("selected") == old["input"], "侧栏未选中基准话题")
            source = old["observed"]
            differences = {}
            for key_name in ("user", "assistant", "identity", "thought"):
                actual = data[key_name]
                require(actual and source[key_name][4:7] == actual[4:7], key_name + " 字体不一致")
                differences[key_name] = [round(actual[i] - source[key_name][i], 3) for i in range(4)]
            require([f[0] for f in data["formulas"]] == [f[0] for f in source["formulas"]], "公式内容不同")
            require(data["actions"] == source["actions"], "消息菜单与基准不一致")
            require(max(abs(c) for c in differences["assistant"][:3]) < 0.5, "正文位置或宽度偏移")
            require(data.get("tokens") == source["tokens"], "用量文本不同")
            data["geometryDifferenceCssPx"] = differences
    shutil.copyfile(view.capture(name), folder / (name + ".png"))
    (folder / (name + ".json")).write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
    print(name, data["theme"], data["viewport"], data["assistant"][:5], flush=True)
    return data


def baselines(view, folder, actions):
    ready(view)
    for mode in COLORS:
        if mode != "light":
            settings(view)
            theme(view, mode)
            back(view)
        for width, height in SIZES:
            view.resize(width, height)
            topics(view)
            slug = f"math-{mode}-{width}"
            capture(view, folder, slug, slug)
            sidebar(view, False, actions)
            slug = f"sidebar-hidden-{mode}-{width}"
            capture(view, folder, slug, slug)
            sidebar(view, True, actions, command=True)


def remap(view):
    settings(view, "快捷键")
    cell = element(SHORTCUT + " kbd")
    view.wait("!!" + cell)
    require(view.press(cell + ".parentElement"), "侧栏快捷键不可编辑")
    view.wait(element(SHORTCUT) + ".contains(document.activeElement)")
    key(view, "document.activeElement", "B", "KeyB", True, True)
    saved(view, {"shortcut.app.sidebar.toggle": CUSTOM})
    switch(view, SHORTCUT + " [role=switch]", False)
    saved(view, {"shortcut.app.sidebar.toggle": dict(CUSTOM, enabled=False)})
    back(view)
    require(not shortcut(view, "B", "KeyB", True), "禁用的快捷键仍在执行")
    require(preferences(view)["topic.tab.show"], "禁用快捷键后侧栏被隐藏")
    settings(view, "快捷键")
    switch(view, SHORTCUT + " [role=switch]", True)
    saved(view, {"shortcut.app.sidebar.toggle": CUSTOM})
    back(view)
    require(not shortcut(view, "[", "BracketLeft"), "原绑定仍在执行")


def change_zoom(view, name, code, factor):
    require(shortcut(view, name, code), "未执行缩放快捷键 " + name)
    saved(view, {"app.zoom_factor": factor})
    view.wait(f"Math.abs(innerWidth * {factor} - 1329) < 1.5")


def reading(view, folder):
    view.resize(1329, 888)
    set_sidebar_width(view)
    settings(view)
    switch(view, WIDE, True)
    switch(view, SERIF, True)
    require(key(view, SLIDER, "ArrowRight"), "字号滑块不能调大")
    saved(view, {"chat.message.font_size": 15, "chat.message.font": "serif", "chat.narrow_mode": False})
    back(view)
    view.wait(
        """getComputedStyle(document.querySelector('[data-ui~="chat.message-item-content"][data-ui~="part:message-content"]')).fontSize==='15px'"""
    )
    change_zoom(view, "=", "Equal", 1.1)
    change_zoom(view, "-", "Minus", 1)
    change_zoom(view, "-", "Minus", 0.9)
    change_zoom(view, "0", "Digit0", 1)
    settings(view)
    press(view, ZOOM + ' button[aria-label="缩小"]')
    saved(view, {"app.zoom_factor": 0.9})
    view.wait(element(ZOOM) + ".innerText.includes('90%')")
    require(key(view, SLIDER, "ArrowLeft"), "字号滑块不能调小")
    saved(view, {"chat.message.font_size": 14})
    back(view)
    topics(view)
    anchored = capture(view, folder, "wide-anchors-90")
    require(abs(anchored["assistant"][0] - anchored["main"][0] - 48) < 0.1, "对话锚点留白不符")
    settings(view)
    set_navigation(view, "不显示")
    saved(view, {"chat.message.navigation_mode": "none"})
    back(view)
    topics(view)
    verify_wide(capture(view, folder, "wide-dark-90"), "dark")


def verify_wide(data, mode):
    require(data["theme"] == mode and data["zoom"] == 0.9, "主题或缩放不符")
    require(
        abs(data["sidebar"][2] - 200) < 0.1 and abs(data["viewport"][0] * 0.9 - 1329) < 1,
        "窗口或侧栏宽度不符",
    )
    x = data["assistant"][0] - data["main"][0]
    right = data["main"][2] - x - data["assistant"][2]
    require(
        max(abs(x - 24), abs(right - 24)) < 0.1 and abs(data["assistant"][2] * 0.9 - 1066.2) < 0.2,
        "宽阅读边距不符",
    )
    require("Songti SC" in data["font"] and data["assistant"][4] == "14px", "衬线字体或字号不符")
    require(not data["anchor"], "对话锚点未隐藏")


def reopened(view, folder, actions):
    # The window size is in points while the zoomed layout reports CSS pixels.
    require(view.line(":size 1329 888") == "size", "无法设置重开后的窗口尺寸")
    view.wait("Math.abs(innerWidth*.9-1329)<1 && Math.abs(innerHeight*.9-888)<1")
    ready(view)
    saved(
        view,
        {
            "app.zoom_factor": 0.9,
            "chat.message.font": "serif",
            "chat.message.font_size": 14,
            "chat.narrow_mode": False,
            "ui.theme_mode": "dark",
            "ui.chat.sidebar.width": 200,
            "topic.tab.show": True,
            "chat.message.navigation_mode": "none",
            "shortcut.app.sidebar.toggle": CUSTOM,
        },
    )
    verify_wide(view.js(METRICS), "dark")
    topics(view)
    verify_wide(capture(view, folder, "wide-reopened-90"), "dark")
    sidebar(view, False, actions, command=True, custom=True)
    sidebar(view, True, actions)
    settings(view)
    theme(view, "light")
    back(view)
    topics(view)
    verify_wide(capture(view, folder, "wide-light-90"), "light")


def run():
    profiles = []
    actions = []
    folder = OUTPUT / str(time.time_ns())
    folder.mkdir(parents=True)
    binary = RUNNER.stat().st_mtime_ns

    def setup(profile):
        profiles.append(profile)
        prepare(profile, "light")

    print("输出目录", folder, flush=True)
    try:
        with WebView("reading", setup=setup, port=None) as view:
            first = view.proc.pid
            baselines(view, folder, actions)
            remap(view)
            reading(view, folder)
        require(view.proc.returncode == 0 and RUNNER.stat().st_mtime_ns == binary, "进程异常退出或构建已改变")
        with WebView("reading", profile=profiles[0], port=None) as view:
            second = view.proc.pid
            require(first != second, "未创建新的 WebView 进程")
            reopened(view, folder, actions)
        require(
            view.proc.returncode == 0 and RUNNER.stat().st_mtime_ns == binary, "重开进程异常退出或构建已改变"
        )
        summary = {
            "surface": "WKWebView",
            "runnerMtimeNs": binary,
            "pids": [first, second],
            "sidebar": actions,
        }
        (folder / "run.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n")
        return folder
    finally:
        for path in profiles:
            if (
                path.parent == CONTEXT
                and path.resolve() == path
                and path.name.startswith("renderer-probe-reading-")
                and path.is_dir()
            ):
                shutil.rmtree(path)


if __name__ == "__main__":
    run()
